//! A project's files, for its team. People see what a secret key sees.

use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde::Deserialize;

use crate::errors::ApiError;
use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::files::{self, Which};
use crate::services::project_connections::ProjectConnections;
use crate::services::project_database::Caller;
use crate::services::storage_space;

const PAGE: u32 = 50;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Shown {
    /// The first one without it.
    bucket: Option<String>,
    prefix: String,
    after: String,
}

pub async fn index(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let shown: Shown = read(&request)?;
    let buckets = files::buckets(&project).await?;
    let bucket = shown.bucket.or_else(|| Some(buckets.first()?.name.clone()));
    let (files, next) = match &bucket {
        Some(bucket) => {
            let which = Which {
                prefix: shown.prefix.clone(),
                after: shown.after.clone(),
                limit: Some(PAGE),
            };
            let mut found = files::browse(&connections, &project, &Caller::Service, bucket, &which).await?;
            let next = found.next.take();
            (found.listed(), next)
        }
        None => (Vec::new(), None),
    };

    Ok(inertia::render(
        "Projects/Files",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            "storage" => storage_space::of(&project).await?,
            project,
            buckets,
            bucket,
            "prefix" => shown.prefix,
            "is_first_page" => shown.after.is_empty(),
            files,
            next,
        },
    ))
}

#[derive(Deserialize)]
struct One {
    bucket: String,
    path: String,
}

/// Lead to a file's content. The page doesn't have the addresses, because they stop working after 10 minutes.
pub async fn open(
    user: Authenticated<User>,
    project: Project,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let One { bucket, path } = read(&request)?;
    let address = files::address(&connections, &project, &Caller::Service, &bucket, &path).await?;

    Ok(Redirect::to(address)
        .status(302)
        .with_header("Cache-Control", "no-store")
        .into_response())
}

pub async fn destroy(
    user: Authenticated<User>,
    project: Project,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    let One { bucket, path } = read(&request)?;
    files::delete(&connections, &project, &Caller::Service, &bucket, &path)
        .await
        .map_err(|error| ApiError::on_form(error, "file"))?;
    inertia::flash("toast", format!("{path} deleted."))?;

    Ok(Redirect::back())
}

/// The query as it was sent, because `Query` trims texts and a path can start or end with a space.
fn read<T: serde::de::DeserializeOwned>(request: &Request) -> laravel::Result<T> {
    serde_urlencoded::from_str(request.uri().query().unwrap_or_default())
        .ok()
        .or_abort(404)
}
