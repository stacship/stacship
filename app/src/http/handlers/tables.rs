use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::project_connections::ProjectConnections;
use crate::services::project_database::Caller;
use crate::services::tables;

#[laravel::query]
pub struct Shown {
    /// The first one without it.
    table: Option<String>,
    #[serde(default)]
    page: u32,
}

pub async fn index(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    connections: Inject<ProjectConnections>,
    Query(shown): Query<Shown>,
) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    // People see what a secret key sees...
    let (tables, table, rows) = connections
        .open(&project)?
        .read(&Caller::Service, async |tx| {
            let tables = tables::list(tx).await?;
            let table = shown.table.clone().or_else(|| Some(tables.first()?.name.clone()));
            let rows = match &table {
                Some(table) => Some(tables::rows(tx, table, shown.page).await?.or_abort(404)?),
                None => None,
            };

            Ok((tables, table, rows))
        })
        .await?;

    Ok(inertia::render(
        "Projects/Tables",
        props! { "team" => TeamView::new(&user, &team).await?, project, tables, table, rows },
    ))
}
