//! What programs call, with a project's API key or with the login of a person.

pub mod activity;
pub mod agents;
pub mod auth;
pub mod backups;
pub mod data;
pub mod deploys;
pub mod job_secrets;
pub mod jobs;
pub mod keys;
pub mod live;
pub mod login;
pub mod openapi;
pub mod project;
pub mod projects;
pub mod providers;
pub mod restores;
pub mod runs;
pub mod schedules;
pub mod secrets;
pub mod sql;
pub mod storage;
pub mod tables;
pub mod usage;
pub mod users;
pub mod webhooks;

use laravel::http::Request;
use laravel::prelude::*;
use serde::de::DeserializeOwned;

use crate::errors::{ApiError, ErrorCode};

const MAX_IDEMPOTENCY_KEY: usize = 255;

/// Read a JSON body as it was sent. The framework's own way trims texts, which would change passwords.
fn read_body<T: DeserializeOwned>(request: &Request, example: &str) -> laravel::Result<T> {
    serde_json::from_slice(request.content().or_abort(400)?).map_err(|error| {
        // These would repeat what was sent, such as a password...
        let problem = error.to_string();
        let problem = if problem.starts_with("invalid ") {
            "a field has the wrong type".into()
        } else {
            problem
        };

        ApiError::build(
            ErrorCode::InvalidBody,
            format!("The body can't be read: {problem}."),
            format!("Send JSON like `{example}`."),
        )
    })
}

/// Read a JSON body that may also be left out.
fn read_optional_body<T: DeserializeOwned + Default>(request: &Request, example: &str) -> laravel::Result<T> {
    if request.content().is_none_or(|body| body.is_empty()) {
        return Ok(T::default());
    }

    read_body(request, example)
}

/// What the caller repeats when it isn't sure whether the first request arrived.
fn idempotency_key(request: &Request) -> laravel::Result<Option<&str>> {
    let Some(key) = request.header("idempotency-key") else {
        // Not to be ignored, because someone meant to do this only once...
        if request.headers().contains_key("idempotency-key") {
            return Err(wrong_key());
        }
        return Ok(None);
    };
    if key.trim().is_empty() || key.len() > MAX_IDEMPOTENCY_KEY {
        return Err(wrong_key());
    }

    Ok(Some(key))
}

fn wrong_key() -> laravel::Error {
    ApiError::build(
        ErrorCode::InvalidRequest,
        "The `Idempotency-Key` header can't be used.",
        "Send 1 to 255 plain characters, such as a UUID or `order-42`.",
    )
}
