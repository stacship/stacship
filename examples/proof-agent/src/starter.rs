//! Starts other agents and jobs.

use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Input {
    name: String,
    #[serde(default)]
    input: Value,
    at: Option<String>,
    /// In seconds.
    after: Option<u64>,
    /// Fail after it was started, so that the step runs again.
    #[serde(default)]
    stumble: bool,
}

/// Starts something in a step.
#[stacship::agent(public)]
async fn starter(run: &Run, input: Input) -> Result<Value> {
    let mut start = run.start(&input.name, &input.input);
    if let Some(time) = input.at {
        start = start.at(time);
    }
    if let Some(seconds) = input.after {
        start = start.after(Duration::from_secs(seconds));
    }
    let stumble = input.stumble;
    let job = run
        .step("start", async move {
            let job = start.await?;
            if stumble {
                return Err(Error::temporary("stumbled after starting it"));
            }

            Ok(job)
        })
        .await?;

    Ok(json!(job))
}
