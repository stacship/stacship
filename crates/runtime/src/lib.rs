//! Runs customers' agents: WebAssembly modules with no imports, so an agent can only compute. One module holds
//! all agents of a project.
//!
//! An agent asks for everything else through requests. [`Instance::poll`] runs it until it is
//! waiting, and the host performs each request and answers with [`Instance::resolve`]. Without a
//! clock, randomness or I/O of its own, an agent given the same answers always asks for the same
//! things, which is what makes replaying a run safe.

use serde::Serialize;
use serde_json::Value;
pub use stacship_protocol as protocol;
use stacship_protocol::{AgentInfo, Answer, Poll, ToolCall};
use wasmtime::{Config, Engine, Memory, Module, ResourceLimiter, Store, TypedFunc};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("this file is not a valid agent: {0}. Build it with `stacship deploy`")]
    InvalidModule(String),
    #[error("there is no agent `{name}`. This version has: {known}")]
    UnknownAgent { name: String, known: String },
    #[error("the agent used more than its {limit_mb} MB of memory. Load less data at once, or raise the limit")]
    OutOfMemory { limit_mb: usize },
    #[error(
        "the agent computed for too long without waiting on anything. \
         Look for an endless loop, or split the work into steps"
    )]
    OutOfFuel,
    #[error("the agent panicked: {0}")]
    Panicked(String),
    #[error(
        "the agent sent more than {} MB at once. Save less in one step, and send rows in smaller groups",
        MAX_MESSAGE / 1_000_000
    )]
    MessageTooLarge,
    #[error("the agent sent a message the runtime does not understand: {0}")]
    Protocol(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// What an agent may send at once. Read into Rust's own types, a message can take 16 times its size.
const MAX_MESSAGE: usize = 2_000_000;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub memory_bytes: usize,
    /// WebAssembly instructions the agent may run between two answers.
    pub fuel: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_bytes: 64 << 20,
            fuel: 1_000_000_000,
        }
    }
}

/// Compiles agents. Create one per process and share it.
#[derive(Clone)]
pub struct Runtime {
    engine: Engine,
}

impl Runtime {
    pub fn new() -> Result<Self> {
        let mut config = Config::new();
        // Fuel counts instructions, so limits and metering don't depend on how busy the server is...
        config.consume_fuel(true);
        // Each compiling thread keeps some memory afterwards, and a file is compiled only once per worker...
        config.parallel_compilation(false);

        Ok(Self {
            engine: Engine::new(&config).map_err(invalid)?,
        })
    }

    pub fn load(&self, wasm: &[u8]) -> Result<Package> {
        // Compiling takes tens of megabytes for a moment. The allocator keeps memory for each thread, so a thread that ends
        // gives it back...
        let module = std::thread::scope(|scope| scope.spawn(|| Module::new(&self.engine, wasm)).join())
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            .map_err(invalid)?;

        if let Some(import) = module.imports().next() {
            return Err(Error::InvalidModule(format!(
                "it imports `{}.{}`, and agents may not import anything",
                import.module(),
                import.name()
            )));
        }

        let package = Package { module };
        if package.names().next().is_none() {
            return Err(Error::InvalidModule(
                "it has no agents. Put `#[stacship::agent]` on a function, and its file in `lib.rs` with `mod`".into(),
            ));
        }

        Ok(package)
    }
}

const START: &str = "stacship_agent_";
const DESCRIBE: &str = "stacship_describe_";

/// The compiled agents of a project. Cheap to clone; each run starts its own [`Instance`].
#[derive(Clone)]
pub struct Package {
    module: Module,
}

impl Package {
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.module
            .exports()
            .filter_map(|export| export.name().strip_prefix(START))
    }

    /// Ask every agent what it is. This runs their code, within `limits`.
    pub fn describe(&self, limits: Limits) -> Result<Vec<AgentInfo>> {
        self.names()
            .map(|name| {
                let mut instance = self.instantiate(limits)?;
                let describe: TypedFunc<(), u64> = instance.function(&format!("{DESCRIBE}{name}"))?;
                let message = instance.call(&describe, ())?;
                let info: AgentInfo = serde_json::from_slice(instance.read(message)?)
                    .map_err(|error| Error::Protocol(error.to_string()))?;
                if info.name != name {
                    return Err(Error::InvalidModule(format!(
                        "the agent `{name}` calls itself `{}`",
                        info.name
                    )));
                }

                Ok(info)
            })
            .collect()
    }

    /// Start the agent `name`.
    pub fn start(&self, name: &str, input: &Value, limits: Limits) -> Result<Instance> {
        if !self.names().any(|known| known == name) {
            return Err(Error::UnknownAgent {
                name: name.into(),
                known: self.names().collect::<Vec<_>>().join(", "),
            });
        }
        let mut instance = self.instantiate(limits)?;
        let start = instance.function(&format!("{START}{name}"))?;
        instance.send(&start, input)?;

        Ok(instance)
    }

    fn instantiate(&self, limits: Limits) -> Result<Instance> {
        let mut store = Store::new(
            self.module.engine(),
            Limiter {
                max: limits.memory_bytes,
                exceeded: false,
            },
        );
        store.limiter(|limiter| limiter);
        store.set_fuel(limits.fuel).map_err(invalid)?;

        let instance = wasmtime::Instance::new(&mut store, &self.module, &[]).map_err(|error| {
            if store.data().exceeded {
                Error::OutOfMemory {
                    limit_mb: limits.memory_bytes >> 20,
                }
            } else {
                invalid(error)
            }
        })?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| Error::InvalidModule("it has no memory".into()))?;

        Ok(Instance {
            alloc: instance.get_typed_func(&mut store, "stacship_alloc").map_err(invalid)?,
            poll: instance.get_typed_func(&mut store, "stacship_poll").map_err(invalid)?,
            resolve: instance
                .get_typed_func(&mut store, "stacship_resolve")
                .map_err(invalid)?,
            call_tool: instance
                .get_typed_func(&mut store, "stacship_call_tool")
                .map_err(invalid)?,
            panic_message: instance
                .get_typed_func(&mut store, "stacship_panic_message")
                .map_err(invalid)?,
            memory,
            instance,
            store,
            limits,
            fuel_used: 0,
        })
    }
}

type Receive = TypedFunc<(u32, u32), ()>;

/// One running agent, with its own memory.
pub struct Instance {
    store: Store<Limiter>,
    instance: wasmtime::Instance,
    memory: Memory,
    alloc: TypedFunc<u32, u32>,
    poll: TypedFunc<(), u64>,
    resolve: Receive,
    call_tool: Receive,
    panic_message: TypedFunc<(), u64>,
    limits: Limits,
    fuel_used: u64,
}

impl Instance {
    /// Run the agent until it is waiting for an answer or has finished.
    pub fn poll(&mut self) -> Result<Poll> {
        let poll = self.poll.clone();
        let message = self.call(&poll, ())?;

        serde_json::from_slice(self.read(message)?).map_err(|error| Error::Protocol(error.to_string()))
    }

    pub fn resolve(&mut self, answer: &Answer) -> Result<()> {
        let resolve = self.resolve.clone();
        self.send(&resolve, answer)
    }

    pub fn call_tool(&mut self, call: &ToolCall) -> Result<()> {
        let call_tool = self.call_tool.clone();
        self.send(&call_tool, call)
    }

    /// Instructions run so far, for metering.
    pub fn fuel_used(&self) -> u64 {
        self.fuel_used
    }

    pub fn memory_bytes(&self) -> usize {
        self.memory.data_size(&self.store)
    }

    fn function<P: wasmtime::WasmParams, R: wasmtime::WasmResults>(&mut self, name: &str) -> Result<TypedFunc<P, R>> {
        self.instance.get_typed_func(&mut self.store, name).map_err(invalid)
    }

    fn send(&mut self, receive: &Receive, message: &impl Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(message).map_err(|error| Error::Protocol(error.to_string()))?;
        let length = u32::try_from(bytes.len()).map_err(|_| Error::Protocol("a message over 4 GB".into()))?;
        let alloc = self.alloc.clone();
        let pointer = self.call(&alloc, length)?;
        self.memory
            .write(&mut self.store, pointer as usize, &bytes)
            .map_err(|error| Error::Protocol(error.to_string()))?;

        self.call(receive, (pointer, length))
    }

    fn call<P: wasmtime::WasmParams, R: wasmtime::WasmResults>(
        &mut self,
        function: &TypedFunc<P, R>,
        params: P,
    ) -> Result<R> {
        self.store.set_fuel(self.limits.fuel).map_err(invalid)?;
        let result = function.call(&mut self.store, params);
        self.fuel_used += self.limits.fuel - self.store.get_fuel().unwrap_or(0);

        result.map_err(|error| self.explain(&error))
    }

    /// Turn a trap into the reason a developer can act on.
    fn explain(&mut self, error: &wasmtime::Error) -> Error {
        if self.store.data().exceeded {
            return Error::OutOfMemory {
                limit_mb: self.limits.memory_bytes >> 20,
            };
        }
        if matches!(error.downcast_ref(), Some(wasmtime::Trap::OutOfFuel)) {
            return Error::OutOfFuel;
        }

        let _ = self.store.set_fuel(self.limits.fuel);
        let message = self
            .panic_message
            .clone()
            .call(&mut self.store, ())
            .ok()
            .and_then(|message| Some(String::from_utf8_lossy(self.read(message).ok()?).into_owned()))
            .filter(|message| !message.is_empty());

        Error::Panicked(message.unwrap_or_else(|| format!("{error:#}")))
    }

    /// Read a message the agent returned as a pointer in the high half and a length in the low half.
    fn read(&self, message: u64) -> Result<&[u8]> {
        let (pointer, length) = ((message >> 32) as usize, (message & 0xffff_ffff) as usize);
        if length > MAX_MESSAGE {
            return Err(Error::MessageTooLarge);
        }

        self.memory
            .data(&self.store)
            .get(pointer..pointer.saturating_add(length))
            .ok_or_else(|| Error::Protocol("a message outside its memory".into()))
    }
}

struct Limiter {
    max: usize,
    exceeded: bool,
}

impl ResourceLimiter for Limiter {
    fn memory_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        self.exceeded |= desired > self.max;

        Ok(desired <= self.max)
    }

    fn table_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        Ok(desired <= 100_000)
    }
}

fn invalid(error: wasmtime::Error) -> Error {
    Error::InvalidModule(format!("{error:#}"))
}
