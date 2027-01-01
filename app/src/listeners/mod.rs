use laravel::auth::events::LoggedIn;
use laravel::event::{Event, listener};
use laravel::workflow::RunId;
use laravel::workflow::events::{RunCancelled, RunCompleted, RunFailed};
use serde_json::{Value, json};

use crate::events::ExampleEvent;
use crate::models::User;
use crate::services::{audit, failure_notices, run_events, step_answers};
use crate::workflows::RUN_AGENT;

#[listener]
pub async fn handle_example(event: Event<ExampleEvent>) {
    tracing::info!(id = event.id, "Example event received");
}

#[listener]
pub async fn note_who_logged_in(event: Event<LoggedIn<User>>) -> laravel::Result<()> {
    audit::acts_as(&event.user, None);

    audit::on_account(event.user.id, "account.logged_in", "Logged in").await
}

#[listener]
pub async fn tell_watchers_a_run_completed(event: Event<RunCompleted>) -> laravel::Result<()> {
    ended(event.run_id, &event.workflow, "completed", None).await
}

#[listener]
pub async fn tell_watchers_a_run_failed(event: Event<RunFailed>) -> laravel::Result<()> {
    let error = event.error.to_string();
    if event.workflow == RUN_AGENT {
        failure_notices::run_failed(event.run_id, &error).await?;
    }

    ended(event.run_id, &event.workflow, "failed", Some(error)).await
}

#[listener]
pub async fn tell_watchers_a_run_was_cancelled(event: Event<RunCancelled>) -> laravel::Result<()> {
    ended(event.run_id, &event.workflow, "cancelled", event.reason.clone()).await
}

async fn ended(run: RunId, workflow: &str, status: &str, reason: Option<String>) -> laravel::Result<()> {
    if workflow != RUN_AGENT {
        return Ok(());
    }
    let data: Value = json!({ "status": status, "reason": reason });
    // A failed run can be tried again, and then continues from these...
    if status != "failed" {
        step_answers::forget(run).await?;
    }

    run_events::record(run, run_events::ENDED, &data).await
}
