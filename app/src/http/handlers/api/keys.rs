//! A project's keys, for the command line of a person who manages it.

use laravel::http::Created;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::errors::{ApiError, ErrorCode};
use crate::http::handlers::api_keys::NewApiKey;
use crate::models::{ApiKey, Project, ProjectPolicy, Scope, User};
use crate::services::api_keys;

pub async fn index(user: Authenticated<User>, project: Project) -> laravel::Result<Json<Value>> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let keys = project.api_keys().order_by(ApiKey::id.desc()).get().await?;

    Ok(Json(json!({ "keys": keys.iter().map(describe).collect::<Vec<_>>() })))
}

/// Create a key. This is the only answer that has its text.
///
/// Coding agents use the command line with a person's login, and mustn't approve what their own agents ask. So a key that
/// can approve is only made in the dashboard.
pub async fn store(project: Project, Valid(form): Valid<NewApiKey>) -> laravel::Result<Created<Value>> {
    if form.scopes.contains(&Scope::ApproveAgents) {
        return Err(ApiError::build(
            ErrorCode::PermissionDenied,
            "A key with `agents:approve` can only be made in the dashboard.",
            "Ask a person who manages the project to create it there, under API keys.",
        ));
    }
    let (key, plain) = form.create(&project).await?;
    let mut answer = describe(&key);
    answer["key"] = json!(plain);

    Ok(Created(answer))
}

pub async fn destroy(user: Authenticated<User>, project: Project, api_key: ApiKey) -> laravel::Result<Json<Value>> {
    user.authorize(ProjectPolicy::update, &project).await?;
    let id = api_key.id;
    api_keys::revoke(api_key).await?;

    Ok(Json(json!({ "revoked": id })))
}

fn describe(key: &ApiKey) -> Value {
    json!({
        "id": key.id,
        "name": key.name,
        "kind": key.kind,
        "ending": key.ending,
        "scopes": key.scopes,
        "last_used_at": key.last_used_at,
        "expires_at": key.expires_at,
    })
}
