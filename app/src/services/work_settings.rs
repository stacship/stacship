//! `[jobs]` of `stacship.toml`: work for the customer's own server, which StacShip calls, or for a worker of theirs, which
//! fetches it. Agents need no entry here.

use std::collections::BTreeMap;
use std::time::Duration;

use laravel::db;
use laravel::http::client::reqwest::Url;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use super::change_settings::Changes;
use super::deploys::Plan;
use super::live_settings::Live;
use super::outside_requests;
use crate::config::services::Jobs as Config;
use crate::errors::{ApiError, ErrorCode};
use crate::models::{AgentVersion, Project};

const MAX_JOBS: usize = 50;
const MAX_NAME: usize = 60;
const MAX_ATTEMPTS: u32 = 20;
const MAX_AT_ONCE: u32 = 1_000;
/// How long StacShip waits for the customer's server to answer.
const LONGEST_CALL: Duration = Duration::from_mins(5);
/// How long a worker may take before it has to say that it's still there.
const LONGEST_WORK: Duration = Duration::from_hours(24);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Jobs(BTreeMap<String, JobSettings>);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JobSettings {
    /// The customer's server. Without it, a worker fetches the job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Such as `60s` or `5m`. 60 seconds without it. Postgres reads it as well, for the lease.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    /// How often it's tried. 5 times without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    /// How many of them may run at the same time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_once: Option<u32>,
}

impl JobSettings {
    pub fn timeout(&self) -> Duration {
        self.timeout
            .as_deref()
            .and_then(duration)
            .unwrap_or(Duration::from_secs(60))
    }

    pub fn attempts(&self) -> i32 {
        i32::try_from(self.attempts.unwrap_or(5)).unwrap_or(i32::MAX)
    }
}

impl Jobs {
    pub fn of(project: &Project) -> Self {
        project.job_settings.as_deref().cloned().unwrap_or_default()
    }

    /// `None` for an agent.
    pub fn get(&self, name: &str) -> Option<&JobSettings> {
        self.0.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    /// How often this job is tried, also when it's an agent.
    pub fn attempts(&self, name: &str) -> i32 {
        self.get(name).cloned().unwrap_or_default().attempts()
    }

    /// The jobs that wait for a worker.
    pub fn for_workers(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .filter(|(_, job)| job.url.is_none())
            .map(|(name, _)| name.as_str())
    }

    fn check(&self, local_urls: bool) -> laravel::Result<()> {
        if self.0.len() > MAX_JOBS {
            return Err(invalid(
                format!("A project can have {MAX_JOBS} kinds of jobs at most."),
                "Tell similar ones apart by their input.",
            ));
        }
        for (name, job) in &self.0 {
            if !is_name(name) {
                return Err(invalid(
                    format!("`{}` isn't a name for a job.", name.escape_debug()),
                    "Use up to 60 lower case letters, digits, `-` and `_`, such as `[jobs.send-invoice]`.",
                ));
            }
            let allowed =
                |url: &str| url.len() <= 2_000 && (outside_requests::is_allowed(url) || local_urls && is_http(url));
            if !job.url.as_deref().is_none_or(allowed) {
                return Err(invalid(
                    format!("`url` of job `{name}` can't be called."),
                    "Use a public address that starts with `https://` and has no name or password in it. Leave `url` out \
                     when a worker of yours fetches the job.",
                ));
            }
            let (longest, words) = match job.url {
                Some(_) => (
                    LONGEST_CALL,
                    "`5m`. A server that needs longer answers 202 and reports later",
                ),
                None => (LONGEST_WORK, "`24h`"),
            };
            let fits = |timeout: &str| duration(timeout).is_some_and(|time| time <= longest);
            if !job.timeout.as_deref().is_none_or(fits) {
                return Err(invalid(
                    format!("`timeout` of job `{name}` isn't a time that it can have."),
                    format!("Use a whole number with `s`, `m` or `h`, such as `timeout = \"90s\"`, up to {words}."),
                ));
            }
            for (field, value, most) in [
                ("attempts", job.attempts, MAX_ATTEMPTS),
                ("at_once", job.at_once, MAX_AT_ONCE),
            ] {
                if !value.is_none_or(|value| (1..=most).contains(&value)) {
                    return Err(invalid(
                        format!("`{field}` of job `{name}` is out of range."),
                        format!("Use a whole number from 1 to {most}."),
                    ));
                }
            }
        }

        Ok(())
    }
}

/// What a deploy set up, for people.
#[derive(Debug, Serialize)]
pub struct Overview {
    pub jobs: Vec<Kind>,
    pub changes: Changes,
    /// Tables that apps can watch.
    pub live_tables: Vec<String>,
    /// Whether there is a secret that signs calls to the customer's server.
    pub has_secret: bool,
    /// Until when the one before it signs as well.
    pub old_secret_until: Option<Timestamp>,
}

/// One of `[jobs]`, with what counts where it says nothing.
#[derive(Debug, Serialize)]
pub struct Kind {
    pub name: String,
    pub url: Option<String>,
    pub timeout: String,
    pub attempts: i32,
    pub at_once: Option<u32>,
}

pub fn overview(project: &Project) -> Overview {
    let now = Timestamp::from(laravel::now());

    Overview {
        jobs: Jobs::of(project)
            .0
            .into_iter()
            .map(|(name, job)| Kind {
                attempts: job.attempts(),
                timeout: job.timeout.unwrap_or_else(|| "60s".into()),
                url: job.url,
                at_once: job.at_once,
                name,
            })
            .collect(),
        changes: Changes::of(project),
        live_tables: Live::of(project).tables,
        has_secret: project.job_secret.is_some(),
        old_secret_until: project.old_job_secret_until.filter(|until| *until > now),
    }
}

/// Whether this can name a job, a schedule or a webhook.
pub(super) fn is_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_".contains(c))
}

fn is_http(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

/// How long `90s`, `5m` or `2h` is. Never nothing.
fn duration(text: &str) -> Option<Duration> {
    let (number, unit) = text.split_at_checked(text.len().checked_sub(1)?)?;
    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        _ => return None,
    };
    let is_number = (1..=5).contains(&number.len()) && number.bytes().all(|digit| digit.is_ascii_digit());
    let number = number.parse::<u64>().ok().filter(|number| is_number && *number > 0)?;

    Some(Duration::from_secs(number * seconds))
}

pub(super) fn invalid(message: String, fix: impl Into<std::borrow::Cow<'static, str>>) -> laravel::Error {
    ApiError::build(ErrorCode::InvalidFiles, message, fix)
}

/// New settings, which take effect after the project's tables did.
#[derive(Default)]
pub(super) struct Change {
    project_id: u64,
    /// The jobs that the project has afterwards.
    pub wanted: Jobs,
    changes: bool,
    pub plan: Plan,
}

impl Change {
    /// `wanted` is `None` when the deploy doesn't say. `agents` are those that the project has afterwards.
    pub async fn to(project: &Project, wanted: Option<Jobs>, agents: Option<u64>) -> laravel::Result<Self> {
        let now = Jobs::of(project);
        let changes = wanted.is_some();
        let wanted = wanted.unwrap_or_else(|| now.clone());
        if changes {
            wanted.check(laravel::config().section::<Config>().local_urls)?;
        }
        if let Some(version) = agents
            && !wanted.0.is_empty()
            && let Some(version) = AgentVersion::find(version).await?
            && let Some(agent) = version.agents.iter().find(|agent| wanted.get(&agent.name).is_some())
        {
            return Err(invalid(
                format!("There is an agent `{0}` and also `[jobs.{0}]`.", agent.name),
                "Rename one of them, because jobs are started by their name.",
            ));
        }
        let mut plan = compare(&now, &wanted);
        for name in now.0.keys().filter(|name| wanted.get(name).is_none()) {
            let waiting = db::query!(
                "SELECT count(*) FROM project_jobs WHERE project_id = {project.id} AND name = {name} AND status = 'queued'"
            )
            .scalar::<i64>()
            .await?
            .unwrap_or_default();
            if waiting > 0 {
                plan.notes.push(format!(
                    "{waiting} jobs {name} are still waiting, and will fail unless there is an agent with this name"
                ));
            }
        }
        if project.job_secret.is_none() && wanted.0.values().any(|job| job.url.is_some()) {
            plan.notes.push(
                "Your server needs the signing secret to check that calls are from StacShip, and there is none yet. \
                 `stacship jobs secret --env-file .env` makes it. Until then, StacShip doesn't call your server"
                    .into(),
            );
        }

        Ok(Self {
            project_id: project.id,
            plan,
            changes: now != wanted,
            wanted,
        })
    }

    pub async fn activate(self) -> laravel::Result<()> {
        if self.changes {
            Project::query()
                .filter(Project::id.eq(self.project_id))
                .update()
                .job_settings(self.wanted)
                .await?;
        }

        Ok(())
    }
}

fn compare(now: &Jobs, wanted: &Jobs) -> Plan {
    let mut plan = Plan::default();
    if now != wanted {
        plan.files.push("stacship.toml".into());
    }
    for (name, job) in &wanted.0 {
        let place = match &job.url {
            // Without what is after `?`, which may be private...
            Some(url) => format!("calls {}", url.split('?').next().unwrap_or_default()),
            None => "waits for a worker of yours".into(),
        };
        let at_once = job
            .at_once
            .map_or_else(String::new, |most| format!(", at most {most} at once"));
        let does = format!(
            "{place}, up to {} times with {} each{at_once}",
            job.attempts(),
            job.timeout.as_deref().unwrap_or("60s")
        );
        match now.get(name) {
            None => plan.changes.push(format!("Adds job {name}, which {does}")),
            Some(old) if old != job => plan.changes.push(format!("Job {name} now {does}")),
            Some(_) => {}
        }
    }
    for name in now.0.keys().filter(|name| wanted.get(name).is_none()) {
        plan.changes.push(format!("Removes job {name}"));
    }

    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jobs(json: &str) -> Jobs {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn times_are_read_as_people_write_them() {
        for (text, seconds) in [
            ("60s", Some(60)),
            ("5m", Some(300)),
            ("24h", Some(86_400)),
            ("0s", None),
            ("5", None),
            ("s", None),
            ("", None),
            ("-5s", None),
            ("+5s", None),
            ("1.5h", None),
            ("5 m", None),
            ("999999s", None),
            ("5ü", None),
        ] {
            assert_eq!(duration(text).map(|time| time.as_secs()), seconds, "{text}");
        }
    }

    #[test]
    fn mistakes_in_settings_are_refused() {
        let check = |json: &str, local| jobs(json).check(local).is_ok();
        for right in [
            r#"{"send-invoice": {"url": "https://app.example.com/jobs?key=1", "timeout": "5m", "attempts": 20, "at_once": 3}}"#,
            r#"{"render_video2": {}}"#,
            r#"{"render": {"timeout": "24h"}}"#,
        ] {
            assert!(check(right, false), "{right}");
        }
        for wrong in [
            r#"{"Send": {}}"#,
            r#"{"": {}}"#,
            r#"{"1a": {}}"#,
            r#"{"a b": {}}"#,
            r#"{"a": {"url": "http://app.example.com"}}"#,
            r#"{"a": {"url": "https://127.0.0.1/x"}}"#,
            r#"{"a": {"url": "https://me:pass@example.com"}}"#,
            r#"{"a": {"url": "app.example.com"}}"#,
            r#"{"a": {"url": "https://a.example", "timeout": "6m"}}"#,
            r#"{"a": {"timeout": "25h"}}"#,
            r#"{"a": {"attempts": 0}}"#,
            r#"{"a": {"attempts": 21}}"#,
            r#"{"a": {"at_once": 0}}"#,
        ] {
            assert!(!check(wrong, false), "{wrong}");
        }
        assert!(check(r#"{"a": {"url": "http://localhost:3000/jobs"}}"#, true));
        assert!(!check(r#"{"a": {"url": "file:///etc/passwd"}}"#, true));
        let many = Jobs((0..51).map(|n| (format!("j{n}"), JobSettings::default())).collect());
        assert!(many.check(false).is_err());
        assert!(serde_json::from_str::<Jobs>(r#"{"a": {"retries": 1}}"#).is_err());
    }

    #[test]
    fn a_plan_says_where_jobs_go() {
        let (none, some) = (
            Jobs::default(),
            jobs(r#"{"invoice": {"url": "https://a.example/x?key=1", "at_once": 2}, "video": {"timeout": "2h"}}"#),
        );
        assert_eq!(
            compare(&none, &some).changes,
            [
                "Adds job invoice, which calls https://a.example/x, up to 5 times with 60s each, at most 2 at once",
                "Adds job video, which waits for a worker of yours, up to 5 times with 2h each",
            ]
        );
        assert_eq!(compare(&some, &some), Plan::default());
        assert_eq!(
            compare(&some, &none).changes,
            ["Removes job invoice", "Removes job video"]
        );
    }
}
