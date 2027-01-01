//! Keeps what a project's runs, jobs and agents take in StacShip's own database within a limit.
//!
//! Their inputs, results and logs aren't in the project's database, so its limit doesn't count them. Without this one, a
//! single project could fill the disk of the whole server with large jobs.
//!
//! Everything that's saved is counted in memory, like requests ([`metering`](super::metering)). When a project comes near
//! the limit, [`make_room`] removes the oldest that ended, sooner than after the usual 30 days.

use laravel::db;
use laravel::time::{Timestamp, ToSpan};

use super::metering::Meter;
use super::plans;
use super::storage_space::in_words;
use super::{project_jobs, runs};
use crate::errors::{ApiError, ErrorCode};

/// Counted for each thing that's saved, on top of its text.
const ROW: usize = 200;
/// From how much of the limit on old things go sooner, and until how much is left. In percent.
const ALMOST: i64 = 80;
const ENOUGH: i64 = 60;
/// How many days things stay in a project that needs room. What isn't enough is followed by the next. Services send a
/// webhook again for up to three days, and until then StacShip has to know that it was here.
const DAYS: [i64; 6] = [20, 14, 10, 7, 5, 3];
/// Those with less aren't worth a look.
const SMALL: i64 = 1_000_000;

/// Count something that is saved for a project.
pub(super) async fn count(project_id: u64, size: usize) -> laravel::Result<()> {
    count_with(&*laravel::resolve::<Meter>().await?, project_id, size);

    Ok(())
}

/// Like [`count`], for whoever has the meter.
pub fn count_with(meter: &Meter, project_id: u64, size: usize) {
    meter.count_kept(project_id, i64::try_from(size + ROW).unwrap_or(i64::MAX));
}

/// Whether the project may save nothing more.
pub(super) async fn is_full(project_id: u64) -> laravel::Result<bool> {
    match plans::limits(project_id).await?.kept {
        Some(limit) => Ok(laravel::resolve::<Meter>().await?.kept(project_id).await? >= limit),
        None => Ok(false),
    }
}

/// Fail when the project may save nothing more.
pub async fn check(project_id: u64) -> laravel::Result<()> {
    if !is_full(project_id).await? {
        return Ok(());
    }
    let plan = plans::of_project(project_id).await?;
    let larger = plan.larger(|more| more.kept.map(in_words));

    Err(ApiError::build(
        ErrorCode::LimitReached,
        format!(
            "The runs, jobs and agents of this project take {}, which is all they may.",
            in_words(plan.limits.kept.unwrap_or_default())
        ),
        format!(
            "Save large data in a table or a bucket, and give runs and jobs only its ID. StacShip removes details that are \
             older than {} days within some minutes, and then this works again.{larger}",
            DAYS[DAYS.len() - 1]
        ),
    ))
}

/// What it takes on the disk right now.
pub async fn measure(project_id: u64) -> laravel::Result<i64> {
    let row = i64::try_from(ROW)?;
    let size = db::query!(
        "SELECT (
             (SELECT coalesce(sum({row} + pg_column_size(input) + pg_column_size(caller) + coalesce(pg_column_size(result), 0)
                  + coalesce(pg_column_size(error), 0)), 0) FROM project_jobs WHERE project_id = {project_id})
             + (SELECT coalesce(sum(pg_column_size(f.wasm)), 0) FROM agent_files f
                JOIN agent_versions v ON v.id = f.agent_version_id WHERE v.project_id = {project_id})
             + (SELECT coalesce(sum({row} + pg_column_size(w.input) + coalesce(pg_column_size(w.output), 0)
                  + coalesce(pg_column_size(w.error), 0)), 0)
                FROM runs r JOIN workflow_runs w ON w.id = r.id WHERE r.project_id = {project_id})
             + (SELECT coalesce(sum({row} + coalesce(pg_column_size(s.output), 0) + coalesce(pg_column_size(s.error), 0)), 0)
                FROM runs r JOIN workflow_steps s ON s.run_id = r.id WHERE r.project_id = {project_id})
             + (SELECT coalesce(sum({row} + pg_column_size(a.answer)), 0)
                FROM runs r JOIN step_answers a ON a.run_id = r.id WHERE r.project_id = {project_id})
             + (SELECT coalesce(sum({row} + pg_column_size(e.data)), 0)
                FROM runs r JOIN run_events e ON e.run_id = r.id WHERE r.project_id = {project_id})
         )::bigint"
    )
    .scalar::<i64>()
    .await?;

    Ok(size.unwrap_or_default())
}

/// Remove what ended long ago in projects that are near their limit. Returns how many projects that were.
pub async fn make_room() -> laravel::Result<usize> {
    let mut made = 0;
    let (day, hour) = (
        Timestamp::from(laravel::now() - 24.hours()),
        Timestamp::from(laravel::now() - 1.hour()),
    );
    let projects = db::query!(
        "SELECT project_id, bytes, measured_at IS NULL OR measured_at < {day} AS is_old,
             measured_at IS NULL OR measured_at < {hour} AS may_look
         FROM kept_totals WHERE bytes >= {SMALL} ORDER BY project_id"
    )
    .select()
    .await?;
    for row in projects {
        let (id, bytes): (u64, i64) = (row.try_get("project_id")?, row.try_get("bytes")?);
        let limit = plans::limits(id).await?.kept;
        let percent = limit.map_or(0, |limit| bytes.saturating_mul(100) / limit.max(1));
        // A total only grows until it's measured, and looking at a large project takes a moment...
        let is_near = percent >= 100 || (percent >= ALMOST && row.try_get("may_look")?);
        if !is_near && !row.try_get::<bool>("is_old")? {
            continue;
        }
        // One project's trouble mustn't keep the others waiting...
        match make_room_for(id, limit).await {
            Ok(true) => made += 1,
            Ok(false) => {}
            Err(error) => laravel::report(error),
        }
    }

    Ok(made)
}

/// Returns whether something had to go.
async fn make_room_for(project_id: u64, limit: Option<i64>) -> laravel::Result<bool> {
    let mut size = measure(project_id).await?;
    let is_above =
        |size: i64, percent: i64| limit.is_some_and(|limit| size.saturating_mul(100) / limit.max(1) >= percent);
    let must = is_above(size, ALMOST);
    if must {
        runs::prune_versions(Some(project_id)).await?;
        for days in DAYS {
            let old = Timestamp::from(laravel::now() - (days * 24).hours());
            let removed =
                project_jobs::remove_older(project_id, old).await? + runs::remove_older(project_id, old).await?;
            if removed > 0 {
                size = measure(project_id).await?;
            }
            if !is_above(size, ENOUGH) {
                break;
            }
        }
    }
    let now = Timestamp::from(laravel::now());
    db::query!("UPDATE kept_totals SET bytes = {size}, measured_at = {now} WHERE project_id = {project_id}")
        .update()
        .await?;
    laravel::resolve::<Meter>().await?.set_kept(project_id, size);

    Ok(must)
}
