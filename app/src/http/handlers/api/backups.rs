//! Copies of a project's database, for the command line of a person.

use laravel::prelude::*;

use crate::models::{Project, ProjectPolicy, User};
use crate::services::restores::{self, Overview};

pub async fn index(user: Authenticated<User>, project: Project) -> laravel::Result<Json<Overview>> {
    user.authorize(ProjectPolicy::view, &project).await?;

    Ok(Json(restores::overview(&project).await?))
}
