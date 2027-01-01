//! Turns changes in projects' databases into jobs, exactly one for each, although these are two databases. On the same
//! way, changes to tables that apps watch reach whoever is connected (`live`).
//!
//! 1. A trigger, or `stacship.start()`, writes a line in the transaction that makes the change.
//! 2. Before that transaction is saved, it leaves a note in the control database ([`note`]).
//! 3. After it's saved, its lines become jobs and are removed, and then the note ([`follow_up`]).
//!
//! If the server stops in between, the worker finds the note and goes on ([`recover`]). A line has an ID, so doing it
//! again never makes a second job. Nothing looks through the projects, so idle ones need no connection.

use std::time::{Duration, Instant};

use futures_util::{StreamExt, stream};
use laravel::container::Inject;
use laravel::db::{self, AssertSqlSafe, Transaction};
use laravel::str::Uuid;
use laravel::time::{Timestamp, ToSpan};

use super::project_connections::ProjectConnections;
use super::project_database::{Caller, Maker, ProjectDatabase};
use super::project_jobs::{self, Started};
use super::{live_feed, runs, storage_space};
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// The first schema of a project's database that has the lines.
pub(super) const SINCE_SCHEMA: i32 = 6;
/// Lines that become jobs together. Each can have 256 KB.
const BATCH: usize = 100;
/// How long the server that made a change has to follow up on it itself.
const HEAD_START: i64 = 10;
/// When to look again after something went wrong.
const AGAIN: i64 = 60;
/// When to look again while a transaction goes on, or while too many jobs wait.
const SOON: i64 = 5;
/// Notes that the worker takes at once, and how many of them it works on at the same time.
const NOTES: i64 = 50;
const AT_ONCE: usize = 8;
/// One turn ends after this, so that a worker that should stop doesn't have to wait.
const TURN: Duration = Duration::from_secs(1);

fn in_seconds(seconds: i64) -> Timestamp {
    (laravel::now() + seconds.seconds()).into()
}

/// Before a transaction of a project's database is saved: if it has lines, leave a note. Returns the transaction's ID.
///
/// When it isn't saved after all, the note leads to nothing and goes away.
pub(super) async fn note(tx: &mut Transaction<'_>, maker: &Maker<'_>) -> laravel::Result<Option<String>> {
    // Triggers that wait for the end can still write lines...
    tx.query("SET CONSTRAINTS ALL IMMEDIATE").unprepared().await?;
    let changed = tx
        .query("SELECT stacship_work.changed()")
        .scalar::<Option<String>>()
        .await?
        .flatten();
    let Some(xid) = &changed else {
        return Ok(None);
    };

    let (project_id, run, check_at) = (maker.project_id, maker.run, in_seconds(HEAD_START));
    // What starts goes on after the user signed out...
    let caller = match maker.caller {
        Caller::SignedIn(signed_in) => &Caller::Account(signed_in.user_id.clone()),
        caller => caller,
    };
    let caller = serde_json::to_string(caller)?;
    db::query!(
        "INSERT INTO change_notes (project_id, xid, caller, run_id, check_at)
         VALUES ({project_id}, {xid}, {caller}, {run}, {check_at})"
    )
    .insert()
    .await?;

    Ok(changed)
}

/// Right after a transaction was saved, queue what it starts. A large one is left to the worker after the first part.
pub(super) async fn follow_up(database: &ProjectDatabase, project_id: u64, xid: &str) -> laravel::Result<()> {
    match take(database, project_id, xid).await? {
        Taken::All => remove_note(project_id, xid).await,
        Taken::Some => check_note(project_id, xid, 0).await,
        Taken::None => check_note(project_id, xid, SOON).await,
    }
}

enum Taken {
    /// There is nothing left.
    All,
    /// There may be more.
    Some,
    /// Too many jobs are waiting.
    None,
}

/// A line that a change left.
enum Line {
    Starts(Started),
    /// The content of a deleted file.
    Deleted(Uuid),
    /// Rows that people may be watching. They were told before this line is removed.
    Watched,
}

/// Turn the next lines of a transaction that has ended into jobs. Safe to repeat, and to do twice at once.
async fn take(database: &ProjectDatabase, project_id: u64, xid: &str) -> laravel::Result<Taken> {
    let rows = database
        .run_for_changes(async |tx| {
            tx.query(
                "SELECT id::text AS id, change, starts, input::text AS input, version::text AS version
                 FROM stacship_work.outbox WHERE xid = $1::text::xid8 ORDER BY place LIMIT $2",
            )
            .bind(xid)
            .bind(i64::try_from(BATCH)?)
            .select()
            .await
        })
        .await?;
    if rows.is_empty() {
        return Ok(Taken::All);
    }
    let (mut lines, mut watched) = (Vec::with_capacity(rows.len()), Vec::new());
    for row in &rows {
        let id: String = row.try_get("id")?;
        let line = match (
            row.try_get::<Option<String>>("version")?,
            row.try_get::<Option<String>>("starts")?,
        ) {
            (Some(version), _) => Line::Deleted(version.parse()?),
            (None, Some(name)) => Line::Starts(Started {
                line: id.clone(),
                change: row.try_get("change")?,
                name,
                input: row.try_get("input")?,
            }),
            (None, None) => {
                watched.push(row.try_get::<String>("input")?);
                Line::Watched
            }
        };
        lines.push((id, line));
    }
    // Saved by itself, so that whoever reads it never waits for a long transaction. Telling people twice is harmless...
    live_feed::add(project_id, &watched).await?;

    let Some(done) = save(project_id, xid, lines).await? else {
        return Ok(Taken::All);
    };
    if done.is_empty() {
        return Ok(Taken::None);
    }
    let ids = serde_json::to_string(&done)?;
    database
        .run_for_changes(async |tx| {
            tx.query(
                "DELETE FROM stacship_work.outbox WHERE id = ANY (ARRAY(SELECT json_array_elements_text($1::text::json)::uuid))",
            )
            .bind(ids)
            .delete()
            .await
        })
        .await?;

    Ok(if rows.len() < BATCH && done.len() == rows.len() {
        Taken::All
    } else {
        Taken::Some
    })
}

/// Queue the jobs. Returns the lines that are done, or `None` when someone else already did all of it.
async fn save(project_id: u64, xid: &str, lines: Vec<(String, Line)>) -> laravel::Result<Option<Vec<String>>> {
    db::transaction(async |tx| {
        runs::lock_ready_project(tx, project_id).await?;
        // Only one at a time does this...
        let note = tx
            .query("SELECT caller, run_id FROM change_notes WHERE project_id = $1 AND xid = $2 FOR UPDATE")
            .bind(project_id)
            .bind(xid)
            .select()
            .await?;
        let Some(note) = note.first() else {
            return Ok(None);
        };
        let caller: Caller = serde_json::from_str(&note.try_get::<String>("caller")?)?;
        let run: Option<String> = note.try_get("run_id")?;
        let agent = match &run {
            Some(run) => {
                db::query!("SELECT agent FROM runs WHERE id = {run}")
                    .scalar::<String>()
                    .await?
            }
            None => None,
        };

        let (mut done, mut starts, mut deleted) = (Vec::new(), Vec::new(), Vec::new());
        for (id, line) in lines {
            match line {
                Line::Deleted(version) => {
                    deleted.push(version);
                    done.push(id);
                }
                Line::Watched => done.push(id),
                // An agent isn't started by its own changes...
                Line::Starts(started) if started.change.is_some() && agent.as_ref() == Some(&started.name) => {
                    done.push(id);
                }
                Line::Starts(started) => starts.push(started),
            }
        }
        storage_space::check_now(project_id, deleted).await?;
        let queued = project_jobs::enqueue_changes(tx, project_id, &caller, run.as_deref(), &starts).await?;
        done.extend(starts.into_iter().take(queued).map(|started| started.line));

        Ok(Some(done))
    })
    .await
}

async fn remove_note(project_id: u64, xid: &str) -> laravel::Result<()> {
    db::query!("DELETE FROM change_notes WHERE project_id = {project_id} AND xid = {xid}")
        .delete()
        .await?;

    Ok(())
}

async fn check_note(project_id: u64, xid: &str, seconds: i64) -> laravel::Result<()> {
    let check_at = in_seconds(seconds);
    db::query!("UPDATE change_notes SET check_at = {check_at} WHERE project_id = {project_id} AND xid = {xid}")
        .update()
        .await?;

    Ok(())
}

/// Follow up on the changes of servers that stopped, and on what they left for later. Runs every second.
pub async fn recover(connections: Inject<ProjectConnections>) -> laravel::Result<()> {
    let start = Instant::now();
    loop {
        let (now, again) = (in_seconds(0), in_seconds(AGAIN));
        // Taken for a while, so that several workers share them...
        let notes = db::query!(
            "UPDATE change_notes SET check_at = {again} WHERE id = ANY (ARRAY(
                 SELECT n.id FROM change_notes n JOIN projects p ON p.id = n.project_id
                 WHERE n.check_at <= {now} AND p.status = 'ready' ORDER BY n.check_at LIMIT {NOTES}
                 FOR UPDATE OF n SKIP LOCKED))
             RETURNING project_id, xid"
        )
        .insert_returning_all()
        .await?;
        stream::iter(&notes)
            .for_each_concurrent(AT_ONCE, async |note| {
                let followed = async {
                    recover_one(
                        &connections,
                        note.try_get("project_id")?,
                        &note.try_get::<String>("xid")?,
                    )
                    .await
                };
                // One project's trouble mustn't keep the others waiting...
                if let Err(error) = followed.await
                    && !is_not_ready(&error)
                {
                    laravel::report(error);
                }
            })
            .await;
        if notes.len() < usize::try_from(NOTES)? || start.elapsed() > TURN {
            return Ok(());
        }
    }
}

async fn recover_one(connections: &ProjectConnections, project_id: u64, xid: &str) -> laravel::Result<()> {
    let Some(project) = Project::find(project_id).await? else {
        return Ok(());
    };
    let database = connections.open(&project)?;
    // Asked in a transaction of its own, before the lines are read. What is saved while one query runs isn't in its
    // answer, so asking for both at once could find that the change has ended and still miss its lines...
    let has_ended = database
        .run_for_changes(async |tx| {
            tx.query("SELECT pg_xact_status($1::text::xid8) IS DISTINCT FROM 'in progress'")
                .bind(xid)
                .scalar::<bool>()
                .await
        })
        .await?;
    if has_ended != Some(true) {
        return check_note(project_id, xid, SOON).await;
    }

    let start = Instant::now();
    loop {
        match take(&database, project_id, xid).await? {
            Taken::All => return remove_note(project_id, xid).await,
            Taken::Some if start.elapsed() < TURN => {}
            Taken::Some => return check_note(project_id, xid, 0).await,
            Taken::None => return check_note(project_id, xid, SOON).await,
        }
    }
}

/// Remove the triggers that use our function `name`, before a deploy makes them again.
pub(super) async fn drop_triggers(tx: &mut Transaction<'_>, name: &str) -> laravel::Result<()> {
    let drops = tx
        .query(
            "SELECT format('DROP TRIGGER %I ON %I.%I', t.tgname, n.nspname, c.relname) AS sql
             FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE t.tgfoid = to_regprocedure('stacship_work.' || $1 || '()') AND NOT t.tgisinternal",
        )
        .bind(name)
        .select()
        .await?;
    for row in &drops {
        tx.query(AssertSqlSafe(row.try_get::<String>("sql")?))
            .unprepared()
            .await?;
    }

    Ok(())
}

fn is_not_ready(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|error| error.code == ErrorCode::ProjectNotReady)
}
