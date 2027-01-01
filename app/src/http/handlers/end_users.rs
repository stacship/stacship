//! The people who sign in to a project's app, for its team.

use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::errors::ApiError;
use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::end_users;
use crate::services::project_connections::ProjectConnections;

const PAGE: i64 = 50;

/// The team, project and user in the address.
type Address = Params<(String, String, String)>;

#[laravel::query]
pub struct Shown {
    search: Option<String>,
    #[serde(default)]
    page: u32,
}

pub async fn index(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    connections: Inject<ProjectConnections>,
    Query(shown): Query<Shown>,
) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let page = i64::from(shown.page.max(1));
    let search = shown.search.filter(|text| !text.is_empty());
    let which = end_users::Page {
        search: search.clone(),
        limit: PAGE,
        offset: (page - 1) * PAGE,
        ..end_users::Page::default()
    };
    let (users, total) = end_users::list(&connections, &project, &which).await?;

    Ok(inertia::render(
        "Projects/Users",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            project,
            "has_more" => page * PAGE < total,
            users,
            total,
            search,
            page,
        },
    ))
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct NewUser {
    #[validate(required)]
    email: String,
    role: Option<String>,
}

/// Add someone, who chooses a password with "forgotten password". Nobody on the team ever knows it.
pub async fn store(
    project: Project,
    connections: Inject<ProjectConnections>,
    Valid(form): Valid<NewUser>,
) -> laravel::Result<Redirect> {
    let added = end_users::create(&connections, &project, &form.email, None, form.role.as_deref())
        .await
        .map_err(|error| ApiError::on_form(error, "user"))?;
    inertia::flash("toast", format!("{} added.", added.email))?;

    Ok(Redirect::back())
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct EditUser {
    role: Option<String>,
    blocked: Option<bool>,
}

pub async fn update(
    project: Project,
    Params((_, _, id)): Address,
    connections: Inject<ProjectConnections>,
    Valid(form): Valid<EditUser>,
) -> laravel::Result<Redirect> {
    let changed = end_users::update(&connections, &project, &id, form.role.as_deref(), form.blocked)
        .await
        .map_err(|error| ApiError::on_form(error, "user"))?;
    inertia::flash(
        "toast",
        match form.blocked {
            Some(true) => format!("{} is blocked and signed out everywhere.", changed.email),
            Some(false) => format!("{} can sign in again.", changed.email),
            None => format!("{} has the role {}.", changed.email, changed.role),
        },
    )?;

    Ok(Redirect::back())
}

pub async fn destroy(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, id)): Address,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    end_users::delete(&connections, &project, &id)
        .await
        .map_err(|error| ApiError::on_form(error, "user"))?;
    inertia::flash("toast", "User deleted.")?;

    Ok(Redirect::back())
}
