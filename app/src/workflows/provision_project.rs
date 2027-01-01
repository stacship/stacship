use laravel::container::Inject;
use laravel::queue::Queueable;
use laravel::workflow::{Run, workflow};

use crate::models::{Project, ProjectStatus};
use crate::services::projects::{self, change_status, finish_provisioning};
use crate::services::provisioning::{self, ProjectRef, ProjectServer};
use crate::services::signing_keys;

/// Gives a project its database and roles. Every step can run again, so a failure or a crash is repaired by
/// the next attempt.
#[derive(Queueable)]
pub struct ProvisionProject {
    /// Not the password: a workflow's input and step results are stored unencrypted.
    pub project_id: u64,
}

#[workflow(name = "projects.provision")]
impl ProvisionProject {
    async fn handle(self, run: &Run, server: Inject<ProjectServer>) -> laravel::Result<()> {
        // A project already in use must not be touched by the server's superuser again...
        if !run.step("check the project", self.is_waiting()).await? {
            return Ok(());
        }

        if let Err(error) = self.provision(run, &server).await {
            run.step("mark as failed", self.finish(ProjectStatus::Failed)).await?;

            return Err(error);
        }

        Ok(())
    }
}

impl ProvisionProject {
    async fn provision(&self, run: &Run, server: &ProjectServer) -> laravel::Result<()> {
        run.step("create roles", async {
            let (reference, project) = self.load().await?;
            server.create_roles(&reference, &project.database_password).await
        })
        .await?;
        run.step("create database", async {
            server.create_database(&self.load().await?.0).await
        })
        .await?;
        run.step("create schema", async {
            server
                .change_schema(&self.load().await?.0, 0, provisioning::SCHEMA_VERSION)
                .await?;
            // In the same step, so it's the version that this program made, not one that continues the run...
            projects::set_schema_version(self.project_id, provisioning::SCHEMA_VERSION).await
        })
        .await?;
        run.step("make a signing key", async {
            signing_keys::ensure(self.project_id).await
        })
        .await?;
        run.step("check the login", async {
            let (reference, project) = self.load().await?;
            server.check(&reference, &project.database_password).await
        })
        .await?;

        run.step("mark as ready", finish_provisioning(self.project_id)).await
    }

    async fn is_waiting(&self) -> laravel::Result<bool> {
        let project = Project::find(self.project_id).await?;

        Ok(project.is_some_and(|project| project.status == ProjectStatus::Provisioning))
    }

    async fn load(&self) -> laravel::Result<(ProjectRef, Project)> {
        let project = Project::find_or_fail(self.project_id).await?;

        Ok((ProjectRef::new(&project.reference)?, project))
    }

    async fn finish(&self, status: ProjectStatus) -> laravel::Result<()> {
        change_status(self.project_id, &[ProjectStatus::Provisioning], status).await?;

        Ok(())
    }
}
