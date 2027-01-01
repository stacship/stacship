use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::projects;
use crate::models::{Invitation, Team, User};
use crate::services::teams;

pub async fn show(user: Authenticated<User>, invitation: Invitation) -> laravel::Result<Page> {
    let team = Team::find_or_fail(invitation.team_id).await?;

    Ok(inertia::render(
        "Invitations/Show",
        props! {
            "team" => team.name,
            "role" => invitation.role,
            "email" => &invitation.email,
            "expired" => invitation.has_expired(),
            "for_you" => invitation.email == user.email,
        },
    ))
}

pub async fn accept(user: Authenticated<User>, invitation: Invitation) -> laravel::Result<Redirect> {
    teams::accept(&invitation, &user).await?;
    let team = Team::find_or_fail(invitation.team_id).await?;

    Ok(redirect!(projects::index, &team))
}
