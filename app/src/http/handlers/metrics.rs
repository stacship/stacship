//! Numbers about this server, for a tool that draws them.

use laravel::prelude::*;

use crate::services::{server_health, server_metrics};

pub async fn show(request: Request) -> laravel::Result<Response> {
    // Nobody needs to know that there could be such a page...
    let is_allowed = server_metrics::may_see(request.bearer_token()).or_abort(404)?;
    if !is_allowed {
        return Ok(StatusCode::UNAUTHORIZED
            .into_response()
            .with_header("WWW-Authenticate", "Bearer"));
    }

    Ok(server_metrics::page(&server_health::look().await)
        .into_response()
        .with_header("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
        .with_header("Cache-Control", "no-store"))
}
