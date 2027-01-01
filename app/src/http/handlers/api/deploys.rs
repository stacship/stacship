use laravel::container::Inject;
use laravel::prelude::*;
use laravel::url;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::errors::{ApiError, ErrorCode};
use crate::http::handlers::migrations;
use crate::models::{ApiKey, Project, Team};
use crate::services::deploys::{self, Files, Outcome};
use crate::services::project_connections::ProjectConnections;

const EXAMPLE: &str = r#"{"plan": true, "files": {"migrations": {"0001_menus.sql": "CREATE TABLE ..."}, "policies": {}, "agents": null}}"#;

#[derive(Deserialize)]
pub struct NewDeploy {
    #[serde(default)]
    plan: bool,
    files: Files,
}

/// Apply a project's files, or only say what that would do.
pub async fn store(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    // Read as it was sent, because `Json` trims texts and a file's lines would be counted wrong...
    let request: NewDeploy = serde_json::from_slice(request.content().or_abort(400)?).map_err(|error| {
        ApiError::build(
            ErrorCode::InvalidBody,
            format!("The body isn't a deploy: {error}."),
            format!("Send JSON like `{EXAMPLE}`."),
        )
    })?;
    let project = Project::find_or_fail(key.project_id).await?;

    let (status, plan) = if request.plan {
        let plan = deploys::plan(&connections, &project, &request.files).await?;
        ("planned", plan)
    } else {
        match deploys::request(&connections, &project, &key.name, request.files).await? {
            Outcome::Applied(plan) => ("applied", plan),
            Outcome::Planned(plan) => ("waiting", plan),
        }
    };
    let team = Team::find_or_fail(project.team_id).await?;

    Ok(Json(json!({
        "status": status,
        "plan": plan,
        "review_url": url::route(migrations::index, (&team, &project))?,
    })))
}
