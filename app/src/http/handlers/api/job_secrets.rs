//! The secret that signs calls to a project's server, for the command line of a person who manages the project.

use laravel::http::Created;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{Project, ProjectPolicy, User};
use crate::services::job_secrets;

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct NewJobSecret {
    #[serde(default)]
    at_once: bool,
}

/// Make the secret, or replace it. This is the only answer that has its text.
pub async fn store(
    user: Authenticated<User>,
    project: Project,
    Valid(form): Valid<NewJobSecret>,
) -> laravel::Result<Created<Value>> {
    user.authorize(ProjectPolicy::update, &project).await?;
    let (secret, old_works_until) = job_secrets::replace(&project, form.at_once).await?;

    Ok(Created(json!({ "secret": secret, "old_works_until": old_works_until })))
}
