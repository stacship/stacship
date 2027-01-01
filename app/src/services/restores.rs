//! Brings back a copy of a project's database.
//!
//! The copy is restored next to the project's own database, while the project goes on. Then the project stops for some
//! seconds: what's there now is copied as well, so that this can be undone, and the new database takes the place of the
//! old one. Until that moment nothing has changed, whatever fails.
//!
//! A database only knows where files are. Their content is in the storage, and is gone soon after a file is deleted, so
//! a restored database can know files that aren't there any more.

use std::collections::HashSet;

use laravel::db;
use laravel::model::create;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use laravel::workflow::Started;
use serde::Serialize;

use super::backup_contents::Copy;
use super::backups::{self, UNDO_DAYS};
use super::postgres_tools::Failed;
use super::project_copies::Beside;
use super::provisioning::{ProjectRef, ProjectServer, SCHEMA_VERSION};
use super::{audit, file_storage, live_feed, plans, projects, storage_space, suspensions};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{
    BackupReason, Project, ProjectBackup, ProjectRestore, ProjectStatus, RestoreStatus, StoredFile, Team,
};
use crate::workflows::RestoreProject;

/// How many files are compared at once.
const BATCH: u64 = 1000;
const MAX_PROBLEM: usize = 500;
/// How many restores to list.
const SHOWN: u64 = 20;

/// What people and programs see of a project's copies.
#[derive(Serialize)]
pub struct Overview {
    /// Whether this server has a storage for them.
    available: bool,
    /// For how many days back the project can be restored.
    days: i64,
    backups: Vec<ProjectBackup>,
    restores: Vec<ProjectRestore>,
}

pub async fn overview(project: &Project) -> laravel::Result<Overview> {
    Ok(Overview {
        available: file_storage::is_configured(),
        days: plans::limits(project.id).await?.backup_days,
        backups: backups::list(project).await?,
        restores: project
            .restores()
            .order_by(ProjectRestore::id.desc())
            .limit(SHOWN)
            .get()
            .await?,
    })
}

/// Start to bring back one of the project's copies.
pub async fn start(project: &Project, backup: u64, person: &str) -> laravel::Result<ProjectRestore> {
    db::transaction(async |tx| {
        // One at a time, and none after someone started to delete the project...
        tx.query("SELECT id FROM projects WHERE id = $1 FOR UPDATE")
            .bind(project.id)
            .scalar::<u64>()
            .await?;
        if is_running(project).await? {
            return Err(ApiError::build(
                ErrorCode::RestoreRunning,
                "A backup of this project is already being restored.",
                "Wait until that's done.",
            ));
        }
        projects::check_ready(&Project::find_or_fail(project.id).await?)?;
        let found = project.backups().filter(ProjectBackup::id.eq(backup)).first().await?;
        let Some(backup) = found else {
            return Err(ApiError::build(
                ErrorCode::NotFound,
                format!("This project has no backup {backup}."),
                "Look at the list again. Old backups are removed.",
            ));
        };
        let restore = create!(ProjectRestore {
            project_id: project.id,
            backup_id: Some(backup.id),
            backup_taken_at: backup.taken_at,
            requested_by: person,
            status: RestoreStatus::Running,
        })
        .await?;
        let summary = format!("Started to restore the backup of {}", in_words(backup.taken_at));
        audit::on_project(project.id, "backup.restore_started", summary).await?;
        start_workflow(&restore).await?;

        Ok(restore)
    })
    .await
}

pub async fn is_running(project: &Project) -> laravel::Result<bool> {
    project
        .restores()
        .filter(ProjectRestore::status.eq(RestoreStatus::Running))
        .exists()
        .await
}

/// Start the workflow of every restore that should have one running, such as after the server stopped in between.
pub async fn recover() -> laravel::Result<usize> {
    let waiting = ProjectRestore::query()
        .filter(ProjectRestore::status.eq(RestoreStatus::Running))
        .get()
        .await?;
    let mut started = 0;
    for restore in waiting {
        started += usize::from(!matches!(start_workflow(&restore).await?, Started::Existing(_)));
    }

    Ok(started)
}

async fn start_workflow(restore: &ProjectRestore) -> laravel::Result<Started> {
    RestoreProject { restore_id: restore.id }
        .start()
        .unique(format!("projects.{}.restore", restore.project_id))
        .await
}

/// Such as `27 December 2026, 03:10 UTC`.
fn in_words(time: Timestamp) -> String {
    time.strftime("%-d %B %Y, %H:%M UTC").to_string()
}

/// The project was removed for good, and its restores with it.
#[derive(Debug, thiserror::Error)]
#[error("the project is gone")]
struct Gone;

/// Whether there is still something to restore.
pub async fn is_there(id: u64) -> laravel::Result<bool> {
    ProjectRestore::query().filter(ProjectRestore::id.eq(id)).exists().await
}

/// Everything that a step needs. Each step can be repeated after the server stopped in the middle of it.
pub struct Restoring<'a> {
    server: &'a ProjectServer,
    restore: ProjectRestore,
    project: Project,
    reference: ProjectRef,
}

impl<'a> Restoring<'a> {
    pub async fn load(server: &'a ProjectServer, id: u64) -> laravel::Result<Self> {
        let Some(restore) = ProjectRestore::find(id).await? else {
            return Err(Gone.into());
        };
        let project = Project::find_or_fail(restore.project_id).await?;

        Ok(Self {
            server,
            reference: ProjectRef::new(&project.reference)?,
            restore,
            project,
        })
    }

    async fn backup(&self) -> laravel::Result<ProjectBackup> {
        ProjectBackup::find_or_fail(self.restore.backup_id.unwrap_or_default()).await
    }

    /// Restore the copy into a new database, and check it. The project goes on meanwhile.
    pub async fn prepare(&self) -> laravel::Result<()> {
        let prepared = Box::pin(self.try_to_prepare()).await;
        if let Err(error) = &prepared {
            self.note(&explain(error)).await?;
        }

        prepared
    }

    async fn note(&self, problem: &str) -> laravel::Result<()> {
        ProjectRestore::query()
            .filter(ProjectRestore::id.eq(self.restore.id))
            .update()
            .problem(problem)
            .await
            .map(drop)
    }

    async fn try_to_prepare(&self) -> laravel::Result<()> {
        let _turn = backups::ONE_AT_A_TIME.acquire().await?;
        let (backup, vault) = (self.backup().await?, backups::vault(&self.project).await?);
        self.server
            .create_beside(&self.reference, Beside::New, backup.schema_version)
            .await?;
        Copy::new(&vault, &backup)?
            .fill(self.server, &self.project, Beside::New)
            .await?;
        self.server
            .finish_beside(&self.reference, Beside::New, backup.schema_version)
            .await?;
        let database = Beside::New.of(&self.reference);

        self.server
            .check_in(&database, &self.reference, &self.project.database_password)
            .await
    }

    /// Stop the project, so that nothing is written that would get lost. Returns `false` when it isn't running any more.
    pub async fn stop(&self) -> laravel::Result<bool> {
        let (ready, restoring) = (ProjectStatus::Ready, ProjectStatus::Restoring);
        if !projects::change_status(self.project.id, &[ready, restoring], restoring).await? {
            self.note("The project was deleted or suspended meanwhile.").await?;
            return Ok(false);
        }
        self.server.close(&self.reference).await?;

        Ok(true)
    }

    /// Copy what is there now, to undo this.
    pub async fn keep_what_was_there(&self) -> laravel::Result<()> {
        if self.restore.before_id.is_some() {
            return Ok(());
        }
        let before = backups::take(self.server, &self.project, BackupReason::BeforeRestore).await?;

        ProjectRestore::query()
            .filter(ProjectRestore::id.eq(self.restore.id))
            .update()
            .before_id(before.id)
            .await
            .map(drop)
    }

    /// Look at which files the new database knows. Those that only the old one knows stay for as long as this can be
    /// undone. Returns how many are missing.
    pub async fn compare_files(&self) -> laravel::Result<i32> {
        let id = self.project.id;
        let connection = self.server.login_to(
            &self.reference,
            &self.project.database_password,
            &Beside::New.of(&self.reference),
        )?;
        let owner = super::data_api::quote(&self.reference.service());
        connection
            .query(laravel::db::AssertSqlSafe(format!("SET ROLE {owner}")))
            .unprepared()
            .await?;

        // First what the new one knows...
        let (mut missing, mut last) = (0, Uuid::nil());
        loop {
            let versions = connection
                .query("SELECT version::text AS version FROM storage.files WHERE version > $1::text::uuid ORDER BY version LIMIT 1000")
                .bind(last.to_string())
                .select()
                .await?
                .iter()
                .map(|row| Ok(row.try_get::<String>("version")?.parse()?))
                .collect::<laravel::Result<Vec<Uuid>>>()?;
            let Some(end) = versions.last() else { break };
            last = *end;
            let known = storage_space::find_all(id, versions.clone()).await?;
            missing += versions.len() - known.len();
            // Deleted since, but the content is still there...
            for stored in known.iter().filter(|stored| stored.check_after.is_some()) {
                storage_space::settle(stored.id, None).await?;
            }
        }

        // ...and then what only the old one knows.
        let mut last = None;
        loop {
            let mut stored =
                StoredFile::query().filter(StoredFile::project_id.eq(id) & StoredFile::check_after.is_null());
            if let Some(last) = last {
                stored = stored.filter(StoredFile::id.gt(last));
            }
            let ids = stored
                .order_by(StoredFile::id)
                .limit(BATCH)
                .pluck(StoredFile::id)
                .await?;
            let Some(end) = ids.last() else { break };
            last = Some(*end);
            let texts = ids.iter().map(ToString::to_string).collect::<Vec<_>>();
            let used = connection
                .query(
                    "SELECT version::text AS version FROM storage.files
                     WHERE version IN (SELECT json_array_elements_text($1::json)::uuid)",
                )
                .bind(serde_json::to_string(&texts)?)
                .select()
                .await?
                .iter()
                .map(|row| row.try_get("version"))
                .collect::<laravel::Result<HashSet<String>>>()?;
            let unused: Vec<_> = ids.into_iter().filter(|id| !used.contains(&id.to_string())).collect();
            // An hour longer than the copy, so it's never the files that are missing...
            storage_space::check_after(&unused, UNDO_DAYS * 24 * 60 + 60).await?;
        }
        connection.close().await;

        Ok(i32::try_from(missing)?)
    }

    /// Put the new database in place.
    pub async fn switch(&self) -> laravel::Result<()> {
        self.server.switch(&self.reference).await
    }

    pub async fn has_switched(&self) -> laravel::Result<bool> {
        // Before the project was stopped, there may be none because it couldn't be made...
        if self.project.status != ProjectStatus::Restoring {
            return Ok(false);
        }

        Ok(!self.server.has_beside(&self.reference, Beside::New).await?)
    }

    /// Let the project go on with the new database.
    pub async fn finish(&self, missing: i32) -> laravel::Result<()> {
        let (id, now) = (self.project.id, Timestamp::from(laravel::now()));
        self.server.drop_beside(&self.reference, Beside::Old).await?;
        self.server.reopen(&self.reference).await?;
        let details = self.backup().await?.details.0;
        let is_live = details.live.is_some();
        db::transaction(async |_| {
            Project::query()
                .filter(Project::id.eq(id))
                .update()
                .schema_version(SCHEMA_VERSION)
                .change_settings(details.changes)
                .live_settings(details.live)
                .await?;
            if !projects::let_run(id, ProjectStatus::Restoring).await? {
                return Ok(());
            }
            ProjectRestore::query()
                .filter(ProjectRestore::id.eq(self.restore.id))
                .update()
                .status(RestoreStatus::Done)
                .problem(None::<String>)
                .missing_files(missing)
                .finished_at(now)
                .await?;
            let taken = in_words(self.restore.backup_taken_at);
            audit::on_project(id, "backup.restored", format!("Restored the backup of {taken}")).await?;
            let team = Team::find_or_fail(self.project.team_id).await?;

            suspensions::tell(
                &team,
                format!("{} is back at an earlier state", self.project.name),
                format!(
                    "{} restored the backup of {taken}. This can be undone for {UNDO_DAYS} days, on the project's page \
                     “Backups”.{}",
                    self.restore.requested_by,
                    match missing {
                        0 => String::new(),
                        1 => " One file that the app knew then was deleted since, and is missing now.".into(),
                        _ =>
                            format!(" {missing} files that the app knew then were deleted since, and are missing now."),
                    }
                ),
            )
            .await
        })
        .await?;
        if is_live {
            live_feed::reload(id).await?;
        }

        Ok(())
    }

    /// Leave the project as it was before, and say why.
    pub async fn give_up(&self) -> laravel::Result<()> {
        let (id, now) = (self.project.id, Timestamp::from(laravel::now()));
        let problem = self.restore.problem.as_deref();
        let problem = problem.unwrap_or("Something on our side went wrong. Try again later.");
        self.server.drop_beside(&self.reference, Beside::New).await?;
        if self.project.status == ProjectStatus::Restoring {
            self.server.reopen(&self.reference).await?;
        }

        db::transaction(async |_| {
            projects::let_run(id, ProjectStatus::Restoring).await?;
            ProjectRestore::query()
                .filter(ProjectRestore::id.eq(self.restore.id))
                .update()
                .status(RestoreStatus::Failed)
                .problem(problem)
                .finished_at(now)
                .await?;
            let summary = format!(
                "Couldn't restore the backup of {}. Nothing was changed",
                in_words(self.restore.backup_taken_at)
            );

            audit::on_project(id, "backup.restore_failed", summary).await
        })
        .await
    }
}

/// Why it failed, for the person. Only what Postgres said about their own tables and functions.
fn explain(error: &laravel::Error) -> String {
    let reason = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<Failed>())
        .and_then(Failed::reason);

    match reason {
        Some(reason) => format!(
            "Postgres said: {}",
            reason.chars().take(MAX_PROBLEM).collect::<String>()
        ),
        None => "Something on our side went wrong. Try again later.".into(),
    }
}
