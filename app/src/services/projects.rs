//! Customer projects. Workflows create and remove the database behind each one.

use laravel::db;
use laravel::model::{create, update};
use laravel::str;
use laravel::validation::invalid;
use laravel::workflow::Started;

use super::audit;
use super::provisioning::{ProjectRef, ProjectServer, SCHEMA_VERSION};
use super::{deleted_projects, limits, signing_keys, suspensions};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{Project, ProjectStatus, Team};
use crate::workflows::{DeleteProject, ProvisionProject};

/// Create a project and start making its database.
pub async fn create(team: &Team, name: &str) -> laravel::Result<Project> {
    let reference = format!("p_{}", str::random(16).to_lowercase());
    ProjectRef::new(&reference)?;

    db::transaction(async |_| {
        limits::check_projects(team).await?;
        let project = create!(Project {
            team,
            name,
            reference,
            status: ProjectStatus::Provisioning,
            database_password: str::random(32),
            schema_version: 0,
        })
        .await?;
        audit::on_project(project.id, "project.created", format!("Created the project “{name}”")).await?;
        start_provisioning(&project).await?;

        Ok(project)
    })
    .await
}

pub async fn rename(project: &Project, name: &str) -> laravel::Result<()> {
    let mut project = project.clone();
    db::transaction(async |_| {
        let summary = format!("Renamed the project from “{}” to “{name}”", project.name);
        update!(project { name }).await?;

        audit::on_project(project.id, "project.renamed", summary).await
    })
    .await
}

/// Make the database of a project whose first attempt failed.
pub async fn retry(project: &Project) -> laravel::Result<()> {
    db::transaction(async |_| {
        if !change_status(project.id, &[ProjectStatus::Failed], ProjectStatus::Provisioning).await? {
            invalid!(project => "This project isn't waiting for another try. Reload the page to see how it's doing.");
        }

        audit::on_project(project.id, "project.retried", "Tried again to make the database").await?;

        start_provisioning(project).await.map(drop)
    })
    .await
}

/// Fail unless the project's database can be used.
pub fn check_ready(project: &Project) -> laravel::Result<()> {
    why_not(project.status).map_or(Ok(()), Err)
}

/// What to answer when a project's database can't be used any more.
pub(super) async fn why_not_ready(id: u64) -> laravel::Result<Option<laravel::Error>> {
    let status = Project::query()
        .filter(Project::id.eq(id))
        .value(Project::status)
        .await?;

    Ok(status.and_then(why_not))
}

fn why_not(status: ProjectStatus) -> Option<laravel::Error> {
    match status {
        ProjectStatus::Ready => None,
        ProjectStatus::Suspended => Some(suspensions::refuse()),
        ProjectStatus::Deleted => Some(deleted_projects::refuse()),
        ProjectStatus::Restoring => Some(ApiError::build(
            ErrorCode::ProjectBusy,
            "Another state of this project's database is being put in place. That takes seconds.",
            "Try again in a moment.",
        )),
        _ => Some(ApiError::build(
            ErrorCode::ProjectNotReady,
            "This project's database isn't ready.",
            "Check the project's status in the dashboard.",
        )),
    }
}

/// Start the workflow of every project that should have one running. Does nothing to those that do.
///
/// A project is saved just before its workflow starts, so a server stopping in between leaves it waiting.
pub async fn recover() -> laravel::Result<usize> {
    let waiting = Project::query()
        .filter(Project::status.is_in([ProjectStatus::Provisioning, ProjectStatus::Deleting]))
        .get()
        .await?;
    let mut started = 0;
    for project in waiting {
        let start = match project.status {
            ProjectStatus::Deleting => start_deleting(&project).await?,
            _ => start_provisioning(&project).await?,
        };
        started += usize::from(!matches!(start, Started::Existing(_)));
    }

    Ok(started)
}

/// Remember what the project's database contains.
pub async fn set_schema_version(id: u64, version: i32) -> laravel::Result<()> {
    Project::query()
        .filter(Project::id.eq(id))
        .update()
        .schema_version(version)
        .await?;

    Ok(())
}

/// The projects in use whose database is older than this program.
pub async fn outdated() -> laravel::Result<Vec<Project>> {
    Project::query()
        .filter(
            Project::status.is_in([
                ProjectStatus::Ready,
                ProjectStatus::Suspended,
                ProjectStatus::Restoring,
                ProjectStatus::Deleted,
            ]) & Project::schema_version.lt(SCHEMA_VERSION),
        )
        .order_by(Project::id)
        .get()
        .await
}

/// Bring a project's database to the current schema. Returns `false` when that isn't needed any more.
///
/// All of it happens or nothing, and it can be repeated after a crash. The project stays in use meanwhile.
pub async fn upgrade(server: &ProjectServer, id: u64) -> laravel::Result<bool> {
    db::transaction(async |tx| {
        // Nobody else upgrades it now, and nobody starts to delete it...
        tx.query("SELECT id FROM projects WHERE id = $1 FOR NO KEY UPDATE")
            .bind(id)
            .scalar::<u64>()
            .await?;
        let Some(project) = Project::find(id).await? else {
            return Ok(false);
        };
        if project.status == ProjectStatus::Restoring {
            return Err(laravel::Error::msg("another state of it is being put in place"));
        }
        let has_database = matches!(
            project.status,
            ProjectStatus::Ready | ProjectStatus::Suspended | ProjectStatus::Deleted
        );
        if !has_database || project.schema_version >= SCHEMA_VERSION {
            return Ok(false);
        }
        let reference = ProjectRef::new(&project.reference)?;
        server.create_roles(&reference, &project.database_password).await?;
        // Not `create_database`: when it's missing, an empty one would hide that...
        server.let_logins_connect(&reference).await?;
        server
            .change_schema(&reference, project.schema_version, SCHEMA_VERSION)
            .await?;
        server.check(&reference, &project.database_password).await?;
        signing_keys::ensure(id).await?;
        set_schema_version(id, SCHEMA_VERSION).await?;
        let summary = format!("Updated what StacShip keeps in the database to version {SCHEMA_VERSION}");
        audit::on_project(id, "project.upgraded", summary).await?;

        Ok(true)
    })
    .await
}

/// The project's database is there now.
pub async fn finish_provisioning(id: u64) -> laravel::Result<()> {
    let_run(id, ProjectStatus::Provisioning).await.map(drop)
}

/// Let a project with the status `from` run, unless its team is suspended by now. Returns whether it had that status.
pub(super) async fn let_run(id: u64, from: ProjectStatus) -> laravel::Result<bool> {
    db::transaction(async |_| {
        let suspended = db::query!(
            "SELECT t.suspended_at IS NOT NULL FROM teams t JOIN projects p ON p.team_id = t.id WHERE p.id = {id}
             FOR NO KEY UPDATE OF t"
        )
        .scalar::<bool>()
        .await?;
        let status = if suspended == Some(true) {
            ProjectStatus::Suspended
        } else {
            ProjectStatus::Ready
        };

        change_status(id, &[from], status).await
    })
    .await
}

/// Move a project to another status if it still has one of the expected ones, and return whether it did.
pub async fn change_status(id: u64, from: &[ProjectStatus], to: ProjectStatus) -> laravel::Result<bool> {
    let changed = Project::query()
        .filter(Project::id.eq(id) & Project::status.is_in(from))
        .update()
        .status(to)
        .await?;

    Ok(changed == 1)
}

async fn start_provisioning(project: &Project) -> laravel::Result<Started> {
    ProvisionProject { project_id: project.id }
        .start()
        .unique(format!("projects.{}.provision", project.id))
        .await
}

pub(super) async fn start_deleting(project: &Project) -> laravel::Result<Started> {
    DeleteProject {
        project_id: project.id,
        reference: project.reference.clone(),
    }
    .start()
    .unique(format!("projects.{}.delete", project.id))
    .await
}
