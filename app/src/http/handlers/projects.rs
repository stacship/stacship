use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::errors::ApiError;
use crate::http::handlers::account::WithPassword;
use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, TeamPolicy, User};
use crate::services;
use crate::services::provisioning::ProjectServer;

pub async fn index(user: Authenticated<User>, team: Team) -> laravel::Result<Page> {
    let view = TeamView::new(&user, &team).await?;
    let projects = team.projects().order_by(Project::name).get().await?;

    Ok(inertia::render("Projects/Index", props! { "team" => view, projects }))
}

pub async fn create(user: Authenticated<User>, team: Team) -> laravel::Result<Page> {
    user.authorize(TeamPolicy::manage, &team).await?;

    Ok(inertia::render(
        "Projects/Create",
        props! { "team" => TeamView::new(&user, &team).await? },
    ))
}

#[laravel::input]
#[validate(authorize(TeamPolicy::manage, route))]
pub struct NewProject {
    #[validate(required, max_length(100))]
    name: String,
}

pub async fn store(team: Team, Valid(form): Valid<NewProject>) -> laravel::Result<Redirect> {
    let project = services::projects::create(&team, &form.name)
        .await
        .map_err(|error| ApiError::on_form(error, "name"))?;

    Ok(redirect!(show, &team, &project))
}

pub async fn show(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;

    let storage = services::storage_space::of(&project).await?;

    Ok(inertia::render(
        "Projects/Show",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            "removed_at" => services::deleted_projects::removed_at(&project),
            project,
            storage,
        },
    ))
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct EditProject {
    #[validate(required, max_length(100))]
    name: String,
}

pub async fn update(project: Project, Valid(form): Valid<EditProject>) -> laravel::Result<Redirect> {
    services::projects::rename(&project, &form.name).await?;
    inertia::flash("toast", "Project renamed.")?;

    Ok(Redirect::back())
}

/// Try again to create the project's database.
pub async fn provision(user: Authenticated<User>, project: Project) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    services::projects::retry(&project).await?;

    Ok(Redirect::back())
}

pub async fn destroy(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    server: Inject<ProjectServer>,
    Valid(_): Valid<WithPassword>,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::delete, &project).await?;
    services::deleted_projects::delete(&server, &project).await?;
    inertia::flash("toast", format!("{} is deleted.", project.name))?;

    Ok(redirect!(index, &team))
}
