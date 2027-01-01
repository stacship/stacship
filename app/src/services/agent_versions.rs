//! The versions of a project's agents. A version is one compiled file, and at most one of them is active.
//!
//! A file is uploaded, checked by a worker, and becomes active at the end of a deploy or by going back to it.

use std::collections::BTreeMap;
use std::fmt;

use laravel::db;
use laravel::time::Timestamp;
use sha2::{Digest, Sha256};
use stacship_runtime::protocol::AgentInfo;
use stacship_runtime::{Limits, Runtime};

use super::audit;
use super::change_settings::{Changes, approvals};
use super::deploys::Plan;
use super::kept_space;
use crate::errors::{ApiError, ErrorCode};
use crate::jobs::CheckAgents;
use crate::models::{AgentVersion, AgentVersionStatus, Project};

const MAX_FILE: usize = 10_000_000;
const MAX_AGENTS: usize = 100;
const MAX_NAME: usize = 60;
/// Of what one agent says about itself, as JSON.
const MAX_INFO: usize = 100_000;
/// How many files without a deploy are kept, for plans and for deploys that wait.
const UNUSED_FILES: i64 = 5;

/// Save a file and have it checked. One that is already known isn't saved again.
pub async fn upload(project: &Project, key_name: &str, sha256: &str, wasm: &[u8]) -> laravel::Result<AgentVersion> {
    if wasm.len() > MAX_FILE {
        return Err(ApiError::build(
            ErrorCode::BodyTooLarge,
            format!("The agents can have {} MB at most.", MAX_FILE / 1_000_000),
            "Remove large crates and data from agents/.",
        ));
    }
    if hex::encode(Sha256::digest(wasm)) != sha256 {
        return Err(ApiError::build(
            ErrorCode::InvalidBody,
            "The file isn't the one that the address names.",
            "Put the SHA-256 of the file into the address, as 64 lowercase hex digits, and send the file as it is.",
        ));
    }

    let (project_id, size) = (project.id, i32::try_from(wasm.len())?);
    let is_known = find(project_id, sha256).await?.is_some();
    if !is_known {
        kept_space::check(project_id).await?;
    }
    let (checking, ready) = (AgentVersionStatus::Checking, AgentVersionStatus::Ready);
    // The columns are in UTC, which `now()` in SQL isn't...
    let now = Timestamp::from(laravel::now());
    let id = db::transaction(async |tx| {
        let id = tx
            .query(
                "INSERT INTO agent_versions (project_id, sha256, size, status, agents, key_name, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, '[]', $5, $7, $7)
                 ON CONFLICT (project_id, sha256) DO UPDATE SET updated_at = $7, problem = NULL,
                     status = CASE agent_versions.status WHEN $6 THEN $6 ELSE excluded.status END
                 RETURNING id",
            )
            .bind(project_id)
            .bind(sha256)
            .bind(size)
            .bind(checking)
            .bind(key_name)
            .bind(ready)
            .bind(now)
            .scalar::<u64>()
            .await?
            .ok_or_else(|| laravel::Error::msg("the version wasn't saved"))?;
        tx.query("INSERT INTO agent_files (agent_version_id, wasm) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(id)
            .bind(wasm)
            .insert()
            .await?;
        // A plan needs its file only for a moment, but a deploy may wait for days...
        tx.query(
            "DELETE FROM agent_versions v WHERE project_id = $1 AND number IS NULL AND id <> $2
             AND id NOT IN (SELECT id FROM agent_versions WHERE project_id = $1 AND number IS NULL
                 ORDER BY updated_at DESC, id DESC LIMIT $3)
             AND NOT EXISTS (SELECT FROM deploys d WHERE d.project_id = $1 AND d.status = 'waiting'
                 AND d.files ->> 'agents' = v.sha256)",
        )
        .bind(project_id)
        .bind(id)
        .bind(UNUSED_FILES)
        .delete()
        .await?;

        Ok(id)
    })
    .await?;

    if !is_known {
        kept_space::count(project_id, wasm.len()).await?;
    }

    let version = AgentVersion::find_or_fail(id).await?;
    if version.status == checking {
        CheckAgents { version_id: id }.dispatch().await?;
    }

    Ok(version)
}

pub async fn find(project_id: u64, sha256: &str) -> laravel::Result<Option<AgentVersion>> {
    AgentVersion::query()
        .filter(AgentVersion::project_id.eq(project_id) & AgentVersion::sha256.eq(sha256))
        .first()
        .await
}

/// The versions that were deployed, newest first.
pub async fn deployed(project_id: u64) -> laravel::Result<Vec<AgentVersion>> {
    AgentVersion::query()
        .filter(AgentVersion::project_id.eq(project_id) & AgentVersion::number.is_not_null())
        .order_by(AgentVersion::number.desc())
        .limit(20)
        .get()
        .await
}

pub async fn active(project_id: u64) -> laravel::Result<Option<AgentVersion>> {
    match Project::find_or_fail(project_id).await?.agent_version_id {
        Some(id) => AgentVersion::find(id).await,
        None => Ok(None),
    }
}

/// The file of a version that may run.
pub async fn file(project_id: u64, version_id: u64) -> laravel::Result<Vec<u8>> {
    let ready = AgentVersionStatus::Ready;
    db::query!(
        "SELECT f.wasm FROM agent_files f JOIN agent_versions v ON v.id = f.agent_version_id
         WHERE v.id = {version_id} AND v.project_id = {project_id} AND v.status = {ready}"
    )
    .scalar::<Vec<u8>>()
    .await?
    .ok_or_else(|| {
        laravel::Error::msg(format!(
            "project {project_id} has no agent version {version_id} that can run"
        ))
    })
}

/// Ask the agents in an uploaded file what they are.
pub async fn check(version_id: u64) -> laravel::Result<()> {
    let wasm = db::query!("SELECT wasm FROM agent_files WHERE agent_version_id = {version_id}")
        .scalar::<Vec<u8>>()
        .await?;
    // Gone when newer files replaced it...
    let Some(wasm) = wasm else { return Ok(()) };
    // One at a time, so that many uploads can't use up the worker's memory...
    static CHECKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _turn = CHECKING.lock().await;
    let result = tokio::task::spawn_blocking(move || inspect(&wasm)).await?;

    finish_check(version_id, result).await
}

pub async fn finish_check(version_id: u64, result: Result<Vec<AgentInfo>, String>) -> laravel::Result<()> {
    let (status, agents, problem) = match result {
        Ok(agents) => (AgentVersionStatus::Ready, agents, None),
        Err(problem) => (AgentVersionStatus::Refused, Vec::new(), Some(problem)),
    };
    AgentVersion::query()
        .filter(AgentVersion::id.eq(version_id) & AgentVersion::status.eq(AgentVersionStatus::Checking))
        .update()
        .status(status)
        .agents(agents)
        .problem(problem)
        .await?;

    Ok(())
}

/// The file can come from anywhere, so nothing it says is taken for granted.
fn inspect(wasm: &[u8]) -> Result<Vec<AgentInfo>, String> {
    let mut agents = Runtime::new()
        .and_then(|runtime| runtime.load(wasm))
        .and_then(|package| {
            if package.names().count() > MAX_AGENTS {
                return Ok(Err(format!("it has more than {MAX_AGENTS} agents")));
            }
            package.describe(Limits::default()).map(Ok)
        })
        .map_err(|error| error.to_string())??;

    for agent in &agents {
        let fits = |letter: char| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_';
        if agent.name.is_empty() || agent.name.len() > MAX_NAME || !agent.name.chars().all(fits) {
            return Err(format!(
                "an agent's name has only a-z, 0-9 and _, and {MAX_NAME} characters at most"
            ));
        }
        let size = serde_json::to_string(agent).map_or(usize::MAX, |json| json.len());
        // Postgres can't store this character in a text...
        if size > MAX_INFO || format!("{agent:?}").contains("\\0") {
            return Err(format!(
                "the description or input of `{}` is too large or not text",
                agent.name
            ));
        }
    }
    agents.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(agents)
}

/// What a deploy or going back does to the agents.
#[derive(Default)]
pub struct Change {
    project_id: u64,
    from: Option<u64>,
    to: Option<u64>,
    pub plan: Plan,
}

impl Change {
    /// `wanted` is a file's SHA-256, or `None` for a project without agents.
    pub async fn to_file(project_id: u64, wanted: Option<&str>) -> laravel::Result<Self> {
        let next = match wanted {
            Some(sha256) => Some(ready(project_id, sha256).await?),
            None => None,
        };
        let active = active(project_id).await?;

        Ok(Self::between(project_id, active.as_ref(), next.as_ref()))
    }

    pub fn between(project_id: u64, active: Option<&AgentVersion>, next: Option<&AgentVersion>) -> Self {
        let (from, to) = (active.map(|version| version.id), next.map(|version| version.id));

        Self {
            project_id,
            from,
            to,
            plan: if from == to {
                Plan::default()
            } else {
                compare(
                    active.map_or(&[], |version| &version.agents),
                    next.map(|version| &version.agents[..]),
                )
            },
        }
    }

    /// The version that the project has afterwards, or `None` for no agents.
    pub(super) fn version(&self) -> Option<u64> {
        self.to
    }

    /// Runs that already started stay on their version.
    pub async fn activate(&self) -> laravel::Result<()> {
        let Self {
            project_id, from, to, ..
        } = *self;
        if from == to {
            return Ok(());
        }
        db::transaction(async |tx| {
            // Also makes others wait, so no number is given twice...
            let changed = tx
                .query(
                    "UPDATE projects SET agent_version_id = $1
                     WHERE id = $2 AND agent_version_id IS NOT DISTINCT FROM $3",
                )
                .bind(to)
                .bind(project_id)
                .bind(from)
                .update()
                .await?;
            if changed == 0 {
                return Err(ApiError::build(
                    ErrorCode::WriteConflict,
                    "Someone else changed the project's agents at the same time, so they stay as they are.",
                    "Try again.",
                ));
            }
            if let Some(to) = to {
                tx.query(
                    "UPDATE agent_versions SET deployed_at = $3, number = coalesce(number,
                         (SELECT coalesce(max(number), 0) + 1 FROM agent_versions WHERE project_id = $1))
                     WHERE id = $2",
                )
                .bind(project_id)
                .bind(to)
                .bind(Timestamp::from(laravel::now()))
                .update()
                .await?;
            }

            Ok(())
        })
        .await
    }
}

async fn ready(project_id: u64, sha256: &str) -> laravel::Result<AgentVersion> {
    let version = find(project_id, sha256).await?;
    let (message, fix) = match version {
        Some(version) if version.status == AgentVersionStatus::Ready => return Ok(version),
        Some(AgentVersion {
            problem: Some(problem), ..
        }) => (
            format!("StacShip can't run these agents: {problem}."),
            "Correct the agents and deploy again.",
        ),
        Some(_) => (
            "The agents are still being checked.".into(),
            "Try again in a moment. `GET /api/v1/agents/files/{sha256}` says when they're ready.",
        ),
        None => (
            "There is no uploaded file with this SHA-256.".into(),
            "Send it to `PUT /api/v1/agents/files/{sha256}` first. `stacship deploy` does that.",
        ),
    };

    Err(ApiError::build(ErrorCode::AgentsNotReady, message, fix))
}

/// What going to another version would do, with all that a person has to agree to.
pub fn going_to(project: &Project, active: Option<&AgentVersion>, target: &AgentVersion) -> Change {
    let mut change = Change::between(project.id, active, Some(target));
    let changes = Changes::of(project);
    let agents = active.map_or(&[][..], |version| &version.agents);
    change
        .plan
        .needs_approval
        .extend(approvals((&changes, agents), (&changes, &target.agents)));

    change
}

/// Go back to version `number`, or to the one before the active version. This changes no tables or policies.
///
/// Only a `person` can bring back an agent that would need their approval.
pub async fn roll_back(project_id: u64, number: Option<i32>, person: bool) -> laravel::Result<(AgentVersion, Plan)> {
    let active = active(project_id).await?;
    let versions = AgentVersion::query()
        .filter(AgentVersion::project_id.eq(project_id) & AgentVersion::number.is_not_null())
        .order_by(AgentVersion::number.desc())
        .get()
        .await?;
    let before = active.as_ref().and_then(|version| version.number).unwrap_or(i32::MAX);
    let target = versions.into_iter().find(|version| match number {
        Some(number) => version.number == Some(number),
        None => version.number.is_some_and(|number| number < before),
    });
    let Some(target) = target else {
        return Err(ApiError::build(
            ErrorCode::NotFound,
            match number {
                Some(number) => format!("There is no version {number} of the agents."),
                None => "There is no earlier version of the agents.".into(),
            },
            "`stacship agents` lists the versions.",
        ));
    };

    let change = going_to(&Project::find_or_fail(project_id).await?, active.as_ref(), &target);
    if !person && !change.plan.needs_approval.is_empty() {
        return Err(ApiError::build(
            ErrorCode::PermissionDenied,
            format!("{}.", change.plan.needs_approval.join(". ")),
            "An owner or admin can go back to this version on the project's Agents page.",
        ));
    }
    db::transaction(async |_| {
        change.activate().await?;
        let number = target.number.unwrap_or_default();

        audit::on_project(
            project_id,
            "agents.activated",
            format!("Went to version {number} of the agents"),
        )
        .await
    })
    .await?;

    Ok((target, change.plan))
}

/// Who can start an agent, from few to many.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Starters {
    Servers,
    SignedIn,
    Everyone,
}

impl Starters {
    fn of(agent: &AgentInfo) -> Self {
        if agent.public {
            Self::Everyone
        } else if agent.signed_in {
            Self::SignedIn
        } else {
            Self::Servers
        }
    }
}

impl fmt::Display for Starters {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Servers => "secret keys",
            Self::SignedIn => "signed-in users",
            Self::Everyone => "anyone with a public key",
        })
    }
}

fn compare(before: &[AgentInfo], after: Option<&[AgentInfo]>) -> Plan {
    let mut plan = Plan::default();
    plan.files.push(match after {
        Some(_) => "agents".into(),
        None => "agents (removed)".into(),
    });
    let after = after.unwrap_or_default();
    let old: BTreeMap<_, _> = before.iter().map(|agent| (&agent.name, agent)).collect();
    let mut replaced = Vec::new();

    for agent in after {
        let name = &agent.name;
        let old = old.get(name);
        match old {
            None => plan.changes.push(match Starters::of(agent) {
                Starters::Servers => format!("Adds agent {name}"),
                starters => format!("Adds agent {name}, which {starters} can start"),
            }),
            Some(old) => {
                replaced.push(name.as_str());
                if old.input != agent.input {
                    plan.changes.push(format!("Changes the input of agent {name}"));
                }
                let starters = Starters::of(agent);
                if Starters::of(old) != starters {
                    let only = if starters < Starters::of(old) { "only " } else { "" };
                    plan.changes.push(format!("Lets {only}{starters} start agent {name}"));
                }
                if old.skips_policies != agent.skips_policies {
                    plan.changes.push(if agent.skips_policies {
                        format!("Lets agent {name} skip policies")
                    } else {
                        format!("Makes agent {name} follow policies")
                    });
                }
            }
        }
        let starters = Starters::of(agent);
        let is_opened = starters > old.map_or(Starters::Servers, |old| Starters::of(old));
        if is_opened {
            plan.notes.push(format!(
                "Each run of {name} can use your model budget, and {starters} can start one"
            ));
        }
        let skips_now = old.is_none_or(|old| !old.skips_policies);
        if agent.skips_policies && starters != Starters::Servers && (is_opened || skips_now) {
            plan.needs_approval
                .push(format!("Agent {name} skips policies, and {starters} can start it"));
        }
    }
    if !replaced.is_empty() {
        plan.changes
            .push(format!("Replaces the code of {}", replaced.join(", ")));
    }
    for agent in before {
        if !after.iter().any(|new| new.name == agent.name) {
            plan.changes.push(format!("Removes agent {}", agent.name));
        }
    }

    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, public: bool, skips_policies: bool) -> AgentInfo {
        AgentInfo {
            name: name.into(),
            description: String::new(),
            public,
            signed_in: false,
            skips_policies,
            input: serde_json::Value::Null,
        }
    }

    #[test]
    fn opening_an_agent_to_everyone_needs_approval_once() {
        let open = [agent("a", true, true)];
        for before in [
            &[][..],
            &[agent("a", true, false)],
            &[agent("a", false, true)],
            &[agent("b", true, true)],
        ] {
            assert_eq!(compare(before, Some(&open)).needs_approval.len(), 1, "{before:?}");
        }
        assert!(compare(&open, Some(&open)).needs_approval.is_empty());
        for harmless in [agent("a", true, false), agent("a", false, true)] {
            assert!(compare(&[], Some(&[harmless])).needs_approval.is_empty());
        }
    }

    #[test]
    fn users_are_between_servers_and_everyone() {
        let for_users = |skips| AgentInfo {
            signed_in: true,
            ..agent("a", false, skips)
        };
        let plan = |before: &[AgentInfo], after| compare(before, Some(&[after]));

        let added = plan(&[], for_users(false));
        assert_eq!(added.changes, ["Adds agent a, which signed-in users can start"]);
        assert_eq!((added.notes.len(), added.needs_approval.len()), (1, 0));
        // Anyone who signs up could use every row...
        assert_eq!(plan(&[], for_users(true)).needs_approval.len(), 1);
        assert_eq!(plan(&[for_users(false)], for_users(true)).needs_approval.len(), 1);
        assert_eq!(plan(&[for_users(true)], agent("a", true, true)).needs_approval.len(), 1);

        let narrowed = plan(&[agent("a", true, true)], for_users(true));
        assert_eq!(narrowed.changes[0], "Lets only signed-in users start agent a");
        assert!(narrowed.needs_approval.is_empty() && narrowed.notes.is_empty());
    }

    #[test]
    fn a_plan_names_every_change() {
        let before = [agent("a", false, false), agent("b", true, false)];
        let after = [agent("a", true, false), agent("c", false, false)];
        assert_eq!(
            compare(&before, Some(&after)).changes,
            [
                "Lets anyone with a public key start agent a",
                "Adds agent c",
                "Replaces the code of a",
                "Removes agent b"
            ]
        );
        assert_eq!(compare(&before, None).files, ["agents (removed)"]);
    }
}
