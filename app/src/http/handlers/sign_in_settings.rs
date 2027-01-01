//! How people sign in to a project's app. The settings change with a deploy, so this shows them, and replaces the key
//! that signs, which no file has.

use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::{auth_settings, signing_keys};

pub async fn show(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let settings = auth_settings::overview(&project).await?;

    Ok(inertia::render(
        "Projects/SignIn",
        props! { "team" => TeamView::new(&user, &team).await?, project, settings },
    ))
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct NewKey {
    /// Whether tokens of the old key stop working now.
    #[serde(default)]
    at_once: bool,
}

pub async fn replace_key(project: Project, Valid(form): Valid<NewKey>) -> laravel::Result<Redirect> {
    signing_keys::rotate(project.id, form.at_once).await?;
    inertia::flash(
        "toast",
        if form.at_once {
            "The key is replaced. Apps get new access tokens by themselves."
        } else {
            "A new key takes over within an hour. Nobody is signed out."
        },
    )?;

    Ok(Redirect::back())
}
