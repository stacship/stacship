//! A project that was deleted and is kept for some days: bringing it back, or removing it for good before its time.

use laravel::inertia;
use laravel::prelude::*;

use crate::http::handlers::account::WithPassword;
use crate::http::handlers::projects::{index, show};
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services;

pub async fn update(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    services::deleted_projects::bring_back(&project).await?;
    inertia::flash("toast", format!("{} is back.", project.name))?;

    Ok(redirect!(show, &team, &project))
}

pub async fn destroy(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    Valid(_): Valid<WithPassword>,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::delete, &project).await?;
    services::deleted_projects::remove(&project).await?;
    inertia::flash("toast", format!("Removing {} for good.", project.name))?;

    Ok(redirect!(index, &team))
}
