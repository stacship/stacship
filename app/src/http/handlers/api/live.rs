//! Rows, files, runs and jobs as they change, for apps that show them.

use std::time::Duration;

use laravel::container::Inject;
use laravel::http::sse::{Event, EventStream};
use laravel::prelude::*;
use tokio::time::timeout;

use crate::http::guards;
use crate::http::handlers::api::read_body;
use crate::http::middleware::missing_scope;
use crate::models::{ApiKey, Project};
use crate::services::live::{Live, STREAMED, Wanted};
use crate::services::project_connections::ProjectConnections;

/// How long someone may take to receive one event. What waits for them is in our memory.
const LONGEST_SEND: Duration = Duration::from_secs(20);

pub async fn store(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    live: Inject<Live>,
    request: Request,
) -> laravel::Result<EventStream> {
    let wanted: Wanted = read_body(&request, r#"{"rows": {"open": "orders?status=eq.open"}}"#)?;
    if let Some(scope) = wanted.scopes().into_iter().find(|scope| !key.allows(*scope)) {
        return Err(missing_scope(scope));
    }
    let project = Project::find_or_fail(key.project_id).await?;
    let caller = guards::caller(&key, &request);
    let mut stream = live.watch(&connections, &project, &key, &caller, wanted).await?;

    Ok(EventStream::channel(async move |sender| {
        while let Some(event) = stream.next().await {
            let sent = sender.send(Event::new(event.name, event.data));
            match timeout(LONGEST_SEND, sent).await {
                Ok(sent) => sent?,
                Err(_) => break,
            }
        }

        Ok(())
    })
    .with_header("cache-control", STREAMED)
    // Not after the end, so apps connect again...
    .without_end_event())
}
