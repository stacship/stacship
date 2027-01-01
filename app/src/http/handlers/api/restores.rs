//! Bringing back a copy of a project's database, for the command line of a person.

use laravel::http::{Request, StatusCode};
use laravel::prelude::*;
use serde::Deserialize;

use super::read_body;
use crate::models::{Project, ProjectPolicy, ProjectRestore, User};
use crate::services::restores;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRestore {
    backup: u64,
}

pub async fn store(
    user: Authenticated<User>,
    project: Project,
    request: Request,
) -> laravel::Result<(StatusCode, Json<ProjectRestore>)> {
    user.authorize(ProjectPolicy::update, &project).await?;
    let new: NewRestore = read_body(&request, r#"{"backup": 12}"#)?;
    let restore = restores::start(&project, new.backup, &user.email).await?;

    Ok((StatusCode::ACCEPTED, Json(restore)))
}
