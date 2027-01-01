//! What the ⌘K menu finds besides pages. The dashboard asks when someone opens the menu, not with every page.

use laravel::container::Inject;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{Project, ProjectPolicy, Team, TeamPolicy, User};
use crate::services::project_connections::ProjectConnections;
use crate::services::project_database::Caller;
use crate::services::runs::{self, Filter};
use crate::services::tables;

/// How many of the newest runs to offer. The page with runs has all of them.
const RUNS: i64 = 20;

pub async fn team(user: Authenticated<User>, team: Team) -> laravel::Result<Json<Value>> {
    user.authorize(TeamPolicy::view, &team).await?;
    let projects = team.projects().order_by(Project::name).get().await?;
    let projects: Vec<_> = projects
        .iter()
        .map(|project| json!({ "name": project.name, "reference": project.reference }))
        .collect();

    Ok(Json(json!({ "projects": projects })))
}

pub async fn project(
    user: Authenticated<User>,
    project: Project,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Json<Value>> {
    user.authorize(ProjectPolicy::view, &project).await?;
    // The same tables as on their page...
    let tables = connections
        .open(&project)?
        .read(&Caller::Service, async |tx| tables::list(tx).await)
        .await?;
    let tables: Vec<_> = tables.into_iter().map(|table| table.name).collect();
    let filter = Filter {
        limit: RUNS,
        ..Filter::default()
    };
    let (runs, _) = runs::list(project.id, &filter).await?;
    let waiting = runs::waiting_for_people(project.id).await?;

    Ok(Json(json!({ "tables": tables, "runs": runs, "waiting": waiting })))
}
