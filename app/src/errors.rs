//! The one shape of every error under `/api`: a stable code, what went wrong, and what to do about it.
//!
//! `{"error": {"code": "table_not_found", "message": "...", "fix": "..."}}`

use std::borrow::Cow;

use laravel::errors::{self, Errors};
use laravel::http::StatusCode;
use laravel::inertia::props;
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::services::failures::Mistake;

/// What programs decide on, so a code never changes its meaning. Messages and fixes may.
///
/// Also listed in `openapi.json` and `docs/08-data-api.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    InvalidBody,
    InvalidQuery,
    InvalidValue,
    ColumnNotFound,
    FilterRequired,
    AnswerTooLarge,
    QueryTimeout,
    RefusedByDatabase,
    ReadOnly,
    InvalidFiles,
    SqlFailed,
    LoginExpired,
    SignInFailed,
    CodeInvalid,
    FileTooLarge,
    FileTypeRefused,
    KeyMissing,
    KeyInvalid,
    TokenInvalid,
    SignatureInvalid,
    ScopeMissing,
    PermissionDenied,
    RecentSignInRequired,
    EmailNotConfirmed,
    ProjectSuspended,
    ProjectDeleted,
    NotFound,
    TableNotFound,
    BucketNotFound,
    MethodNotAllowed,
    AlreadyExists,
    ReferenceConflict,
    WriteConflict,
    MigrationChanged,
    MigrationMissing,
    ProjectNotReady,
    AgentsNotReady,
    RunConflict,
    JobConflict,
    StorageFull,
    DatabaseFull,
    LimitReached,
    UploadIncomplete,
    RestoreRunning,
    BodyTooLarge,
    RateLimited,
    ServerError,
    ProjectBusy,
    TableLocked,
    ProviderUnreachable,
    StorageUnreachable,
}

impl ErrorCode {
    pub fn status(self) -> u16 {
        match self {
            Self::InvalidRequest
            | Self::InvalidBody
            | Self::InvalidQuery
            | Self::InvalidValue
            | Self::ColumnNotFound
            | Self::FilterRequired
            | Self::AnswerTooLarge
            | Self::QueryTimeout
            | Self::RefusedByDatabase
            | Self::ReadOnly
            | Self::InvalidFiles
            | Self::SqlFailed
            | Self::LoginExpired
            | Self::SignInFailed
            | Self::CodeInvalid
            | Self::FileTooLarge
            | Self::FileTypeRefused => 400,
            Self::KeyMissing | Self::KeyInvalid | Self::TokenInvalid | Self::SignatureInvalid => 401,
            Self::ScopeMissing
            | Self::PermissionDenied
            | Self::RecentSignInRequired
            | Self::EmailNotConfirmed
            | Self::ProjectSuspended => 403,
            Self::NotFound | Self::TableNotFound | Self::BucketNotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::AlreadyExists
            | Self::ReferenceConflict
            | Self::WriteConflict
            | Self::MigrationChanged
            | Self::MigrationMissing
            | Self::ProjectNotReady
            | Self::AgentsNotReady
            | Self::RunConflict
            | Self::JobConflict
            | Self::StorageFull
            | Self::DatabaseFull
            | Self::LimitReached
            | Self::UploadIncomplete
            | Self::RestoreRunning => 409,
            Self::ProjectDeleted => 410,
            Self::BodyTooLarge => 413,
            Self::RateLimited => 429,
            Self::ServerError => 500,
            Self::ProjectBusy | Self::TableLocked | Self::ProviderUnreachable | Self::StorageUnreachable => 503,
        }
    }
}

#[derive(Debug, Serialize, thiserror::Error)]
#[error("{message} {fix}")]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: Cow<'static, str>,
    pub fix: Cow<'static, str>,
}

impl ApiError {
    /// An error with the code's status. `message` says what went wrong and `fix` what to do next.
    pub fn build(
        code: ErrorCode,
        message: impl Into<Cow<'static, str>>,
        fix: impl Into<Cow<'static, str>>,
    ) -> laravel::Error {
        let error = laravel::Error::new(
            code.status(),
            Self {
                code,
                message: message.into(),
                fix: fix.into(),
            },
        );

        // It will work again soon, so clients that know this header can wait by themselves...
        match code.status() {
            503 => error.with_header("Retry-After", "1"),
            _ => error,
        }
    }

    /// Show a mistake next to the form that made it, instead of on a page of its own.
    pub fn on_form(error: laravel::Error, field: &str) -> laravel::Error {
        match error.downcast_ref::<Self>() {
            Some(problem) if problem.code.status() < 500 => refuse(field, problem.message.to_string()),
            _ => error,
        }
    }

    /// Describe an error that the framework made, such as for an address that doesn't exist.
    fn describe(response: &Response, error: &laravel::Error) -> Self {
        let challenge = response
            .headers()
            .get("www-authenticate")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let (code, message, fix): (_, Cow<_>, _) = match response.status().as_u16() {
            // Only for what a person's login does. Routes for a project's key explain it themselves...
            401 => (
                if challenge.contains("invalid_token") {
                    ErrorCode::KeyInvalid
                } else {
                    ErrorCode::KeyMissing
                },
                "This needs the login of a person, and there is none or it has expired.".into(),
                "Run `stacship login`. A person approves it in the dashboard.",
            ),
            403 => (
                ErrorCode::PermissionDenied,
                errors::public_message(error).into(),
                "Ask an owner or admin of the team.",
            ),
            404 => (
                ErrorCode::NotFound,
                "There is nothing at this address.".into(),
                "`/api/v1/openapi.json` describes every address.",
            ),
            405 => (
                ErrorCode::MethodNotAllowed,
                "This address doesn't take this method.".into(),
                "Use one of the methods in the `Allow` header.",
            ),
            413 => (
                ErrorCode::BodyTooLarge,
                "The body is too large.".into(),
                "Send fewer rows or files at once.",
            ),
            429 => (
                ErrorCode::RateLimited,
                "There were too many requests.".into(),
                "Wait as many seconds as the `Retry-After` header says.",
            ),
            422 => (
                ErrorCode::InvalidBody,
                errors::public_message(error).into(),
                "Compare the body with `/api/v1/openapi.json`.",
            ),
            400..500 => (
                ErrorCode::InvalidRequest,
                errors::public_message(error).into(),
                "Compare the request with `/api/v1/openapi.json`.",
            ),
            _ => (
                ErrorCode::ServerError,
                errors::public_message(error).into(),
                "This is a problem in StacShip. Try again, and report it with the `x-request-id` header if it stays.",
            ),
        };

        Self {
            code,
            message,
            fix: fix.into(),
        }
    }
}

fn refuse(field: &str, message: String) -> laravel::Error {
    let refused = || -> laravel::Result<()> { invalid!(field.to_owned() => message) };

    refused().expect_err("this always refuses")
}

pub fn configure(errors: &mut Errors) {
    // Customers see why their own agents fail. It's not a problem of the platform...
    errors.dont_report::<Mistake>();
    // A form that is refused is kept in the session, and a secret mustn't be...
    errors.dont_flash(["value"]);
    errors.respond(respond);
    errors.render(|error: &ApiError, request, status| page(error, request, status));
}

/// Give every error under `/api` and `/hooks` the same shape, wherever it came from.
fn respond(response: Response, error: &laravel::Error, request: &Request) -> Response {
    if !is_api(request) {
        return response;
    }
    let described;
    let error = match error.downcast_ref::<ApiError>() {
        Some(error) => error,
        None => {
            described = ApiError::describe(&response, error);
            &described
        }
    };
    let body = json!({ "error": error });
    let mut response = response.with_body(Json(body));
    // The framework answers 422 for what the API calls a bad request...
    if response.status() == StatusCode::UNPROCESSABLE_ENTITY {
        *response.status_mut() = StatusCode::BAD_REQUEST;
    }

    response
}

/// Show the dashboard what went wrong. The default page hides that when the status is 500 or more.
fn page(error: &ApiError, request: &Request, status: StatusCode) -> Option<Response> {
    if is_api(request) {
        return None;
    }
    let shown = json!({ "status": status.as_u16(), "message": error.to_string() });
    let page = request.inertia()?.render("Error", props! { error => shown });

    Some((status, page).into_response())
}

fn is_api(request: &Request) -> bool {
    ["/api/", "/hooks/"]
        .iter()
        .any(|start| request.path().starts_with(start))
}
