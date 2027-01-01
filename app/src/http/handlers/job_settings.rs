//! What a deploy set up to start and to watch, and the secret that signs calls to the customer's server.

use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::json;

use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::{job_secrets, work_settings};

pub async fn show(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let settings = work_settings::overview(&project);

    Ok(inertia::render(
        "Projects/JobSettings",
        props! { "team" => TeamView::new(&user, &team).await?, project, settings },
    ))
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct NewSecret {
    /// Whether the old one stops now.
    #[serde(default)]
    at_once: bool,
}

pub async fn replace_secret(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    Valid(form): Valid<NewSecret>,
) -> laravel::Result<Page> {
    let (secret, _) = job_secrets::replace(&project, form.at_once).await?;
    let project = Project::find_or_fail(project.id).await?;

    // Not a redirect, because that would save the secret in the session until the next page...
    Ok(show(user, team, project)
        .await?
        .flash("new_secret", json!({ "plain": secret })))
}
