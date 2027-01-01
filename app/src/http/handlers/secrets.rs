use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::errors::ApiError;
use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::secrets::{self, Use};

pub async fn index(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let secrets = secrets::list(&project).await?;

    Ok(inertia::render(
        "Projects/Secrets",
        props! { "team" => TeamView::new(&user, &team).await?, project, secrets },
    ))
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct NewSecret {
    #[validate(required)]
    name: String,
    // `errors::configure` keeps it out of the session when the form is refused...
    #[validate(required)]
    value: String,
    host: Option<String>,
    /// It only checks what webhooks receive.
    #[serde(default)]
    webhook: bool,
}

/// Save a secret, or replace it.
pub async fn store(project: Project, Valid(form): Valid<NewSecret>) -> laravel::Result<Redirect> {
    let on_form = |error| ApiError::on_form(error, "secret");
    let used = Use::of(form.host.as_deref(), form.webhook).map_err(on_form)?;
    let secret = secrets::set(&project, &form.name, &form.value, used)
        .await
        .map_err(on_form)?;
    inertia::flash("toast", format!("{} saved. Nobody can read it again.", secret.name))?;

    Ok(Redirect::back())
}

pub async fn destroy(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, name)): Params<(String, String, String)>,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    secrets::remove(&project, &name)
        .await
        .map_err(|error| ApiError::on_form(error, "secret"))?;
    inertia::flash("toast", format!("{name} removed."))?;

    Ok(Redirect::back())
}
