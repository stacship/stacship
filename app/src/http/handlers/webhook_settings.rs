//! A project's webhooks, for the team. The addresses that services call are in `webhooks`.

use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::errors::ApiError;
use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::webhook_formats::Sample;
use crate::services::webhooks;

pub async fn index(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let webhooks = webhooks::list(&project).await?;

    Ok(inertia::render(
        "Projects/Webhooks",
        props! { "team" => TeamView::new(&user, &team).await?, project, webhooks },
    ))
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct TestEvent {
    #[validate(max_length(200))]
    event: Option<String>,
    /// JSON.
    #[validate(max_length(1_000_000))]
    body: Option<String>,
}

/// Send an event as the service would, and show the job that it starts.
pub async fn test(
    team: Team,
    project: Project,
    Params((_, _, webhook)): Params<(String, String, String)>,
    Valid(form): Valid<TestEvent>,
) -> laravel::Result<Redirect> {
    let body = form.body.filter(|body| !body.trim().is_empty());
    let Ok(body) = body.as_deref().map(serde_json::from_str).transpose() else {
        laravel::validation::invalid!(body => "This isn't JSON. Leave it empty to send a small example.");
    };
    let event = form.event.filter(|event| !event.is_empty());
    let job = webhooks::test(&project, &webhook, &Sample { event, body })
        .await
        .map_err(|error| ApiError::on_form(error, "webhook"))?;
    inertia::flash("toast", "The event arrived and started this job.")?;

    Ok(Redirect::to(format!(
        "/teams/{}/projects/{}/jobs/{job}",
        team.slug, project.reference
    )))
}
