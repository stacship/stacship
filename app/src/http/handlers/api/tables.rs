use laravel::container::Inject;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{ApiKey, Project};
use crate::services::project_connections::ProjectConnections;
use crate::services::project_database::Caller;
use crate::services::table_details;

/// What the project's tables look like, for programs that write types from it.
pub async fn index(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Json<Value>> {
    let project = Project::find_or_fail(key.project_id).await?;
    let tables = connections
        .open(&project)?
        .read(&Caller::Service, async |tx| table_details::list(tx).await)
        .await?;

    Ok(Json(json!({ "tables": tables })))
}
