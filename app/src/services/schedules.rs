//! `[schedules]` of `stacship.toml`: puts a job in the queue at certain times, for an agent or one of `[jobs]`.
//!
//! Each schedule is a row that knows when it's due next. That time and the job are saved together, so a time never starts
//! two jobs or none, whichever process stops. The time after it is counted from now: when nothing ran for a while, what
//! was missed runs once.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use croner::Cron;
use croner::parser::{CronParser, FixedTimeRule, Seconds, Year};
use laravel::db::{self, Row};
use laravel::time::{Timestamp, ToSpan, ZonedDateTime};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::audit;
use super::deploys::Plan;
use super::failures::{self, clean};
use super::project_database::Caller;
use super::project_jobs::{self, MAX_VALUE, NewJob, Source};
use super::runs;
use super::work_settings::{Jobs, invalid, is_name};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{AgentVersion, Project};

const MAX_SCHEDULES: usize = 50;
const MAX_CRON: usize = 100;
const MAX_ZONE: usize = 64;
/// The field that tells whoever does the job which time it's for.
const TIME_FIELD: &str = "scheduled_at";
/// How many are started before looking again.
const BATCH: i64 = 100;
/// One turn ends after this, so that a worker that should stop doesn't have to wait.
const TURN: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Schedules(BTreeMap<String, Settings>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Minute, hour, day, month and weekday, such as `0 8 * * 1-5`.
    pub cron: String,
    /// Such as `Europe/Berlin`.
    #[serde(default = "utc")]
    pub timezone: String,
    /// An agent, or one of `[jobs]`.
    pub starts: String,
    #[serde(default)]
    pub input: Map<String, Value>,
}

fn utc() -> String {
    "UTC".into()
}

/// A schedule and what happened with it.
#[derive(Debug, Serialize)]
pub struct Schedule {
    pub name: String,
    #[serde(flatten)]
    pub settings: Settings,
    /// Null while it's paused.
    pub next_at: Option<Timestamp>,
    pub last_at: Option<Timestamp>,
    /// The job that it queued then.
    pub last_job: Option<String>,
    /// Why it queued none the last time it was due.
    pub last_error: Option<String>,
    pub paused_at: Option<Timestamp>,
    pub paused_by: Option<String>,
}

fn now() -> Timestamp {
    laravel::now().into()
}

fn parse(cron: &str) -> Option<Cron> {
    CronParser::builder()
        .seconds(Seconds::Disallowed)
        .year(Year::Disallowed)
        // `30 2,14 * * *` means these two times each day, also when the clocks change. With `*` or `/` it's a pace,
        // which goes on as if they hadn't...
        .fixed_time_rule(FixedTimeRule::NoWildcard)
        .build()
        .parse(cron)
        .ok()
}

impl Settings {
    /// The first time after `after`, in the schedule's time zone.
    fn next(&self, after: Timestamp) -> Option<ZonedDateTime> {
        parse(&self.cron)?
            .find_next_occurrence(&after.in_tz(&self.timezone).ok()?, false)
            .ok()
    }

    /// What the job gets when it was due at `time`. Agents have no clock, so this is how they know the day.
    fn input_at(&self, time: Timestamp) -> Value {
        let mut input = self.input.clone();
        if !input.contains_key(TIME_FIELD)
            && let Ok(local) = time.in_tz(&self.timezone)
        {
            input.insert(
                TIME_FIELD.into(),
                local.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string().into(),
            );
        }

        input.into()
    }

    fn check(&self, name: &str, at: Timestamp) -> laravel::Result<()> {
        if self.cron.len() > MAX_CRON || parse(&self.cron).is_none() {
            return Err(invalid(
                format!("`cron` of schedule `{name}` can't be read."),
                "Use five fields: minute, hour, day of the month, month and weekday. `0 8 * * 1-5` is 08:00 from Monday \
                 to Friday, and `*/15 * * * *` every 15 minutes.",
            ));
        }
        if self.timezone.len() > MAX_ZONE || at.in_tz(&self.timezone).is_err() {
            return Err(invalid(
                format!("`timezone` of schedule `{name}` isn't one that StacShip knows."),
                "Use a name such as `Europe/Berlin` or `America/New_York`. Without it, times are in UTC.",
            ));
        }
        if self.next(at).is_none() {
            return Err(invalid(
                format!("Schedule `{name}` would never start anything."),
                "Its `cron` names a day that doesn't exist, such as 31 April. Correct the day or the month.",
            ));
        }
        // With some room for the time...
        if serde_json::to_string(&self.input)?.len() > MAX_VALUE - 100 {
            return Err(invalid(
                format!("`input` of schedule `{name}` is larger than {} KB.", MAX_VALUE / 1_000),
                "Save the data in a table, and let what it starts read it from there.",
            ));
        }

        Ok(())
    }
}

/// The schedules of a project, by name.
pub async fn list(project_id: u64) -> laravel::Result<Vec<Schedule>> {
    db::query!(
        "SELECT name, cron, timezone, starts, input, next_at, last_at, last_job_id, last_error, paused_at, paused_by
         FROM project_schedules WHERE project_id = {project_id} ORDER BY name"
    )
    .select()
    .await?
    .iter()
    .map(read)
    .collect()
}

fn read(row: &Row) -> laravel::Result<Schedule> {
    Ok(Schedule {
        name: row.try_get("name")?,
        settings: settings(row)?,
        next_at: row.try_get("next_at")?,
        last_at: row.try_get("last_at")?,
        last_job: row.try_get("last_job_id")?,
        last_error: row.try_get("last_error")?,
        paused_at: row.try_get("paused_at")?,
        paused_by: row.try_get("paused_by")?,
    })
}

fn settings(row: &Row) -> laravel::Result<Settings> {
    Ok(Settings {
        cron: row.try_get("cron")?,
        timezone: row.try_get("timezone")?,
        starts: row.try_get("starts")?,
        input: serde_json::from_str(&row.try_get::<String>("input")?)?,
    })
}

async fn find(project_id: u64, name: &str) -> laravel::Result<Schedule> {
    let found = list(project_id).await?;

    found.into_iter().find(|schedule| schedule.name == name).ok_or_else(|| {
        ApiError::build(
            ErrorCode::NotFound,
            format!("This project has no schedule `{}`.", clean(name)),
            "`GET /api/v1/schedules` lists them. A new one is added as `[schedules.<name>]` in stacship.toml, and \
                 then with `stacship deploy`.",
        )
    })
}

/// Stop starting anything until someone resumes it, also when it's deployed again. `person` may be a key's name.
pub async fn pause(project_id: u64, name: &str, person: &str) -> laravel::Result<Schedule> {
    let (name, now) = (find(project_id, name).await?.name, now());
    db::transaction(async |_| {
        let paused = db::query!(
            "UPDATE project_schedules SET next_at = NULL, paused_at = {now}, paused_by = {person}
             WHERE project_id = {project_id} AND name = {name} AND paused_at IS NULL"
        )
        .update()
        .await?;
        if paused > 0 {
            audit::on_project(project_id, "schedule.paused", format!("Paused the schedule {name}")).await?;
        }

        Ok(())
    })
    .await?;

    find(project_id, &name).await
}

/// Go on with the next time from now. What was due in the meantime doesn't run.
pub async fn resume(project_id: u64, name: &str) -> laravel::Result<Schedule> {
    let schedule = find(project_id, name).await?;
    if schedule.paused_at.is_some() {
        let next = schedule.settings.next(now()).map(|time| time.timestamp());
        let Settings { cron, timezone, .. } = &schedule.settings;
        // Unless a deploy changed the times just now...
        let resumed = db::transaction(async |_| {
            let resumed = db::query!(
                "UPDATE project_schedules SET next_at = {next}, paused_at = NULL, paused_by = NULL
                 WHERE project_id = {project_id} AND name = {name} AND cron = {cron} AND timezone = {timezone}"
            )
            .update()
            .await?;
            if resumed > 0 {
                audit::on_project(project_id, "schedule.resumed", format!("Resumed the schedule {name}")).await?;
            }

            Ok(resumed)
        })
        .await?;
        if resumed == 0 {
            return Err(ApiError::build(
                ErrorCode::WriteConflict,
                "This schedule was changed at the same moment.",
                "Try again.",
            ));
        }
    }

    find(project_id, name).await
}

/// Queue the jobs of all schedules whose time has come. Runs every second.
pub async fn start_due() -> laravel::Result<()> {
    let start = Instant::now();
    loop {
        let now = now();
        let due = db::query!(
            "SELECT s.id, s.project_id FROM project_schedules s JOIN projects p ON p.id = s.project_id
             WHERE s.next_at <= {now} AND p.status = 'ready' ORDER BY s.next_at LIMIT {BATCH}"
        )
        .select()
        .await?;
        for row in &due {
            start_one(row.try_get("id")?, row.try_get("project_id")?).await?;
        }
        if due.len() < usize::try_from(BATCH)? || start.elapsed() > TURN {
            return Ok(());
        }
    }
}

async fn start_one(id: u64, project_id: u64) -> laravel::Result<()> {
    db::transaction(async |tx| {
        // First the project, as everything else that locks both...
        match runs::lock_ready_project(tx, project_id).await {
            Ok(_) => {}
            Err(error) if error.is::<ApiError>() => return Ok(()),
            Err(error) => return Err(error),
        }
        // Another worker may already do this...
        let now = now();
        let rows = tx
            .query(
                "SELECT s.name, cron, timezone, starts, s.input, next_at, coalesce(j.status = 'queued'
                     AND j.attempts = j.forgiven, false) AS still_waits
                 FROM project_schedules s LEFT JOIN project_jobs j ON j.id = s.last_job_id AND j.project_id = s.project_id
                 WHERE s.id = $1 AND next_at <= $2 FOR UPDATE OF s SKIP LOCKED",
            )
            .bind(id)
            .bind(now)
            .select()
            .await?;
        let Some(row) = rows.first() else {
            return Ok(());
        };
        let (name, settings): (String, _) = (row.try_get("name")?, settings(row)?);
        let mut next = settings.next(now).map(|time| time.timestamp());

        let queued = if row.try_get("still_waits")? {
            Err("The job before this one hadn't started yet, so there is still only one.".into())
        } else {
            let input = settings.input_at(row.try_get("next_at")?);
            let job = NewJob {
                name: &settings.starts,
                input: &input,
                caller: &Caller::Service,
                source: Source::Schedule(&name),
                run_at: None,
                priority: 0,
                once: None,
            };
            match project_jobs::enqueue(project_id, &job).await {
                Ok((job, _)) => Ok(job),
                Err(error) => {
                    // Too many jobs are waiting. That passes, and this one shouldn't be lost...
                    if is_busy(&error) {
                        let soon = (laravel::now() + 1.minute()).into();
                        next = Some(next.map_or(soon, |next| next.min(soon)));
                    }
                    Err(failures::describe(error).message)
                }
            }
        };
        let (job, error) = match queued {
            Ok(job) => (Some(job), None),
            Err(error) => (None, Some(error)),
        };
        tx.query(
            "UPDATE project_schedules SET next_at = $2, last_error = $3::text, last_job_id = coalesce($4::text, last_job_id),
                 last_at = CASE WHEN $4::text IS NULL THEN last_at ELSE $5::timestamp END WHERE id = $1",
        )
        .bind(id)
        .bind(next)
        .bind(error)
        .bind(job)
        .bind(now)
        .update()
        .await?;

        Ok(())
    })
    .await
}

fn is_busy(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|error| error.code == ErrorCode::RateLimited)
}

/// New settings, which take effect after the project's tables did.
#[derive(Default)]
pub(super) struct Change {
    project_id: u64,
    wanted: Option<Schedules>,
    pub plan: Plan,
}

impl Change {
    /// `wanted` is `None` when the deploy doesn't say. `jobs` and `agents` are those that the project has afterwards.
    pub async fn to(
        project: &Project,
        wanted: Option<Schedules>,
        jobs: &Jobs,
        agents: Option<u64>,
    ) -> laravel::Result<Self> {
        let now = list(project.id).await?;
        let wanted = wanted.unwrap_or_else(|| {
            let kept = now.iter().map(|old| (old.name.clone(), old.settings.clone()));
            Schedules(kept.collect())
        });
        if wanted.0.is_empty() && now.is_empty() {
            return Ok(Self::default());
        }
        if wanted.0.len() > MAX_SCHEDULES {
            return Err(invalid(
                format!("A project can have {MAX_SCHEDULES} schedules at most."),
                "Let one schedule start an agent that does several things.",
            ));
        }
        let agents = match agents {
            Some(version) => AgentVersion::find(version).await?,
            None => None,
        };
        for (name, schedule) in &wanted.0 {
            if !is_name(name) {
                return Err(invalid(
                    format!("`{}` isn't a name for a schedule.", name.escape_debug()),
                    "Use up to 60 lower case letters, digits, `-` and `_`, such as `[schedules.daily-report]`.",
                ));
            }
            // Those that are already there were checked, and what they start may be gone...
            if now.iter().all(|old| old.name != *name || old.settings != *schedule) {
                schedule.check(name, self::now())?;
            }
            let is_agent = |version: &AgentVersion| version.agents.iter().any(|agent| agent.name == schedule.starts);
            if jobs.get(&schedule.starts).is_none() && !agents.as_ref().is_some_and(is_agent) {
                return Err(invalid(
                    format!(
                        "Schedule `{name}` starts `{}`, which doesn't exist.",
                        clean(&schedule.starts)
                    ),
                    "Set `starts` to the name of an agent or of one of `[jobs]`, or remove the schedule from \
                     stacship.toml.",
                ));
            }
        }
        let plan = compare(&now, &wanted, self::now());

        Ok(Self {
            project_id: project.id,
            wanted: (plan != Plan::default()).then_some(wanted),
            plan,
        })
    }

    pub async fn activate(self) -> laravel::Result<()> {
        let (Some(wanted), project_id) = (self.wanted, self.project_id) else {
            return Ok(());
        };

        db::transaction(async |tx| {
            runs::lock_ready_project(tx, project_id).await?;
            let names = serde_json::to_string(&wanted.0.keys().collect::<Vec<_>>())?;
            tx.query(
                "DELETE FROM project_schedules
                 WHERE project_id = $1 AND name NOT IN (SELECT json_array_elements_text($2::json))",
            )
            .bind(project_id)
            .bind(names)
            .delete()
            .await?;
            for (name, schedule) in &wanted.0 {
                // The same times go on as they were, and what's paused stays so...
                tx.query(
                    "INSERT INTO project_schedules AS s (project_id, name, cron, timezone, starts, input, next_at)
                     VALUES ($1, $2, $3, $4, $5, $6, $7)
                     ON CONFLICT (project_id, name) DO UPDATE SET cron = excluded.cron, timezone = excluded.timezone,
                         starts = excluded.starts, input = excluded.input, next_at = CASE
                             WHEN s.paused_at IS NOT NULL THEN NULL
                             WHEN s.cron = excluded.cron AND s.timezone = excluded.timezone THEN s.next_at
                             ELSE excluded.next_at END",
                )
                .bind(project_id)
                .bind(name.as_str())
                .bind(schedule.cron.as_str())
                .bind(schedule.timezone.as_str())
                .bind(schedule.starts.as_str())
                .bind(serde_json::to_string(&schedule.input)?)
                .bind(schedule.next(now()).map(|time| time.timestamp()))
                .insert()
                .await?;
            }

            Ok(())
        })
        .await
    }
}

fn compare(now: &[Schedule], wanted: &Schedules, at: Timestamp) -> Plan {
    let mut plan = Plan::default();
    for (name, schedule) in &wanted.0 {
        let old = now.iter().find(|old| old.name == *name);
        if old.is_some_and(|old| old.settings == *schedule) {
            continue;
        }
        let next = schedule.next(at).map_or_else(String::new, |time| {
            time.strftime(", next on %A, %-d %B %Y at %H:%M").to_string()
        });
        let does = format!(
            "{} at `{}` in {}{next}",
            schedule.starts, schedule.cron, schedule.timezone
        );
        plan.changes.push(match old {
            None => format!("Adds schedule {name}, which starts {does}"),
            Some(_) => format!("Schedule {name} now starts {does}"),
        });
        if old.is_some_and(|old| old.paused_at.is_some()) {
            plan.notes.push(format!(
                "Schedule {name} is paused, and stays so until someone resumes it"
            ));
        }
    }
    for old in now.iter().filter(|old| !wanted.0.contains_key(&old.name)) {
        plan.changes.push(format!("Removes schedule {}", old.name));
    }
    if !plan.changes.is_empty() {
        plan.files.push("stacship.toml".into());
    }

    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(cron: &str, timezone: &str) -> Settings {
        Settings {
            cron: cron.into(),
            timezone: timezone.into(),
            starts: "report".into(),
            input: Map::new(),
        }
    }

    /// The next times after `after`, each found from a moment after the one before, as when jobs are started late.
    fn next(cron: &str, zone: &str, after: &str, late: i64, count: usize) -> Vec<String> {
        let schedule = at(cron, zone);
        let mut now: Timestamp = after.parse().unwrap();

        (0..count)
            .map(|_| {
                let next = schedule.next(now).unwrap().timestamp();
                now = next + late.milliseconds();
                next.to_string()
            })
            .collect()
    }

    #[test]
    fn a_time_of_day_runs_once_a_day_when_the_clocks_change() {
        // Berlin skips from 02:00 to 03:00 on 28 March 2027 and repeats that hour on 31 October. New York does so on
        // 14 March, and repeats 01:00 to 02:00 on 7 November...
        for (cron, zone, after, expected) in [
            (
                "30 2 * * *",
                "Europe/Berlin",
                "2027-03-27T00:00:00Z",
                ["2027-03-27T01:30:00Z", "2027-03-28T01:00:00Z", "2027-03-29T00:30:00Z"],
            ),
            (
                "30 2 * * *",
                "Europe/Berlin",
                "2027-10-30T00:00:00Z",
                ["2027-10-30T00:30:00Z", "2027-10-31T00:30:00Z", "2027-11-01T01:30:00Z"],
            ),
            (
                "30 2 * * *",
                "America/New_York",
                "2027-03-13T00:00:00Z",
                ["2027-03-13T07:30:00Z", "2027-03-14T07:00:00Z", "2027-03-15T06:30:00Z"],
            ),
            (
                "30 1 * * *",
                "America/New_York",
                "2027-11-06T00:00:00Z",
                ["2027-11-06T05:30:00Z", "2027-11-07T05:30:00Z", "2027-11-08T06:30:00Z"],
            ),
            // Also with several times...
            (
                "30 2,14 * * *",
                "Europe/Berlin",
                "2027-03-27T20:00:00Z",
                ["2027-03-28T01:00:00Z", "2027-03-28T12:30:00Z", "2027-03-29T00:30:00Z"],
            ),
            (
                "30 2,14 * * *",
                "Europe/Berlin",
                "2027-10-30T20:00:00Z",
                ["2027-10-31T00:30:00Z", "2027-10-31T13:30:00Z", "2027-11-01T01:30:00Z"],
            ),
        ] {
            // Right away, or half an hour late, which is within the repeated hour...
            for late in [0, 1, 1_800_000] {
                assert_eq!(next(cron, zone, after, late, 3), expected, "{cron} {zone} {late}");
            }
        }
    }

    #[test]
    fn a_pace_goes_on_when_the_clocks_change() {
        for after in ["2027-03-28T00:00:00Z", "2027-10-31T00:00:00Z"] {
            let start: Timestamp = after.parse().unwrap();
            let expected: Vec<_> = (1..=8)
                .map(|quarter| (start + (quarter * 15).minutes()).to_string())
                .collect();
            assert_eq!(next("*/15 * * * *", "Europe/Berlin", after, 1, 8), expected);
        }
    }

    #[test]
    fn local_times_and_rare_days_are_right() {
        assert_eq!(
            next("0 8 * * 1-5", "Europe/Berlin", "2027-03-26T08:00:00Z", 1, 2),
            ["2027-03-29T06:00:00Z", "2027-03-30T06:00:00Z"]
        );
        assert_eq!(
            next("0 0 29 2 *", "UTC", "2027-01-01T00:00:00Z", 1, 2),
            ["2028-02-29T00:00:00Z", "2032-02-29T00:00:00Z"]
        );
        // Midnight doesn't exist on this day in Chile...
        assert_eq!(
            next("0 0 * * *", "America/Santiago", "2027-09-05T03:00:00Z", 1, 2),
            ["2027-09-05T04:00:00Z", "2027-09-06T03:00:00Z"]
        );
    }

    #[test]
    fn mistakes_in_settings_are_refused() {
        let at_new_year = "2027-01-01T00:00:00Z".parse().unwrap();
        for (cron, zone) in [
            ("0 8 * * MON-FRI", "Europe/Berlin"),
            ("@daily", "utc"),
            ("0 0 L * *", "Asia/Karachi"),
            ("* * * * *", "UTC"),
        ] {
            assert!(at(cron, zone).check("a", at_new_year).is_ok(), "{cron} {zone}");
        }
        for (cron, zone) in [
            ("", "UTC"),
            ("* * * *", "UTC"),
            ("0 * * * * *", "UTC"),
            ("0 0 1 1 * 2030", "UTC"),
            ("61 * * * *", "UTC"),
            ("every day", "UTC"),
            ("@reboot", "UTC"),
            ("0 0 31 4 *", "UTC"),
            ("0 8 * * *", "Europe/Atlantis"),
            ("0 8 * * *", "+01:00"),
            ("0 8 * * *", "../../etc/passwd"),
            ("0 8 * * *", ""),
        ] {
            assert!(at(cron, zone).check("a", at_new_year).is_err(), "{cron} {zone}");
        }
        let long = Settings {
            input: Map::from_iter([("text".into(), "a".repeat(MAX_VALUE).into())]),
            ..at("0 8 * * *", "UTC")
        };
        assert!(long.check("a", at_new_year).is_err());
        for wrong in [
            r#"{"a": {"cron": "0 8 * * *"}}"#,
            r#"{"a": {"starts": "report"}}"#,
            r#"{"a": {"cron": "0 8 * * *", "starts": "report", "input": 5}}"#,
            r#"{"a": {"cron": "0 8 * * *", "starts": "report", "paused": true}}"#,
        ] {
            assert!(serde_json::from_str::<Schedules>(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_input_says_which_time_it_is_for() {
        let time = "2027-03-01T23:30:00Z".parse().unwrap();
        let mut schedule = at("30 0 * * *", "Europe/Berlin");
        schedule.input.insert("kind".into(), "daily".into());
        assert_eq!(
            schedule.input_at(time),
            serde_json::json!({ "kind": "daily", "scheduled_at": "2027-03-02T00:30:00+01:00" })
        );
        schedule.input.insert(TIME_FIELD.into(), "mine".into());
        assert_eq!(schedule.input_at(time)[TIME_FIELD], "mine");
    }
}
