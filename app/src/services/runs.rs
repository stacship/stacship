//! Runs of a project's agents. Everything here takes the project, so a run is never found from another one.
//!
//! A run's status, input and output are those of its workflow. The table `runs` says whose it is.

use laravel::db::{self, Row, Transaction};
use laravel::time::{Timestamp, ToSpan};
use laravel::workflow::store::{EntryStatus, Kind};
use laravel::workflow::{self, Resumed, RunId};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use stacship_runtime::protocol::AgentInfo;

use super::agents::MAX_VALUE;
use super::audit;
use super::failures::clean;
use super::project_database::Caller;
use super::project_jobs::{self, Work};
use super::{kept_space, projects, run_events, step_answers};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{AgentVersion, ApiKey, KeyKind, Project};
use crate::workflows::{Decision, RESERVED, RunAgent, approval_token};

/// Runs of one project that have something to do now. Those that sleep or wait for a person don't count.
const MAX_BUSY: i64 = 100;
/// Runs of one user that haven't ended, also those that sleep or wait.
const MAX_FOR_USER: i64 = 20;
/// Of an `Idempotency-Key` that anyone could send.
const MIN_PUBLIC_KEY: usize = 16;
pub const PAGE: i64 = 50;
/// Deployed versions that are kept to go back to.
const KEPT_VERSIONS: i64 = 10;
/// In one transaction.
const REMOVED_AT_ONCE: usize = 500;

/// Who a run's database permissions come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunAs {
    /// Like a public key: row-level security applies.
    Public,
    /// Like the user of the app who started it.
    User,
    /// Like a secret key: everything.
    Service,
}

/// The user who started a run, as the table `runs` has them.
#[derive(Clone, Debug)]
pub struct Starter {
    id: String,
    /// The service where they signed in, if it isn't this project.
    issuer: Option<String>,
}

impl Starter {
    /// Who `caller` is, unless it's only a key.
    pub fn of(caller: &Caller) -> Option<Self> {
        match caller {
            Caller::SignedIn(signed_in) => Some(Self {
                id: signed_in.user_id.clone(),
                issuer: None,
            }),
            Caller::Account(id) => Some(Self {
                id: id.clone(),
                issuer: None,
            }),
            Caller::Outside(outside) => Some(Self {
                id: outside.subject.clone(),
                issuer: Some(outside.issuer.clone()),
            }),
            _ => None,
        }
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }
}

#[derive(Debug, Serialize)]
pub struct Run {
    pub id: String,
    pub agent: String,
    /// The number of the agents' version. A run stays on the one it started with.
    pub version: i32,
    pub status: String,
    #[serde(rename = "as")]
    pub run_as: RunAs,
    /// The user who started it.
    pub user_id: Option<String>,
    pub key_name: String,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

impl Run {
    /// What an app sees. How the agent works is for its developers.
    pub fn summary(&self) -> Value {
        json!({
            "id": self.id,
            "agent": self.agent,
            "status": self.status,
            "created_at": self.created_at,
            "finished_at": self.finished_at,
        })
    }
}

/// Everything about one run.
#[derive(Debug, Serialize)]
pub struct Details {
    #[serde(flatten)]
    pub run: Run,
    pub input: Value,
    pub output: Value,
    pub error: Option<String>,
    pub steps: Vec<Step>,
    pub approvals: Vec<Approval>,
}

#[derive(Debug, Serialize)]
pub struct Step {
    pub name: String,
    /// `step`, `sleep` or `approval`.
    pub kind: &'static str,
    pub status: EntryStatus,
    pub tries: u32,
    pub error: Option<String>,
    /// When a sleep ends, or a failed step is tried again.
    pub wake_at: Option<Timestamp>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Approval {
    pub name: String,
    /// What the agent wants to do.
    pub details: Value,
    /// Null until someone decides.
    pub approved: Option<bool>,
    pub reason: Option<String>,
    /// The key or the person that sent the decision.
    pub decided_by: Option<String>,
}

/// Something that a run waits for a person to decide.
#[derive(Debug, Serialize)]
pub struct Waiting {
    pub run: String,
    pub agent: String,
    pub approval: String,
}

/// What to list. Everything is optional.
#[derive(Debug, Default)]
pub struct Filter {
    pub id: Option<String>,
    pub agent: Option<String>,
    pub status: Option<workflow::Status>,
    /// Only those that this user started.
    pub starter: Option<Starter>,
    /// Only runs that started before this one.
    pub before: Option<RunId>,
    pub limit: i64,
}

/// Start the agent `name` with `caller`'s permissions, unless there is a run for the same `once`. Returns the run and
/// whether it's new. It runs in a worker, so this returns at once.
pub async fn start(
    key: &ApiKey,
    caller: &Caller,
    name: &str,
    input: Value,
    once: Option<&str>,
) -> laravel::Result<(RunId, bool)> {
    if input.to_string().len() > MAX_VALUE {
        return Err(ApiError::build(
            ErrorCode::BodyTooLarge,
            "The input is larger than 1 MB.",
            "Save the data in a table first, and send its ID.",
        ));
    }
    let project_id = key.project_id;
    let starter = Starter::of(caller);
    let once = once.map(|once| Once::new(caller, once, name, &input)).transpose()?;

    db::transaction(async |tx| {
        let project = lock_ready_project(tx, project_id).await?;
        if let Some(once) = &once
            && let Some(run) = once.find(tx, project_id).await?
        {
            return Ok((run, false));
        }
        let (version, agent) = agent_of(&project, name).await?.ok_or_else(|| no_agent(name))?;
        check_may_start(key, starter.as_ref(), &agent)?;
        let run = save(tx, &version, &agent, caller, &key.name, input, once.as_ref()).await?;

        Ok((run, true))
    })
    .await
}

/// Start the agent of a job, in the transaction that ends the job. `is_approved` says that a person lets this agent skip
/// policies for whoever caused the job.
pub(super) async fn start_for_job(
    tx: &mut Transaction<'_>,
    project: &Project,
    caller: &Caller,
    job: &Work,
    input: Value,
    is_approved: bool,
) -> laravel::Result<RunId> {
    let (version, agent) = agent_of(project, &job.name).await?.ok_or_else(|| no_agent(&job.name))?;
    if !is_approved {
        refuse_more_power(caller, &agent)?;
    }

    save(tx, &version, &agent, caller, &format!("job {}", job.id), input, None).await
}

/// Save a run that may start. Fails when the project or the user has too many already.
async fn save(
    tx: &mut Transaction<'_>,
    version: &AgentVersion,
    agent: &AgentInfo,
    caller: &Caller,
    key_name: &str,
    input: Value,
    once: Option<&Once>,
) -> laravel::Result<RunId> {
    let project_id = version.project_id;
    let starter = Starter::of(caller);
    let (saved_as, caller) = match caller {
        Caller::Service => ("service", Caller::Service),
        // Signing out or a new session doesn't stop a run, so it only keeps who they are...
        Caller::SignedIn(signed_in) => ("user", Caller::Account(signed_in.user_id.clone())),
        Caller::Account(_) | Caller::Outside(_) => ("user", caller.clone()),
        _ => ("public", Caller::Anonymous),
    };
    refuse_when_busy(project_id).await?;
    kept_space::check(project_id).await?;
    kept_space::count(project_id, input.to_string().len()).await?;
    if let Some(starter) = &starter {
        refuse_when_user_is_busy(project_id, starter).await?;
    }

    let id = RunAgent {
        project_id,
        version_id: version.id,
        agent: agent.name.clone(),
        caller,
        skips_policies: agent.skips_policies,
        input,
    }
    .start()
    .attribute("project", project_id.to_string())
    .await?;
    tx.query(
        "INSERT INTO runs (id, project_id, agent_version_id, version, agent, caller, key_name, created_at, user_id,
             user_issuer, idempotency_key, request_hash)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(id.to_string())
    .bind(project_id)
    .bind(version.id)
    .bind(version.number.unwrap_or_default())
    .bind(agent.name.as_str())
    .bind(saved_as)
    .bind(key_name)
    .bind(Timestamp::from(laravel::now()))
    .bind(starter.as_ref().map(|starter| starter.id.clone()))
    .bind(starter.as_ref().and_then(|starter| starter.issuer.clone()))
    .bind(once.map(|once| once.key.clone()))
    .bind(once.map(|once| once.request.clone()))
    .insert()
    .await?;

    Ok(id)
}

/// An `Idempotency-Key`, as hashes. Everyone has their own, so nobody finds the run of someone else with it.
struct Once {
    key: String,
    /// What it was sent with.
    request: String,
}

impl Once {
    fn new(caller: &Caller, key: &str, name: &str, input: &Value) -> laravel::Result<Self> {
        let who = match (caller, Starter::of(caller)) {
            (_, Some(Starter { id, issuer })) => json!([id, issuer]),
            // Everyone has the same public key, and could guess a short one...
            (Caller::Anonymous, None) if key.len() < MIN_PUBLIC_KEY => {
                return Err(ApiError::build(
                    ErrorCode::InvalidRequest,
                    "This `Idempotency-Key` is too easy to guess for an app without signed-in users.",
                    "Use a random one of at least 16 characters, such as a UUID.",
                ));
            }
            (Caller::Anonymous, None) => json!("public"),
            _ => json!("service"),
        };
        let hash = |parts: Value| hex::encode(Sha256::digest(parts.to_string()));

        Ok(Self {
            key: hash(json!([who, key])),
            request: hash(json!([name, input])),
        })
    }

    async fn find(&self, tx: &mut Transaction<'_>, project_id: u64) -> laravel::Result<Option<RunId>> {
        // Two requests with the same key can come at the same moment...
        tx.query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))::text")
            .bind(self.key.as_str())
            .select_one()
            .await?;
        let found = tx
            .query("SELECT id, request_hash FROM runs WHERE project_id = $1 AND idempotency_key = $2")
            .bind(project_id)
            .bind(self.key.as_str())
            .select()
            .await?;
        let Some(row) = found.first() else {
            return Ok(None);
        };
        if row.try_get::<Option<String>>("request_hash")?.as_ref() != Some(&self.request) {
            return Err(project_jobs::key_used_before());
        }

        Ok(Some(row.try_get::<String>("id")?.parse()?))
    }
}

/// Wait until nobody changes the project, and keep it from being deleted until the transaction ends.
pub(super) async fn lock_ready_project(tx: &mut Transaction<'_>, project_id: u64) -> laravel::Result<Project> {
    tx.query("SELECT id FROM projects WHERE id = $1 FOR SHARE")
        .bind(project_id)
        .scalar::<u64>()
        .await?;

    ready_project(project_id).await
}

/// The project's agent with this name, and the version that has it.
pub(super) async fn agent_of(project: &Project, name: &str) -> laravel::Result<Option<(AgentVersion, AgentInfo)>> {
    let version = match project.agent_version_id {
        Some(id) => AgentVersion::find(id).await?,
        None => None,
    };

    Ok(version.and_then(|version| {
        let agent = version.agents.iter().find(|agent| agent.name == name).cloned()?;

        Some((version, agent))
    }))
}

fn no_agent(name: &str) -> laravel::Error {
    ApiError::build(
        ErrorCode::NotFound,
        format!("This project has no agent `{}`.", clean(name)),
        "`stacship agents` lists the deployed agents. A new one needs `stacship deploy` first.",
    )
}

/// An agent can start every other one, but not get more than it has itself: one that reaches everything, and that whoever
/// started this run couldn't start, wasn't approved for them.
pub(super) fn refuse_more_power(caller: &Caller, agent: &AgentInfo) -> laravel::Result<()> {
    let may_start = match caller {
        Caller::Service => true,
        Caller::Anonymous => agent.public,
        _ => agent.public || agent.signed_in,
    };
    if may_start || !agent.skips_policies {
        return Ok(());
    }

    Err(ApiError::build(
        ErrorCode::PermissionDenied,
        format!(
            "`{}` skips policies, and whoever starts it here doesn't have that permission.",
            agent.name
        ),
        "Start it on a server with a secret key or with `[changes]`, which a person approves. Or leave out \
         `skip_policies`, so that it gets the permissions of whoever starts it.",
    ))
}

/// Whom an agent is for is written above it. A secret key opens every agent, but not for the user it's sent along with.
fn check_may_start(key: &ApiKey, starter: Option<&Starter>, agent: &AgentInfo) -> laravel::Result<()> {
    let name = &agent.name;
    let (message, fix) = match starter {
        Some(_) if agent.public || agent.signed_in => return Ok(()),
        None if agent.public || key.kind == KeyKind::Secret => return Ok(()),
        Some(_) => (
            format!("A signed-in user can't start `{name}`."),
            "Start it on a server with a secret key and without the user's token. If every signed-in user may start it, \
             write `#[stacship::agent(signed_in)]` above it and deploy.",
        ),
        None if agent.signed_in => (
            format!("Only signed-in users can start `{name}`."),
            "Send the user's access token in `Authorization`, next to the key in `apikey`.",
        ),
        None => (
            format!("A public key can't start `{name}`."),
            "Start it on a server with a secret key. If anyone may start it, write `#[stacship::agent(public)]` above it \
             and deploy, or `#[stacship::agent(signed_in)]` for signed-in users only.",
        ),
    };

    Err(ApiError::build(ErrorCode::PermissionDenied, message, fix))
}

async fn ready_project(project_id: u64) -> laravel::Result<Project> {
    let project = Project::find_or_fail(project_id).await?;
    projects::check_ready(&project)?;

    Ok(project)
}

/// So that one user can't take the whole project's turns.
async fn refuse_when_user_is_busy(project_id: u64, starter: &Starter) -> laravel::Result<()> {
    let Starter { id, issuer } = starter;
    let unfinished = db::query!(
        "SELECT count(*) FROM runs r JOIN workflow_runs w ON w.id = r.id
         WHERE r.project_id = {project_id} AND r.user_id = {id} AND r.user_issuer IS NOT DISTINCT FROM {issuer}
             AND w.finished_at IS NULL"
    )
    .scalar::<i64>()
    .await?
    .unwrap_or_default();
    if unfinished < MAX_FOR_USER {
        return Ok(());
    }

    Err(ApiError::build(
        ErrorCode::RateLimited,
        format!("This user has {MAX_FOR_USER} runs that haven't ended."),
        "Wait until one has, or cancel one with `POST /api/v1/runs/{run}/cancel`.",
    )
    .with_header("Retry-After", "10"))
}

/// Each run that waits for its turn costs the worker a little, so there can't be any number of them.
async fn refuse_when_busy(project_id: u64) -> laravel::Result<()> {
    let soon = Timestamp::from(laravel::now() + 30.seconds());
    let busy = db::query!(
        "SELECT count(*) FROM runs r JOIN workflow_runs w ON w.id = r.id WHERE r.project_id = {project_id}
         AND (w.status IN ('pending', 'running') OR (w.status = 'waiting' AND w.wake_at < {soon}))"
    )
    .scalar::<i64>()
    .await?
    .unwrap_or_default();
    if busy < MAX_BUSY {
        return Ok(());
    }

    Err(ApiError::build(
        ErrorCode::RateLimited,
        format!("{MAX_BUSY} runs of this project are already active or waiting for their turn."),
        "Wait until some have finished. `GET /api/v1/runs` lists them.",
    )
    .with_header("Retry-After", "10"))
}

fn read(row: &db::Row) -> laravel::Result<Run> {
    Ok(Run {
        id: row.try_get("id")?,
        agent: row.try_get("agent")?,
        version: row.try_get("version")?,
        status: row.try_get("status")?,
        run_as: match row.try_get::<String>("caller")?.as_str() {
            "service" => RunAs::Service,
            "user" => RunAs::User,
            _ => RunAs::Public,
        },
        user_id: row.try_get("user_id")?,
        key_name: row.try_get("key_name")?,
        created_at: row.try_get("created_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

/// The newest runs first, and whether there are more.
pub async fn list(project_id: u64, filter: &Filter) -> laravel::Result<(Vec<Run>, bool)> {
    let Filter { id, agent, .. } = filter;
    let starter = filter.starter.as_ref();
    let (user, issuer) = (starter.map(|it| &it.id), starter.and_then(|it| it.issuer.as_ref()));
    let before = filter.before.map(|run| run.to_string());
    let status = filter.status.map(|status| status.as_str().to_owned());
    let more = filter.limit + 1;
    // A run whose workflow is missing was saved just before its server stopped...
    let starting = Timestamp::from(laravel::now() - 1.minutes());
    // IDs start with the time they were made...
    let rows = db::query!(
        "SELECT * FROM (
             SELECT r.*, w.finished_at,
                 coalesce(w.status, CASE WHEN r.created_at > {starting} THEN 'pending' ELSE 'failed' END) AS status
             FROM runs r LEFT JOIN workflow_runs w ON w.id = r.id
             WHERE r.project_id = {project_id} AND ({id}::text IS NULL OR r.id = {id})
                 AND ({user}::text IS NULL OR (r.user_id = {user} AND r.user_issuer IS NOT DISTINCT FROM {issuer}))
                 AND ({agent}::text IS NULL OR r.agent = {agent}) AND ({before}::text IS NULL OR r.id < {before})
         ) r WHERE {status}::text IS NULL OR status = {status} ORDER BY id DESC LIMIT {more}"
    )
    .select()
    .await?;
    let limit = usize::try_from(filter.limit)?;
    let runs = rows.iter().take(limit).map(read).collect::<Result<_, _>>()?;

    Ok((runs, rows.len() > limit))
}

/// The project's run with this ID.
pub async fn find(project_id: u64, id: &str) -> laravel::Result<Details> {
    details(find_one(project_id, None, id).await?).await
}

/// The runs with these IDs, of any project. Whoever calls this has checked whose they are.
pub(super) async fn find_all(ids: &[&str]) -> laravel::Result<Vec<Run>> {
    let ids = ids.join(",");
    let starting = Timestamp::from(laravel::now() - 1.minutes());
    db::query!(
        "SELECT r.*, w.finished_at,
             coalesce(w.status, CASE WHEN r.created_at > {starting} THEN 'pending' ELSE 'failed' END) AS status
         FROM runs r LEFT JOIN workflow_runs w ON w.id = r.id WHERE r.id = ANY (string_to_array({ids}, ','))"
    )
    .select()
    .await?
    .iter()
    .map(read)
    .collect()
}

/// The run with this ID, if `caller` may see it: a user their own, and a public key what public keys could have started.
pub async fn find_for(project_id: u64, caller: &Caller, id: &str) -> laravel::Result<Run> {
    let run = find_one(project_id, Starter::of(caller), id).await?;
    if *caller == Caller::Anonymous && run.run_as != RunAs::Public {
        return Err(ApiError::build(
            ErrorCode::NotFound,
            "This key can't see a run with this ID.",
            "Send the token of the user who started it as well, or read it on a server with a secret key.",
        ));
    }

    Ok(run)
}

async fn find_one(project_id: u64, starter: Option<Starter>, id: &str) -> laravel::Result<Run> {
    let only = Filter {
        id: Some(clean(id)),
        starter,
        limit: 1,
        ..Filter::default()
    };

    list(project_id, &only).await?.0.pop().ok_or_else(|| {
        ApiError::build(
            ErrorCode::NotFound,
            "This project has no run with this ID.",
            "`GET /api/v1/runs` lists the runs. The details of a run are kept for at most 30 days after it ends.",
        )
    })
}

/// Everything about a run that [`find_for`] found.
pub async fn details(run: Run) -> laravel::Result<Details> {
    let id = &run.id;
    let input = db::query!("SELECT input FROM workflow_runs WHERE id = {id}")
        .scalar::<String>()
        .await?;
    let mut started: Value = input
        .map(|input| serde_json::from_str(&input))
        .transpose()?
        .unwrap_or_default();
    let approvals = approvals(id).await?;
    let Some(workflow) = workflow::find(id.parse()?).await? else {
        let lost = run.status == "failed";
        return Ok(Details {
            run,
            input: Value::Null,
            output: Value::Null,
            error: lost.then(|| "the server stopped before this run started. Start it again".into()),
            steps: Vec::new(),
            approvals,
        });
    };

    Ok(Details {
        run,
        input: started["input"].take(),
        output: workflow.output()?.unwrap_or_default(),
        error: workflow.error().map(Into::into),
        steps: workflow.steps().iter().filter_map(step).collect(),
        approvals,
    })
}

/// A step as its developer named it, or `None` for those that StacShip added.
fn step(step: &workflow::StepInfo) -> Option<Step> {
    let approval = step.name().split_once(".approvals.").map(|(_, name)| name);
    let (kind, name) = match step.kind() {
        Kind::Step => ("step", step.name()),
        Kind::Sleep => ("sleep", step.name()),
        _ => ("approval", approval?),
    };

    (!name.starts_with(RESERVED)).then(|| Step {
        name: name.into(),
        kind,
        status: step.status(),
        tries: step.tries(),
        error: step.error().map(Into::into),
        wake_at: step.wake_at().filter(|_| step.status() == EntryStatus::Pending),
        started_at: step.started_at(),
        finished_at: step.finished_at(),
    })
}

async fn approvals(run: &str) -> laravel::Result<Vec<Approval>> {
    let (asked, decided) = (run_events::APPROVAL_ASKED, run_events::APPROVAL_DECIDED);
    let events = db::query!(
        "SELECT kind, data FROM run_events WHERE run_id = {run} AND kind IN ({asked}, {decided}) ORDER BY id"
    )
    .select()
    .await?;
    let mut approvals: Vec<Approval> = Vec::new();
    for event in events {
        let mut data: Value = serde_json::from_str(&event.try_get::<String>("data")?)?;
        let name = data["name"].as_str().unwrap_or_default().to_owned();
        let known = approvals.iter_mut().find(|approval| approval.name == name);
        match (known, event.try_get::<String>("kind")? == decided) {
            (Some(approval), true) => {
                approval.approved = data["approved"].as_bool();
                approval.reason = data["reason"].as_str().map(Into::into);
                approval.decided_by = data["by"].as_str().map(Into::into);
            }
            // Asked again, because the worker stopped right after asking...
            (Some(_), false) | (None, true) => {}
            (None, false) => approvals.push(Approval {
                name,
                details: data["details"].take(),
                approved: None,
                reason: None,
                decided_by: None,
            }),
        }
    }

    Ok(approvals)
}

/// What the project's agents wait for people to decide, oldest first.
pub async fn waiting_for_people(project_id: u64) -> laravel::Result<Vec<Waiting>> {
    let rows = db::query!(
        "SELECT r.id, r.agent, substr(t.token, length(p.prefix) + 1) AS approval
         FROM runs r JOIN workflow_runs w ON w.id = r.id JOIN workflow_waits t ON t.run_id = r.id
         CROSS JOIN LATERAL (SELECT 'runs.' || r.id || '.approvals.' AS prefix) p
         WHERE r.project_id = {project_id} AND w.finished_at IS NULL AND t.resumed_at IS NULL
             AND starts_with(t.token, p.prefix)
         ORDER BY r.id"
    )
    .select()
    .await?;

    rows.iter()
        .map(|row| {
            Ok(Waiting {
                run: row.try_get("id")?,
                agent: row.try_get("agent")?,
                approval: row.try_get("approval")?,
            })
        })
        .collect()
}

fn conflict(message: impl Into<String>, fix: &'static str) -> laravel::Error {
    ApiError::build(ErrorCode::RunConflict, message.into(), fix)
}

/// Stop a run. A step that is running finishes first, and nothing starts after it.
pub async fn cancel(project_id: u64, run: &Run, cancelled_by: &str) -> laravel::Result<()> {
    let cancelled = db::transaction(async |_| {
        let cancelled = workflow::cancel(run.id.parse()?)
            .reason(format!("Cancelled {cancelled_by}."))
            .await?;
        if cancelled {
            let summary = format!("Cancelled the run {} of {}", run.id, run.agent);
            audit::on_project_by_person(project_id, "run.cancelled", summary).await?;
        }

        Ok(cancelled)
    })
    .await?;
    // Asking twice is fine...
    if cancelled || run.status == "cancelled" {
        return Ok(());
    }

    Err(conflict(
        "This run has already ended.",
        "Only a run that hasn't ended can be cancelled.",
    ))
}

/// Continue a failed run with the step that failed. Finished steps aren't repeated.
pub async fn retry(project_id: u64, run: &Run) -> laravel::Result<()> {
    let id: RunId = run.id.parse()?;
    if run.status != "failed" || workflow::find(id).await?.is_none() {
        return Err(conflict(
            "Only a failed run can be tried again, and this one can't.",
            "Start a new run.",
        ));
    }
    let still_there =
        db::query!("SELECT EXISTS (SELECT FROM runs WHERE id = {run.id} AND agent_version_id IS NOT NULL)")
            .scalar::<bool>()
            .await?;
    if still_there != Some(true) {
        return Err(conflict(
            format!("Version {} of the agents was removed.", run.version),
            "Start a new run, which uses the current version.",
        ));
    }
    ready_project(project_id).await?;
    refuse_when_busy(project_id).await?;
    kept_space::check(project_id).await?;

    db::transaction(async |_| {
        step_answers::forget_failures(id).await?;
        if !workflow::retry(id).await? {
            return Err(conflict(
                "Someone else has already done this.",
                "Look at the run again.",
            ));
        }
        let summary = format!("Tried the run {id} of {} again", run.agent);

        audit::on_project_by_person(project_id, "run.retried", summary).await
    })
    .await
}

/// Answer what the agent asked a person. Whoever calls this has checked that they may.
pub async fn decide(
    project_id: u64,
    run: &Run,
    name: &str,
    decision: Decision,
    decided_by: &str,
) -> laravel::Result<()> {
    let id: RunId = run.id.parse()?;
    let token = approval_token(id, name);
    let approved = matches!(decision, Decision::Approved);
    let decision = match decision {
        Decision::Rejected { reason } => Decision::Rejected { reason: clean(&reason) },
        decision => decision,
    };
    if workflow::waiting_for(&token).await?.is_none() {
        return Err(conflict(
            format!("This run isn't waiting for `{}`.", clean(name)),
            "`GET /api/v1/runs/{id}` says what it waits for.",
        ));
    }
    // Two people can decide at the same moment. The first one counts, and may repeat it...
    let step = format!("{id}:{RESERVED}decide {name}");
    step_answers::save(&step, "approved", &approved).await?;
    if step_answers::find::<bool>(&step, "approved").await? != Some(approved) {
        return Err(conflict(
            format!("Someone else has already decided about `{name}`."),
            "Look at the run again.",
        ));
    }

    let reason = match &decision {
        Decision::Rejected { reason } => Some(reason.clone()),
        Decision::Approved => None,
    };
    let event = json!({ "name": name, "approved": approved, "reason": reason, "by": decided_by });
    db::transaction(async |_| {
        run_events::record(id, run_events::APPROVAL_DECIDED, &event).await?;
        if workflow::resume(token, decision).await? == Resumed::NotFound {
            return Err(conflict("The run has just ended.", "Look at the run again."));
        }
        let decided = if approved { "Approved" } else { "Rejected" };
        let summary = format!("{decided} “{name}” for the run {id} of {}", run.agent);

        audit::on_project(project_id, "run.decided", summary).await
    })
    .await
}

/// Stop every run of a project that is being deleted.
pub async fn cancel_all(project_id: u64) -> laravel::Result<()> {
    cancel_unfinished(project_id, None, "The project is being deleted.").await
}

/// Stop what a user started, because they were blocked or deleted.
pub(super) async fn cancel_of_user(project_id: u64, user_id: &str) -> laravel::Result<()> {
    let user_id = user_id.to_lowercase();
    project_jobs::cancel_of_user(project_id, &user_id).await?;

    cancel_unfinished(
        project_id,
        Some(&user_id),
        "The user who started it was blocked or deleted.",
    )
    .await
}

async fn cancel_unfinished(project_id: u64, user_id: Option<&str>, reason: &str) -> laravel::Result<()> {
    let unfinished = db::query!(
        "SELECT r.id FROM runs r JOIN workflow_runs w ON w.id = r.id
         WHERE r.project_id = {project_id} AND ({user_id}::text IS NULL OR r.user_id = {user_id})
             AND w.finished_at IS NULL"
    )
    .select()
    .await?;
    for run in unfinished {
        let id: RunId = run.try_get::<String>("id")?.parse()?;
        workflow::cancel(id).reason(reason).await?;
    }

    Ok(())
}

/// Remove everything about a project's runs, including what the workflows keep.
pub async fn remove_all(project_id: u64) -> laravel::Result<()> {
    let runs = db::query!("SELECT id FROM runs WHERE project_id = {project_id}")
        .select()
        .await?;

    remove(&runs).await
}

/// Remove runs of one project that ended before `old`. Returns how many.
pub(super) async fn remove_older(project_id: u64, old: Timestamp) -> laravel::Result<u64> {
    let runs = db::query!(
        "SELECT r.id FROM runs r JOIN workflow_runs w ON w.id = r.id
         WHERE r.project_id = {project_id} AND w.finished_at < {old}"
    )
    .select()
    .await?;
    remove(&runs).await?;

    Ok(runs.len() as u64)
}

async fn remove(runs: &[Row]) -> laravel::Result<()> {
    for some in runs.chunks(REMOVED_AT_ONCE) {
        let ids = some
            .iter()
            .map(|row| row.try_get("id"))
            .collect::<Result<Vec<String>, _>>()?;
        let ids = serde_json::to_string(&ids)?;
        db::transaction(async |tx| {
            for (table, column) in [
                ("workflow_steps", "run_id"),
                ("workflow_waits", "run_id"),
                ("workflow_resumes", "run_id"),
                ("workflow_attributes", "run_id"),
                ("workflow_runs", "id"),
                ("step_answers", "run_id"),
                ("run_events", "run_id"),
                ("runs", "id"),
            ] {
                tx.query(db::AssertSqlSafe(format!(
                    "DELETE FROM {table} WHERE {column} IN (SELECT json_array_elements_text($1::text::json))"
                )))
                .bind(ids.as_str())
                .delete()
                .await?;
            }

            Ok(())
        })
        .await?;
    }

    Ok(())
}

/// Remove what belongs to runs that `workflow:prune` removed, and old versions that no run uses.
/// Returns how many runs and versions that were.
pub async fn prune() -> laravel::Result<(u64, u64)> {
    // The columns filled in by Postgres aren't in UTC, so this is more than a day everywhere...
    let old = Timestamp::from(laravel::now() - 48.hours());
    let runs = db::query!(
        "DELETE FROM runs r WHERE created_at < {old} AND NOT EXISTS (SELECT FROM workflow_runs w WHERE w.id = r.id)"
    )
    .delete()
    .await?;
    db::query!(
        "DELETE FROM step_answers a WHERE created_at < {old} AND NOT EXISTS (SELECT FROM runs r WHERE r.id = a.run_id)"
    )
    .delete()
    .await?;
    db::query!(
        "DELETE FROM run_events e WHERE created_at < {old} AND NOT EXISTS (SELECT FROM runs r WHERE r.id = e.run_id)"
    )
    .delete()
    .await?;
    Ok((runs, prune_versions(None).await?))
}

/// Remove old versions of agents that no run uses, of one project or of all. Returns how many.
pub(super) async fn prune_versions(project_id: Option<u64>) -> laravel::Result<u64> {
    let removed = db::query!(
        "DELETE FROM agent_versions v WHERE ({project_id}::bigint IS NULL OR v.project_id = {project_id})
         AND number <= (SELECT max(n.number) FROM agent_versions n
             WHERE n.project_id = v.project_id) - {KEPT_VERSIONS}
         AND NOT EXISTS (SELECT FROM projects p WHERE p.agent_version_id = v.id)
         AND NOT EXISTS (SELECT FROM runs r LEFT JOIN workflow_runs w ON w.id = r.id
             WHERE r.agent_version_id = v.id AND w.finished_at IS NULL)"
    )
    .delete()
    .await?;

    Ok(removed)
}
