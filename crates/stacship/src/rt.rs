//! Runs the agent's future inside WebAssembly and exchanges messages with the runtime.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::{Context, Poll as Ready, Waker};

use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use stacship_protocol::{AgentInfo, Answer, Call, Failure, Poll, Request, ToolCall};

use crate::{Error, Result, Run, Tool};

type Task = Pin<Box<dyn Future<Output = Result<Value>>>>;

#[derive(Default)]
struct State {
    agent: Option<Task>,
    /// Tool calls in progress, by the runtime's ID for the call.
    tool_calls: Vec<(u64, Task)>,
    /// The tools of each prompt in progress, by request ID.
    tools: BTreeMap<u64, Vec<Tool>>,
    answers: BTreeMap<u64, Result<Value, Failure>>,
    outbox: Vec<Request>,
    last_id: u64,
    /// How the agent ended, while the runtime still has to hear what it said last.
    ending: Option<Poll>,
}

impl State {
    fn ask(&mut self, call: Call) -> u64 {
        self.last_id += 1;
        let id = self.last_id;
        self.outbox.push(Request { id, call });

        id
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    /// The last message returned to the runtime, kept alive while it reads it.
    static MESSAGE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static PANIC: RefCell<String> = const { RefCell::new(String::new()) };
}

fn with<T>(work: impl FnOnce(&mut State) -> T) -> T {
    STATE.with_borrow_mut(work)
}

pub(crate) async fn call(call: Call) -> Result<Value> {
    call_with_tools(call, Vec::new()).await
}

pub(crate) async fn call_with_tools(call: Call, tools: Vec<Tool>) -> Result<Value> {
    let id = with(|state| {
        let id = state.ask(call);
        if !tools.is_empty() {
            state.tools.insert(id, tools);
        }
        id
    });

    let result = poll_fn(|_| match with(|state| state.answers.remove(&id)) {
        Some(result) => Ready::Ready(result),
        None => Ready::Pending,
    })
    .await;
    with(|state| state.tools.remove(&id));

    result.map_err(Error)
}

/// Send something that has no answer.
pub(crate) fn tell(call: Call) {
    with(|state| state.ask(call));
}

/// Call one of the platform's functions by name.
pub async fn function<T: DeserializeOwned>(name: &str, args: Value) -> Result<T> {
    let output = call(Call::Function {
        name: name.into(),
        args,
    })
    .await?;

    Ok(serde_json::from_value(output)?)
}

pub fn input<T: DeserializeOwned>(input: Value) -> Result<T> {
    serde_json::from_value(input)
        .map_err(|error| Error::new(format!("the run's input is not what this agent expects: {error}")))
}

pub fn start<F, O>(pointer: *mut u8, length: usize, agent: impl FnOnce(Run, Value) -> F + 'static)
where
    F: Future<Output = Result<O>> + 'static,
    O: Serialize,
{
    std::panic::set_hook(Box::new(|panic| {
        PANIC.set(panic.to_string());
    }));

    let value = receive(pointer, length);
    with(|state| {
        state.agent = Some(Box::pin(async move {
            Ok(serde_json::to_value(agent(Run(()), value).await?)?)
        }));
    });
}

pub fn describe<Input: JsonSchema>(
    name: &str,
    description: &str,
    public: bool,
    signed_in: bool,
    skips_policies: bool,
) -> u64 {
    let info = AgentInfo {
        name: name.into(),
        description: description.into(),
        public,
        signed_in,
        skips_policies,
        input: schemars::schema_for!(Input).to_value(),
    };

    reply(serde_json::to_vec(&info).expect("a description is valid JSON"))
}

fn receive<T: DeserializeOwned>(pointer: *mut u8, length: usize) -> T {
    // SAFETY: the runtime got `pointer` from `stacship_alloc(length)`, filled it, and passes it once.
    let bytes = unsafe { Vec::from_raw_parts(pointer, length, length) };

    serde_json::from_slice(&bytes).expect("the runtime sent an invalid message")
}

fn reply(message: Vec<u8>) -> u64 {
    MESSAGE.set(message);

    MESSAGE.with_borrow(|message| ((message.as_ptr() as u64) << 32) | message.len() as u64)
}

#[unsafe(no_mangle)]
pub extern "C" fn stacship_alloc(length: usize) -> *mut u8 {
    // A boxed slice's capacity is exactly its length, which `receive` relies on...
    Box::into_raw(vec![0_u8; length].into_boxed_slice()).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn stacship_resolve(pointer: *mut u8, length: usize) {
    let answer: Answer = receive(pointer, length);
    with(|state| state.answers.insert(answer.id, answer.result));
}

#[unsafe(no_mangle)]
pub extern "C" fn stacship_call_tool(pointer: *mut u8, length: usize) {
    let call: ToolCall = receive(pointer, length);
    with(|state| {
        let tool = state
            .tools
            .get(&call.prompt)
            .and_then(|tools| tools.iter().find(|tool| tool.spec.name == call.name));
        let task = match tool {
            Some(tool) => (tool.handler)(call.args),
            None => Box::pin(async move { Err(Error::new(format!("there is no tool named `{}`", call.name))) }),
        };
        state.tool_calls.push((call.id, task));
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn stacship_poll() -> u64 {
    reply(serde_json::to_vec(&poll()).expect("messages are valid JSON"))
}

#[unsafe(no_mangle)]
pub extern "C" fn stacship_panic_message() -> u64 {
    reply(PANIC.take().into_bytes())
}

fn poll() -> Poll {
    if let Some(ending) = with(|state| state.ending.take()) {
        return ending;
    }

    // The runtime polls again after every answer, so nothing needs waking...
    let mut context = Context::from_waker(Waker::noop());

    // Tasks are taken out of the state while they run, because they use the state themselves...
    for (id, mut task) in with(|state| std::mem::take(&mut state.tool_calls)) {
        match task.as_mut().poll(&mut context) {
            Ready::Pending => with(|state| state.tool_calls.push((id, task))),
            Ready::Ready(result) => with(|state| {
                state.ask(Call::ToolResult {
                    call: id,
                    result: result.map_err(|error| error.0),
                });
            }),
        }
    }

    let mut agent = with(|state| state.agent.take()).expect("a finished agent is not polled");
    let ending = match agent.as_mut().poll(&mut context) {
        Ready::Ready(Ok(output)) => Some(Poll::Done { output }),
        Ready::Ready(Err(error)) => Some(Poll::Failed {
            error: error.to_string(),
        }),
        Ready::Pending => None,
    };

    with(|state| {
        let requests = std::mem::take(&mut state.outbox);
        match ending {
            Some(ending) if requests.is_empty() => return ending,
            Some(ending) => state.ending = Some(ending),
            None => state.agent = Some(agent),
        }

        Poll::Pending { requests }
    })
}
