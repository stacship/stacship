use laravel::auth::Authenticated;
use laravel::http::{Next, Request, Response, middleware};

use crate::errors::{ApiError, ErrorCode};
use crate::http::guards;
use crate::models::{ApiKey, Scope};

/// Let a request through when its API key has `scope`.
#[middleware]
pub async fn require_scope(
    key: Authenticated<ApiKey>,
    request: Request,
    next: Next,
    scope: Scope,
) -> laravel::Result<Response> {
    if !key.allows(scope) {
        return Err(missing_scope(scope));
    }

    Ok(next.run(request).await)
}

/// Refuse requests that act for a user of the app. Without this, they would get what the key may do.
#[middleware]
pub async fn refuse_users(request: Request, next: Next) -> laravel::Result<Response> {
    if guards::has_user(&request) {
        return Err(ApiError::build(
            ErrorCode::PermissionDenied,
            "This can't be done for a signed-in user.",
            "Send only the project's API key, without the user's token. Users can use `/api/v1/data/{table}`, `/api/v1/storage/{bucket}`, and start agents and see their own runs.",
        ));
    }

    Ok(next.run(request).await)
}

/// The answer to a key that may not do something.
pub fn missing_scope(scope: Scope) -> laravel::Error {
    let scope = scope.name();

    ApiError::build(
        ErrorCode::ScopeMissing,
        format!("This API key doesn't have the `{scope}` scope."),
        "Create a key that has it in the dashboard.",
    )
    .with_header(
        "WWW-Authenticate",
        format!("Bearer error=\"insufficient_scope\", scope=\"{scope}\""),
    )
}
