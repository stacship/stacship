//! What a project has used, next to what its team's plan allows, and who hears about it.

use std::cmp::Ordering;

use laravel::db::{self, Row};
use laravel::mail;
use laravel::time::{civil::Date, today};
use laravel::url;
use serde::Serialize;

use super::metering::Meter;
use super::plans::TeamPlan;
use super::project_connections::ProjectConnections;
use super::storage_space::in_words;
use super::{plans, storage_space};
use crate::edition;
use crate::errors::{ApiError, ErrorCode};
use crate::http::handlers::usage as page;
use crate::mail::LimitReached;
use crate::models::{Project, ProjectStatus, Role, Team};

/// When a team hears that something is almost used up, in percent.
pub const ALMOST: i64 = 80;
const FULL: i64 = 100;
/// How far it has to go down before they hear the same again.
const FULL_AGAIN_BELOW: i64 = 95;
const ALMOST_AGAIN_BELOW: i64 = 70;
/// How many days the usage page shows.
const DAYS: i32 = 30;

/// `Used` in resources/js/types.ts
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Used {
    pub used: i64,
    /// Null when there is none.
    pub limit: Option<i64>,
    /// Rounded down, so nothing looks full before it is.
    pub percent: Option<i64>,
}

impl Used {
    pub fn new(used: i64, limit: Option<i64>) -> Self {
        let percent = limit.map(|limit| {
            let percent = i128::from(used) * 100 / i128::from(limit.max(1));
            i64::try_from(percent).unwrap_or(i64::MAX)
        });

        Self { used, limit, percent }
    }
}

/// `ProjectUsage` in resources/js/types.ts
#[derive(Debug, Serialize)]
pub struct Usage {
    #[serde(flatten)]
    pub plan: TeamPlan,
    /// Such as `2026-12`. In UTC, like all days.
    pub month: String,
    /// In bytes.
    pub database: Used,
    /// In bytes.
    pub files: Used,
    /// What agents computed in this month, in seconds.
    pub computing: Used,
    pub requests: Requests,
    /// To users of the app, in this month.
    pub emails: i64,
    /// The last 30, with today at the end.
    pub days: Vec<Day>,
}

#[derive(Debug, Serialize)]
pub struct Requests {
    pub today: i64,
    pub this_month: i64,
    /// In this month, because there were too many in one second.
    pub refused: i64,
    pub limit_a_second: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct Day {
    pub day: Date,
    pub requests: i64,
    pub refused_requests: i64,
    pub emails: i64,
    /// In seconds.
    pub computing: i64,
    /// Null on days when nobody used it.
    pub database_size: Option<i64>,
    pub files_size: Option<i64>,
}

/// What a project uses, with the size of its database right now.
pub async fn now(connections: &ProjectConnections, project: &Project) -> laravel::Result<Usage> {
    let mut usage = of(project).await?;
    if project.status == ProjectStatus::Ready {
        // A project that is too busy to answer still has its last size...
        match connections.open(project)?.size().await {
            Ok(size) => {
                laravel::resolve::<Meter>().await?.set_database_size(project.id, size);
                usage.database = Used::new(size, usage.database.limit);
            }
            Err(error) => laravel::report(error),
        }
    }

    Ok(usage)
}

/// What a project used, up to some seconds ago.
pub async fn of(project: &Project) -> laravel::Result<Usage> {
    let (id, today) = (project.id, today());
    let rows = db::query!(
        "SELECT s.day::date AS day, coalesce(d.requests, 0) AS requests, coalesce(d.refused_requests, 0) AS refused_requests,
             coalesce(d.emails, 0) AS emails, coalesce(d.computing, 0) / 1000 AS computing, d.database_size, d.files_size
         FROM generate_series({today} - ({DAYS} - 1), {today}, interval '1 day') AS s (day)
         LEFT JOIN project_days d ON d.project_id = {id} AND d.day = s.day::date ORDER BY s.day"
    )
    .select()
    .await?;
    let days = rows.iter().map(read_day).collect::<laravel::Result<Vec<_>>>()?;
    let month = db::query!(
        "SELECT coalesce(sum(requests), 0)::bigint AS requests, coalesce(sum(refused_requests), 0)::bigint AS refused,
             coalesce(sum(emails), 0)::bigint AS emails, coalesce(sum(computing), 0)::bigint / 1000 AS computing
         FROM project_days WHERE project_id = {id} AND day >= date_trunc('month', {today})"
    )
    .select_one()
    .await?
    .ok_or_else(|| laravel::Error::msg("sums always have a row"))?;
    let plan = plans::of_project(id).await?;
    let limits = plan.limits;

    Ok(Usage {
        month: today.strftime("%Y-%m").to_string(),
        database: Used::new(database_size(id).await?.unwrap_or_default(), limits.database),
        files: Used::new(storage_space::used(id).await?, limits.files),
        computing: Used::new(month.try_get("computing")?, limits.computing),
        requests: Requests {
            today: days.last().map_or(0, |day| day.requests),
            this_month: month.try_get("requests")?,
            refused: month.try_get("refused")?,
            limit_a_second: limits.requests,
        },
        emails: month.try_get("emails")?,
        days,
        plan,
    })
}

fn read_day(row: &Row) -> laravel::Result<Day> {
    Ok(Day {
        day: row.try_get("day")?,
        requests: row.try_get("requests")?,
        refused_requests: row.try_get("refused_requests")?,
        emails: row.try_get("emails")?,
        computing: row.try_get("computing")?,
        database_size: row.try_get("database_size")?,
        files_size: row.try_get("files_size")?,
    })
}

/// The last size that was saved.
async fn database_size(project_id: u64) -> laravel::Result<Option<i64>> {
    db::query!(
        "SELECT database_size FROM project_days WHERE project_id = {project_id} AND database_size IS NOT NULL
         ORDER BY day DESC LIMIT 1"
    )
    .scalar::<i64>()
    .await
}

/// In milliseconds, without what processes haven't saved yet.
pub(super) async fn computed_this_month(project_id: u64) -> laravel::Result<i64> {
    let today = today();
    let computed = db::query!(
        "SELECT coalesce(sum(computing), 0)::bigint FROM project_days
         WHERE project_id = {project_id} AND day >= date_trunc('month', {today})"
    )
    .scalar::<i64>()
    .await?;

    Ok(computed.unwrap_or_default())
}

/// What its changes wrote to Postgres's log, in bytes, without what processes haven't saved yet.
pub(super) async fn written_today(project_id: u64) -> laravel::Result<i64> {
    let today = today();
    let written = db::query!("SELECT written FROM project_days WHERE project_id = {project_id} AND day = {today}")
        .scalar::<i64>()
        .await?;

    Ok(written.unwrap_or_default())
}

/// What its runs, jobs and agents take in this database, in bytes, without what processes haven't saved yet.
pub(super) async fn kept(project_id: u64) -> laravel::Result<i64> {
    let kept = db::query!("SELECT bytes FROM kept_totals WHERE project_id = {project_id}")
        .scalar::<i64>()
        .await?;

    Ok(kept.unwrap_or_default())
}

/// How many projects count for the team's limit: those of the team, or the most that one of its owners has.
pub async fn projects(team: &Team) -> laravel::Result<Used> {
    if let Some((used, _)) = edition::projects(team).await? {
        return Ok(used);
    }
    let (team_id, deleting) = (team.id, ProjectStatus::Deleting);
    let used = db::query!("SELECT count(*) FROM projects WHERE team_id = {team_id} AND status <> {deleting}")
        .scalar::<i64>()
        .await?;

    Ok(Used::new(
        used.unwrap_or_default(),
        TeamPlan::of(team).await?.limits.projects,
    ))
}

/// Fail unless the team can have one more project. Call it in the transaction that makes the project, which then waits
/// for others that are being made for the same people.
pub(super) async fn check_projects(team: &Team) -> laravel::Result<()> {
    let (team_id, owner) = (team.id, Role::Owner);
    db::query!("SELECT id FROM teams WHERE id = {team_id} FOR NO KEY UPDATE")
        .select()
        .await?;
    db::query!(
        "SELECT id FROM users WHERE id IN (SELECT user_id FROM memberships WHERE team_id = {team_id} AND role = {owner})
         ORDER BY id FOR NO KEY UPDATE"
    )
    .select()
    .await?;
    let Used { used, limit, .. } = projects(team).await?;
    let Some(limit) = limit.filter(|limit| used >= *limit) else {
        return Ok(());
    };
    let message = match edition::projects(team).await? {
        Some((_, message)) => message,
        None => format!("This team already has {used} projects, and it can have {limit}."),
    };
    let larger = TeamPlan::of(team)
        .await?
        .larger(|more| more.projects.map(|projects| format!("{projects} for each team")));

    Err(ApiError::build(
        ErrorCode::LimitReached,
        message,
        format!(
            "Use one of them, or delete one that isn't needed any more. A deleted one counts until it's removed for good, \
             after 7 days or on its page in the dashboard.{larger}"
        ),
    ))
}

/// Something that fills up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Limited {
    Database,
    Files,
    Computing,
}

impl Limited {
    fn name(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Files => "files",
            Self::Computing => "computing",
        }
    }

    /// The title of an email, what happens now, and what to do.
    fn explain(self, project: &str, used: Used, plan: &TeamPlan) -> (String, String, String) {
        let is_full = used.percent.is_some_and(|percent| percent >= FULL);
        let limit = used.limit.unwrap_or_default();
        let sizes = format!("It takes {} of {}.", in_words(used.used), in_words(limit));
        match (self, is_full) {
            (Self::Database, false) => (
                format!("The database of {project} is almost full"),
                format!("{sizes} Once it's full, apps can still read and delete rows, but not add or change any."),
                format!(
                    "Delete what isn't needed any more, while everything still works.{}",
                    larger_database(plan)
                ),
            ),
            (Self::Database, true) => (
                format!("The database of {project} is full"),
                format!("{sizes} Apps can still read and delete rows, but not add or change any."),
                format!(
                    "Delete what isn't needed any more. StacShip gives the space back within a minute.{}",
                    larger_database(plan)
                ),
            ),
            (Self::Files, false) => (
                format!("The storage of {project} is almost full"),
                format!("{sizes} Once it's full, the app can't take new files. Everything that's there stays."),
                format!("Delete files that aren't needed any more.{}", larger_files(plan)),
            ),
            (Self::Files, true) => (
                format!("The storage of {project} is full"),
                format!("{sizes} The app can't take new files. Everything that's there stays."),
                format!("Delete files that aren't needed any more.{}", larger_files(plan)),
            ),
            (Self::Computing, false) => (
                format!("The agents of {project} have almost used up this month's computing"),
                format!(
                    "They computed for {} of {}. Once that's used up, runs wait until next month.",
                    in_minutes(used.used),
                    in_minutes(limit)
                ),
                format!(
                    "Waiting for a model costs nothing, so look for an agent that works through a lot of data itself.{}",
                    larger_computing(plan)
                ),
            ),
            (Self::Computing, true) => (
                format!("The agents of {project} have used up this month's computing"),
                format!(
                    "They computed for {}. Runs wait now and go on next month. Nothing is lost, and the rest of the app \
                     works as before.",
                    in_minutes(used.used)
                ),
                format!("There is nothing you have to do.{}", larger_computing(plan)),
            ),
        }
    }
}

pub(super) fn larger_database(plan: &TeamPlan) -> String {
    plan.larger(|more| {
        more.database
            .map(|size| format!("{} for each database", in_words(size)))
    })
}

pub(super) fn larger_files(plan: &TeamPlan) -> String {
    plan.larger(|more| {
        more.files
            .map(|size| format!("{} for each project's files", in_words(size)))
    })
}

fn larger_computing(plan: &TeamPlan) -> String {
    plan.larger(|more| more.computing.map(|seconds| format!("{} a month", in_minutes(seconds))))
}

/// Such as `48 minutes`. Rounded down.
#[must_use]
pub fn in_minutes(seconds: i64) -> String {
    let (amount, unit) = match seconds {
        3600.. if seconds % 3600 == 0 => (seconds / 3600, "hour"),
        60.. => (seconds / 60, "minute"),
        _ => (seconds, "second"),
    };

    format!("{amount} {unit}{}", if amount == 1 { "" } else { "s" })
}

/// What the team should have been told by now, after they were told about `told` percent.
fn should_know(told: i64, percent: i64) -> i64 {
    match percent {
        FULL.. => FULL,
        FULL_AGAIN_BELOW.. if told == FULL => FULL,
        ALMOST.. => ALMOST,
        ALMOST_AGAIN_BELOW.. => told.min(ALMOST),
        _ => 0,
    }
}

/// Tell the owners of teams whose projects have almost used up something, or all of it. Each only once.
pub(super) async fn warn(project_ids: impl IntoIterator<Item = u64>) -> laravel::Result<()> {
    let ids = serde_json::to_string(&project_ids.into_iter().collect::<Vec<_>>())?;
    let today = today();
    let rows = db::query!(
        "SELECT p.id, s.bytes AS files,
             (SELECT d.database_size FROM project_days d WHERE d.project_id = p.id AND d.database_size IS NOT NULL
              ORDER BY d.day DESC LIMIT 1) AS database,
             (SELECT coalesce(sum(d.computing), 0)::bigint / 1000 FROM project_days d
              WHERE d.project_id = p.id AND d.day >= date_trunc('month', {today})) AS computing,
             (SELECT json_object_agg(w.name, w.percent)::text FROM limit_warnings w WHERE w.project_id = p.id) AS told
         FROM projects p LEFT JOIN storage_totals s ON s.project_id = p.id
         WHERE p.id IN (SELECT json_array_elements_text({ids}::text::json)::bigint) ORDER BY p.id"
    )
    .select()
    .await?;
    for row in rows {
        let id: u64 = row.try_get("id")?;
        let told: Option<String> = row.try_get("told")?;
        let told: serde_json::Value = told
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default();
        let plan = plans::of_project(id).await?;
        let limits = plan.limits;
        for (what, used, limit) in [
            (Limited::Database, row.try_get("database")?, limits.database),
            (Limited::Files, row.try_get("files")?, limits.files),
            (Limited::Computing, row.try_get("computing")?, limits.computing),
        ] {
            let used: Option<i64> = used;
            let used = Used::new(used.unwrap_or_default(), limit);
            let told = told[what.name()].as_i64().unwrap_or_default();
            let now = should_know(told, used.percent.unwrap_or_default());
            if now != told {
                remember(id, what, told, now, used, &plan).await?;
            }
        }
    }

    Ok(())
}

async fn remember(
    project_id: u64,
    what: Limited,
    told: i64,
    now: i64,
    used: Used,
    plan: &TeamPlan,
) -> laravel::Result<()> {
    let name = what.name();
    db::transaction(async |_| {
        // Another process may have done it just now...
        let changed = db::query!(
            "INSERT INTO limit_warnings AS w (project_id, name, percent) VALUES ({project_id}, {name}, {now})
             ON CONFLICT (project_id, name) DO UPDATE SET percent = {now} WHERE w.percent = {told}"
        )
        .insert()
        .await?
        .rows_affected();
        if changed == 0 || now.cmp(&told) != Ordering::Greater {
            return Ok(());
        }
        let project = Project::find_or_fail(project_id).await?;
        let team = Team::find_or_fail(project.team_id).await?;
        let (title, text, advice) = what.explain(&project.name, used, plan);
        let (team_id, role) = (team.id, Role::Owner);
        let owners = db::query!(
            "SELECT u.email FROM users u JOIN memberships m ON m.user_id = u.id
             WHERE m.team_id = {team_id} AND m.role = {role} ORDER BY u.id"
        )
        .select()
        .await?;
        for owner in owners {
            mail::to(owner.try_get::<String>("email")?)
                .queue(LimitReached {
                    title: title.clone(),
                    text: text.clone(),
                    advice: advice.clone(),
                    url: url::route(page::show, (&team, &project))?,
                })
                .await?;
        }

        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teams_hear_everything_once() {
        // What they know, how full it is, and what they should know...
        for (told, percent, now) in [
            (0, 79, 0),
            (0, 80, 80),
            (0, 99, 80),
            (0, 100, 100),
            (0, 250, 100),
            (80, 99, 80),
            (80, 100, 100),
            (80, 70, 80),
            (80, 69, 0),
            (100, 99, 100),
            (100, 95, 100),
            (100, 94, 80),
            (100, 75, 80),
            (100, 0, 0),
        ] {
            assert_eq!(should_know(told, percent), now, "{told} {percent}");
        }
    }

    #[test]
    fn nothing_looks_full_before_it_is() {
        assert_eq!(Used::new(499_999_999, Some(500_000_000)).percent, Some(99));
        assert_eq!(Used::new(500_000_000, Some(500_000_000)).percent, Some(100));
        assert_eq!(Used::new(i64::MAX, Some(1)).percent, Some(i64::MAX));
        assert_eq!(Used::new(5, None).percent, None);
        assert_eq!(in_minutes(3600), "1 hour");
        assert_eq!(in_minutes(3599), "59 minutes");
        assert_eq!(in_minutes(1), "1 second");
    }
}
