//! The project's jobs, and the schedules and webhooks that start some of them.

use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::actions::Context;
use crate::problem::Problem;
use crate::runs::part;
use crate::server::with_query;

#[derive(Debug, Default)]
pub struct Filter {
    pub name: Option<String>,
    pub status: Option<String>,
    /// Only jobs from before this one.
    pub before: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Default)]
pub struct NewJob {
    /// An agent, or one of `[jobs]`.
    pub name: String,
    pub input: Option<Value>,
    /// Not before this time, such as `2027-03-01T08:00:00Z`.
    pub run_at: Option<String>,
    pub priority: Option<i16>,
}

/// Whether nothing happens to the job any more, unless someone tries it again.
pub fn has_ended(job: &Value) -> bool {
    matches!(job["status"].as_str(), Some("succeeded" | "dead" | "cancelled"))
}

impl Context {
    pub fn list_jobs(&self, filter: Filter) -> Result<Value, Problem> {
        let limit = filter.limit.map(|limit| limit.to_string());
        let given = [
            ("name", filter.name),
            ("status", filter.status),
            ("before", filter.before),
            ("limit", limit),
        ];

        self.with_key(|server, key| server.get(&with_query("/jobs", &given), key))
    }

    /// Everything about one job.
    pub fn job(&self, id: &str) -> Result<Value, Problem> {
        let path = job_path(id)?;

        self.with_key(|server, key| server.get(&path, key))
    }

    /// Put a job in the queue. Returns at once.
    pub fn start_job(&self, new: &NewJob) -> Result<Value, Problem> {
        let mut body = json!({ "name": new.name });
        if let Some(input) = &new.input {
            body["input"] = input.clone();
        }
        if let Some(time) = &new.run_at {
            body["run_at"] = time.as_str().into();
        }
        if let Some(priority) = new.priority {
            body["priority"] = priority.into();
        }

        self.send("/jobs", &body)
    }

    pub fn cancel_job(&self, id: &str) -> Result<Value, Problem> {
        self.send(&format!("{}/cancel", job_path(id)?), &json!({}))
    }

    /// Let a dead job try again.
    pub fn retry_job(&self, id: &str) -> Result<Value, Problem> {
        self.send(&format!("{}/retry", job_path(id)?), &json!({}))
    }

    /// The job once it has ended, or as it is after `limit`.
    pub fn wait_for_job(&self, job: Value, limit: Option<Duration>) -> Result<Value, Problem> {
        let id = job["id"].as_str().unwrap_or_default().to_owned();
        let started = Instant::now();
        let mut job = job;
        // Most jobs only start an agent, which takes no time...
        let mut pause = Duration::from_millis(200);
        while !has_ended(&job) {
            let left = limit.map(|limit| limit.saturating_sub(started.elapsed()));
            if left.is_some_and(|left| left.is_zero()) {
                break;
            }
            thread::sleep(left.map_or(pause, |left| left.min(pause)));
            pause = (pause * 2).min(Duration::from_secs(2));
            job = self.job(&id)?;
        }

        Ok(job)
    }

    pub fn list_schedules(&self) -> Result<Value, Problem> {
        self.with_key(|server, key| server.get("/schedules", key))
    }

    pub fn pause_schedule(&self, name: &str) -> Result<Value, Problem> {
        self.send(
            &format!("/schedules/{}/pause", part(name, "a schedule's name")?),
            &json!({}),
        )
    }

    pub fn resume_schedule(&self, name: &str) -> Result<Value, Problem> {
        self.send(
            &format!("/schedules/{}/resume", part(name, "a schedule's name")?),
            &json!({}),
        )
    }

    pub fn list_webhooks(&self) -> Result<Value, Problem> {
        self.with_key(|server, key| server.get("/webhooks", key))
    }

    /// Send an event as the service would. Returns the job that it starts.
    pub fn test_webhook(&self, name: &str, event: Option<&str>, body: Option<&Value>) -> Result<Value, Problem> {
        let mut sample = json!({});
        if let Some(event) = event {
            sample["event"] = event.into();
        }
        if let Some(body) = body {
            sample["body"] = body.clone();
        }

        self.send(&format!("/webhooks/{}/test", part(name, "a webhook's name")?), &sample)
    }
}

fn job_path(id: &str) -> Result<String, Problem> {
    let id = part(id, "a job's ID. `stacship jobs` lists them")?;

    Ok(format!("/jobs/{id}"))
}
