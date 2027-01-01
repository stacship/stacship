//! The webhooks of a project, which are set up in `stacship.toml`. What they received is among its jobs.

use laravel::http::Created;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::http::handlers::api::read_optional_body;
use crate::models::{ApiKey, Project};
use crate::services::project_jobs::{self, Details};
use crate::services::webhook_formats::Sample;
use crate::services::webhooks;

pub async fn index(key: Authenticated<ApiKey>) -> laravel::Result<Json<Value>> {
    let project = Project::find_or_fail(key.project_id).await?;

    Ok(Json(json!({ "webhooks": webhooks::list(&project).await? })))
}

/// Send an event as the service would. Returns the job that it starts.
pub async fn test(
    key: Authenticated<ApiKey>,
    Params(webhook): Params<String>,
    request: Request,
) -> laravel::Result<Created<Details>> {
    let sample: Sample = read_optional_body(&request, r#"{"event": "invoice.paid"}"#)?;
    let project = Project::find_or_fail(key.project_id).await?;
    let job = webhooks::test(&project, &webhook, &sample).await?;

    Ok(Created(project_jobs::find(&project, &job).await?))
}
