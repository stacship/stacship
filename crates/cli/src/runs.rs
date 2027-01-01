//! Starting agents and following their runs.

use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::actions::Context;
use crate::problem::Problem;

/// How many times in a row the connection can fail while watching.
const MAX_FAILURES: u32 = 5;
/// The most events in one answer of the API.
pub const MOST_EVENTS: u32 = 1000;

#[derive(Debug, Default)]
pub struct Filter {
    pub agent: Option<String>,
    pub status: Option<String>,
    /// Only runs that started before this one.
    pub before: Option<String>,
    pub limit: Option<u32>,
}

/// How long to watch a run that doesn't end.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    pub limit: Option<Duration>,
    /// Keep watching while a person decides something, instead of stopping there.
    pub waits_for_people: bool,
}

/// Where a run is, for whoever watched it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Completed,
    /// Or cancelled.
    Failed,
    NeedsPerson,
    /// It still works, sleeps or is in line.
    GoesOn,
}

pub fn state(run: &Value) -> State {
    match run["status"].as_str() {
        Some("completed") => State::Completed,
        Some("failed" | "cancelled") => State::Failed,
        _ if undecided(run).next().is_some() => State::NeedsPerson,
        _ => State::GoesOn,
    }
}

/// The names of what a person still has to decide.
pub fn undecided(run: &Value) -> impl Iterator<Item = &str> {
    let has_ended = matches!(run["status"].as_str(), Some("completed" | "failed" | "cancelled"));
    let approvals = run["approvals"].as_array().into_iter().flatten();

    approvals
        .filter(move |approval| !has_ended && approval["approved"].is_null())
        .filter_map(|approval| approval["name"].as_str())
}

impl Context {
    /// Start an agent. Returns at once, with the run.
    pub fn start_run(&self, agent: &str, input: Option<&Value>, as_public: bool) -> Result<Value, Problem> {
        let mut body = json!({});
        if as_public {
            body["as"] = "public".into();
        }
        if let Some(input) = input {
            body["input"] = input.clone();
        }

        self.send(&format!("/agents/{}/runs", part(agent, "an agent's name")?), &body)
    }

    pub fn list_runs(&self, filter: &Filter) -> Result<Value, Problem> {
        let limit = filter.limit.map(|limit| limit.to_string());
        let given = [
            ("agent", filter.agent.as_deref()),
            ("status", filter.status.as_deref()),
            ("before", filter.before.as_deref()),
            ("limit", limit.as_deref()),
        ];
        let mut path = "/runs".to_owned();
        for (name, value) in given {
            if let Some(value) = value {
                path += if path.contains('?') { "&" } else { "?" };
                path += &format!("{name}={}", part(value, &format!("a value for `{name}`"))?);
            }
        }

        self.with_key(|server, key| server.get(&path, key))
    }

    /// Everything about one run.
    pub fn run(&self, id: &str) -> Result<Value, Problem> {
        let path = run_path(id)?;

        self.with_key(|server, key| server.get(&path, key))
    }

    pub fn cancel_run(&self, id: &str) -> Result<Value, Problem> {
        self.send(&format!("{}/cancel", run_path(id)?), &json!({}))
    }

    /// Continue a failed run with the step that failed.
    pub fn retry_run(&self, id: &str) -> Result<Value, Problem> {
        self.send(&format!("{}/retry", run_path(id)?), &json!({}))
    }

    /// What happened in a run after the event `after`: up to `limit` events, with a model's text in one piece.
    pub fn events(&self, id: &str, after: i64, kind: Option<&str>, limit: u32) -> Result<Value, Problem> {
        let mut path = format!("{}/events?after={after}&limit={limit}", run_path(id)?);
        if let Some(kind) = kind {
            path += &format!("&kind={}", part(kind, "a kind of event")?);
        }
        let mut answer = self.with_key(|server, key| server.get(&path, key))?;
        if let Some(events) = answer["events"].as_array_mut() {
            *events = joined(std::mem::take(events));
        }

        Ok(answer)
    }

    /// The last event of a run, which has ended. A new try comes after it.
    pub fn last_end(&self, id: &str) -> Result<i64, Problem> {
        let ends = self.events(id, 0, Some("ended"), MOST_EVENTS)?;

        Ok(ends["events"]
            .as_array()
            .and_then(|ends| ends.last())
            .and_then(|end| end["id"].as_i64())
            .unwrap_or_default())
    }

    /// Give each event after `after` to `show` while it happens. Returns the run once it has ended, needs a person, or
    /// `patience` is over.
    pub fn watch_run(
        &self,
        id: &str,
        mut after: i64,
        patience: Patience,
        show: &mut dyn FnMut(&Value),
    ) -> Result<Value, Problem> {
        let path = run_path(id)?;
        let deadline = patience.limit.map(|limit| Instant::now() + limit);
        let (mut has_ended, mut is_connected, mut failures) = (false, false, 0);
        loop {
            let left = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            if left.is_some_and(|left| left.is_zero()) {
                return self.run(id);
            }
            let mut needs_person = None;
            let watched = self.with_key(|server, key| {
                server.watch(&format!("{path}/events?after={after}"), key, left, &mut |event| {
                    is_connected = true;
                    failures = 0;
                    after = event["id"].as_i64().unwrap_or(after);
                    // A failed run that was tried again goes on after this...
                    has_ended = event["kind"] == "ended";
                    show(event);
                    if event["kind"] == "approval_asked" && !patience.waits_for_people {
                        // It can be an old one that is long decided...
                        let run = server.get(&path, key)?;
                        needs_person = (state(&run) == State::NeedsPerson).then_some(run);
                    }

                    Ok(needs_person.is_none())
                })?;

                Ok(Value::Null)
            });
            if let Some(run) = needs_person {
                return Ok(run);
            }
            match watched {
                Ok(_) if has_ended => return self.run(id),
                Ok(_) => {}
                Err(_) if deadline.is_some_and(|deadline| Instant::now() >= deadline) => {}
                Err(problem) => {
                    failures += 1;
                    if problem.code != "server_unreachable" || !is_connected || failures > MAX_FAILURES {
                        return Err(problem);
                    }
                }
            }
            // The server ends each connection after a few minutes. If it restarts, this is long enough to notice...
            let pause = Duration::from_millis(500) * (failures + 1);
            thread::sleep(left.map_or(pause, |left| left.min(pause)));
        }
    }
}

/// A part of an address, from a command or a model.
pub fn part<'a>(text: &'a str, what: &str) -> Result<&'a str, Problem> {
    let fits = !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if fits {
        return Ok(text);
    }

    Err(Problem::usage(format!("`{text}` isn't {what}.")))
}

fn run_path(id: &str) -> Result<String, Problem> {
    let id = part(id, "a run's ID. `stacship runs` lists them")?;

    Ok(format!("/runs/{id}"))
}

/// The parts of a model's text in one event, with the last one's ID.
pub fn joined(events: Vec<Value>) -> Vec<Value> {
    let mut all: Vec<Value> = Vec::new();
    for event in events {
        match all.last_mut() {
            Some(last) if last["kind"] == "text" && event["kind"] == "text" => {
                let text =
                    [&last["data"]["text"], &event["data"]["text"]].map(|text| text.as_str().unwrap_or_default());
                last["data"]["text"] = text.concat().into();
                last["id"] = event["id"].clone();
            }
            _ => all.push(event),
        }
    }

    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_needs_a_person_only_until_they_decide() {
        let run = |status: &str, approved: Value| {
            state(&json!({ "status": status, "approvals": [{ "name": "publish", "approved": approved }] }))
        };
        assert_eq!(run("waiting", Value::Null), State::NeedsPerson);
        assert_eq!(run("waiting", json!(true)), State::GoesOn);
        assert_eq!(run("cancelled", Value::Null), State::Failed);
        assert_eq!(state(&json!({ "status": "waiting", "approvals": [] })), State::GoesOn);
        assert_eq!(state(&json!({ "status": "completed" })), State::Completed);
    }

    #[test]
    fn a_models_text_is_one_event() {
        let text = |id: i64, text: &str| json!({ "id": id, "kind": "text", "data": { "text": text } });
        let answered = json!({ "id": 3, "kind": "model_answered", "data": {} });
        assert_eq!(
            joined(vec![text(1, "Hel"), text(2, "lo"), answered.clone(), text(4, "x")]),
            [text(2, "Hello"), answered, text(4, "x")]
        );
    }

    #[test]
    fn only_names_and_ids_get_into_an_address() {
        assert_eq!(run_path("01a2-b5").unwrap(), "/runs/01a2-b5");
        for wrong in ["", "../agents", "a/b", "a?b", "a b"] {
            assert_eq!(run_path(wrong).unwrap_err().code, "usage", "{wrong}");
        }
    }
}
