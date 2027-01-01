//! Accounts for people who got a link: from a team, or from whoever runs this server with `accounts:invite`. The link
//! shows who they are, so no email has to reach them.

use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::http::handlers::{auth, dashboard, projects};
use crate::models::{Invitation, Team, User};
use crate::services::{sign_ups, teams};

#[laravel::input]
#[validate(anyone)]
pub struct NewAccount {
    #[validate(required, max_length(100))]
    name: String,
    #[validate(required, password)]
    password: Password,
}

pub async fn show(Params(email): Params<String>) -> laravel::Result<Response> {
    if sign_ups::has_account(&email).await? {
        return Ok(to_login().into_response());
    }

    Ok(inertia::render("Auth/NewAccount", props! { "email" => email }).into_response())
}

pub async fn store(
    auth: Auth<User>,
    Params(email): Params<String>,
    Valid(form): Valid<NewAccount>,
) -> laravel::Result<Redirect> {
    if sign_ups::has_account(&email).await? {
        return Ok(to_login());
    }
    let user = sign_ups::create_with_link(&form.name, &email, &form.password).await?;
    auth.login(&user).await?;

    Ok(redirect!(dashboard::show))
}

pub async fn show_for_team(auth: Auth<User>, invitation: Invitation) -> laravel::Result<Response> {
    if !needs_account(&auth, &invitation).await? {
        return Ok(Redirect::to(&teams::page_of_invitation(&invitation)?).into_response());
    }
    let team = Team::find_or_fail(invitation.team_id).await?;

    Ok(inertia::render(
        "Auth/NewAccount",
        props! {
            "email" => &invitation.email,
            "team" => team.name,
            "role" => invitation.role,
        },
    )
    .into_response())
}

pub async fn store_for_team(
    auth: Auth<User>,
    invitation: Invitation,
    Valid(form): Valid<NewAccount>,
) -> laravel::Result<Redirect> {
    if !needs_account(&auth, &invitation).await? {
        return Ok(Redirect::to(&teams::page_of_invitation(&invitation)?));
    }
    let user = sign_ups::create_for_invitation(&invitation, &form.name, &form.password).await?;
    auth.login(&user).await?;
    let team = Team::find_or_fail(invitation.team_id).await?;

    Ok(redirect!(projects::index, &team))
}

/// Otherwise the usual page of the invitation knows what to do, such as when it has expired.
async fn needs_account(auth: &Auth<User>, invitation: &Invitation) -> laravel::Result<bool> {
    Ok(auth.user().await?.is_none()
        && sign_ups::team_links_are_enough()
        && !invitation.has_expired()
        && !sign_ups::has_account(&invitation.email).await?)
}

fn to_login() -> Redirect {
    redirect!(auth::show_login).with("status", "You have an account already. Log in with your password.")
}
