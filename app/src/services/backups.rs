//! Copies of each project's database, so that a customer can bring back one project without touching any other.
//!
//! - Once a day, and only when something changed since the last copy.
//! - They stay as long as the team's plan says. The state that a project had on any of those days is there, also when
//!   nothing changed for months.
//! - The whole server has backups of its own, which this has nothing to do with. See docs/22-backups.md.

use laravel::db::{self, Json};
use laravel::model::create;
use laravel::str;
use laravel::time::{Timestamp, ToSpan};
use tokio::sync::Semaphore;

use super::backup_contents::{self, Copy};
use super::backup_storage::{Key, Vault};
use super::heartbeats::{self, COPY_TESTED};
use super::plans;
use super::project_copies::Beside;
use super::provisioning::{ProjectRef, ProjectServer};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{BackupDetails, BackupReason, Project, ProjectBackup, ProjectStatus, RestoreStatus};

/// How long the state before a restore is kept.
pub const UNDO_DAYS: i64 = 7;
/// A bit less than a day, because looking every hour never hits the same minute.
const EVERY_HOURS: i64 = 23;
/// So that a process never has more than one large database in its hands.
pub(super) static ONE_AT_A_TIME: Semaphore = Semaphore::const_new(1);

/// The project's folder in the storage, or an error for people when there is none.
pub(super) async fn vault(project: &Project) -> laravel::Result<Vault> {
    Vault::of(&project.reference).await?.ok_or_else(|| {
        ApiError::build(
            ErrorCode::StorageUnreachable,
            "This StacShip server has no storage for backups.",
            "Whoever runs the server sets `AWS_BUCKET` and the other `AWS_` settings.",
        )
    })
}

/// Copy the project's database as it is now.
pub(super) async fn take(
    server: &ProjectServer,
    project: &Project,
    why: BackupReason,
) -> laravel::Result<ProjectBackup> {
    let _turn = ONE_AT_A_TIME.acquire().await?;
    let vault = vault(project).await?;
    for _ in 0..3 {
        if let Some(backup) = Box::pin(try_to_take(server, project, why, &vault)).await? {
            return Ok(backup);
        }
    }

    Err(laravel::Error::msg(
        "the project was deployed again and again during the copy",
    ))
}

/// `None` when a deploy or an upgrade changed what we know about the database meanwhile, so it may not fit the copy.
async fn try_to_take(
    server: &ProjectServer,
    project: &Project,
    why: BackupReason,
    vault: &Vault,
) -> laravel::Result<Option<ProjectBackup>> {
    let reference = ProjectRef::new(&project.reference)?;
    let taken_at = Timestamp::from(laravel::now());
    let (schema_version, details, database_size) = describe(server, project.id, &reference).await?;
    let login = server.login_for_copies(reference.database()).await?;
    let (object, (key, written_key)) = (str::uuid7(), Key::new()?);
    let mut dump = backup_contents::dump(&login)?;
    let mut output = dump.output()?;
    let size = Box::pin(vault.save(object, &key, &mut output, async || dump.finish().await)).await?;
    let (version_after, details_after, _) = describe(server, project.id, &reference).await?;
    if (schema_version, &details) != (version_after, &details_after) {
        vault.remove(object).await?;
        return Ok(None);
    }

    create!(ProjectBackup {
        project,
        why,
        object,
        key: written_key,
        size,
        database_size,
        schema_version,
        details: Json(details),
        taken_at,
    })
    .await
    .map(Some)
}

async fn describe(
    server: &ProjectServer,
    id: u64,
    reference: &ProjectRef,
) -> laravel::Result<(i32, BackupDetails, i64)> {
    let project = Project::find_or_fail(id).await?;
    let (settings, size) = server.describe(reference).await?;
    let details = BackupDetails {
        changes: project.change_settings.as_deref().cloned(),
        live: project.live_settings.as_deref().cloned(),
        settings,
    };

    Ok((project.schema_version, details, size))
}

/// What [`run`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Done {
    pub copied: usize,
    pub unchanged: usize,
    pub failed: usize,
    /// Old copies.
    pub removed: usize,
}

/// Copy every project whose last look was a day ago and that changed since, and remove copies that are too old.
pub async fn run(server: &ProjectServer) -> laravel::Result<Done> {
    let mut done = Done::default();
    let before = Timestamp::from(laravel::now() - EVERY_HOURS.hours());
    let due = Project::query()
        .filter(Project::status.eq(ProjectStatus::Ready))
        .filter(Project::backup_checked_at.is_null() | Project::backup_checked_at.lt(before))
        .order_by(Project::id)
        .pluck(Project::id)
        .await?;
    for id in due {
        match Box::pin(run_one(server, id)).await {
            Ok(true) => done.copied += 1,
            Ok(false) => done.unchanged += 1,
            // One project's trouble mustn't keep the others waiting. It's tried again in an hour...
            Err(error) => {
                done.failed += 1;
                laravel::report(laravel::Error::msg(format!(
                    "the daily copy of project {id}: {error:#}"
                )));
            }
        }
    }
    done.removed = prune().await?;

    Ok(done)
}

/// Returns whether there was something to copy.
async fn run_one(server: &ProjectServer, id: u64) -> laravel::Result<bool> {
    // It may be gone or stopped by now...
    let project = Project::query()
        .filter(Project::id.eq(id) & Project::status.eq(ProjectStatus::Ready))
        .first()
        .await?;
    let Some(project) = project else {
        return Ok(false);
    };
    let now = Timestamp::from(laravel::now());
    // Read before the copy, so that a change in between counts for tomorrow's...
    let mark = server.marks().await?.remove(&project.reference);
    let has_changed = mark.is_none() || mark != project.backup_mark;
    if has_changed {
        take(server, &project, BackupReason::Daily).await?;
    }
    Project::query()
        .filter(Project::id.eq(id))
        .update()
        .backup_checked_at(now)
        .backup_mark(mark)
        .await?;
    let known = project.backups().pluck(ProjectBackup::object).await?;
    vault(&project).await?.remove_strays(&known).await?;

    Ok(has_changed)
}

/// Remove copies that are too old. Returns how many.
///
/// A copy shows how the project was until the next one, so what counts is the age of the next.
pub async fn prune() -> laravel::Result<usize> {
    let (running, now) = (RestoreStatus::Running, Timestamp::from(laravel::now()));
    let rows = db::query!(
        "SELECT b.id, b.project_id, extract(epoch FROM {now} - CASE b.why
                 WHEN 'daily' THEN lead(b.taken_at) OVER (PARTITION BY b.project_id, b.why ORDER BY b.taken_at, b.id)
                 ELSE b.taken_at END)::bigint / 86400 AS days, b.why
         FROM project_backups b JOIN projects p ON p.id = b.project_id
         WHERE p.status IN ('ready', 'suspended') AND NOT EXISTS (SELECT FROM project_restores r
             WHERE r.project_id = b.project_id AND r.status = {running})"
    )
    .select()
    .await?;
    let mut removed = 0;
    for row in rows {
        let (id, project_id): (u64, u64) = (row.try_get("id")?, row.try_get("project_id")?);
        let kept = match row.try_get("why")? {
            BackupReason::Daily => plans::limits(project_id).await?.backup_days,
            BackupReason::BeforeRestore => UNDO_DAYS,
        };
        // Without a next one, it's how the project is now...
        let is_old = row.try_get::<Option<i64>>("days")?.is_some_and(|days| days >= kept);
        if !is_old {
            continue;
        }
        match remove(id).await {
            Ok(()) => removed += 1,
            Err(error) => laravel::report(error),
        }
    }

    Ok(removed)
}

async fn remove(id: u64) -> laravel::Result<()> {
    let backup = ProjectBackup::find_or_fail(id).await?;
    let project = Project::find_or_fail(backup.project_id).await?;
    vault(&project).await?.remove(backup.object).await?;

    backup.delete().await.map(drop)
}

/// All copies of a project, the latest first.
pub async fn list(project: &Project) -> laravel::Result<Vec<ProjectBackup>> {
    project
        .backups()
        .order_by(ProjectBackup::taken_at.desc())
        .order_by(ProjectBackup::id.desc())
        .get()
        .await
}

/// Remove all copies of a project, because the project is being removed.
pub async fn remove_all(project_id: u64, reference: &str) -> laravel::Result<()> {
    let has_any = ProjectBackup::query()
        .filter(ProjectBackup::project_id.eq(project_id))
        .exists()
        .await?;
    match Vault::of(reference).await? {
        Some(vault) => vault.clear().await?,
        None if has_any => return Err(laravel::Error::msg("this server has no storage any more")),
        None => {}
    }

    ProjectBackup::query()
        .filter(ProjectBackup::project_id.eq(project_id))
        .delete()
        .await
        .map(drop)
}

/// Restore the copy that was tested longest ago into a database of its own, and compare every row. Returns the project's
/// reference, or `None` when there is no copy.
pub async fn test(server: &ProjectServer, project: Option<&str>) -> laravel::Result<Option<String>> {
    let id = db::query!(
        "SELECT b.id FROM project_backups b JOIN projects p ON p.id = b.project_id
         WHERE p.status = 'ready' AND ({project}::text IS NULL OR p.reference = {project})
         ORDER BY max(b.tested_at) OVER (PARTITION BY b.project_id) NULLS FIRST, b.taken_at DESC, b.id DESC LIMIT 1"
    )
    .scalar::<u64>()
    .await?;
    let Some(id) = id else {
        return Ok(None);
    };
    let _turn = ONE_AT_A_TIME.acquire().await?;
    let backup = ProjectBackup::find_or_fail(id).await?;
    let project = Project::find_or_fail(backup.project_id).await?;
    let reference = ProjectRef::new(&project.reference)?;
    let vault = vault(&project).await?;
    let result = async {
        let copy = Copy::new(&vault, &backup)?;
        server
            .create_beside(&reference, Beside::Test, backup.schema_version)
            .await?;
        copy.fill(server, &project, Beside::Test).await?;
        server.switch_triggers(&Beside::Test.of(&reference), true).await?;

        Box::pin(copy.compare(server, &project, Beside::Test)).await
    }
    .await;
    server.drop_beside(&reference, Beside::Test).await?;
    result.map_err(|error| {
        laravel::Error::msg(format!(
            "the copy {id} of `{}` can't be restored: {error:#}",
            project.reference
        ))
    })?;
    ProjectBackup::query()
        .filter(ProjectBackup::id.eq(id))
        .update()
        .tested_at(Timestamp::from(laravel::now()))
        .await?;
    heartbeats::touch(COPY_TESTED)?;

    Ok(Some(project.reference.clone()))
}
