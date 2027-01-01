use laravel::container::Inject;
use laravel::queue::{Queueable, job};

use crate::services::emails::{self, Reason};
use crate::services::project_connections::ProjectConnections;

/// Writes to a user of a customer's app. The code in an email is made here, so the queue never has one.
#[derive(Queueable)]
pub struct SendAccountEmail {
    pub project_id: u64,
    pub to: String,
    pub reason: Reason,
}

#[job(name = "emails.account", tries = 3, backoff = [5.seconds(), 30.seconds()])]
impl SendAccountEmail {
    async fn handle(self, connections: Inject<ProjectConnections>) -> laravel::Result<()> {
        emails::deliver(&connections, self.project_id, &self.to, &self.reason).await
    }
}
