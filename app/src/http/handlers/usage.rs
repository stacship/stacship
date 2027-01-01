//! What a project uses, next to what its plan allows.

use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::limits;
use crate::services::project_connections::ProjectConnections;

pub async fn show(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;

    Ok(inertia::render(
        "Projects/Usage",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            "usage" => limits::now(&connections, &project).await?,
            project,
        },
    ))
}
