//! Write agents that run on StacShip.
//!
//! An agent is an async function. Everything it does to the outside world goes in a step, whose output is saved.
//! After a sleep, an approval or a crash, the function runs again from the top and finished steps return what they
//! saved. So the code between steps must do the same every time, and each step needs its own name.
//!
//! ```no_run
//! use stacship::prelude::*;
//!
//! #[derive(Deserialize, JsonSchema)]
//! struct Input {
//!     menu_id: i64,
//! }
//!
//! #[derive(Serialize, Deserialize, JsonSchema)]
//! struct Edit {
//!     title: String,
//!     /// Two sentences at most.
//!     description: String,
//! }
//!
//! /// Improves the texts of a menu.
//! #[stacship::agent]
//! async fn menu_editor(run: &Run, input: Input) -> Result<Edit> {
//!     let menu = run.db().table("menus").eq("id", input.menu_id);
//!     let current: Value = run.step("load", menu.clone().one()).await?;
//!     let edit: Edit = run
//!         .step(
//!             "edit",
//!             run.ai("claude-sonnet-5-6")
//!                 .prompt(format!("Improve this menu: {current}"))
//!                 .output(),
//!         )
//!         .await?;
//!     run.approval("publish", &edit).await?;
//!     run.step("save", menu.update(&edit)).await?;
//!
//!     Ok(edit)
//! }
//! ```
//!
//! - The doc comment above the function is the description that people and coding agents see.
//! - Only secret keys can start an agent. `#[stacship::agent(signed_in)]` lets every signed-in user of the app start it,
//!   and `#[stacship::agent(public)]` anyone with a public key.
//! - `run.db()` and `run.storage()` may do what whoever started the run may do: everything with a secret key, and what
//!   policies allow for a user or a public key. `skip_policies` next to `signed_in` or `public` lets the agent do
//!   everything also then, which needs a person's approval. `run.user_id()` says which user it is.
//! - `run.log("..")` writes a line for whoever watches the run.
//! - `run.http()` sends requests to other servers, and `run.secret("NAME")` gives it a key without the agent seeing it.
//! - `run.start("name", input)` starts another agent or one of the project's jobs, now or later.
//! - An agent has no clock, randomness, files or network of its own, because it must do the same when it runs again.
//! - A step that fails with [`Error::new`] or `?` ends the run, unless the agent handles the error. Use
//!   [`Error::temporary`] for what may work later.

mod ai;
mod db;
mod error;
mod http;
mod jobs;
#[doc(hidden)]
pub mod rt;
mod storage;

use std::time::Duration;

pub use ai::{Ai, Prompt, Reply, Tool};
pub use db::{Db, Table, Write};
pub use error::{Error, Result};
pub use http::{Http, HttpRequest, HttpResponse, HttpValue, Secret};
pub use jobs::{Job, Start};
pub use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
pub use serde_json::{Value, json};
pub use stacship_macros::agent;
use stacship_protocol::{Begin, Call};
pub use storage::{Bucket, Bytes, File, FileAt, Files, List, Save, Storage};

/// Everything an agent usually needs.
pub mod prelude {
    pub use std::time::Duration;

    pub use serde::{Deserialize, Serialize};

    pub use crate::{Error, JsonSchema, Result, Run, Tool, Value, json};
}

/// The current run.
#[derive(Clone, Copy, Debug)]
pub struct Run(pub(crate) ());

impl Run {
    /// Do `work` once and save its output under `name`, which must be unique within the run.
    ///
    /// If the server stops after the work but before the save, the work runs again. Use an `async` block for more than
    /// one thing: `run.step("name", async { .. Ok(output) })`.
    pub async fn step<T, W>(&self, name: impl Into<String>, work: W) -> Result<T>
    where
        T: Serialize + DeserializeOwned,
        W: IntoFuture<Output = Result<T>>,
    {
        let begin = rt::call(Call::BeginStep { name: name.into() }).await?;

        match serde_json::from_value(begin)? {
            Begin::Recorded { output } => Ok(serde_json::from_value(output)?),
            Begin::Run => {
                let result = work.await;
                let saved = match &result {
                    Ok(output) => Ok(serde_json::to_value(output)?),
                    Err(error) => Err(error.0.clone()),
                };
                rt::call(Call::EndStep { result: saved }).await?;

                result
            }
        }
    }

    /// Pause for `duration`, which can be days. Nothing runs or uses memory in the meantime.
    pub async fn sleep(&self, duration: Duration) -> Result<()> {
        let seconds = duration.as_secs() + u64::from(duration.subsec_nanos() > 0);

        rt::call(Call::Sleep { seconds }).await.map(drop)
    }

    /// Pause until a person approves `name`, which must be unique within the run. They see `details`.
    ///
    /// Returns an error if they reject it.
    pub async fn approval(&self, name: impl Into<String>, details: impl Serialize) -> Result<()> {
        let details = serde_json::to_value(details)?;

        rt::call(Call::Approval {
            name: name.into(),
            details,
        })
        .await
        .map(drop)
    }

    /// Write a line that people see when they watch the run, and that is kept with it.
    ///
    /// It can be anywhere, also outside a step, where it's kept only once although that code runs again. A run can log
    /// 1,000 lines of up to 5,000 characters. A model's text is shown without this.
    ///
    /// ```no_run
    /// # use stacship::prelude::*;
    /// # async fn example(run: &Run, menus: Vec<Value>) {
    /// run.log(format!("Found {} menus.", menus.len()));
    /// # }
    /// ```
    pub fn log(&self, message: impl std::fmt::Display) {
        rt::tell(Call::Log {
            message: message.to_string(),
        });
    }

    /// The project's database, with the permissions of whoever started the run.
    pub fn db(&self) -> Db {
        Db(())
    }

    /// The project's files, with the permissions of whoever started the run. See [`Bucket`].
    pub fn storage(&self) -> Storage {
        Storage(())
    }

    /// The ID of the signed-in user who started the run, or `None` if it was a server or anyone with the public key.
    ///
    /// It can be used outside a step. Policies already apply to `run.db()`, so this is for what they don't cover, such as
    /// a path of the user's own.
    pub async fn user_id(&self) -> Result<Option<String>> {
        rt::function("user.id", Value::Null).await
    }

    /// Start another agent, or a job from `[jobs]` in `stacship.toml`, without waiting for it. See [`Start`].
    ///
    /// It's started once, also when the step runs again. An agent gets the permissions that this run has.
    pub fn start(&self, name: impl Into<String>, input: impl Serialize) -> Start {
        Start::new(name.into(), input)
    }

    /// Other servers, over HTTPS. See [`HttpRequest`].
    pub fn http(&self) -> Http {
        Http(())
    }

    /// A secret saved with `stacship secrets set`, to give to [`http`](Self::http). The agent can't read it: StacShip puts
    /// it in the request, and only sends it to the host it was saved for.
    pub fn secret(&self, name: impl Into<String>) -> Secret {
        Secret {
            name: name.into(),
            prefix: String::new(),
        }
    }

    /// A model by its provider's name for it, such as `claude-sonnet-5-6`, `gpt-6.2-sol` or `gemini-4-neon`.
    ///
    /// It's paid with the project's own key: the secret `ANTHROPIC_API_KEY`, `OPENAI_API_KEY` or `GEMINI_API_KEY`.
    pub fn ai(&self, model: impl Into<String>) -> Ai {
        Ai { model: model.into() }
    }
}
