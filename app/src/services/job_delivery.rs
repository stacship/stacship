//! Brings due jobs to who does them: starts agents, and calls the customers' servers. It runs in the worker of the
//! `default` queue, several times a second. Jobs without a `url` wait here until a worker of the customer fetches them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use laravel::container::{Inject, singleton};
use laravel::http::client::reqwest::Url;
use laravel::http::client::{self, Client, reqwest};
use laravel::task;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use super::failures;
use super::job_secrets;
use super::metering;
use super::outside_requests::{self, explain, host};
use super::project_jobs::{self, MAX_VALUE, Outcome, Work};
use super::work_settings::{JobSettings, Jobs};
use crate::config::services::Jobs as Config;
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// How many jobs this process delivers at once.
const AT_ONCE: usize = 32;
/// How long to wait for a free place before looking again.
const PACE: Duration = Duration::from_millis(250);
/// One turn ends after this, so that a worker that should stop doesn't have to wait.
const TURN: Duration = Duration::from_secs(1);
/// More than any job may take, because each has its own time.
const LONGEST: Duration = Duration::from_mins(6);
/// When to look again whether a project with too many runs has room for another.
const BUSY_WAIT: Duration = Duration::from_secs(10);
/// How much of a server's error message is kept.
const MAX_ERROR: usize = 500;

pub struct JobDelivery {
    client: Client,
    places: Arc<Semaphore>,
    freed: Arc<Notify>,
}

#[singleton]
async fn job_delivery() -> laravel::Result<JobDelivery> {
    let local = laravel::config().section::<Config>().local_urls;

    Ok(JobDelivery {
        client: if local {
            Client::new()
                .timeout(laravel::time::Span::new().seconds(LONGEST.as_secs().cast_signed()))
                .user_agent("StacShip")
                .configure_transport(|transport| transport.redirect(reqwest::redirect::Policy::none()).no_proxy())
        } else {
            outside_requests::public_only(LONGEST)
        },
        places: Arc::new(Semaphore::new(AT_ONCE)),
        freed: Arc::default(),
    })
}

/// How the customer's server answered.
enum Answer {
    /// The result, as JSON.
    Done(String),
    /// It goes on by itself, and reports later.
    Accepted,
    Failed(Outcome, String),
}

/// Deliver what is due, and go on while there is more.
pub async fn deliver(delivery: Inject<JobDelivery>) -> laravel::Result<()> {
    let start = Instant::now();
    loop {
        delivery.start_due().await?;
        // A project may have as many as it can, so each one that ends makes room for the next...
        if delivery.places.available_permits() == AT_ONCE || start.elapsed() > TURN {
            return Ok(());
        }
        let _ = tokio::time::timeout(PACE, delivery.freed.notified()).await;
    }
}

/// End the attempts of servers and workers that stopped.
pub async fn expire() -> laravel::Result<()> {
    project_jobs::expire().await.map(drop)
}

impl JobDelivery {
    /// Wait until nothing is being delivered.
    pub async fn idle(&self) -> laravel::Result<()> {
        self.places
            .acquire_many(u32::try_from(AT_ONCE)?)
            .await
            .map(drop)
            .map_err(Into::into)
    }

    /// Deliver as many due jobs as there are places, in the background.
    async fn start_due(&self) -> laravel::Result<()> {
        let free = self.places.available_permits();
        if free == 0 {
            return Ok(());
        }
        for (project_id, work) in project_jobs::claim_due(free).await? {
            let place = Place {
                _permit: Arc::clone(&self.places).acquire_owned().await?,
                freed: Arc::clone(&self.freed),
            };
            let (client, taken) = (self.client.clone(), work.clone());
            let started = task::background(async move {
                let _place = place;
                deliver_one(&client, project_id, &taken).await
            });
            if started.is_err() {
                // This process is about to stop, so another one does it...
                project_jobs::put_back(project_id, &work, Duration::ZERO).await?;
            }
        }

        Ok(())
    }
}

/// Free again when dropped.
struct Place {
    _permit: OwnedSemaphorePermit,
    freed: Arc<Notify>,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.freed.notify_one();
    }
}

async fn deliver_one(client: &Client, project_id: u64, work: &Work) -> laravel::Result<()> {
    let Some(project) = Project::find(project_id).await? else {
        return Ok(());
    };
    let ended = match Jobs::of(&project).get(&work.name) {
        None => match project_jobs::start_run(project_id, work).await {
            Ok(()) => Ok(()),
            Err(error) if project_jobs::is_conflict(&error) => Err(error),
            Err(error) if is_busy(&error) => project_jobs::put_back(project_id, work, BUSY_WAIT).await,
            Err(error) => {
                let message = failures::describe(error).message;
                project_jobs::fail(&project, &work.id, work.attempt, Outcome::Failed, &message).await
            }
        },
        Some(JobSettings { url: None, .. }) => {
            // Since it was taken, the settings say that a worker fetches it...
            project_jobs::put_back(project_id, work, Duration::ZERO).await
        }
        Some(_) if let Some(wait) = metering::count_outside(project_id).await? => {
            project_jobs::put_back(project_id, work, wait).await
        }
        Some(settings) => match call(client, &project, settings, work).await {
            Answer::Done(result) => project_jobs::succeed(project_id, &work.id, work.attempt, &result).await,
            Answer::Accepted => project_jobs::hand_over(work).await,
            Answer::Failed(outcome, message) => {
                project_jobs::fail(&project, &work.id, work.attempt, outcome, &message).await
            }
        },
    };

    match ended {
        // The server already reported, or the project was deleted...
        Err(error) if project_jobs::is_conflict(&error) || project_jobs::is_missing(&error) => Ok(()),
        ended => ended,
    }
}

/// The project or the user has too many runs, or the project is about to be deleted.
fn is_busy(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|error| matches!(error.code, ErrorCode::RateLimited | ErrorCode::ProjectNotReady))
}

/// Send the job to the customer's server.
async fn call(client: &Client, project: &Project, settings: &JobSettings, work: &Work) -> Answer {
    let failed = |message: String| Answer::Failed(Outcome::Failed, message);
    let Some(url) = settings.url.as_deref().and_then(|url| Url::parse(url).ok()) else {
        return failed("The address in stacship.toml can't be read.".into());
    };
    // Checked when it was deployed, but this server's own setting can have changed since...
    if !laravel::config().section::<Config>().local_urls && !outside_requests::is_allowed(url.as_str()) {
        return failed(format!("{} isn't a public address with `https://`.", host(&url)));
    }

    match tokio::time::timeout(settings.timeout(), send(client, project, &url, work)).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(error)) => failed(failures::describe(error).message),
        Err(_) => Answer::Failed(
            Outcome::TimedOut,
            format!(
                "{} didn't finish its answer within {} seconds.",
                host(&url),
                settings.timeout().as_secs()
            ),
        ),
    }
}

async fn send(client: &Client, project: &Project, url: &Url, work: &Work) -> laravel::Result<Answer> {
    let body = serde_json::to_string(work)?;
    let timestamp = laravel::now().timestamp().as_second();
    let signature = job_secrets::sign(project, &work.id, timestamp, &body)?;
    let response = client
        .post(url.as_str())
        .redact_url()
        // The same for each attempt, so that the server notices a job that it has already done...
        .header("webhook-id", &work.id)
        .header("webhook-timestamp", timestamp.to_string())
        .header("webhook-signature", signature)
        .body(body, "application/json")
        .stream()
        .await
        .map_err(|error| explain(error, url))?;
    let status = response.status().as_u16();
    if status == 202 {
        return Ok(Answer::Accepted);
    }
    let is_success = (200..300).contains(&status);
    let text = read(response, if is_success { MAX_VALUE } else { MAX_ERROR }, url).await?;

    Ok(match (is_success, text) {
        (true, Some(text)) => Answer::Done(as_json(&text)?),
        // The work is done, so doing it again would be worse than not knowing what it answered...
        (true, None) => Answer::Done("null".into()),
        (false, text) => {
            let redirects = if (300..400).contains(&status) {
                " StacShip doesn't follow redirects, so use the final address."
            } else {
                ""
            };
            let text = text.unwrap_or_default();
            let says = if text.trim().is_empty() { "" } else { ": " };

            Answer::Failed(
                Outcome::Failed,
                format!("{} answered {status}{says}{}.{redirects}", host(url), text.trim()),
            )
        }
    })
}

/// What the server answered, or `None` if that's more than `most` bytes. Of an error, the start is enough.
async fn read(response: client::StreamedResponse, most: usize, url: &Url) -> laravel::Result<Option<String>> {
    let mut body = Vec::new();
    let mut chunks = response.chunks();
    while let Some(chunk) = chunks.next().await {
        body.extend_from_slice(&chunk.map_err(|error| explain(error, url))?);
        if body.len() > most {
            if most == MAX_VALUE {
                return Ok(None);
            }
            body.truncate(most);
            break;
        }
    }

    // Postgres can't store this character...
    Ok(Some(String::from_utf8_lossy(&body).replace('\0', "")))
}

/// JSON as it is, and anything else as a text.
fn as_json(text: &str) -> laravel::Result<String> {
    if text.trim().is_empty() {
        return Ok("null".into());
    }

    match serde_json::from_str::<&serde_json::value::RawValue>(text) {
        Ok(json) => Ok(json.get().into()),
        Err(_) => Ok(serde_json::to_string(text)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_answer_can_be_saved_as_json() {
        for (text, json) in [
            ("", "null"),
            (" \n", "null"),
            (r#"{"a": 1}"#, r#"{"a": 1}"#),
            ("ok", r#""ok""#),
            ("<b>\"hi\"</b>", r#""<b>\"hi\"</b>""#),
            ("[1", r#""[1""#),
        ] {
            assert_eq!(as_json(text).unwrap(), json, "{text}");
        }
    }
}
