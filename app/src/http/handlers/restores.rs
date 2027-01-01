//! Bringing back a copy of a project's database.

use laravel::inertia;
use laravel::prelude::*;

use crate::errors::ApiError;
use crate::models::{Project, ProjectPolicy, User};
use crate::services::restores;

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct NewRestore {
    backup: u64,
}

pub async fn store(
    user: Authenticated<User>,
    project: Project,
    Valid(form): Valid<NewRestore>,
) -> laravel::Result<Redirect> {
    restores::start(&project, form.backup, &user.email)
        .await
        .map_err(|error| ApiError::on_form(error, "backup"))?;
    inertia::flash("toast", "Restoring. The project goes on until the last seconds.")?;

    Ok(Redirect::back())
}
