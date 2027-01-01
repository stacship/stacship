//! An app's users, for its server.

use laravel::container::Inject;
use laravel::http::Created;
use laravel::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::read_body;
use crate::errors::{ApiError, ErrorCode};
use crate::models::{ApiKey, Project};
use crate::services::end_users::{self, EndUser, MAX_LISTED, Page};
use crate::services::project_connections::ProjectConnections;

pub async fn index(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let page = page(request.uri().query().unwrap_or_default())?;
    let project = Project::find_or_fail(key.project_id).await?;
    let (users, total) = end_users::list(&connections, &project, &page).await?;

    Ok(Json(json!({ "users": users, "total": total })))
}

fn page(query: &str) -> laravel::Result<Page> {
    let mut page = Page::default();
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        let number = || value.parse().ok();
        let read = match name.as_ref() {
            "email" => {
                page.email = Some(value.trim().to_ascii_lowercase());
                Some(())
            }
            "search" => {
                page.search = Some(value.into_owned());
                continue;
            }
            "limit" => number()
                .filter(|limit| (1..=MAX_LISTED).contains(limit))
                .map(|limit| page.limit = limit),
            "offset" => number()
                .filter(|offset| *offset >= 0)
                .map(|offset| page.offset = offset),
            _ => None,
        };
        if read.is_none() {
            return Err(ApiError::build(
                ErrorCode::InvalidQuery,
                format!("`{name}={value}` isn't something to list users by."),
                format!("Use `email`, `search`, `limit` from 1 to {MAX_LISTED}, and `offset` from 0."),
            ));
        }
    }

    Ok(page)
}

pub async fn store(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Created<EndUser>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        email: String,
        password: Option<String>,
        role: Option<String>,
    }

    let body: Body = read_body(
        &request,
        r#"{"email": "ada@example.com", "password": "...", "role": "editor"}"#,
    )?;
    let project = Project::find_or_fail(key.project_id).await?;
    let (password, role) = (body.password.as_deref(), body.role.as_deref());

    end_users::create(&connections, &project, &body.email, password, role)
        .await
        .map(Created)
}

pub async fn show(
    key: Authenticated<ApiKey>,
    Params(id): Params<String>,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Json<EndUser>> {
    let project = Project::find_or_fail(key.project_id).await?;

    end_users::find(&connections, &project, &id).await.map(Json)
}

pub async fn update(
    key: Authenticated<ApiKey>,
    Params(id): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<EndUser>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        role: Option<String>,
        blocked: Option<bool>,
    }

    let body: Body = read_body(&request, r#"{"role": "editor", "blocked": false}"#)?;
    let project = Project::find_or_fail(key.project_id).await?;

    end_users::update(&connections, &project, &id, body.role.as_deref(), body.blocked)
        .await
        .map(Json)
}

pub async fn destroy(
    key: Authenticated<ApiKey>,
    Params(id): Params<String>,
    connections: Inject<ProjectConnections>,
) -> laravel::Result<Json<Value>> {
    let project = Project::find_or_fail(key.project_id).await?;
    end_users::delete(&connections, &project, &id).await?;

    Ok(Json(json!({ "deleted": id })))
}
