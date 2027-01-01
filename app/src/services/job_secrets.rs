//! Signs what StacShip sends to the customers' servers, in the format of Standard Webhooks, for which there are ready-made
//! libraries. Each project has its own secret, which is shown once and stored encrypted.

use aws_lc_rs::hmac;
use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use laravel::db;
use laravel::time::{Timestamp, ToSpan};

use super::audit;
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// Says what it is, for people and secret scanners.
const PREFIX: &str = "whsec_";
/// How long the old secret still signs, so that the server can change to the new one.
const BOTH_HOURS: i64 = 24;

/// Make the project's secret, or replace it. Returns it, and until when the old one signs as well.
///
/// With `at_once`, the old one stops now. That's for a secret that someone else may know.
pub async fn replace(project: &Project, at_once: bool) -> laravel::Result<(String, Option<Timestamp>)> {
    let mut bytes = [0; 32];
    aws_lc_rs::rand::fill(&mut bytes).map_err(|_| laravel::Error::msg("there are no random numbers"))?;
    let secret = format!("{PREFIX}{}", BASE64.encode(bytes));

    db::transaction(async |tx| {
        tx.query("SELECT id FROM projects WHERE id = $1 FOR UPDATE")
            .bind(project.id)
            .scalar::<u64>()
            .await?;
        let old = Project::find_or_fail(project.id)
            .await?
            .job_secret
            .filter(|_| !at_once)
            .map(|secret| secret.to_string());
        let until = old.is_some().then(|| (laravel::now() + BOTH_HOURS.hours()).into());
        Project::query()
            .filter(Project::id.eq(project.id))
            .update()
            .job_secret(secret.clone())
            .old_job_secret(old)
            .old_job_secret_until(until)
            .await?;
        let summary = format!(
            "Made a new secret for signing jobs{}",
            if at_once { ", at once" } else { "" }
        );
        audit::on_project(project.id, "job_secret.replaced", summary).await?;

        Ok((secret, until))
    })
    .await
}

/// The `webhook-signature` header: one signature for each secret that counts now.
pub(super) fn sign(project: &Project, id: &str, timestamp: i64, body: &str) -> laravel::Result<String> {
    let now = Timestamp::from(laravel::now());
    let old = project
        .old_job_secret
        .as_ref()
        .filter(|_| project.old_job_secret_until.is_some_and(|until| until > now));
    let Some(newest) = &project.job_secret else {
        return Err(ApiError::build(
            ErrorCode::InvalidRequest,
            "This project has no signing secret yet, so its server couldn't check who calls.",
            "Make one with `stacship jobs secret --env-file .env`, and check the signature with it.",
        ));
    };
    let content = format!("{id}.{timestamp}.{body}");
    let signatures = [Some(newest), old]
        .into_iter()
        .flatten()
        .map(|secret| {
            let bytes = BASE64.decode(secret.trim_start_matches(PREFIX))?;
            let key = hmac::Key::new(hmac::HMAC_SHA256, &bytes);

            Ok(format!("v1,{}", BASE64.encode(hmac::sign(&key, content.as_bytes()))))
        })
        .collect::<laravel::Result<Vec<_>>>()?;

    Ok(signatures.join(" "))
}
