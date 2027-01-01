use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde::Serialize;

use crate::http::handlers::{dashboard, projects};
use crate::models::{Role, Team, TeamPolicy, User};
use crate::services;

/// What every page inside a team needs to know about it.
#[derive(Serialize)]
pub struct TeamView {
    name: String,
    slug: String,
    role: Role,
    can_manage: bool,
    /// Why nothing of the team runs, if it's suspended.
    suspended: Option<String>,
}

impl TeamView {
    /// Fails with a 404 when `user` isn't in the team.
    pub async fn new(user: &User, team: &Team) -> laravel::Result<Self> {
        user.authorize(TeamPolicy::view, team).await?;
        let role = team.role_of(user).await?.or_abort(404)?;

        Ok(Self {
            name: team.name.clone(),
            slug: team.slug.clone(),
            role,
            can_manage: role.manages() && team.suspended_at.is_none(),
            suspended: team.suspended_at.and(team.suspended_why.clone()),
        })
    }
}

pub async fn create() -> Page {
    inertia::render("Teams/Create", props! {})
}

#[laravel::input]
#[validate(authenticated)]
pub struct NewTeam {
    #[validate(required, max_length(100))]
    name: String,
}

pub async fn store(user: Authenticated<User>, Valid(form): Valid<NewTeam>) -> laravel::Result<Redirect> {
    let team = services::teams::create(&user, &form.name).await?;

    Ok(redirect!(projects::index, &team))
}

pub async fn edit(user: Authenticated<User>, team: Team) -> laravel::Result<Page> {
    Ok(inertia::render(
        "Teams/Settings",
        props! { "team" => TeamView::new(&user, &team).await? },
    ))
}

#[laravel::input]
#[validate(authorize(TeamPolicy::manage, route))]
pub struct EditTeam {
    #[validate(required, max_length(100))]
    name: String,
}

pub async fn update(team: Team, Valid(form): Valid<EditTeam>) -> laravel::Result<Redirect> {
    services::teams::rename(&team, &form.name).await?;
    inertia::flash("toast", "Team renamed.")?;

    Ok(Redirect::back())
}

pub async fn destroy(user: Authenticated<User>, team: Team) -> laravel::Result<Redirect> {
    user.authorize(TeamPolicy::delete, &team).await?;
    services::teams::delete(team).await?;
    inertia::flash("toast", "Team deleted.")?;

    Ok(redirect!(dashboard::show))
}
