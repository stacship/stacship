use laravel::queue::{Queueable, job};

use crate::services::file_cleaning;

/// Removes what someone uploaded to a project while it was being deleted.
#[derive(Queueable)]
pub struct RemoveLateUploads {
    pub reference: String,
}

#[job(name = "files.remove_late", tries = 5, backoff = [1.minutes(), 1.hours()])]
impl RemoveLateUploads {
    async fn handle(self) -> laravel::Result<()> {
        file_cleaning::remove_late(&self.reference).await
    }
}
