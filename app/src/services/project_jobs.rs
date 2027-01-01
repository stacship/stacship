//! The queue of each project. Whatever starts work by its name puts a job here, and nothing is lost when a process stops.
//!
//! A job is `queued`, then `running`, and ends as `succeeded`, `dead` or `cancelled`. A failed attempt puts it back in
//! the queue for later, until it has no attempts left. Each attempt has a number and a lease: who reports a result needs
//! the number, and after the lease the job goes to someone else.
//!
//! Everything here takes the project, so a job is never found from another one.

use std::time::Duration;

use laravel::db::{self, Row, Transaction};
use laravel::str;
use laravel::time::{Timestamp, ToSpan};
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::agents;
use super::audit;
use super::change_settings::Changes;
use super::failure_notices;
use super::failures::clean;
use super::kept_space;
use super::project_database::Caller;
use super::runs;
use super::work_settings::Jobs;
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// Of a job's input, and of its result. Only what webhooks receive can be larger.
pub const MAX_VALUE: usize = 256_000;
const MAX_WAITING: i64 = 10_000;
pub const PAGE: i64 = 50;
pub const STATUSES: [&str; 5] = ["queued", "running", "succeeded", "dead", "cancelled"];
/// More urgent jobs have a higher number.
pub const PRIORITIES: std::ops::RangeInclusive<i16> = -100..=100;
/// How many jobs a worker can fetch at once.
pub const MAX_CLAIM: i64 = 20;
const LATEST_DAYS: i64 = 366;
/// How many changes in a row may each start the next one. More are probably a circle.
const MAX_DEPTH: i16 = 8;

/// Jobs that StacShip delivers for one project at the same time.
const PER_PROJECT: i64 = 10;
/// Places that only a project without a running job gets, so that others with slow servers can't take them all.
const RESERVED: i64 = 4;
/// Added to the time a job may take, so that who does it has the time to say so.
const GRACE: Duration = Duration::from_secs(30);
/// Finished jobs are kept as long as runs.
const KEPT_DAYS: i64 = 30;

/// What put a job in the queue.
#[derive(Clone, Copy, Debug)]
pub enum Source<'a> {
    /// The name of an API key.
    Key(&'a str),
    /// The ID of a run.
    Run(&'a str),
    /// The name of a schedule.
    Schedule(&'a str),
    /// The name of a webhook.
    Webhook(&'a str),
    /// The name of a change, or `None` for `stacship.start()` in the project's own SQL.
    Change(Option<&'a str>),
}

impl<'a> Source<'a> {
    fn parts(self) -> (&'static str, &'a str) {
        match self {
            Self::Key(name) => ("key", name),
            Self::Run(id) => ("run", id),
            Self::Schedule(name) => ("schedule", name),
            Self::Webhook(name) => ("webhook", name),
            Self::Change(Some(name)) => ("change", name),
            Self::Change(None) => ("sql", "stacship.start"),
        }
    }

    /// The largest input. Nobody can make what other services send smaller, so it's as much as a run takes.
    fn max_input(self) -> usize {
        match self {
            Self::Webhook(_) => agents::MAX_VALUE,
            _ => MAX_VALUE,
        }
    }
}

pub struct NewJob<'a> {
    /// One of `[jobs]`, or an agent.
    pub name: &'a str,
    pub input: &'a Value,
    /// Whose permissions an agent gets.
    pub caller: &'a Caller,
    pub source: Source<'a>,
    /// Now without it.
    pub run_at: Option<Timestamp>,
    pub priority: i16,
    /// The same text always means the same job.
    pub once: Option<&'a str>,
}

#[derive(Debug, Serialize)]
pub struct Job {
    pub id: String,
    pub name: String,
    pub status: String,
    pub priority: i16,
    /// How often it was started.
    pub attempts: i32,
    /// After that many, it's dead.
    pub max_attempts: i32,
    pub run_at: Timestamp,
    /// Until when whoever does it has to report.
    pub lease_until: Option<Timestamp>,
    /// Why the last attempt failed.
    pub error: Option<String>,
    /// The run that an agent's job started.
    pub run: Option<String>,
    /// The user whose permissions an agent gets.
    pub user_id: Option<String>,
    pub started_by: StartedBy,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

#[derive(Debug, Serialize)]
pub struct StartedBy {
    /// `key`, `run`, `schedule`, `webhook`, `change` or `sql`.
    pub kind: String,
    /// The name of the key, schedule, webhook or change, or the run's ID.
    pub name: String,
}

/// Everything about one job.
#[derive(Debug, Serialize)]
pub struct Details {
    #[serde(flatten)]
    pub job: Job,
    pub input: Value,
    pub result: Value,
    pub tries: Vec<Attempt>,
}

#[derive(Debug, Serialize)]
pub struct Attempt {
    pub attempt: i32,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    /// `succeeded`, `failed`, `timed_out` or `lease_expired`. Null while it runs.
    pub outcome: Option<String>,
    pub error: Option<String>,
}

/// What to list. Everything is optional.
#[derive(Debug, Default)]
pub struct Filter {
    pub id: Option<String>,
    pub name: Option<String>,
    pub status: Option<String>,
    /// Only jobs from before this one.
    pub before: Option<String>,
    pub limit: i64,
}

/// A job as whoever does it gets it: the customer's server, or a worker.
#[derive(Clone, Debug, Serialize)]
pub struct Work {
    pub id: String,
    pub name: String,
    /// Needed to report the result.
    pub attempt: i32,
    pub lease_until: Timestamp,
    pub input: Box<RawValue>,
}

/// How an attempt went wrong.
#[derive(Clone, Copy, Debug)]
pub enum Outcome {
    Failed,
    TimedOut,
    LeaseExpired,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::LeaseExpired => "lease_expired",
        }
    }
}

fn now() -> Timestamp {
    laravel::now().into()
}

fn after(time: Duration) -> laravel::Result<Timestamp> {
    Ok((laravel::now() + i64::try_from(time.as_secs())?.seconds()).into())
}

fn conflict(message: impl Into<std::borrow::Cow<'static, str>>, fix: &'static str) -> laravel::Error {
    ApiError::build(ErrorCode::JobConflict, message, fix)
}

pub(super) fn missing() -> laravel::Error {
    ApiError::build(
        ErrorCode::NotFound,
        "This project has no job with this ID.",
        "`GET /api/v1/jobs` lists the jobs. A finished one is kept for 30 days.",
    )
}

fn too_large(what: &str, most: usize) -> laravel::Error {
    ApiError::build(
        ErrorCode::BodyTooLarge,
        format!("The {what} is larger than {} KB.", most / 1_000),
        "Save the data in a table first, and send its ID.",
    )
}

/// Put a job in the queue, unless there is one for the same `once`. Returns its ID and whether it's new.
pub async fn enqueue(project_id: u64, new: &NewJob<'_>) -> laravel::Result<(String, bool)> {
    let input = new.input.to_string();
    let most = new.source.max_input();
    if input.len() > most {
        return Err(too_large("input", most));
    }
    if !PRIORITIES.contains(&new.priority) {
        return Err(ApiError::build(
            ErrorCode::InvalidRequest,
            format!("{} isn't a priority.", new.priority),
            "Use a whole number from -100 to 100. Higher ones go first.",
        ));
    }
    let now = now();
    let run_at = new.run_at.unwrap_or(now).max(now);
    if run_at > (laravel::now() + (LATEST_DAYS * 24).hours()).into() {
        return Err(ApiError::build(
            ErrorCode::InvalidRequest,
            format!("A job can wait for {LATEST_DAYS} days at most."),
            "Use an earlier `run_at`.",
        ));
    }
    let (source, source_name) = new.source.parts();
    // So that a key of an app can't be the same as one that StacShip makes...
    let once = new
        .once
        .map(|once| hex::encode(Sha256::digest(format!("{source} {once}"))));
    let caller = serde_json::to_string(new.caller)?;
    let user_id = user_of(new.caller);
    let depth = match new.source {
        Source::Run(run) => depth_of(run).await?,
        _ => 0,
    };

    db::transaction(async |tx| {
        // The lock keeps the project from being deleted before the job is saved...
        let project = runs::lock_ready_project(tx, project_id).await?;
        if let Some(once) = &once
            && let Some(id) = find_same(project_id, once, new, &input).await?
        {
            return Ok((id, false));
        }
        if Jobs::of(&project).get(new.name).is_none() {
            let agent = runs::agent_of(&project, new.name).await?.ok_or_else(|| {
                ApiError::build(
                    ErrorCode::NotFound,
                    format!("This project has no agent or job `{}`.", clean(new.name)),
                    "Use the name of an agent, or add `[jobs.<name>]` to stacship.toml. Then run `stacship deploy`.",
                )
            })?;
            runs::refuse_more_power(new.caller, &agent.1)?;
        }
        kept_space::check(project_id).await?;
        if room(project_id).await? == 0 {
            return Err(ApiError::build(
                ErrorCode::RateLimited,
                format!("{MAX_WAITING} jobs of this project are already waiting."),
                "Wait until some are done. `GET /api/v1/jobs?status=queued` lists them.",
            )
            .with_header("Retry-After", "10"));
        }

        let id = str::uuid7().to_string();
        let (name, priority, due) = (new.name, new.priority, run_at <= now);
        let saved = db::query!(
            "INSERT INTO project_jobs (id, project_id, name, input, caller, user_id, source, source_name, status, priority,
                 due, run_at, idempotency_key, depth, created_at)
             VALUES ({id}, {project_id}, {name}, {input}, {caller}, {user_id}, {source}, {source_name}, 'queued', {priority},
                 {due}, {run_at}, {once}, {depth}, {now})
             ON CONFLICT (project_id, idempotency_key) DO NOTHING"
        )
        .insert()
        .await?;
        if saved.rows_affected() == 1 {
            kept_space::count(project_id, input.len()).await?;
            return Ok((id, true));
        }
        // Someone else saved it a moment ago...
        let once = once.as_deref().unwrap_or_default();
        let id = find_same(project_id, once, new, &input).await?;

        id.map(|id| (id, false))
            .ok_or_else(|| laravel::Error::msg("the job wasn't saved, and there is no other one"))
    })
    .await
}

fn user_of(caller: &Caller) -> Option<String> {
    runs::Starter::of(caller).map(|user| user.id().to_owned())
}

/// How many more jobs of the project may wait.
async fn room(project_id: u64) -> laravel::Result<usize> {
    let waiting = db::query!(
        "SELECT count(*) FROM (SELECT FROM project_jobs WHERE project_id = {project_id} AND status = 'queued'
         LIMIT {MAX_WAITING}) j"
    )
    .scalar::<i64>()
    .await?
    .unwrap_or_default();

    Ok(usize::try_from(MAX_WAITING - waiting)?)
}

/// How many changes in a row led to this run.
async fn depth_of(run: &str) -> laravel::Result<i16> {
    let depth = db::query!("SELECT depth FROM project_jobs WHERE run_id = {run}")
        .scalar::<i16>()
        .await?;

    Ok(depth.unwrap_or_default())
}

/// What a change in the project's database starts.
#[derive(Debug)]
pub(super) struct Started {
    /// Of the line that the change left, so that it never starts two jobs.
    pub line: String,
    pub change: Option<String>,
    pub name: String,
    /// JSON.
    pub input: String,
}

/// Queue what changes start, inside a transaction that has locked the project. Returns how many of them were taken: the
/// others have to wait until fewer jobs do.
///
/// The change is saved by now and can't be refused, so everything that's wrong shows up as a job that failed.
pub(super) async fn enqueue_changes(
    tx: &mut Transaction<'_>,
    project_id: u64,
    caller: &Caller,
    run: Option<&str>,
    changes: &[Started],
) -> laravel::Result<usize> {
    if changes.is_empty() {
        return Ok(0);
    }
    let depth = match run {
        Some(run) => depth_of(run).await? + 1,
        None => 1,
    };
    let is_circle = depth > MAX_DEPTH;
    let taken = if is_circle {
        changes.len()
    } else if kept_space::is_full(project_id).await? {
        0
    } else {
        changes.len().min(room(project_id).await?)
    };
    // IDs of the same millisecond are in no order, but what one transaction starts should begin in its order...
    let mut ids = (0..taken).map(|_| str::uuid7().to_string()).collect::<Vec<_>>();
    ids.sort_unstable();
    let jobs = changes[..taken]
        .iter()
        .zip(ids)
        .map(|(started, id)| {
            let (source, source_name) = Source::Change(started.change.as_deref()).parts();
            json!({
                "id": id,
                "name": started.name,
                "input": started.input,
                "source": source,
                "source_name": source_name,
                "once": hex::encode(Sha256::digest(format!("change {}", started.line))),
            })
        })
        .collect::<Vec<_>>();
    let error = is_circle.then(|| {
        format!(
            "{MAX_DEPTH} changes in a row each started the next one, so this one was stopped. It's probably a circle: \
             use `when`, so that what this starts doesn't cause the same change again."
        )
    });
    tx.query(
        "INSERT INTO project_jobs (id, project_id, name, input, caller, user_id, source, source_name, status, priority,
             due, run_at, idempotency_key, depth, created_at, finished_at, error)
         SELECT j ->> 'id', $1, j ->> 'name', j ->> 'input', $3, $4, j ->> 'source', j ->> 'source_name',
             CASE WHEN $6::text IS NULL THEN 'queued' ELSE 'dead' END, 0, true, $5::timestamp, j ->> 'once', $7,
             $5::timestamp, CASE WHEN $6::text IS NOT NULL THEN $5::timestamp END, $6::text
         FROM json_array_elements($2::text::json) j
         ON CONFLICT (project_id, idempotency_key) DO NOTHING",
    )
    .bind(project_id)
    .bind(serde_json::to_string(&jobs)?)
    .bind(serde_json::to_string(caller)?)
    .bind(user_of(caller))
    .bind(now())
    .bind(error.as_deref())
    .bind(depth.min(MAX_DEPTH + 1))
    .insert()
    .await?;
    for started in &changes[..taken] {
        kept_space::count(project_id, started.input.to_string().len()).await?;
    }
    if let Some(error) = &error {
        for job in &jobs {
            let text = |name: &str| job[name].as_str().unwrap_or_default();
            failure_notices::job_died(project_id, text("name"), text("id"), error).await?;
        }
    }

    Ok(taken)
}

async fn find_same(project_id: u64, once: &str, new: &NewJob<'_>, input: &str) -> laravel::Result<Option<String>> {
    let found = db::query!(
        "SELECT id, name, input FROM project_jobs WHERE project_id = {project_id} AND idempotency_key = {once}"
    )
    .select()
    .await?;
    let Some(row) = found.first() else {
        return Ok(None);
    };
    let is_same = row.try_get::<String>("name")? == new.name && row.try_get::<String>("input")? == input;
    // A step that runs again may decide something else, but it must still do it only once...
    if !is_same && matches!(new.source, Source::Key(_)) {
        return Err(key_used_before());
    }

    Ok(Some(row.try_get("id")?))
}

/// The answer to an `Idempotency-Key` that came with something else before.
pub(super) fn key_used_before() -> laravel::Error {
    ApiError::build(
        ErrorCode::AlreadyExists,
        "This `Idempotency-Key` was already used for something else.",
        "Use a new key for each thing that should happen once, and the same one only to repeat it.",
    )
}

fn read(row: &Row, jobs: &Jobs) -> laravel::Result<Job> {
    let name: String = row.try_get("name")?;

    Ok(Job {
        id: row.try_get("id")?,
        status: row.try_get("status")?,
        priority: row.try_get("priority")?,
        attempts: row.try_get("attempts")?,
        max_attempts: row.try_get::<i32>("forgiven")? + jobs.attempts(&name),
        run_at: row.try_get("run_at")?,
        lease_until: row.try_get("lease_until")?,
        error: row.try_get("error")?,
        run: row.try_get("run_id")?,
        user_id: row.try_get("user_id")?,
        started_by: StartedBy {
            kind: row.try_get("source")?,
            name: row.try_get("source_name")?,
        },
        created_at: row.try_get("created_at")?,
        finished_at: row.try_get("finished_at")?,
        name,
    })
}

/// The newest jobs first, and whether there are more.
pub async fn list(project: &Project, filter: &Filter) -> laravel::Result<(Vec<Job>, bool)> {
    let project_id = project.id;
    let clean = |text: &Option<String>| text.as_deref().map(clean);
    let (id, name, before) = (clean(&filter.id), clean(&filter.name), clean(&filter.before));
    let (status, more) = (&filter.status, filter.limit + 1);
    // IDs start with the time they were made...
    let rows = db::query!(
        "SELECT id, name, status, priority, attempts, forgiven, run_at, lease_until, error, run_id, user_id, source,
             source_name, created_at, finished_at FROM project_jobs
         WHERE project_id = {project_id} AND ({id}::text IS NULL OR id = {id})
             AND ({name}::text IS NULL OR name = {name}) AND ({status}::text IS NULL OR status = {status})
             AND ({before}::text IS NULL OR id < {before})
         ORDER BY id DESC LIMIT {more}"
    )
    .select()
    .await?;
    let (jobs, limit) = (Jobs::of(project), usize::try_from(filter.limit)?);
    let found = rows
        .iter()
        .take(limit)
        .map(|row| read(row, &jobs))
        .collect::<Result<_, _>>()?;

    Ok((found, rows.len() > limit))
}

/// What apps hear about the jobs with these IDs while they watch, with the project of each. Whoever calls this checks
/// that one.
pub(super) async fn find_all(ids: &[&str]) -> laravel::Result<Vec<(u64, String, Value)>> {
    let ids = ids.join(",");
    db::query!(
        "SELECT project_id, id, name, status, attempts, error, run_id, finished_at FROM project_jobs
         WHERE id = ANY (string_to_array({ids}, ','))"
    )
    .select()
    .await?
    .iter()
    .map(|row| {
        let id: String = row.try_get("id")?;
        let job = json!({
            "id": id,
            "name": row.try_get::<String>("name")?,
            "status": row.try_get::<String>("status")?,
            "attempts": row.try_get::<i32>("attempts")?,
            "error": row.try_get::<Option<String>>("error")?,
            "run": row.try_get::<Option<String>>("run_id")?,
            "finished_at": row.try_get::<Option<Timestamp>>("finished_at")?,
        });

        Ok((row.try_get("project_id")?, id, job))
    })
    .collect()
}

pub async fn find(project: &Project, id: &str) -> laravel::Result<Details> {
    let only = Filter {
        id: Some(id.into()),
        limit: 1,
        ..Filter::default()
    };
    let job = list(project, &only).await?.0.pop().ok_or_else(missing)?;
    let id = &job.id;
    let values = db::query!("SELECT input, result FROM project_jobs WHERE id = {id}")
        .select_one()
        .await?
        .ok_or_else(missing)?;
    let tries = db::query!(
        "SELECT attempt, started_at, finished_at, outcome, error FROM job_attempts WHERE job_id = {id} ORDER BY attempt"
    )
    .select()
    .await?;

    Ok(Details {
        input: serde_json::from_str(&values.try_get::<String>("input")?)?,
        result: match values.try_get::<Option<String>>("result")? {
            Some(result) => serde_json::from_str(&result)?,
            None => Value::Null,
        },
        tries: tries
            .iter()
            .map(|row| {
                Ok(Attempt {
                    attempt: row.try_get("attempt")?,
                    started_at: row.try_get("started_at")?,
                    finished_at: row.try_get("finished_at")?,
                    outcome: row.try_get("outcome")?,
                    error: row.try_get("error")?,
                })
            })
            .collect::<laravel::Result<_>>()?,
        job,
    })
}

/// Cancel a job that hasn't started.
pub async fn cancel(project_id: u64, id: &str) -> laravel::Result<()> {
    let (id, now) = (clean(id), now());
    let cancelled = db::transaction(async |_| {
        let cancelled = db::query!(
            "UPDATE project_jobs SET status = 'cancelled', finished_at = {now}
             WHERE project_id = {project_id} AND id = {id} AND status = 'queued'"
        )
        .update()
        .await?;
        if cancelled == 1 {
            audit::on_project_by_person(project_id, "job.cancelled", format!("Cancelled the job {id}")).await?;
        }

        Ok(cancelled)
    })
    .await?;
    if cancelled == 1 {
        return Ok(());
    }

    // Asking twice is fine...
    match status(project_id, &id).await?.as_str() {
        "cancelled" => Ok(()),
        "running" => Err(conflict(
            "This job is already running.",
            "Only a job that waits can be cancelled. If it started an agent, cancel its run.",
        )),
        _ => Err(conflict(
            "This job has already ended.",
            "Only a job that waits can be cancelled.",
        )),
    }
}

/// Let a dead job try again, with all of its attempts.
pub async fn retry(project_id: u64, id: &str) -> laravel::Result<()> {
    let (id, now) = (clean(id), now());
    let retried = db::transaction(async |_| {
        let retried = db::query!(
            "UPDATE project_jobs SET status = 'queued', forgiven = attempts, run_at = {now}, due = true, finished_at = NULL
             WHERE project_id = {project_id} AND id = {id} AND status = 'dead'"
        )
        .update()
        .await?;
        if retried == 1 {
            audit::on_project_by_person(project_id, "job.retried", format!("Tried the job {id} again")).await?;
        }

        Ok(retried)
    })
    .await?;
    if retried == 1 {
        return Ok(());
    }
    let status = status(project_id, &id).await?;

    Err(conflict(
        format!("This job is {status}, not dead."),
        "Only a job that has used all of its attempts can be tried again. Otherwise queue a new one.",
    ))
}

async fn status(project_id: u64, id: &str) -> laravel::Result<String> {
    db::query!("SELECT status FROM project_jobs WHERE project_id = {project_id} AND id = {id}")
        .scalar::<String>()
        .await?
        .ok_or_else(missing)
}

/// Let jobs whose time has come take their turn.
async fn wake_up(now: Timestamp) -> laravel::Result<()> {
    db::query!("UPDATE project_jobs SET due = true WHERE status = 'queued' AND NOT due AND run_at <= {now}")
        .update()
        .await?;

    Ok(())
}

/// Turns the jobs chosen by the query `next` (`id`, `timeout`, `place`) into work.
const TAKE: &str = "taken AS (
        SELECT id FROM project_jobs WHERE id = ANY (ARRAY(SELECT id FROM next)) AND status = 'queued'
        FOR UPDATE SKIP LOCKED
    ), started AS (
        UPDATE project_jobs j SET status = 'running', attempts = attempts + 1, handed_over = $3,
            lease_until = $1::timestamp + n.timeout::interval + make_interval(secs => $2::int)
        FROM taken t JOIN next n ON n.id = t.id WHERE j.id = t.id
        RETURNING j.id, j.project_id, j.name, j.attempts, j.lease_until, j.input, n.place
    ), saved AS (
        INSERT INTO job_attempts (job_id, attempt, started_at) SELECT id, attempts, $1 FROM started
    )
    SELECT * FROM started ORDER BY place, id";

/// Take the jobs that StacShip delivers now, at most `free`: of each project its most urgent ones, and in turns.
pub async fn claim_due(free: usize) -> laravel::Result<Vec<(u64, Work)>> {
    let now = now();
    wake_up(now).await?;

    db::transaction(async |tx| {
        // One worker at a time, because each has to count what the others took. It takes milliseconds...
        let is_first = tx
            .query("SELECT pg_try_advisory_xact_lock(7823010)")
            .scalar::<bool>()
            .await?;
        if is_first != Some(true) {
            return Ok(Vec::new());
        }
        // Goes from one name to the next in the index, however many jobs each has. IDs are given as an array, because
        // Postgres would otherwise read every job to find them...
        let rows = tx
            .query(db::AssertSqlSafe(format!(
                "WITH RECURSIVE names AS (
                    (SELECT project_id, name FROM project_jobs WHERE status = 'queued' AND due
                     ORDER BY project_id, name LIMIT 1)
                    UNION ALL
                    SELECT n.* FROM names w CROSS JOIN LATERAL (
                        SELECT project_id, name FROM project_jobs WHERE status = 'queued' AND due
                            AND (project_id, name) > (w.project_id, w.name) ORDER BY project_id, name LIMIT 1) n
                ), kinds AS (
                    SELECT n.project_id, n.name, s.job ->> 'timeout' AS timeout,
                        coalesce((s.job ->> 'at_once')::bigint, 1000000) AS at_once
                    FROM names n JOIN projects p ON p.id = n.project_id AND p.status = 'ready'
                    CROSS JOIN LATERAL (SELECT p.job_settings::jsonb -> n.name AS job) s
                    WHERE s.job IS NULL OR s.job ->> 'url' IS NOT NULL
                ), busy AS (
                    SELECT p.project_id, (SELECT count(*) FROM project_jobs r WHERE r.project_id = p.project_id
                        AND r.status = 'running' AND NOT r.handed_over) AS running
                    FROM (SELECT DISTINCT project_id FROM kinds) p
                ), candidates AS (
                    SELECT j.id, coalesce(k.timeout, '60s') AS timeout, b.running + row_number() OVER (
                        PARTITION BY k.project_id ORDER BY j.priority DESC, j.run_at, j.id) AS place
                    FROM kinds k JOIN busy b ON b.project_id = k.project_id CROSS JOIN LATERAL (
                        SELECT id, priority, run_at FROM project_jobs
                        WHERE project_id = k.project_id AND name = k.name AND status = 'queued' AND due
                        ORDER BY priority DESC, run_at
                        LIMIT greatest(least({PER_PROJECT} - b.running, k.at_once - (SELECT count(*) FROM project_jobs r
                            WHERE r.project_id = k.project_id AND r.name = k.name AND r.status = 'running')), 0)
                    ) j
                ), next AS (
                    SELECT id, timeout, place FROM (
                        SELECT *, row_number() OVER (ORDER BY place, id) AS turn FROM candidates
                        WHERE place <= {PER_PROJECT}) c
                    WHERE turn <= $4 AND (place = 1 OR turn <= $4 - {RESERVED})
                ), {TAKE}"
            )))
            .bind(now)
            .bind(i32::try_from(GRACE.as_secs())?)
            .bind(false)
            .bind(i64::try_from(free)?)
            .insert_returning_all()
            .await?;

        rows.iter()
            .map(|row| Ok((row.try_get("project_id")?, work(row)?)))
            .collect()
    })
    .await
}

fn work(row: &Row) -> laravel::Result<Work> {
    Ok(Work {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        attempt: row.try_get("attempts")?,
        lease_until: row.try_get("lease_until")?,
        input: RawValue::from_string(row.try_get("input")?)?,
    })
}

/// Give a worker of the customer jobs to do: those with these names, or any that wait for a worker.
pub async fn claim(project: &Project, names: Option<&[String]>, limit: i64) -> laravel::Result<Vec<Work>> {
    if !(1..=MAX_CLAIM).contains(&limit) {
        return Err(ApiError::build(
            ErrorCode::InvalidRequest,
            format!("`limit` is {limit}."),
            "Fetch 1 to 20 jobs at once, only as many as this worker can start now.",
        ));
    }
    let jobs = Jobs::of(project);
    let known: Vec<_> = jobs.for_workers().collect();
    let wrong = names.into_iter().flatten().find(|name| !known.contains(&name.as_str()));
    if let Some(name) = wrong {
        return Err(ApiError::build(
            ErrorCode::InvalidRequest,
            format!("Workers can't fetch `{}`.", clean(name)),
            format!(
                "Workers fetch what has `[jobs.<name>]` without a `url` in stacship.toml. In this project: {}.",
                if known.is_empty() {
                    "none".into()
                } else {
                    known.join(", ")
                }
            ),
        ));
    }
    let wanted = match names {
        Some(names) => serde_json::to_string(names)?,
        None => serde_json::to_string(&known)?,
    };
    let now = now();
    wake_up(now).await?;

    db::transaction(async |tx| {
        // One at a time for each project, so that `at_once` holds...
        tx.query("SELECT pg_advisory_xact_lock(7823011, ($1::bigint % 2147483647)::int)::text")
            .bind(project.id)
            .select_one()
            .await?;
        let rows = tx
            .query(db::AssertSqlSafe(format!(
                "WITH kinds AS (
                    SELECT DISTINCT n.name, p.job_settings::jsonb -> n.name ->> 'timeout' AS timeout,
                        coalesce((p.job_settings::jsonb -> n.name ->> 'at_once')::bigint, 1000000) AS at_once
                    FROM projects p CROSS JOIN json_array_elements_text($6::json) n (name)
                    WHERE p.id = $5 AND p.status = 'ready'
                ), next AS (
                    SELECT j.id, coalesce(k.timeout, '60s') AS timeout,
                        row_number() OVER (ORDER BY j.priority DESC, j.run_at, j.id) AS place
                    FROM kinds k CROSS JOIN LATERAL (
                        SELECT id, priority, run_at FROM project_jobs
                        WHERE project_id = $5 AND name = k.name AND status = 'queued' AND due
                        ORDER BY priority DESC, run_at
                        LIMIT least($4, greatest(k.at_once - (SELECT count(*) FROM project_jobs r
                            WHERE r.project_id = $5 AND r.name = k.name AND r.status = 'running'), 0))
                    ) j ORDER BY place LIMIT $4
                ), {TAKE}"
            )))
            .bind(now)
            .bind(i32::try_from(GRACE.as_secs())?)
            .bind(true)
            .bind(limit)
            .bind(project.id)
            .bind(wanted.as_str())
            .insert_returning_all()
            .await?;

        rows.iter().map(work).collect()
    })
    .await
}

/// An attempt that whoever does it still holds.
struct Held {
    name: String,
    /// How many attempts there were since a person last tried again.
    round: i32,
}

/// Find a running attempt and lock its job. `late` also accepts one whose lease has ended.
async fn hold(tx: &mut Transaction<'_>, project_id: u64, id: &str, attempt: i32, late: bool) -> laravel::Result<Held> {
    let rows = tx
        .query(
            "SELECT name, status, attempts, forgiven, lease_until FROM project_jobs
             WHERE project_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(project_id)
        .bind(clean(id))
        .select()
        .await?;
    let row = rows.first().ok_or_else(missing)?;
    let (attempts, lease): (i32, Option<Timestamp>) = (row.try_get("attempts")?, row.try_get("lease_until")?);
    let is_running = row.try_get::<String>("status")? == "running" && attempts == attempt;
    if !is_running || !(late || lease.is_some_and(|lease| lease > now())) {
        return Err(conflict(
            format!("Attempt {attempt} of this job isn't running any more, so its result doesn't count."),
            "Someone else may already do this job. Send heartbeats before `lease_until`, or give the job a longer \
             `timeout` in stacship.toml.",
        ));
    }

    Ok(Held {
        name: row.try_get("name")?,
        round: attempts - row.try_get::<i32>("forgiven")?,
    })
}

/// Say that a job is still being done. Returns until when that counts.
pub async fn heartbeat(project: &Project, id: &str, attempt: i32) -> laravel::Result<Timestamp> {
    db::transaction(async |tx| {
        let held = hold(tx, project.id, id, attempt, false).await?;
        let settings = Jobs::of(project).get(&held.name).cloned().unwrap_or_default();
        let until = after(settings.timeout() + GRACE)?;
        tx.query("UPDATE project_jobs SET lease_until = $2 WHERE id = $1")
            .bind(id)
            .bind(until)
            .update()
            .await?;

        Ok(until)
    })
    .await
}

/// The attempt worked. `result` is JSON.
pub async fn succeed(project_id: u64, id: &str, attempt: i32, result: &str) -> laravel::Result<()> {
    if result.len() > MAX_VALUE {
        return Err(too_large("result", MAX_VALUE));
    }

    db::transaction(async |tx| {
        hold(tx, project_id, id, attempt, false).await?;
        finish(tx, id, attempt, result, None).await
    })
    .await?;

    kept_space::count(project_id, result.len()).await
}

/// Start the agent of a job. The job is done when the run is saved, and both happen or neither.
pub(super) async fn start_run(project_id: u64, work: &Work) -> laravel::Result<()> {
    db::transaction(async |tx| {
        let project = runs::lock_ready_project(tx, project_id).await?;
        hold(tx, project_id, &work.id, work.attempt, false).await?;
        let id = &work.id;
        let row = db::query!("SELECT caller, source, source_name FROM project_jobs WHERE id = {id}")
            .select_one()
            .await?
            .ok_or_else(missing)?;
        let caller = serde_json::from_str(&row.try_get::<String>("caller")?)?;
        let input = serde_json::from_str(work.input.get())?;
        // A person has approved what this change starts, whoever makes it...
        let is_approved = row.try_get::<String>("source")? == "change"
            && Changes::of(&project).allow(&row.try_get::<String>("source_name")?, &work.name, &input);
        let run = runs::start_for_job(tx, &project, &caller, work, input, is_approved)
            .await?
            .to_string();
        let result = json!({ "run": run }).to_string();

        finish(tx, id, work.attempt, &result, Some(&run)).await
    })
    .await
}

async fn finish(
    tx: &mut Transaction<'_>,
    id: &str,
    attempt: i32,
    result: &str,
    run: Option<&str>,
) -> laravel::Result<()> {
    tx.query(
        "UPDATE project_jobs SET status = 'succeeded', result = $2, run_id = $3, finished_at = $4, error = NULL,
             lease_until = NULL, handed_over = false WHERE id = $1",
    )
    .bind(id)
    .bind(result)
    .bind(run)
    .bind(now())
    .update()
    .await?;

    end_attempt(tx, id, attempt, "succeeded", None).await
}

async fn end_attempt(
    tx: &mut Transaction<'_>,
    id: &str,
    attempt: i32,
    outcome: &str,
    error: Option<&str>,
) -> laravel::Result<()> {
    tx.query("UPDATE job_attempts SET finished_at = $3, outcome = $4, error = $5 WHERE job_id = $1 AND attempt = $2")
        .bind(id)
        .bind(attempt)
        .bind(now())
        .bind(outcome)
        .bind(error)
        .update()
        .await?;

    Ok(())
}

/// The attempt failed. The job is tried again later, or is dead if that was the last one.
pub async fn fail(project: &Project, id: &str, attempt: i32, outcome: Outcome, error: &str) -> laravel::Result<()> {
    let error = clean(error);
    db::transaction(async |tx| {
        let late = matches!(outcome, Outcome::LeaseExpired);
        let held = hold(tx, project.id, id, attempt, late).await?;
        let is_last = held.round >= Jobs::of(project).attempts(&held.name);
        // Not all at the same moment again, if many failed together...
        tx.query(
            "UPDATE project_jobs SET status = $2::text, error = $3, due = false, lease_until = NULL, handed_over = false,
                 finished_at = CASE WHEN $2::text = 'dead' THEN $4::timestamp END,
                 run_at = $4::timestamp + make_interval(secs => $5::float8 * (1 + random() * 0.2))
             WHERE id = $1",
        )
        .bind(id)
        .bind(if is_last { "dead" } else { "queued" })
        .bind(error.as_str())
        .bind(now())
        .bind(pause(held.round).as_secs_f64())
        .update()
        .await?;

        end_attempt(tx, id, attempt, outcome.name(), Some(&error)).await?;
        if is_last {
            failure_notices::job_died(project.id, &held.name, id, &error).await?;
        }

        Ok(())
    })
    .await
}

/// How long to wait after the attempt with this number: 10 s, 20 s, 40 s and so on, up to an hour.
fn pause(attempt: i32) -> Duration {
    let doubled = u32::try_from(attempt - 1).unwrap_or_default().min(9);

    Duration::from_secs(10 * 2_u64.pow(doubled)).min(Duration::from_hours(1))
}

/// Put a job back that couldn't start for a reason of ours. That isn't an attempt.
pub(super) async fn put_back(project_id: u64, work: &Work, wait: Duration) -> laravel::Result<()> {
    db::transaction(async |tx| {
        hold(tx, project_id, &work.id, work.attempt, false).await?;
        tx.query("DELETE FROM job_attempts WHERE job_id = $1 AND attempt = $2")
            .bind(work.id.as_str())
            .bind(work.attempt)
            .delete()
            .await?;
        tx.query(
            "UPDATE project_jobs SET status = 'queued', attempts = attempts - 1, run_at = $2, due = false,
                 lease_until = NULL, handed_over = false WHERE id = $1",
        )
        .bind(work.id.as_str())
        .bind(after(wait)?)
        .update()
        .await?;

        Ok(())
    })
    .await
}

/// The customer's server goes on by itself and reports later, so the job takes none of our places any more.
pub(super) async fn hand_over(work: &Work) -> laravel::Result<()> {
    let (id, attempt) = (&work.id, work.attempt);
    // Unless it has already reported...
    db::query!(
        "UPDATE project_jobs SET handed_over = true WHERE id = {id} AND attempts = {attempt} AND status = 'running'"
    )
    .update()
    .await?;

    Ok(())
}

/// End the attempts that nobody reported in time, because their server or worker stopped. Returns how many.
pub async fn expire() -> laravel::Result<u64> {
    let now = now();
    let late = db::query!(
        "SELECT id, project_id, attempts FROM project_jobs WHERE status = 'running' AND lease_until <= {now} LIMIT 1000"
    )
    .select()
    .await?;
    let mut expired = 0;
    for row in &late {
        let (id, attempt): (String, i32) = (row.try_get("id")?, row.try_get("attempts")?);
        let Some(project) = Project::find(row.try_get::<u64>("project_id")?).await? else {
            continue;
        };
        let error = "Nobody reported a result in time. The worker or server may have stopped.";
        match fail(&project, &id, attempt, Outcome::LeaseExpired, error).await {
            Ok(()) => expired += 1,
            // Another worker did this, or the project was deleted...
            Err(error) if is_conflict(&error) || is_missing(&error) => {}
            Err(error) => return Err(error),
        }
    }

    Ok(expired)
}

/// Whether someone else already ended the attempt.
pub(super) fn is_conflict(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|error| error.code == ErrorCode::JobConflict)
}

/// Whether the job was removed, with its project.
pub(super) fn is_missing(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|error| error.code == ErrorCode::NotFound)
}

/// Cancel what waits for a user who was blocked or deleted.
pub(super) async fn cancel_of_user(project_id: u64, user_id: &str) -> laravel::Result<()> {
    let now = now();
    db::query!(
        "UPDATE project_jobs SET status = 'cancelled', finished_at = {now}
         WHERE project_id = {project_id} AND status = 'queued' AND user_id = {user_id}"
    )
    .update()
    .await?;

    Ok(())
}

/// Remove jobs of one project that ended before `old`. Returns how many.
pub(super) async fn remove_older(project_id: u64, old: Timestamp) -> laravel::Result<u64> {
    let removed = db::query!("DELETE FROM project_jobs WHERE project_id = {project_id} AND finished_at < {old}")
        .delete()
        .await?;

    Ok(removed)
}

pub async fn remove_all(project_id: u64) -> laravel::Result<()> {
    db::query!("DELETE FROM project_jobs WHERE project_id = {project_id}")
        .delete()
        .await?;

    Ok(())
}

/// Remove jobs that ended long ago. Returns how many.
pub async fn prune() -> laravel::Result<u64> {
    let old = Timestamp::from(laravel::now() - (KEPT_DAYS * 24).hours());
    let removed = db::query!("DELETE FROM project_jobs WHERE finished_at < {old}")
        .delete()
        .await?;

    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_attempt_waits_twice_as_long_up_to_an_hour() {
        let waits: Vec<_> = (1..=11).map(|attempt| pause(attempt).as_secs()).collect();
        assert_eq!(waits, [10, 20, 40, 80, 160, 320, 640, 1280, 2560, 3600, 3600]);
        assert_eq!(pause(i32::MAX).as_secs(), 3600);
    }
}
