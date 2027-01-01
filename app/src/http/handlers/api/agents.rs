use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::errors::{ApiError, ErrorCode};
use crate::models::{AgentVersion, ApiKey, Project};
use crate::services::agent_versions;

#[derive(Serialize)]
struct VersionView {
    number: Option<i32>,
    agents: Vec<String>,
    key_name: String,
    deployed_at: Option<Timestamp>,
}

impl From<AgentVersion> for VersionView {
    fn from(version: AgentVersion) -> Self {
        Self {
            number: version.number,
            agents: version.agents.iter().map(|agent| agent.name.clone()).collect(),
            key_name: version.key_name,
            deployed_at: version.deployed_at,
        }
    }
}

/// The agents that can run now, and the versions to go back to.
pub async fn index(key: Authenticated<ApiKey>) -> laravel::Result<Json<Value>> {
    let active = agent_versions::active(key.project_id).await?;
    let versions = agent_versions::deployed(key.project_id).await?;

    Ok(Json(json!({
        "version": active.as_ref().and_then(|version| version.number),
        "agents": active.map(|version| version.agents).unwrap_or_default(),
        "versions": versions.into_iter().map(VersionView::from).collect::<Vec<_>>(),
    })))
}

fn file_view(version: &AgentVersion) -> Json<Value> {
    Json(json!({
        "sha256": version.sha256,
        "status": version.status,
        "agents": version.agents,
        "problem": version.problem,
    }))
}

pub async fn show_file(key: Authenticated<ApiKey>, Params(sha256): Params<String>) -> laravel::Result<Json<Value>> {
    match agent_versions::find(key.project_id, &sha256).await? {
        Some(version) => Ok(file_view(&version)),
        None => Err(ApiError::build(
            ErrorCode::NotFound,
            "This project has no file with this SHA-256.",
            "Send it to the same address with `PUT`.",
        )),
    }
}

pub async fn store_file(
    key: Authenticated<ApiKey>,
    Params(sha256): Params<String>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let project = Project::find_or_fail(key.project_id).await?;
    let version = agent_versions::upload(&project, &key.name, &sha256, request.content().or_abort(400)?).await?;

    Ok(file_view(&version))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RollBack {
    version: Option<i32>,
}

pub async fn roll_back(key: Authenticated<ApiKey>, request: Request) -> laravel::Result<Json<Value>> {
    let body = request.content().map(AsRef::as_ref).unwrap_or_default();
    let RollBack { version } = if body.is_empty() {
        RollBack::default()
    } else {
        serde_json::from_slice(body).map_err(|error| {
            ApiError::build(
                ErrorCode::InvalidBody,
                format!("The body doesn't name a version: {error}."),
                r#"Send JSON like `{"version": 3}`, or `{}` for the version before."#,
            )
        })?
    };
    let (version, plan) = agent_versions::roll_back(key.project_id, version, false).await?;

    Ok(Json(json!({ "version": version.number, "plan": plan })))
}
