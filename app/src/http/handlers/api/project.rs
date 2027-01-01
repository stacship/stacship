use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{ApiKey, Project};

/// The project a key belongs to and what the key may do. Works with any key, so it's a way to test one.
pub async fn show(key: Authenticated<ApiKey>) -> laravel::Result<Json<Value>> {
    let project = Project::find_or_fail(key.project_id).await?;

    Ok(Json(json!({
        "reference": project.reference,
        "name": project.name,
        "status": project.status,
        "key": { "kind": key.kind, "scopes": key.scopes, "expires_at": key.expires_at },
    })))
}
