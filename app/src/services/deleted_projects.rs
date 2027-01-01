//! A deleted project stops at once, and is kept for some days in case someone wants it back. Nothing in its database,
//! its files, its keys or its jobs changes meanwhile, so it goes on as it was, like a suspended one.

use laravel::db;
use laravel::time::{Timestamp, ToSpan};
use laravel::validation::invalid;

use super::provisioning::{ProjectRef, ProjectServer};
use super::{audit, plans, projects, restores, suspensions};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{Project, ProjectStatus, Team};

/// How long a deleted project is kept.
pub const KEPT_DAYS: i64 = 7;

/// The answer to everything that a deleted project gets.
pub(super) fn refuse() -> laravel::Error {
    ApiError::build(
        ErrorCode::ProjectDeleted,
        "This project was deleted.",
        format!(
            "Use another project. An owner or admin of its team can bring it back in the dashboard for {KEPT_DAYS} days."
        ),
    )
}

/// Stop a project and keep it for some days. One without a usable database is removed right away.
pub async fn delete(server: &ProjectServer, project: &Project) -> laravel::Result<()> {
    let (id, now) = (project.id, Timestamp::from(laravel::now()));
    let is_kept = db::transaction(async |_| {
        let kept = db::query!(
            "UPDATE projects SET status = 'deleted', deleted_at = {now} WHERE id = {id} AND status = 'ready'"
        )
        .update()
        .await?;
        // Not while the database is being made or restored, or the two workflows would undo each other's work...
        let broken = [ProjectStatus::Failed, ProjectStatus::DeletionFailed];
        if kept == 0 && !projects::change_status(id, &broken, ProjectStatus::Deleting).await? {
            invalid!(project => "This project's database is being set up, restored or removed. Try again when that's done.");
        }
        audit::on_project(id, "project.deleted", format!("Deleted the project “{}”", project.name)).await?;
        if kept == 0 {
            projects::start_deleting(project).await?;
            return Ok(false);
        }
        let team = Team::find_or_fail(project.team_id).await?;
        suspensions::tell(
            &team,
            format!("{} was deleted on StacShip", project.name),
            format!(
                "Someone deleted this project of {}. Nothing in it runs any more. After {KEPT_DAYS} days it's removed for \
                 good, with its database, its files and its backups. Until then, an owner or admin can bring it back on \
                 the project's page.",
                team.name
            ),
        )
        .await?;

        Ok(true)
    })
    .await?;
    if is_kept {
        plans::forget().await?;
        server.disconnect(&[ProjectRef::new(&project.reference)?]).await?;
    }

    Ok(())
}

/// Let a deleted project go on.
pub async fn bring_back(project: &Project) -> laravel::Result<()> {
    let id = project.id;
    db::transaction(async |_| {
        if !projects::let_run(id, ProjectStatus::Deleted).await? {
            invalid!(project => "This project can't be brought back any more.");
        }
        db::query!("UPDATE projects SET deleted_at = NULL WHERE id = {id}")
            .update()
            .await?;

        audit::on_project(id, "project.brought_back", "Brought the project back").await
    })
    .await?;

    plans::forget().await
}

/// Remove a deleted project for good, before its time.
pub async fn remove(project: &Project) -> laravel::Result<()> {
    if !start_removing(project, "Removed the deleted project for good").await? {
        invalid!(project => "This project isn't waiting to be removed. Reload the page to see how it's doing.");
    }

    Ok(())
}

/// When a deleted project will be removed for good.
pub fn removed_at(project: &Project) -> Option<Timestamp> {
    project
        .deleted_at
        .map(|deleted_at| deleted_at + (KEPT_DAYS * 24).hours())
}

/// Remove the projects whose time is over. Returns how many.
pub async fn remove_old() -> laravel::Result<usize> {
    let before = Timestamp::from(laravel::now() - (KEPT_DAYS * 24).hours());
    let old = Project::query()
        .filter(Project::status.eq(ProjectStatus::Deleted) & Project::deleted_at.lt(before))
        .get()
        .await?;
    let mut removed = 0;
    for project in old {
        let summary = format!("Removed the project for good, {KEPT_DAYS} days after it was deleted");
        match start_removing(&project, &summary).await {
            Ok(was_there) => removed += usize::from(was_there),
            Err(error) => laravel::report(error),
        }
    }

    Ok(removed)
}

async fn start_removing(project: &Project, summary: &str) -> laravel::Result<bool> {
    // It ends by itself when it sees that the project was deleted...
    if restores::is_running(project).await? {
        invalid!(project => "A backup is still being restored. Try again in a moment.");
    }

    db::transaction(async |_| {
        if !projects::change_status(project.id, &[ProjectStatus::Deleted], ProjectStatus::Deleting).await? {
            return Ok(false);
        }
        audit::on_project(project.id, "project.removed", summary).await?;
        projects::start_deleting(project).await?;

        Ok(true)
    })
    .await
}
