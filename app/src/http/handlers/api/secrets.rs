//! A project's secrets, for the command line of a person who manages it. No answer has the text of one.

use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{Project, ProjectPolicy, Secret, User};
use crate::services::secrets::{self, Use};

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct NewSecret {
    #[validate(required)]
    value: String,
    host: Option<String>,
    /// It only checks what webhooks receive.
    #[serde(default)]
    webhook: bool,
}

pub async fn index(user: Authenticated<User>, project: Project) -> laravel::Result<Json<Value>> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let secrets = secrets::list(&project).await?;

    Ok(Json(
        json!({ "secrets": secrets.iter().map(describe).collect::<Vec<_>>() }),
    ))
}

/// Save a secret, or replace it.
pub async fn update(
    project: Project,
    Params((_, name)): Params<(String, String)>,
    Valid(form): Valid<NewSecret>,
) -> laravel::Result<Json<Value>> {
    let secret = secrets::set(
        &project,
        &name,
        &form.value,
        Use::of(form.host.as_deref(), form.webhook)?,
    )
    .await?;

    Ok(Json(describe(&secret)))
}

pub async fn destroy(
    user: Authenticated<User>,
    project: Project,
    Params((_, name)): Params<(String, String)>,
) -> laravel::Result<Json<Value>> {
    user.authorize(ProjectPolicy::update, &project).await?;
    secrets::remove(&project, &name).await?;

    Ok(Json(json!({ "removed": name })))
}

fn describe(secret: &Secret) -> Value {
    json!({ "name": secret.name, "host": secret.host, "webhook": secret.webhook, "updated_at": secret.updated_at })
}
