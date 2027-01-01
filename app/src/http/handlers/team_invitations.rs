//! Invitations as the team sees them. `invitations` is what the invited person sees.

use laravel::inertia;
use laravel::prelude::*;

use crate::models::{Invitation, InvitationPolicy, Role, Team, TeamPolicy, User};
use crate::services::{emails, teams};

#[laravel::input]
#[validate(authenticated)]
pub struct Invite {
    #[transform(lowercase)]
    #[validate(required, email, max_length(255))]
    email: String,
    role: Role,
}

pub async fn store(user: Authenticated<User>, team: Team, Valid(form): Valid<Invite>) -> laravel::Result<Redirect> {
    user.authorize(TeamPolicy::invite, (&team, &form.role)).await?;
    teams::invite(&team, &user, &form.email, form.role).await?;
    let toast = if emails::are_sent() {
        "Invitation sent."
    } else {
        "Invitation made. Copy its link below."
    };
    inertia::flash("toast", toast)?;

    Ok(Redirect::back())
}

pub async fn destroy(user: Authenticated<User>, invitation: Invitation) -> laravel::Result<Redirect> {
    user.authorize(InvitationPolicy::delete, &invitation).await?;
    teams::cancel_invitation(invitation).await?;
    inertia::flash("toast", "Invitation cancelled.")?;

    Ok(Redirect::back())
}
