//! Signing in for the users of customers' apps.

use laravel::container::Inject;
use laravel::http::Response;
use laravel::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::read_body;
use crate::errors::{ApiError, ErrorCode};
use crate::http::guards::{origin, signed_in};
use crate::models::{ApiKey, Project};
use crate::services::accounts::{self, CodeSent, Session};
use crate::services::auth_settings::{self, Overview};
use crate::services::end_users::EndUser;
use crate::services::project_connections::ProjectConnections;
use crate::services::signing_keys::{self, CACHED_MINUTES};

/// How the app's users sign in now. Changing it takes a deploy.
pub async fn settings(key: Authenticated<ApiKey>) -> laravel::Result<Json<Overview>> {
    let project = Project::find_or_fail(key.project_id).await?;

    auth_settings::overview(&project).await.map(Json)
}

/// The keys that check a project's access tokens, for servers that don't ask us. They aren't secret.
pub async fn keys(Params(reference): Params<String>) -> laravel::Result<Response> {
    let project = Project::first_where(Project::reference.eq(reference)).await?;
    let keys = match project {
        Some(project) => signing_keys::public(project.id).await?,
        None => Vec::new(),
    };
    if keys.is_empty() {
        return Err(ApiError::build(
            ErrorCode::NotFound,
            "There is no project with this reference, or it has no users.",
            "Use the reference in the project's `stacship.toml`.",
        ));
    }
    let keys: Vec<Value> = keys
        .into_iter()
        .map(|(name, key)| {
            json!({ "kid": name, "use": "sig", "alg": "ES256", "kty": key.kty, "crv": key.crv, "x": key.x, "y": key.y })
        })
        .collect();
    let cache = format!("public, max-age={}", CACHED_MINUTES * 60);

    Ok(([("cache-control", cache)], Json(json!({ "keys": keys }))).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Address {
    email: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailAndPassword {
    email: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeAndPassword {
    email: String,
    code: String,
    password: String,
}

const ADDRESS: &str = r#"{"email": "ada@example.com"}"#;
const EMAIL_AND_PASSWORD: &str = r#"{"email": "ada@example.com", "password": "..."}"#;
const CODE_AND_PASSWORD: &str = r#"{"email": "ada@example.com", "code": "123456", "password": "..."}"#;

/// Tokens are for whoever asked, and no cache may keep them.
pub(super) fn session(session: Session) -> Response {
    ([("cache-control", "no-store")], Json(session)).into_response()
}

fn sent(sent: CodeSent) -> Response {
    (laravel::http::StatusCode::ACCEPTED, Json(sent)).into_response()
}

pub async fn sign_up(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    let body: Address = read_body(&request, ADDRESS)?;
    let project = Project::find_or_fail(key.project_id).await?;

    accounts::sign_up(&connections, &project, origin(&key, &request), &body.email)
        .await
        .map(sent)
}

pub async fn verify(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    let body: CodeAndPassword = read_body(&request, CODE_AND_PASSWORD)?;
    let project = Project::find_or_fail(key.project_id).await?;
    let from = origin(&key, &request);

    accounts::verify(&connections, &project, from, &body.email, &body.code, &body.password)
        .await
        .map(session)
}

pub async fn sign_in(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    let body: EmailAndPassword = read_body(&request, EMAIL_AND_PASSWORD)?;
    let project = Project::find_or_fail(key.project_id).await?;

    accounts::sign_in(
        &connections,
        &project,
        origin(&key, &request),
        &body.email,
        &body.password,
    )
    .await
    .map(session)
}

pub async fn refresh(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        refresh_token: String,
    }

    let body: Body = read_body(&request, r#"{"refresh_token": "stacship_refresh_..."}"#)?;
    let project = Project::find_or_fail(key.project_id).await?;

    accounts::refresh(&connections, &project, origin(&key, &request), &body.refresh_token)
        .await
        .map(session)
}

/// Takes the refresh token, so an app can sign out after its access token has expired.
pub async fn sign_out(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        refresh_token: String,
        #[serde(default)]
        everywhere: bool,
    }

    let body: Body = read_body(
        &request,
        r#"{"refresh_token": "stacship_refresh_...", "everywhere": false}"#,
    )?;
    let project = Project::find_or_fail(key.project_id).await?;
    let from = origin(&key, &request);
    let ended = accounts::sign_out(&connections, &project, from, &body.refresh_token, body.everywhere).await?;

    Ok(Json(json!({ "sessions_ended": ended })))
}

pub async fn forgot_password(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    let body: Address = read_body(&request, ADDRESS)?;
    let project = Project::find_or_fail(key.project_id).await?;

    accounts::forgot_password(&connections, &project, origin(&key, &request), &body.email)
        .await
        .map(sent)
}

pub async fn reset_password(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    let body: CodeAndPassword = read_body(&request, CODE_AND_PASSWORD)?;
    let project = Project::find_or_fail(key.project_id).await?;
    let from = origin(&key, &request);

    accounts::reset_password(&connections, &project, from, &body.email, &body.code, &body.password)
        .await
        .map(session)
}

pub async fn show(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<EndUser>> {
    let project = Project::find_or_fail(key.project_id).await?;

    accounts::user(&connections, &project, signed_in(&request)?)
        .await
        .map(Json)
}

pub async fn change_password(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        current_password: Option<String>,
        password: String,
    }

    let person = signed_in(&request)?;
    let body: Body = read_body(&request, r#"{"current_password": "...", "password": "..."}"#)?;
    let project = Project::find_or_fail(key.project_id).await?;
    let from = origin(&key, &request);
    let ended = accounts::change_password(
        &connections,
        &project,
        from,
        person,
        body.current_password.as_deref(),
        &body.password,
    )
    .await?;

    Ok(Json(json!({ "sessions_ended": ended })))
}

pub async fn change_email(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        email: String,
        password: Option<String>,
    }

    let person = signed_in(&request)?;
    let body: Body = read_body(&request, EMAIL_AND_PASSWORD)?;
    let project = Project::find_or_fail(key.project_id).await?;
    let from = origin(&key, &request);

    accounts::change_email(
        &connections,
        &project,
        from,
        person,
        &body.email,
        body.password.as_deref(),
    )
    .await
    .map(sent)
}

pub async fn confirm_email(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<EndUser>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        code: String,
    }

    let person = signed_in(&request)?;
    let body: Body = read_body(&request, r#"{"code": "123456"}"#)?;
    let project = Project::find_or_fail(key.project_id).await?;

    accounts::confirm_email(&connections, &project, origin(&key, &request), person, &body.code)
        .await
        .map(Json)
}

/// Delete one's own account.
pub async fn destroy(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        password: Option<String>,
    }

    let person = signed_in(&request)?;
    let body: Body = read_body(&request, r#"{"password": "..."}"#)?;
    let project = Project::find_or_fail(key.project_id).await?;
    let from = origin(&key, &request);
    accounts::delete(&connections, &project, from, person, body.password.as_deref()).await?;

    Ok(Json(json!({ "deleted": person.user_id })))
}
