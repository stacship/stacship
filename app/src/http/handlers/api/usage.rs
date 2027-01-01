//! What a project used, for the command line of a person. Limits are only changed in the dashboard, or by us.

use laravel::container::Inject;
use laravel::prelude::*;
use serde::Serialize;

use crate::models::{Project, ProjectPolicy, User};
use crate::services::limits::{self, Usage};
use crate::services::project_connections::ProjectConnections;
use crate::services::usage::{self, Month};

#[derive(Serialize)]
pub struct Answer {
    #[serde(flatten)]
    usage: Usage,
    models: Month,
}

pub async fn show(
    user: Authenticated<User>,
    project: Project,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Json<Answer>> {
    user.authorize(ProjectPolicy::view, &project).await?;

    Ok(Json(Answer {
        usage: limits::now(&connections, &project).await?,
        models: usage::this_month(&project).await?,
    }))
}
