use laravel::container::Inject;
use laravel::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::errors::{ApiError, ErrorCode};
use crate::http::middleware::missing_scope;
use crate::models::{ApiKey, KeyKind, Project, Scope};
use crate::services::project_connections::ProjectConnections;
use crate::services::project_database::Caller;
use crate::services::{audit, end_users, sql};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSql {
    sql: String,
    #[serde(default)]
    write: bool,
    /// Whose permissions it has: `public` for those of a public key, `secret` for those of this one, or a user's ID.
    #[serde(default = "secret", rename = "as")]
    run_as: String,
}

fn secret() -> String {
    "secret".into()
}

/// Run SQL that reads rows, or changes them if asked to. Never tables, which only change by deploying files.
pub async fn run(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    // Public keys are in apps, where anyone can copy them...
    if key.kind != KeyKind::Secret {
        return Err(ApiError::build(
            ErrorCode::PermissionDenied,
            "Only a secret key can run SQL.",
            "Use `/api/v1/data/{table}` with this key, or create a secret key for a server.",
        ));
    }
    // Read as it was sent, because `Json` trims texts and a mistake's line would be counted wrong...
    let request: NewSql = serde_json::from_slice(request.content().or_abort(400)?).map_err(|error| {
        ApiError::build(
            ErrorCode::InvalidBody,
            format!("The body isn't SQL to run: {error}."),
            r#"Send JSON like `{"sql": "SELECT 1", "write": false}`."#,
        )
    })?;
    if request.write && !key.allows(Scope::DataWrite) {
        return Err(missing_scope(Scope::DataWrite));
    }

    let project = Project::find_or_fail(key.project_id).await?;
    let database = connections.open(&project)?;
    let caller = match request.run_as.as_str() {
        "public" => Caller::Anonymous,
        "secret" => Caller::Service,
        user => end_users::act_as(&project, &database, user).await?,
    };
    if request.write {
        audit::on_sql(project.id).await?;
    }
    let results = database
        .run_sql(&caller, request.write, async |tx| {
            sql::run_and_keep_rows(tx, &request.sql).await
        })
        .await
        .map_err(|error| sql::answer(error, &caller))?;

    Ok(Json(json!({ "results": results })))
}
