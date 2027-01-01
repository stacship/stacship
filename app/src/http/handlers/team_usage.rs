//! A team's plan, and what all of its projects use.

use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::json;

use crate::http::handlers::teams::TeamView;
use crate::models::{Project, Team, User};
use crate::services::limits;
use crate::services::plans::TeamPlan;
use crate::services::project_connections::ProjectConnections;

pub async fn show(
    user: Authenticated<User>,
    team: Team,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Page> {
    let view = TeamView::new(&user, &team).await?;
    let mut projects = Vec::new();
    for project in team.projects().order_by(Project::name).get().await? {
        let mut usage = limits::of(&project).await?;
        // Nobody has used it yet, so nobody has measured it...
        if usage.database.used == 0 {
            usage = limits::now(&connections, &project).await?;
        }
        projects.push(json!({
            "name": project.name,
            "reference": project.reference,
            "status": project.status,
            "database": usage.database,
            "files": usage.files,
            "computing": usage.computing,
        }));
    }

    Ok(inertia::render(
        "Teams/Usage",
        props! {
            "team" => view,
            "plan" => TeamPlan::of(&team).await?,
            "total" => limits::projects(&team).await?,
            projects,
        },
    ))
}
