use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::restores;

pub async fn index(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;

    Ok(inertia::render(
        "Projects/Backups",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            "overview" => restores::overview(&project).await?,
            project,
        },
    ))
}
