use laravel::container::Inject;
use laravel::queue::Queueable;
use laravel::workflow::{Run, workflow};

use crate::models::{Project, ProjectStatus};
use crate::services::projects::change_status;
use crate::services::provisioning::{ProjectRef, ProjectServer};
use crate::services::{backups, file_cleaning, project_jobs, runs, secrets, signing_keys};

/// Removes a project's jobs, stops its agents, and removes its files, its secrets, its signing keys, its backups, its
/// database, its roles, its runs and then the project itself, so nothing is left behind unseen.
#[derive(Queueable)]
pub struct DeleteProject {
    pub project_id: u64,
    pub reference: String,
}

#[workflow(name = "projects.delete")]
impl DeleteProject {
    async fn handle(self, run: &Run, server: Inject<ProjectServer>) -> laravel::Result<()> {
        if let Err(error) = self.delete(run, &server).await {
            run.step("mark as failed", async {
                change_status(
                    self.project_id,
                    &[ProjectStatus::Deleting],
                    ProjectStatus::DeletionFailed,
                )
                .await
            })
            .await?;

            return Err(error);
        }

        Ok(())
    }
}

impl DeleteProject {
    async fn delete(&self, run: &Run, server: &ProjectServer) -> laravel::Result<()> {
        let reference = ProjectRef::new(&self.reference)?;
        // First, because they start agents...
        run.step("remove its jobs", project_jobs::remove_all(self.project_id))
            .await?;
        run.step("stop its agents", runs::cancel_all(self.project_id)).await?;
        run.step(
            "remove its files",
            file_cleaning::remove_all(self.project_id, &self.reference),
        )
        .await?;
        run.step("remove its secrets", secrets::remove_all(self.project_id))
            .await?;
        run.step("remove its signing keys", signing_keys::remove_all(self.project_id))
            .await?;
        run.step(
            "remove its backups",
            backups::remove_all(self.project_id, &self.reference),
        )
        .await?;
        run.step("drop database", async {
            server.drop_all_beside(&reference).await?;
            server.drop_database(&reference).await
        })
        .await?;
        run.step("drop roles", server.drop_roles(&reference)).await?;
        run.step("remove its runs", runs::remove_all(self.project_id)).await?;
        run.step("delete the project", async {
            Project::query()
                .filter(Project::id.eq(self.project_id) & Project::status.eq(ProjectStatus::Deleting))
                .delete()
                .await?;

            Ok(())
        })
        .await
    }
}
