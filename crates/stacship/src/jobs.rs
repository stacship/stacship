use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Error, Result, rt};

/// Work to start, made with [`Run::start`](crate::Run::start). Awaiting it returns the [`Job`].
///
/// ```no_run
/// # use stacship::prelude::*;
/// # async fn example(run: &Run) -> Result<()> {
/// // `[jobs.send-invoice]` in stacship.toml, which calls the customer's own server.
/// run.step("invoice", run.start("send-invoice", json!({ "order": 42 }))).await?;
/// // Another agent, tomorrow.
/// let tomorrow = Duration::from_secs(24 * 60 * 60);
/// run.step("remind", run.start("reminder", json!({ "order": 42 })).after(tomorrow)).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[must_use = "it does nothing until it's given to `run.step`"]
pub struct Start {
    name: String,
    input: std::result::Result<Value, String>,
    at: Option<String>,
    after: Option<u64>,
}

impl Start {
    pub(crate) fn new(name: String, input: impl Serialize) -> Self {
        Self {
            name,
            input: serde_json::to_value(input).map_err(|error| error.to_string()),
            at: None,
            after: None,
        }
    }

    /// Start it at this time, such as `2027-03-01T08:00:00Z` or a `timestamptz` that the database returned. A time that is
    /// over means now.
    pub fn at(mut self, time: impl Into<String>) -> Self {
        (self.at, self.after) = (Some(time.into()), None);
        self
    }

    /// Start it this long from now, up to a year.
    pub fn after(mut self, duration: Duration) -> Self {
        (self.at, self.after) = (None, Some(duration.as_secs()));
        self
    }

    fn args(self) -> Result<Value> {
        let input = self.input.map_err(Error::new)?;

        Ok(json!({ "name": self.name, "input": input, "at": self.at, "after": self.after }))
    }
}

impl IntoFuture for Start {
    type Output = Result<Job>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output>>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move { rt::function("jobs.start", self.args()?).await })
    }
}

/// Work that waits in the project's queue. If it fails, it's tried again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_time_counts() {
        let start = Start::new("report".into(), json!({ "kind": "daily" }));
        let minute = Duration::from_secs(60);
        assert_eq!(
            start.clone().at("2027-03-01T08:00:00Z").after(minute).args().unwrap(),
            json!({ "name": "report", "input": { "kind": "daily" }, "at": null, "after": 60 })
        );
        assert_eq!(
            start.after(minute).at("2027-03-01T08:00:00Z").args().unwrap()["after"],
            Value::Null
        );
    }

    #[test]
    fn an_input_that_isnt_json_is_an_error() {
        let input = std::collections::BTreeMap::from([((1, 2), 3)]);
        assert!(Start::new("report".into(), input).args().is_err());
    }
}
