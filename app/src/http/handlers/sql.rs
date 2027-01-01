use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::errors::ApiError;
use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::audit;
use crate::services::project_connections::ProjectConnections;
use crate::services::sql::{self, SqlError};

pub async fn show(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::update, &project).await?;

    Ok(inertia::render(
        "Projects/Sql",
        props! { "team" => TeamView::new(&user, &team).await?, project },
    ))
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct NewQuery {
    #[validate(required, max_length(100_000))]
    sql: String,
}

/// Run SQL as the owner of the project's tables. All of it takes effect or none of it.
pub async fn run(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    connections: Inject<ProjectConnections>,
    Valid(form): Valid<NewQuery>,
) -> laravel::Result<Page> {
    // Saved first, because the project's database can't take part in the same transaction...
    audit::on_sql(project.id).await?;
    let result = connections
        .open(&project)?
        .run_as_owner(async |tx| sql::run_and_keep_rows(tx, &form.sql).await)
        .await;
    let (outputs, error) = match result {
        Ok(outputs) => (Some(outputs), None),
        Err(error) => match (error.downcast_ref::<SqlError>(), error.downcast_ref::<ApiError>()) {
            (Some(problem), _) => (None, Some(problem.to_string())),
            // A limit, or the watchdog stopped it...
            (_, Some(problem)) => (None, Some(format!("{problem}"))),
            _ => return Err(error),
        },
    };

    Ok(show(user, team, project)
        .await?
        .with("outputs", outputs)
        .with("error", error))
}
