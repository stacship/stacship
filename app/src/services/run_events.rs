//! What happens in a run, as rows that anyone watching it reads. They work across processes, and a watcher whose
//! connection dropped continues where it stopped.

use std::time::{Duration, Instant};

use laravel::db;
use laravel::http::Json;
use laravel::http::sse::{Event, EventStream};
use laravel::time::{Timestamp, ToSpan};
use laravel::workflow::RunId;
use serde::Serialize;
use serde_json::{Value, json};

use super::failures::clean;
use super::live::STREAMED;

/// How often a watcher looks for new events, and how long text is collected before it's saved.
const PACE: Duration = Duration::from_millis(250);
/// After five seconds without an event, a watcher looks only once a second.
const QUIET: u32 = 20;
const QUIET_PACE: Duration = Duration::from_secs(1);
/// Then the watcher has to connect again, which checks again whether they may see the run.
const LONGEST_WATCH: Duration = Duration::from_secs(300);
/// How often a watcher looks for the last event of a run that has ended. Its server may have stopped before saving it.
const LAST_LOOKS: u32 = 8;
const BATCH: i64 = 500;

/// Lines that one run can log.
const MAX_LOGS: i64 = 1_000;

/// The last event of a run, unless someone tries a failed one again.
pub const ENDED: &str = "ended";
/// A person has to decide something before the run goes on.
pub const APPROVAL_ASKED: &str = "approval_asked";
pub const APPROVAL_DECIDED: &str = "approval_decided";
/// A model finished one turn. Has its tokens and cost.
pub const MODEL_ANSWERED: &str = "model_answered";
/// The agent pauses. Has when it goes on.
pub const SLEEPING: &str = "sleeping";
/// A line the agent wrote with `run.log()`.
pub const LOG: &str = "log";
/// Only for those who watch: the run's status, when they connect and whenever it changes.
const STATUS: &str = "status";

/// Every kind of event that is saved.
pub const KINDS: [&str; 10] = [
    "step_started",
    "step_finished",
    "step_failed",
    "text",
    MODEL_ANSWERED,
    LOG,
    SLEEPING,
    APPROVAL_ASKED,
    APPROVAL_DECIDED,
    ENDED,
];

/// `RunEvent` in resources/js/types.ts
#[derive(Debug, Serialize)]
pub struct RunEvent {
    /// Null for what isn't saved.
    pub id: Option<i64>,
    pub kind: String,
    pub data: Value,
    pub at: Timestamp,
}

impl RunEvent {
    fn unsaved(kind: &str, data: Value) -> Self {
        Self {
            id: None,
            kind: kind.into(),
            data,
            at: laravel::now().into(),
        }
    }

    fn send(self) -> Event {
        let id = self.id;
        let event = Event::new(self.kind.clone(), Json(self));
        match id {
            Some(id) => event.id(id.to_string()),
            None => event,
        }
    }
}

fn read(row: &db::Row) -> laravel::Result<RunEvent> {
    Ok(RunEvent {
        id: Some(row.try_get("id")?),
        kind: row.try_get("kind")?,
        data: serde_json::from_str(&row.try_get::<String>("data")?)?,
        at: row.try_get("created_at")?,
    })
}

pub async fn record(run: RunId, kind: &str, data: &Value) -> laravel::Result<()> {
    let (run, data, at) = (run.to_string(), data.to_string(), Timestamp::from(laravel::now()));
    db::query!("INSERT INTO run_events (run_id, kind, data, created_at) VALUES ({run}, {kind}, {data}, {at})")
        .insert()
        .await?;

    Ok(())
}

/// What an agent writes with `run.log()`.
pub struct Logs {
    run: RunId,
    /// How many lines are saved, once it's known.
    saved: Option<i64>,
}

impl Logs {
    pub fn new(run: RunId) -> Self {
        Self { run, saved: None }
    }

    pub async fn add(&mut self, message: &str) -> laravel::Result<()> {
        let saved = match self.saved {
            Some(saved) => saved,
            None => {
                let (run, kind) = (self.run.to_string(), LOG);
                db::query!("SELECT count(*) FROM run_events WHERE run_id = {run} AND kind = {kind}")
                    .scalar::<i64>()
                    .await?
                    .unwrap_or_default()
            }
        };
        self.saved = Some(saved);
        if saved > MAX_LOGS {
            return Ok(());
        }
        let message = if saved == MAX_LOGS {
            format!("This run has logged {MAX_LOGS} lines. StacShip leaves out the rest.")
        } else {
            clean(message)
        };
        record(self.run, LOG, &json!({ "message": message })).await?;
        self.saved = Some(saved + 1);

        Ok(())
    }
}

/// Saves a model's text a few times a second instead of for every word.
pub struct Text {
    run: RunId,
    collected: String,
    saved_at: Instant,
}

impl Text {
    pub fn new(run: RunId) -> Self {
        Self {
            run,
            collected: String::new(),
            saved_at: Instant::now(),
        }
    }

    pub async fn add(&mut self, text: &str) -> laravel::Result<()> {
        self.collected.push_str(text);
        if self.saved_at.elapsed() >= PACE {
            self.save().await?;
        }

        Ok(())
    }

    pub async fn save(&mut self) -> laravel::Result<()> {
        if !self.collected.is_empty() {
            let text = std::mem::take(&mut self.collected);
            record(self.run, "text", &json!({ "text": text })).await?;
        }
        self.saved_at = Instant::now();

        Ok(())
    }
}

/// The run's events after the event `after`, and whether there are more. Whoever calls this has checked whose run it is.
pub async fn list(run: &str, after: i64, kind: Option<&str>, limit: i64) -> laravel::Result<(Vec<RunEvent>, bool)> {
    let more = limit + 1;
    let rows = db::query!(
        "SELECT id, kind, data, created_at FROM run_events
         WHERE run_id = {run} AND id > {after} AND ({kind}::text IS NULL OR kind = {kind}) ORDER BY id LIMIT {more}"
    )
    .select()
    .await?;
    let limit = usize::try_from(limit)?;
    let events = rows.iter().take(limit).map(read).collect::<Result<_, _>>()?;

    Ok((events, rows.len() > limit))
}

/// The run's status, and its next events. Read together, so an event is never saved between the two.
async fn look(run: &str, after: i64) -> laravel::Result<(String, Vec<RunEvent>)> {
    // As in `runs::list`, for a run whose workflow is missing...
    let starting = Timestamp::from(laravel::now() - 1.minutes());
    let rows = db::query!(
        "SELECT e.*, coalesce(w.status, CASE WHEN r.created_at > {starting} THEN 'pending' ELSE 'failed' END) AS status
         FROM (SELECT {run}::text AS id) x LEFT JOIN runs r ON r.id = x.id LEFT JOIN workflow_runs w ON w.id = x.id
         LEFT JOIN LATERAL (SELECT id, kind, data, created_at FROM run_events
             WHERE run_id = x.id AND id > {after} ORDER BY id LIMIT {BATCH}) e ON true
         ORDER BY e.id"
    )
    .select()
    .await?;
    let mut events = Vec::new();
    let mut status = String::from("failed");
    for row in &rows {
        status = row.try_get("status")?;
        if row.try_get::<Option<i64>>("id")?.is_some() {
            events.push(read(row)?);
        }
    }

    Ok((status, events))
}

/// Send a run's events after the event `after` until the run ends. Nothing runs once the watcher leaves.
///
/// The stream also stops after five minutes. Whoever gets no [`ENDED`] before that connects again.
pub fn watch(run: RunId, mut after: i64) -> EventStream {
    EventStream::channel(async move |sender| {
        let (run, started) = (run.to_string(), Instant::now());
        let (mut known, mut quiet) = (String::new(), 0);
        while started.elapsed() < LONGEST_WATCH {
            let (status, events) = look(&run, after).await?;
            quiet = if events.is_empty() { quiet + 1 } else { 0 };
            let is_over = matches!(status.as_str(), "completed" | "failed" | "cancelled");
            // Said by the last event instead...
            if status != known && !is_over {
                let changed = RunEvent::unsaved(STATUS, json!({ "status": status }));
                sender.send(changed.send()).await?;
                known.clone_from(&status);
            }

            // In a full batch it can be one from before a failed run was tried again...
            let has_last =
                events.len() < usize::try_from(BATCH)? && events.last().is_some_and(|event| event.kind == ENDED);
            for event in events {
                after = event.id.unwrap_or(after);
                sender.send(event.send()).await?;
            }
            if is_over && has_last {
                return Ok(());
            }
            if is_over && quiet >= LAST_LOOKS {
                let ended = RunEvent::unsaved(ENDED, json!({ "status": status, "reason": null }));
                sender.send(ended.send()).await?;
                return Ok(());
            }
            tokio::time::sleep(if quiet < QUIET { PACE } else { QUIET_PACE }).await;
        }

        Ok(())
    })
    .with_header("cache-control", STREAMED)
    .without_end_event()
}
