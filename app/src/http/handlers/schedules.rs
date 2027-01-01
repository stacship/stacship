//! A project's schedules. They change with a deploy, so a person can only look at them and pause them.

use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::errors::ApiError;
use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::schedules;

/// The team, project and schedule in the address.
type Address = Params<(String, String, String)>;

pub async fn index(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let schedules = schedules::list(project.id).await?;

    Ok(inertia::render(
        "Projects/Schedules",
        props! { "team" => TeamView::new(&user, &team).await?, project, schedules },
    ))
}

pub async fn pause(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, schedule)): Address,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    schedules::pause(project.id, &schedule, &user.name)
        .await
        .map_err(|error| ApiError::on_form(error, "schedule"))?;
    inertia::flash("toast", format!("{schedule} is paused."))?;

    Ok(Redirect::back())
}

pub async fn resume(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, schedule)): Address,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    schedules::resume(project.id, &schedule)
        .await
        .map_err(|error| ApiError::on_form(error, "schedule"))?;
    inertia::flash("toast", format!("{schedule} goes on."))?;

    Ok(Redirect::back())
}
