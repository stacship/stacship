//! Compiled agents, and the platform functions they may call.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use laravel::container::{Inject, singleton};
use laravel::workflow::RunId;
use serde_json::Value;
use stacship_runtime::{Package, Runtime};

use super::agent_functions::ProjectFunctions;
use super::agent_versions;
use super::project_connections::ProjectConnections;
use super::project_database::Caller;
use super::run_slots::RunSlots;

/// One call of a platform function. Every call is inside a step.
pub struct FunctionCall<'a> {
    pub project_id: u64,
    /// Whose permissions the agent has.
    pub caller: &'a Caller,
    pub run: RunId,
    /// Which call of the run this is. The same when a step runs again.
    pub key: String,
    /// Such as `db.select`.
    pub function: &'a str,
    pub args: Value,
}

/// What an agent can reach.
pub trait Functions: Send + Sync {
    fn call<'a>(&'a self, call: FunctionCall<'a>) -> BoxFuture<'a, laravel::Result<Value>>;

    /// Fail when `caller` was blocked or deleted since the run started. Asked before each step.
    fn check<'a>(&'a self, _project_id: u64, _caller: &'a Caller) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

/// What one run may use.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Memory, and how long it may compute without waiting on anything.
    pub agent: stacship_runtime::Limits,
    pub step: Duration,
    /// Steps, sleeps and approvals together.
    pub steps: usize,
    /// How often one prompt may ask the model, which happens again after each use of a tool.
    pub model_turns: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            agent: stacship_runtime::Limits::default(),
            step: Duration::from_mins(5),
            steps: 1_000,
            model_turns: 20,
        }
    }
}

/// Of a run's input, its output, and what one step saves. In bytes, as JSON.
pub const MAX_VALUE: usize = 1_000_000;

/// Active runs in one worker. With 64 MB each, this is what bounds its memory. A run that sleeps or waits for approval
/// isn't active, and how many one project can have depends on its plan.
const RUNS_PER_WORKER: usize = 8;
/// The part of them that only a project without an active run gets.
const RESERVED_RUNS: usize = 2;
/// Each takes about 2 MB.
const VERSIONS_IN_MEMORY: usize = 20;

/// The agents that this process used last. Others are loaded from the control database when a run needs them.
pub struct Agents {
    runtime: Runtime,
    /// By project and version, with the last used one at the end.
    loaded: Mutex<Vec<((u64, u64), Package)>>,
    /// Held while a file is compiled, which takes much more memory than running it.
    loading: tokio::sync::Mutex<()>,
    functions: Arc<dyn Functions>,
    pub limits: Limits,
    pub slots: RunSlots,
}

#[singleton]
async fn agents(connections: Inject<ProjectConnections>) -> laravel::Result<Agents> {
    Agents::new(Arc::new(ProjectFunctions::new((*connections).clone())))
}

impl Agents {
    pub fn new(functions: Arc<dyn Functions>) -> laravel::Result<Self> {
        Ok(Self {
            runtime: Runtime::new()?,
            loaded: Mutex::default(),
            loading: tokio::sync::Mutex::default(),
            functions,
            limits: Limits::default(),
            slots: RunSlots::new(RUNS_PER_WORKER, RESERVED_RUNS),
        })
    }

    pub fn functions(&self) -> Arc<dyn Functions> {
        Arc::clone(&self.functions)
    }

    /// Compile `wasm` and keep it. A version never names different code later.
    pub fn add(&self, project_id: u64, version_id: u64, wasm: &[u8]) -> laravel::Result<Package> {
        let package = self.runtime.load(wasm)?;
        let mut loaded = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
        loaded.retain(|(known, _)| *known != (project_id, version_id));
        loaded.push(((project_id, version_id), package.clone()));
        // Runs that use an older one keep it until they end...
        if loaded.len() > VERSIONS_IN_MEMORY {
            loaded.remove(0);
        }

        Ok(package)
    }

    fn find(&self, project_id: u64, version_id: u64) -> Option<Package> {
        let mut loaded = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
        let index = loaded
            .iter()
            .position(|(known, _)| *known == (project_id, version_id))?;
        let used = loaded.remove(index);
        let package = used.1.clone();
        loaded.push(used);

        Some(package)
    }

    pub async fn load(&self, project_id: u64, version_id: u64) -> laravel::Result<Package> {
        if let Some(package) = self.find(project_id, version_id) {
            return Ok(package);
        }
        let _one_at_a_time = self.loading.lock().await;
        // Another run may have loaded it in the meantime...
        if let Some(package) = self.find(project_id, version_id) {
            return Ok(package);
        }

        self.add(
            project_id,
            version_id,
            &agent_versions::file(project_id, version_id).await?,
        )
    }

    /// Like [`load`](Self::load), for a workflow, which may only wait inside a step. A step doesn't help here, because
    /// it's skipped when the run continues in another worker.
    pub fn load_now(&self, project_id: u64, version_id: u64) -> laravel::Result<Package> {
        match self.find(project_id, version_id) {
            Some(package) => Ok(package),
            None => tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(self.load(project_id, version_id))
            }),
        }
    }
}
