//! Stops everything of a team at once, and lets it go on later. Only we can do that, with a command on the server.
//!
//! The projects' status changes with the team, so whatever needs a project's database, starts a job or wakes a run
//! stops by itself, as with a project that isn't ready. Requests that don't need the database are refused after ten
//! seconds at most, when each process looks at the team again.

use laravel::db;
use laravel::mail;
use laravel::time::Timestamp;

use super::provisioning::{ProjectRef, ProjectServer};
use super::{audit, plans};
use crate::config::contact;
use crate::errors::{ApiError, ErrorCode};
use crate::mail::AccountChanged;
use crate::models::{Membership, Role, Team, User};

pub const MESSAGE: &str = "This team is suspended, so nothing in it can be changed.";

pub async fn is_suspended(team_id: u64) -> laravel::Result<bool> {
    let is_suspended = db::query!("SELECT suspended_at IS NOT NULL FROM teams WHERE id = {team_id}")
        .scalar::<bool>()
        .await?;

    Ok(is_suspended == Some(true))
}

/// The answer to everything that a suspended project gets.
pub fn refuse() -> laravel::Error {
    ApiError::build(
        ErrorCode::ProjectSuspended,
        "This project is suspended. Its data is kept, and nothing runs.",
        "Trying again doesn't help. The owners of its team got an email that says why and what they can do.",
    )
}

/// Suspend a team, or only change why. Returns how many projects stopped.
pub async fn suspend(server: &ProjectServer, team: &Team, why: &str) -> laravel::Result<usize> {
    let (id, now) = (team.id, Timestamp::from(laravel::now()));
    // More sentences follow it in the email and the dashboard...
    let why = why.trim();
    let why = if why.ends_with(['.', '!', '?']) {
        why.to_owned()
    } else {
        format!("{why}.")
    };
    let stopped = db::transaction(async |_| {
        db::query!(
            "UPDATE teams SET suspended_at = coalesce(suspended_at, {now}), suspended_why = {why} WHERE id = {id}"
        )
        .update()
        .await?;
        let stopped = db::query!(
            "UPDATE projects SET status = 'suspended' WHERE team_id = {id} AND status = 'ready' RETURNING reference"
        )
        .select()
        .await?;
        audit::on_team(id, "team.suspended", format!("Suspended the team: {why}")).await?;
        tell(
            team,
            format!("{} was suspended on StacShip", team.name),
            format!("{why} Until this is solved, nothing in its projects runs. All data is kept."),
        )
        .await?;

        stopped
            .iter()
            .map(|row| ProjectRef::new(&row.try_get::<String>("reference")?))
            .collect::<laravel::Result<Vec<_>>>()
    })
    .await?;
    plans::forget().await?;
    if !stopped.is_empty() {
        server.disconnect(&stopped).await?;
    }

    Ok(stopped.len())
}

/// Let a team go on. Returns how many projects did.
pub async fn resume(team: &Team) -> laravel::Result<u64> {
    let id = team.id;
    let resumed = db::transaction(async |_| {
        let was_suspended = db::query!(
            "UPDATE teams SET suspended_at = NULL, suspended_why = NULL WHERE id = {id} AND suspended_at IS NOT NULL"
        )
        .update()
        .await?;
        if was_suspended == 0 {
            return Err(laravel::Error::msg(format!("{} isn't suspended", team.name)));
        }
        let resumed = db::query!("UPDATE projects SET status = 'ready' WHERE team_id = {id} AND status = 'suspended'")
            .update()
            .await?;
        audit::on_team(id, "team.resumed", "Let the team go on").await?;
        tell(
            team,
            format!("{} runs again on StacShip", team.name),
            "Its projects work as before. Agents and jobs that were waiting go on now.".into(),
        )
        .await?;

        Ok(resumed)
    })
    .await?;
    plans::forget().await?;

    Ok(resumed)
}

/// Write to the team's owners.
pub(super) async fn tell(team: &Team, title: String, text: String) -> laravel::Result<()> {
    let owners = User::query()
        .filter(
            User::id.is_in(
                team.memberships()
                    .filter(Membership::role.eq(Role::Owner))
                    .pluck(Membership::user_id)
                    .await?,
            ),
        )
        .get()
        .await?;
    for owner in owners {
        mail::to(&owner)
            .queue(AccountChanged {
                reply_to: contact::reply_to(),
                title: title.clone(),
                text: text.clone(),
                advice: "If you have a question or think that this is a mistake, answer this email.".into(),
            })
            .await?;
    }

    Ok(())
}
