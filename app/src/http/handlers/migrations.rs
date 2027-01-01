use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::teams::TeamView;
use crate::models::{Deploy, DeployStatus, Project, ProjectPolicy, Team, User};
use crate::services::deploys;
use crate::services::project_connections::ProjectConnections;

pub async fn index(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let applied = deploys::applied_files(&connections.open(&project)?).await?;
    let deploys = project.deploys().order_by(Deploy::id.desc()).limit(20).get().await?;
    let (waiting, decided): (Vec<_>, Vec<_>) = deploys
        .into_iter()
        .partition(|deploy| deploy.status == DeployStatus::Waiting);

    Ok(inertia::render(
        "Projects/Migrations",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            project,
            applied,
            "waiting" => waiting.into_iter().next(),
            decided,
        },
    ))
}

pub async fn approve(
    user: Authenticated<User>,
    project: Project,
    deploy: Deploy,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    deploys::approve(&connections, &project, &deploy, &user.email).await?;
    inertia::flash("toast", "Approved and applied.")?;

    Ok(Redirect::back())
}

pub async fn reject(user: Authenticated<User>, project: Project, deploy: Deploy) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    deploys::reject(&deploy, &user.email).await?;
    inertia::flash("toast", "Rejected. Nothing was changed.")?;

    Ok(Redirect::back())
}
