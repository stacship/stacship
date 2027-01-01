//! A project's tables. Users and public keys get what row-level security allows, a secret key gets everything.

use laravel::container::Inject;
use laravel::http::Created;
use laravel::prelude::*;

use crate::http::guards::caller;
use crate::http::middleware::missing_scope;
use crate::models::{ApiKey, Project, Scope};
use crate::services::data_api::{self, Changes, NewRows, Rows};
use crate::services::data_query::DataQuery;
use crate::services::project_connections::ProjectConnections;
use crate::services::project_database::ProjectDatabase;

pub async fn index(
    key: Authenticated<ApiKey>,
    Params(table): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Rows>> {
    let select = query(&request)?.into_select(table);
    let rows = open(&key, &connections)
        .await?
        .read(&caller(&key, &request), async |tx| data_api::select(tx, &select).await)
        .await
        .map_err(data_api::answer)?;

    Ok(Json(rows))
}

pub async fn store(
    key: Authenticated<ApiKey>,
    Params(table): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Created<Changes>> {
    let query = query(&request)?.for_insert().map_err(refuse)?;
    // Getting rows back is reading them, also those that triggers and defaults filled in...
    if query.columns.is_some() && !key.allows(Scope::DataRead) {
        return Err(missing_scope(Scope::DataRead));
    }
    let rows = NewRows::many(request.content().or_abort(400)?).map_err(refuse)?;
    let changes = open(&key, &connections)
        .await?
        .run(&caller(&key, &request), async |tx| {
            data_api::insert(tx, &table, &rows, query.columns.as_deref()).await
        })
        .await
        .map_err(data_api::answer)?;

    Ok(Created(changes))
}

pub async fn update(
    key: Authenticated<ApiKey>,
    Params(table): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Changes>> {
    let query = query(&request)?.for_change().map_err(refuse)?;
    let row = NewRows::one(request.content().or_abort(400)?).map_err(refuse)?;
    let changes = open(&key, &connections)
        .await?
        .run(&caller(&key, &request), async |tx| {
            data_api::update(tx, &table, &query.filters, &row, query.columns.as_deref()).await
        })
        .await
        .map_err(data_api::answer)?;

    Ok(Json(changes))
}

pub async fn destroy(
    key: Authenticated<ApiKey>,
    Params(table): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Changes>> {
    let query = query(&request)?.for_change().map_err(refuse)?;
    let changes = open(&key, &connections)
        .await?
        .run(&caller(&key, &request), async |tx| {
            data_api::delete(tx, &table, &query.filters, query.columns.as_deref()).await
        })
        .await
        .map_err(data_api::answer)?;

    Ok(Json(changes))
}

/// Read as it was sent. The framework's own input trims texts and turns empty ones into null.
fn query(request: &Request) -> laravel::Result<DataQuery> {
    DataQuery::parse(request.uri().query().unwrap_or_default()).map_err(refuse)
}

fn refuse(error: data_api::RequestError) -> laravel::Error {
    data_api::answer(error.into())
}

async fn open(key: &ApiKey, connections: &ProjectConnections) -> laravel::Result<ProjectDatabase> {
    connections.open(&Project::find_or_fail(key.project_id).await?)
}
