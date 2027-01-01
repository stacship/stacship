//! What a step already got before it was interrupted, so the next try continues from there.
//!
//! A step is saved only when it ends. One that prompts a model can take minutes and cost money, so each of the
//! model's turns is saved as it comes, and so is what the model's tools got from the platform.

use std::sync::{Arc, Mutex, PoisonError};

use laravel::ai::{Middleware, Next, PendingStep, ResponseFormat, StepResponse, StepResult};
use laravel::db;
use laravel::workflow::RunId;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{kept_space, usage};

pub async fn find<T: DeserializeOwned>(step_key: &str, name: &str) -> laravel::Result<Option<T>> {
    let answer: Option<String> =
        db::query!("SELECT answer FROM step_answers WHERE step_key = {step_key} AND name = {name}")
            .scalar()
            .await?;

    Ok(answer.map(|answer| serde_json::from_str(&answer)).transpose()?)
}

/// Returns whether it's new.
pub async fn save(step_key: &str, name: &str, answer: &impl Serialize) -> laravel::Result<bool> {
    let answer = serde_json::to_string(answer)?;
    let saved = db::query!(
        "INSERT INTO step_answers (step_key, name, answer) VALUES ({step_key}, {name}, {answer})
         ON CONFLICT (step_key, name) DO NOTHING"
    )
    .insert()
    .await?;

    Ok(saved.rows_affected() == 1)
}

/// Count that the step's work starts, and return how often it has.
///
/// The workflow counts a try when it ends, so it wouldn't notice a step that stops its worker each time.
pub async fn count_start(step_key: &str) -> laravel::Result<u32> {
    let row = db::query!(
        "INSERT INTO step_answers AS s (step_key, name, answer) VALUES ({step_key}, 'starts', '1')
         ON CONFLICT (step_key, name) DO UPDATE SET answer = (s.answer::int + 1)::text
         RETURNING answer"
    )
    .insert_returning()
    .await?
    .ok_or_else(|| laravel::Error::msg("Postgres didn't return how often the step started"))?;

    Ok(row.try_get::<String>("answer")?.parse()?)
}

/// Let the failed steps of a run start again. What their tools did stays saved, and so do the turns that asked for it,
/// but the model is asked again for its last answer, which may be what went wrong.
pub async fn forget_failures(run: RunId) -> laravel::Result<()> {
    let run = run.to_string();
    let answers = db::query!("SELECT step_key, name, answer FROM step_answers WHERE run_id = {run}")
        .select()
        .await?;
    for row in answers {
        let (key, name, answer): (String, String, String) =
            (row.try_get("step_key")?, row.try_get("name")?, row.try_get("answer")?);
        let last_turn = name
            .rsplit_once(" turn ")
            .is_some_and(|(_, number)| number.parse::<u32>().is_ok())
            && serde_json::from_str::<StepResponse>(&answer).is_ok_and(|turn| turn.tool_calls.is_empty());
        if name == "starts" || last_turn {
            db::query!("DELETE FROM step_answers WHERE step_key = {key} AND name = {name}")
                .delete()
                .await?;
        }
    }

    Ok(())
}

/// Remove everything saved for a run that can't go on.
pub async fn forget(run: RunId) -> laravel::Result<()> {
    let run = run.to_string();
    db::query!("DELETE FROM step_answers WHERE run_id = {run}")
        .delete()
        .await?;

    Ok(())
}

/// Saves the turns of one prompt with what they cost, and answers with the saved ones when the prompt runs again.
#[derive(Clone)]
pub struct SavedTurns {
    project_id: u64,
    run: RunId,
    step_key: String,
    /// Which of the step's prompts this is.
    prompt: String,
    /// The format of the model's answer, which is only known at run time.
    schema: Option<Value>,
    /// The framework reports a turn where nothing can be awaited, so it waits here to be saved.
    unsaved: Arc<Mutex<Option<Turn>>>,
}

struct Turn {
    name: String,
    /// As the agent named it.
    model: String,
    response: StepResponse,
}

impl SavedTurns {
    pub fn new(project_id: u64, run: RunId, step_key: String, prompt: String, schema: Option<Value>) -> Self {
        Self {
            project_id,
            run,
            step_key,
            prompt,
            schema,
            unsaved: Arc::default(),
        }
    }

    /// Save the last turn. Call this before doing anything that depends on it.
    pub async fn save(&self) -> laravel::Result<()> {
        let unsaved = self.unsaved.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(turn) = unsaved {
            db::transaction(async |_| {
                if save(&self.step_key, &turn.name, &turn.response).await? {
                    // Its text is there twice: here, and in pieces for whoever watches...
                    let size = serde_json::to_string(&turn.response)?.len();
                    kept_space::count(self.project_id, 2 * size).await?;
                    usage::record(self.project_id, self.run, &turn.model, &turn.response).await?;
                }
                Ok(())
            })
            .await?;
        }

        Ok(())
    }
}

impl Middleware for SavedTurns {
    async fn handle(&self, mut turn: PendingStep, next: Next) -> laravel::Result<StepResult> {
        self.save().await?;
        let name = format!("{} turn {}", self.prompt, turn.number);
        if let Some(saved) = find::<StepResponse>(&self.step_key, &name).await? {
            return Ok(StepResult::respond(saved));
        }

        // Only now, so that a run which has all its answers can always end...
        usage::check_limit(self.project_id, &turn.model).await?;
        if let Some(schema) = &self.schema {
            turn.response_format = ResponseFormat::JsonSchema {
                name: "answer".into(),
                description: None,
                schema: schema.clone(),
                strict: true,
            };
        }
        let unsaved = Arc::clone(&self.unsaved);
        let model = turn.model.clone();

        Ok(next.run(turn).await?.on_complete(move |response| {
            *unsaved.lock().unwrap_or_else(PoisonError::into_inner) = Some(Turn {
                name,
                model,
                response: response.clone(),
            });
        }))
    }
}
