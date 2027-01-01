use laravel::queue::{Queueable, job};

use crate::services::agent_versions;

/// Looks at an uploaded file. This runs customers' code, so it's a job for the agents' worker and never for the server.
#[derive(Queueable)]
pub struct CheckAgents {
    pub version_id: u64,
}

#[job(name = "agents.check", queue = "agents")]
impl CheckAgents {
    async fn handle(self) -> laravel::Result<()> {
        agent_versions::check(self.version_id).await
    }

    /// Also when the file stopped the worker...
    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        let problem = "it couldn't be checked. Send it again, and report it if that doesn't help".to_owned();

        agent_versions::finish_check(self.version_id, Err(problem)).await
    }
}
