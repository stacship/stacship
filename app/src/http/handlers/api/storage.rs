//! A project's files. They go straight to the storage and come straight from it, so only their addresses pass here.

use laravel::container::Inject;
use laravel::http::Created;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::errors::{ApiError, ErrorCode};
use crate::http::guards::caller;
use crate::models::{ApiKey, KeyKind, Project};
use crate::services::files::{self, Deleted, File, Files, Upload, Which};
use crate::services::project_connections::ProjectConnections;
use crate::services::{plans, storage_space};

/// The project's buckets and its space, for its server.
pub async fn buckets(key: Authenticated<ApiKey>) -> laravel::Result<Json<Value>> {
    // Apps know the buckets they use, and the others aren't theirs to see...
    if key.kind != KeyKind::Secret {
        return Err(ApiError::build(
            ErrorCode::PermissionDenied,
            "Only a secret key can list the buckets.",
            "Use `/api/v1/storage/{bucket}` with this key. The buckets are in `stacship.toml`.",
        ));
    }
    let project = Project::find_or_fail(key.project_id).await?;

    Ok(Json(json!({
        "buckets": files::buckets(&project).await?,
        "used": storage_space::used(project.id).await?,
        "limit": plans::limits(project.id).await?.files,
    })))
}

pub async fn index(
    key: Authenticated<ApiKey>,
    Params(bucket): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Files>> {
    let which: Which = serde_urlencoded::from_str(request.uri().query().unwrap_or_default()).map_err(|error| {
        ApiError::build(
            ErrorCode::InvalidQuery,
            format!("The query can't be read: {error}."),
            "Use `prefix`, `after` and `limit`, such as `?prefix=trips/&limit=20`.",
        )
    })?;
    let project = Project::find_or_fail(key.project_id).await?;

    files::list(&connections, &project, &caller(&key, &request), &bucket, &which)
        .await
        .map(Json)
}

/// Answer where to upload a file to.
pub async fn store(
    key: Authenticated<ApiKey>,
    Params(bucket): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Created<Upload>> {
    // Read as it was sent, because `Json` trims texts and a path can start or end with a space...
    let wanted = serde_json::from_slice(request.content().or_abort(400)?).map_err(|error| {
        ApiError::build(
            ErrorCode::InvalidBody,
            format!("The body doesn't describe a file: {error}."),
            "Send JSON like `{\"path\": \"trips/beach.jpg\", \"size\": 48213, \"type\": \"image/jpeg\"}`.",
        )
    })?;
    let project = Project::find_or_fail(key.project_id).await?;

    files::start(&connections, &project, &caller(&key, &request), &bucket, &wanted)
        .await
        .map(Created)
}

pub async fn show(
    key: Authenticated<ApiKey>,
    Params((bucket, path)): Params<(String, String)>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<File>> {
    let project = Project::find_or_fail(key.project_id).await?;

    files::get(&connections, &project, &caller(&key, &request), &bucket, &path)
        .await
        .map(Json)
}

pub async fn destroy(
    key: Authenticated<ApiKey>,
    Params((bucket, path)): Params<(String, String)>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Deleted>> {
    let project = Project::find_or_fail(key.project_id).await?;

    files::delete(&connections, &project, &caller(&key, &request), &bucket, &path)
        .await
        .map(Json)
}

/// Make an upload a file, once everything was sent.
pub async fn finish(
    key: Authenticated<ApiKey>,
    Params(upload): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<File>> {
    let project = Project::find_or_fail(key.project_id).await?;

    files::finish(&connections, &project, &caller(&key, &request), &upload)
        .await
        .map(Json)
}

/// Lead anyone to a file in a public bucket.
pub async fn show_public(
    Params((project, bucket, path)): Params<(String, String, String)>,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Response> {
    let address = files::public_address(&connections, &project, &bucket, &path).await?;

    // Shorter than the address works, so nobody is led to one that has just expired...
    Ok(Redirect::to(address)
        .status(302)
        .with_header("Cache-Control", "public, max-age=60")
        .into_response())
}
