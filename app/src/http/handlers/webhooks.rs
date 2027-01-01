//! The addresses that services such as Stripe call. Who calls is only known by the signature.

use laravel::http::HeaderMap;
use laravel::prelude::*;
use serde_json::json;

use crate::errors::{ApiError, ErrorCode};
use crate::services::webhooks::{self, Answer};

pub async fn store(
    Params((project, webhook)): Params<(String, String)>,
    headers: HeaderMap,
    request: Request,
) -> laravel::Result<Response> {
    let body = request.content().ok_or_else(|| {
        ApiError::build(
            ErrorCode::InvalidBody,
            "A webhook takes no form with files.",
            "Let the service send JSON.",
        )
    })?;

    Ok(
        match webhooks::receive(&project, &webhook, &headers, body.as_ref()).await? {
            Answer::Saved(job) => Json(json!({ "job": job })).into_response(),
            Answer::Ping => Json(json!({ "job": null })).into_response(),
            Answer::SavedQuietly => ().into_response(),
            Answer::Question(text) => plain(text),
        },
    )
}

/// Whether the address is ours. Only Meta asks this way.
pub async fn show(Params((project, webhook)): Params<(String, String)>, request: Request) -> laravel::Result<Response> {
    let query = request.uri().query().unwrap_or_default();

    Ok(plain(webhooks::answer(&project, &webhook, query).await?))
}

/// Never as a page, because the text comes from outside.
fn plain(text: String) -> Response {
    text.into_response()
        .with_header("Content-Type", "text/plain; charset=utf-8")
        .with_header("X-Content-Type-Options", "nosniff")
}
