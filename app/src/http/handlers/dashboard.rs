use laravel::prelude::*;

use crate::http::handlers::{projects, teams};
use crate::models::{Membership, Team, User};

/// Send the user to their first team, or to create one.
#[laravel::auth::page(home)]
pub async fn show(user: Authenticated<User>) -> laravel::Result<Redirect> {
    let team = Team::query()
        .has_where(Team::memberships, Membership::user_id.eq(user.id))
        .order_by(Team::id)
        .first()
        .await?;

    Ok(match team {
        Some(team) => redirect!(projects::index, &team),
        None => redirect!(teams::create),
    })
}
