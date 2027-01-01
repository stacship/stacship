use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::json;

use crate::http::handlers::teams::TeamView;
use crate::models::{ApiKey, KeyKind, Project, ProjectPolicy, Scope, Team, User};
use crate::services;

pub async fn index(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let keys = project.api_keys().order_by(ApiKey::id.desc()).get().await?;

    Ok(inertia::render(
        "Projects/ApiKeys",
        props! { "team" => TeamView::new(&user, &team).await?, project, keys },
    ))
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct NewApiKey {
    #[validate(required, max_length(100))]
    name: String,
    kind: KeyKind,
    #[validate(min_items(1), distinct)]
    pub scopes: Vec<Scope>,
    /// Without it, the key works until it's revoked.
    #[validate(between(1, 365))]
    days: Option<i64>,
}

impl NewApiKey {
    pub async fn create(&self, project: &Project) -> laravel::Result<(ApiKey, String)> {
        // Public keys are in apps, where anyone can copy them...
        if self.kind == KeyKind::Public && !self.scopes.iter().all(|scope| scope.fits_public_keys()) {
            invalid!(scopes => "Only a secret key can deploy or approve what agents ask.");
        }

        services::api_keys::create(project, &self.name, self.kind, &self.scopes, self.days).await
    }
}

pub async fn store(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    Valid(form): Valid<NewApiKey>,
) -> laravel::Result<Page> {
    let (key, plain) = form.create(&project).await?;

    // Not a redirect, because that would save the plain key in the session until the next page...
    Ok(index(user, team, project)
        .await?
        .flash("new_key", json!({ "name": key.name, "plain": plain })))
}

pub async fn destroy(user: Authenticated<User>, project: Project, api_key: ApiKey) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    let toast = format!("{} revoked.", api_key.name);
    services::api_keys::revoke(api_key).await?;
    inertia::flash("toast", toast)?;

    Ok(Redirect::back())
}
