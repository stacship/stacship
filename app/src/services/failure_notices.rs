//! Writes to a team when one of its jobs is dead or one of its runs failed.
//!
//! - At most once an hour for each kind of job and each agent. The next email says how many failed meanwhile.
//! - At most ten in an hour for one project, however many jobs and agents it has.
//! - Only to owners and admins, who can do something about it, and to nobody who turned these emails off.
//!
//! For a job, the notice is saved in the transaction that says it's dead, so there is never one without the other.

use laravel::db;
use laravel::mail;
use laravel::time::{Timestamp, ToSpan};
use laravel::url;
use laravel::workflow::RunId;

use super::failures;
use crate::http::handlers::{account, jobs, runs};
use crate::mail::WorkFailed;
use crate::models::{Project, Role, Team};

const MOST_IN_AN_HOUR: i64 = 10;
/// Of what the job or the agent said. The page has all of it.
const MAX_ERROR: usize = 300;

#[derive(Clone, Copy)]
enum What<'a> {
    Job { id: &'a str },
    Run { id: RunId },
}

impl What<'_> {
    fn kind(self) -> &'static str {
        match self {
            Self::Job { .. } => "job",
            Self::Run { .. } => "agent",
        }
    }
}

/// A job won't be tried again. Call it in the transaction that says so.
pub(super) async fn job_died(project_id: u64, name: &str, id: &str, error: &str) -> laravel::Result<()> {
    // It's part of the work of many others, whose memory it would make larger...
    Box::pin(notice(project_id, What::Job { id }, name, error)).await
}

pub async fn run_failed(id: RunId, error: &str) -> laravel::Result<()> {
    let run = id.to_string();
    let Some(row) = db::query!("SELECT project_id, agent FROM runs WHERE id = {run}")
        .select_one()
        .await?
    else {
        return Ok(());
    };
    let agent: String = row.try_get("agent")?;
    Box::pin(notice(row.try_get("project_id")?, What::Run { id }, &agent, error)).await
}

async fn notice(project_id: u64, what: What<'_>, name: &str, error: &str) -> laravel::Result<()> {
    let kind = what.kind();
    let now = Timestamp::from(laravel::now());
    let an_hour_ago = Timestamp::from(laravel::now() - 1.hour());
    db::transaction(async |_| {
        let notice = db::query!(
            "INSERT INTO failure_notices AS n (project_id, kind, name, told_at, missed)
             VALUES ({project_id}, {kind}, {name}, {now}, 0)
             ON CONFLICT (project_id, kind, name) DO UPDATE SET
                 missed = CASE WHEN n.told_at > {an_hour_ago} THEN n.missed + 1 ELSE 0 END,
                 told_at = CASE WHEN n.told_at > {an_hour_ago} THEN n.told_at ELSE {now} END
             RETURNING coalesce(old.told_at <= {an_hour_ago}, true) AS is_due, coalesce(old.missed, 0) AS missed,
                 (SELECT count(*) FROM failure_notices o WHERE o.project_id = {project_id} AND o.told_at > {an_hour_ago})
                     AS told"
        )
        .insert_returning()
        .await?
        .ok_or_else(|| laravel::Error::msg("Postgres sent no row"))?;
        let (is_due, missed, told): (bool, i32, i64) =
            (notice.try_get("is_due")?, notice.try_get("missed")?, notice.try_get("told")?);
        if !is_due || told >= MOST_IN_AN_HOUR {
            return Ok(());
        }
        let project = Project::find_or_fail(project_id).await?;
        let team = Team::find_or_fail(project.team_id).await?;

        write(&team, &project, what, name, &failures::shorten(error, MAX_ERROR), missed).await
    })
    .await
}

async fn write(
    team: &Team,
    project: &Project,
    what: What<'_>,
    name: &str,
    error: &str,
    missed: i32,
) -> laravel::Result<()> {
    let (team_id, owner, admin) = (team.id, Role::Owner, Role::Admin);
    let people = db::query!(
        "SELECT u.email FROM users u JOIN memberships m ON m.user_id = u.id
         WHERE m.team_id = {team_id} AND m.role IN ({owner}, {admin}) AND u.failure_emails
             AND u.email_verified_at IS NOT NULL ORDER BY u.id"
    )
    .select()
    .await?;
    let (title, mut text, button, url) = match what {
        What::Job { id } => (
            format!("A job “{name}” in {} is dead", project.name),
            format!("The last attempt of a job “{name}” failed, so it won't be tried again by itself."),
            "Look at the job",
            url::route(jobs::show, (team, project, id))?,
        ),
        What::Run { id } => (
            format!("A run of “{name}” in {} failed", project.name),
            format!("A run of the agent “{name}” failed. Trying it again goes on after its last finished step."),
            "Look at the run",
            url::route(runs::show, (team, project, id.to_string()))?,
        ),
    };
    match missed {
        0 => {}
        1 => text.push_str(" One more failed since our last email about it."),
        _ => text.push_str(&format!(" {missed} more failed since our last email about it.")),
    }
    for person in people {
        mail::to(person.try_get::<String>("email")?)
            .queue(WorkFailed {
                title: title.clone(),
                text: text.clone(),
                error: error.to_owned(),
                button: button.into(),
                url: url.clone(),
                settings_url: url::route(account::show, ())?,
            })
            .await?;
    }

    Ok(())
}

/// Forget what was told long ago, also about jobs and agents that don't exist any more.
pub async fn prune() -> laravel::Result<u64> {
    let before = Timestamp::from(laravel::now() - (30 * 24).hours());

    db::query!("DELETE FROM failure_notices WHERE told_at < {before}")
        .delete()
        .await
}
