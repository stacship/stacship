use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use laravel::ai::{self, Event, FinishReason, StoppedBy, Tool, ToolOutput};
use laravel::container::Inject;
use laravel::queue::Queueable;
use laravel::time::{Span, Timestamp, ToSpan};
use laravel::workflow::{self, Run, RunId, workflow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stacship_runtime::Instance;
use stacship_runtime::protocol::{Answer, Begin, Call, Failure, Poll, Prompt, Request, ToolCall};

use crate::services::agents::{Agents, FunctionCall, Functions, Limits, MAX_VALUE};
use crate::services::failures::{self, clean, final_failure, mistake};
use crate::services::kept_space;
use crate::services::metering::Meter;
use crate::services::model_providers::{self, Provider};
use crate::services::plans::{Plans, Stopped};
use crate::services::project_database::Caller;
use crate::services::run_events::{self, Logs, Text};
use crate::services::step_answers::{self, SavedTurns};

/// The name of the [`RunAgent`] workflow, also written on its `#[workflow]`.
pub const RUN_AGENT: &str = "agents.run";

/// Starts the names of steps that StacShip adds to a run. Agents can't use it.
pub const RESERVED: &str = "stacship:";

/// How often a step's work may start.
const TRIES: u32 = 3;
const MAX_NAME: usize = 100;
/// The function that says which user started the run.
const USER_ID: &str = "user.id";
/// Of one answer, with what the model thinks. Anthropic wants a number, and all its models can write this much.
const MAX_ANSWER_TOKENS: u32 = 32_000;
/// In the run's log, so nobody wonders why it doesn't go on.
const NO_COMPUTING: &str = "The project has used up its computing time for this month. This run goes on by itself next \
     month, or within half an hour after the team gets a larger plan.";
const SUSPENDED: &str = "The project is suspended. This run goes on by itself once it isn't any more.";
const DELETED: &str = "The project was deleted. This run goes on by itself if someone brings the project back.";
const MAX_SLEEP: u64 = 366 * 24 * 60 * 60;

/// Runs one agent. Each of the agent's steps is a step of this workflow, so a finished step is never
/// repeated, and a sleeping or waiting agent is only rows in the database.
#[derive(Queueable)]
pub struct RunAgent {
    pub project_id: u64,
    /// The exact version, so a deploy never changes a run that already started.
    pub version_id: u64,
    /// The agent's name.
    pub agent: String,
    /// Who started it. The agent has their permissions in the project's database and files.
    pub caller: Caller,
    /// Whether the agent can use everything, whoever started it.
    #[serde(default)]
    pub skips_policies: bool,
    pub input: Value,
}

/// A person's answer to an approval.
#[derive(Debug, Serialize, Deserialize)]
pub enum Decision {
    Approved,
    Rejected { reason: String },
}

pub fn approval_token(run_id: impl std::fmt::Display, name: &str) -> String {
    format!("runs.{run_id}.approvals.{name}")
}

#[workflow(name = "agents.run", queue = "runs")]
impl RunAgent {
    async fn handle(
        self,
        run: &Run,
        agents: Inject<Agents>,
        meter: Inject<Meter>,
        plans: Inject<Plans>,
    ) -> laravel::Result<Value> {
        // Before anything is loaded, so runs that wait for their turn use no memory...
        let budget = Budget::new(self.project_id, meter, plans);
        budget.wait(run).await?;
        let mut waits = 0;
        let _slot = loop {
            if let Some(slot) = agents.slots.take(self.project_id, budget.runs()?) {
                break slot;
            }
            waits += 1;
            run.sleep((waits + 1).min(10).seconds())
                .named(format!("{RESERVED}turn {waits}"))
                .await?;
        };

        self.run(run, &agents, budget).await.map_err(|error| {
            // Customers see this, so it says no more than what they can use...
            mistake(failures::describe(error).message)
        })
    }
}

impl RunAgent {
    async fn run(self, run: &Run, agents: &Agents, budget: Budget) -> laravel::Result<Value> {
        let instance =
            agents
                .load_now(self.project_id, self.version_id)?
                .start(&self.agent, &self.input, agents.limits.agent)?;
        let session = Arc::new(Session {
            instance: Mutex::new(instance),
            tool_turn: tokio::sync::Mutex::new(()),
            last_tool_call: AtomicU64::new(0),
            functions: agents.functions(),
            logs: tokio::sync::Mutex::new(Logs::new(run.id())),
            run: run.id(),
            project_id: self.project_id,
            permissions: if self.skips_policies {
                Caller::Service
            } else {
                self.caller.clone()
            },
            caller: self.caller,
            limits: agents.limits,
            meter: budget.meter.clone(),
        });

        let (mut requested, mut logged, mut slept) = (0, 0, 0);
        loop {
            let requests = match session.poll()? {
                Poll::Done { output } if is_too_large(&output) => {
                    return Err(mistake(
                        "the agent's output is larger than 1 MB. Save it with `run.db()`, and return its ID",
                    ));
                }
                Poll::Done { output } => {
                    session.keep(output.to_string().len());
                    return Ok(output);
                }
                Poll::Failed { error } => return Err(mistake(error)),
                Poll::Pending { requests } => requests,
            };
            if requests.is_empty() {
                return Err(mistake(
                    "the agent is waiting on something other than the run. Only await steps, sleeps and approvals",
                ));
            }

            let (logs, requests): (Vec<_>, Vec<_>) = requests
                .into_iter()
                .partition(|request| matches!(request.call, Call::Log { .. }));
            if !logs.is_empty() {
                logged += 1;
                log(run, &session, logged, &logs).await?;
            }
            for Request { id, call } in requests {
                requested += 1;
                if requested > session.limits.steps {
                    return Err(mistake(format!(
                        "the agent has more than {} steps. Do more in each step, or split the work over several runs",
                        session.limits.steps
                    )));
                }
                match call {
                    Call::BeginStep { name } => {
                        check_name(&name)?;
                        budget.wait(run).await?;
                        step(run, &session, id, name).await?;
                    }
                    Call::Sleep { seconds } if seconds > MAX_SLEEP => {
                        session.resolve(id, Err(final_failure("a run can sleep for 366 days at most")))?;
                    }
                    Call::Sleep { seconds } => {
                        let pause = Span::new().seconds(i64::try_from(seconds)?);
                        slept += 1;
                        run.step(format!("{RESERVED}sleep {slept}"), async {
                            let sleeping = json!({ "until": Timestamp::from(laravel::now() + pause) });
                            run_events::record(run.id(), run_events::SLEEPING, &sleeping).await
                        })
                        .await?;
                        run.sleep(pause).await?;
                        session.resolve(id, Ok(Value::Null))?;
                    }
                    Call::Approval { name, details } => {
                        check_name(&name)?;
                        let decision = approval(run, &session, &name, details).await?;
                        session.resolve(
                            id,
                            match decision {
                                Decision::Approved => Ok(Value::Null),
                                Decision::Rejected { reason } => {
                                    Err(final_failure(format!("`{name}` was rejected: {reason}")))
                                }
                            },
                        )?;
                    }
                    // Always the same for a run, so this doesn't have to be saved...
                    Call::Function { name, .. } if name == USER_ID => session.resolve(id, Ok(session.user_id()))?,
                    Call::Function { name, .. } => session.resolve(id, Err(outside_step(&name)))?,
                    Call::Prompt(_) => session.resolve(id, Err(outside_step("ai")))?,
                    Call::EndStep { .. } | Call::ToolResult { .. } | Call::Log { .. } => {
                        return Err(mistake("the agent finished something it never started"));
                    }
                }
            }
        }
    }
}

/// The computing time that the project has left in this month.
struct Budget {
    project_id: u64,
    meter: Inject<Meter>,
    plans: Inject<Plans>,
    waits: AtomicI64,
}

impl Budget {
    fn new(project_id: u64, meter: Inject<Meter>, plans: Inject<Plans>) -> Self {
        Self {
            project_id,
            meter,
            plans,
            waits: AtomicI64::new(0),
        }
    }

    /// How many runs of the project can be active at once.
    fn runs(&self) -> laravel::Result<usize> {
        Ok(self.plans.now(self.project_id)?.limits.runs)
    }

    /// Wait until there is some, which takes until next month or a larger plan, or until the team isn't suspended any
    /// more. The run uses nothing meanwhile.
    async fn wait(&self, run: &Run) -> laravel::Result<()> {
        loop {
            let why = match self.plans.now(self.project_id)?.stopped {
                Some(Stopped::Suspended) => SUSPENDED,
                Some(Stopped::Deleted) => DELETED,
                None if !self.meter.may_compute_now(&self.plans, self.project_id)? => NO_COMPUTING,
                None => return Ok(()),
            };
            let wait = self.waits.fetch_add(1, Ordering::Relaxed) + 1;
            if wait == 1 {
                run.step(format!("{RESERVED}no computing"), async {
                    let line = json!({ "message": why });
                    run_events::record(run.id(), run_events::LOG, &line).await
                })
                .await?;
            }
            run.sleep((wait * 5).min(30).minutes())
                .named(format!("{RESERVED}computing {wait}"))
                .await?;
        }
    }
}

fn outside_step(name: &str) -> Failure {
    final_failure(format!(
        "`{name}` was called outside a step, so its result could not be saved. Wrap it in `run.step(\"name\", ..)`"
    ))
}

/// Names are saved as they are, so they must fit in the database.
fn check_name(name: &str) -> laravel::Result<()> {
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(mistake(format!(
            "the name of a step or approval has 1 to {MAX_NAME} characters, on one line"
        )));
    }
    if name.starts_with(RESERVED) {
        return Err(mistake(format!(
            "the name of a step or approval can't start with `{RESERVED}`"
        )));
    }

    Ok(())
}

fn is_too_large(value: &Value) -> bool {
    value.to_string().len() > MAX_VALUE
}

/// Fail a step for a reason outside the agent's work.
fn try_again(error: laravel::Error) -> laravel::Error {
    let Failure { message, retry } = failures::describe(error);
    if retry {
        workflow::retry_after(10.seconds(), mistake(message))
    } else {
        workflow::fatal(mistake(message))
    }
}

/// Save what the agent logged outside its steps. That code runs again after every pause, and this step doesn't.
async fn log(run: &Run, session: &Session, number: u32, lines: &[Request]) -> laravel::Result<()> {
    run.step(format!("{RESERVED}log {number}"), async {
        for line in lines {
            if let Call::Log { message } = &line.call {
                session.log(message).await?;
            }
        }

        Ok(())
    })
    .await
}

/// Say what a person has to decide, and wait until they do.
async fn approval(run: &Run, session: &Session, name: &str, details: Value) -> laravel::Result<Decision> {
    let asked = json!({ "name": name, "details": details });
    run.step(format!("{RESERVED}ask {name}"), async {
        kept_space::check(session.project_id).await.map_err(try_again)?;
        session.keep(asked.to_string().len());
        run_events::record(run.id(), run_events::APPROVAL_ASKED, &asked).await
    })
    .await?;

    run.wait_for::<Decision>(approval_token(run.id(), name)).await
}

/// Run one of the agent's steps, or give the agent the output saved by an earlier attempt.
async fn step(run: &Run, session: &Arc<Session>, begin: u64, name: String) -> laravel::Result<()> {
    // Set to the agent's end-of-step request when the work ran now instead of being replayed...
    let end = AtomicU64::new(0);
    let began = AtomicU64::new(0);

    let outcome = run
        .step(name, async {
            let step = workflow::current_step();
            let start = step_answers::count_start(step.key()).await.map_err(try_again)?;
            if start > TRIES {
                return Err(workflow::fatal(mistake(format!(
                    "the server stopped during this step {TRIES} times, so it isn't tried again"
                ))));
            }
            kept_space::check(session.project_id).await.map_err(try_again)?;
            session
                .functions
                .check(session.project_id, &session.caller)
                .await
                .map_err(try_again)?;
            // Watchers forget the text of an earlier try...
            let started = json!({ "name": step.name(), "try": start });
            run_events::record(session.run, "step_started", &started)
                .await
                .map_err(try_again)?;

            session
                .resolve(begin, Ok(serde_json::to_value(Begin::Run)?))
                .map_err(try_again)?;
            began.store(1, Ordering::Relaxed);
            let work = Arc::clone(session).work(step.key().into(), Until::EndOfStep);
            let output = match tokio::time::timeout(session.limits.step, work).await {
                Ok(Ok((request, result))) => {
                    end.store(request, Ordering::Relaxed);
                    match result {
                        Ok(output) if is_too_large(&output) => Err(final_failure(
                            "the step's output is larger than 1 MB. Return only what later steps need",
                        )),
                        result => result,
                    }
                }
                Ok(Err(error)) => Err(failures::describe(error)),
                Err(_) => Err(final_failure(format!(
                    "the step took longer than {} seconds. Split it into smaller steps",
                    session.limits.step.as_secs()
                ))),
            };

            match output {
                Ok(output) => {
                    session.keep(output.to_string().len());
                    run_events::record(session.run, "step_finished", &json!({ "name": step.name() }))
                        .await
                        .map_err(try_again)?;

                    Ok(output)
                }
                Err(failure) => {
                    let message = clean(&failure.message);
                    let failed = json!({ "name": step.name(), "error": message });
                    run_events::record(session.run, "step_failed", &failed)
                        .await
                        .map_err(try_again)?;

                    Err(match start {
                        _ if !failure.retry => workflow::fatal(mistake(message)),
                        TRIES.. => workflow::fatal(mistake(message)),
                        1 => workflow::retry_after(10.seconds(), mistake(message)),
                        _ => workflow::retry_after(1.minutes(), mistake(message)),
                    })
                }
            }
        })
        // Counted above, because the workflow doesn't notice a try that stops its worker...
        .tries(TRIES + 1)
        .await;

    match (began.into_inner(), end.into_inner()) {
        (0, _) => session.resolve(
            begin,
            match outcome {
                Ok(output) => Ok(serde_json::to_value(Begin::Recorded { output })?),
                Err(error) => Err(final_failure(error.to_string())),
            },
        ),
        // The agent was stopped in the middle of its work, so it can't go on...
        (_, 0) => outcome.map(drop),
        (_, end) => session.resolve(
            end,
            outcome
                .map(|_| Value::Null)
                .map_err(|error| final_failure(error.to_string())),
        ),
    }
}

/// Which of the agent's requests ends the work it is doing.
enum Until {
    EndOfStep,
    ToolResult {
        call: u64,
        /// The same when the prompt runs again.
        name: String,
    },
}

/// The running agent, shared between a step and the tools a model calls during it.
struct Session {
    instance: Mutex<Instance>,
    /// Held for a whole tool call, so two calls never pick up each other's requests.
    tool_turn: tokio::sync::Mutex<()>,
    last_tool_call: AtomicU64,
    functions: Arc<dyn Functions>,
    logs: tokio::sync::Mutex<Logs>,
    run: RunId,
    project_id: u64,
    caller: Caller,
    /// Those of `caller`, unless the agent skips policies.
    permissions: Caller,
    limits: Limits,
    meter: Inject<Meter>,
}

impl Session {
    fn poll(&self) -> laravel::Result<Poll> {
        let mut instance = self.instance.lock().unwrap_or_else(PoisonError::into_inner);

        // An agent may compute for a while, so let this thread's other tasks move elsewhere...
        let multi_threaded =
            tokio::runtime::Handle::current().runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread;
        let before = instance.fuel_used();
        let poll = if multi_threaded {
            tokio::task::block_in_place(|| instance.poll())
        } else {
            instance.poll()
        };
        self.meter.count_fuel(self.project_id, instance.fuel_used() - before);

        Ok(poll?)
    }

    fn resolve(&self, id: u64, result: Result<Value, Failure>) -> laravel::Result<()> {
        let mut instance = self.instance.lock().unwrap_or_else(PoisonError::into_inner);

        Ok(instance.resolve(&Answer { id, result })?)
    }

    /// Perform the agent's requests until the one that ends this work, and return its ID and result.
    ///
    /// Boxed because a prompt's tools do work of their own.
    fn work(
        self: Arc<Self>,
        step_key: String,
        until: Until,
    ) -> BoxFuture<'static, laravel::Result<(u64, Result<Value, Failure>)>> {
        Box::pin(async move {
            let mut asked = 0;
            loop {
                // Some requests are answered at once, and the step's time limit must hold for those as well...
                tokio::task::yield_now().await;
                let Poll::Pending { requests } = self.poll()? else {
                    return Err(mistake("the agent finished in the middle of a step"));
                };
                if requests.is_empty() {
                    return Err(mistake("the agent is waiting on something the platform can't answer"));
                }

                for Request { id, call } in requests {
                    if let Call::Log { message } = &call {
                        self.log(message).await?;
                        continue;
                    }
                    asked += 1;
                    let result = match (call, &until) {
                        (Call::EndStep { result }, Until::EndOfStep) => return Ok((id, result)),
                        (Call::ToolResult { call, result }, Until::ToolResult { call: expected, .. })
                            if call == *expected =>
                        {
                            return Ok((id, result));
                        }
                        (Call::EndStep { .. } | Call::ToolResult { .. } | Call::Log { .. }, _) => {
                            return Err(mistake("the agent finished something it never started"));
                        }
                        (Call::Function { name, args }, Until::EndOfStep) => {
                            self.call(format!("{step_key} call {asked}"), &name, args).await
                        }
                        (Call::Function { name, args }, Until::ToolResult { name: tool, .. }) => {
                            self.call_once(&step_key, &format!("{tool} call {asked}"), &name, args)
                                .await
                        }
                        (Call::Prompt(prompt), Until::ToolResult { .. }) if !prompt.tools.is_empty() => {
                            Err(mistake("a tool can prompt a model, but can't give it tools of its own"))
                        }
                        (Call::Prompt(prompt), _) => {
                            let name = match &until {
                                Until::EndOfStep => format!("prompt {asked}"),
                                Until::ToolResult { name, .. } => format!("{name} prompt {asked}"),
                            };
                            Arc::clone(&self).prompt(step_key.clone(), id, name, prompt).await
                        }
                        (Call::BeginStep { name }, _) => Err(mistake(format!(
                            "step `{name}` is inside another step. Run them one after the other"
                        ))),
                        (Call::Sleep { .. } | Call::Approval { .. }, _) => {
                            Err(mistake("sleeps and approvals can't be inside a step"))
                        }
                    };
                    self.resolve(id, result.map_err(failures::describe))?;
                }
            }
        })
    }

    async fn log(&self, message: &str) -> laravel::Result<()> {
        self.keep(message.len());
        self.logs.lock().await.add(message).await
    }

    /// Count what the run saves.
    fn keep(&self, size: usize) {
        kept_space::count_with(&self.meter, self.project_id, size);
    }

    /// The ID of the user who started the run, or null.
    fn user_id(&self) -> Value {
        match &self.caller {
            Caller::Account(id) => id.as_str().into(),
            Caller::SignedIn(signed_in) => signed_in.user_id.as_str().into(),
            Caller::Outside(outside) => outside.subject.as_str().into(),
            Caller::User(claims) => claims["sub"].clone(),
            Caller::Anonymous | Caller::Service => Value::Null,
        }
    }

    async fn call(&self, key: String, function: &str, args: Value) -> laravel::Result<Value> {
        if function == USER_ID {
            return Ok(self.user_id());
        }
        self.functions
            .call(FunctionCall {
                project_id: self.project_id,
                caller: &self.permissions,
                run: self.run,
                key,
                function,
                args,
            })
            .await
    }

    /// Call a function for a model's tool, or give the answer from before the step was interrupted.
    async fn call_once(&self, step_key: &str, answer: &str, name: &str, args: Value) -> laravel::Result<Value> {
        if let Some(saved) = step_answers::find(step_key, answer).await? {
            return Ok(saved);
        }
        let output = self.call(format!("{step_key} {answer}"), name, args).await?;
        self.keep(output.to_string().len());
        step_answers::save(step_key, answer, &output).await?;

        Ok(output)
    }

    /// Prompt the model, running the agent's own tools when it asks for them. `name` tells the step's prompts apart.
    async fn prompt(
        self: Arc<Self>,
        step_key: String,
        id: u64,
        name: String,
        prompt: Prompt,
    ) -> laravel::Result<Value> {
        let access = model_providers::access(self.project_id, &prompt.model).await?;
        let turns = SavedTurns::new(self.project_id, self.run, step_key.clone(), name.clone(), prompt.schema);
        let mut agent = ai::agent(prompt.instructions)
            .provider(access.target())
            .model(prompt.model);
        if access.provider == Provider::Anthropic {
            agent = agent.max_tokens(MAX_ANSWER_TOKENS);
        }
        for tool in prompt.tools {
            let (session, step_key, prompt) = (Arc::clone(&self), step_key.clone(), name.clone());
            let (turns, tool_name) = (turns.clone(), tool.name.clone());
            agent = agent.tool(Tool::dynamic(
                tool.name,
                tool.description,
                tool.schema,
                move |context, args| {
                    let (session, turns) = (Arc::clone(&session), turns.clone());
                    let (step_key, tool_name) = (step_key.clone(), tool_name.clone());
                    let call = format!("{prompt} tool {}", context.tool_call_id);
                    async move {
                        // The turn that asked for this tool must be known before the tool changes anything...
                        turns.save().await?;
                        session.call_tool(step_key, id, call, tool_name, args).await
                    }
                },
            ));
        }
        let mut stream = agent
            .prompt(prompt.prompt)
            .max_steps(self.limits.model_turns)
            .middleware(turns.clone())
            .stream();
        let mut text = Text::new(self.run);
        let mut response = None;
        while let Some(event) = stream.next().await {
            match event.map_err(|error| access.explain(error))? {
                Event::TextDelta { delta, .. } => text.add(&delta).await?,
                Event::Finished(finished) => response = Some(finished),
                _ => {}
            }
        }
        text.save().await?;
        turns.save().await?;
        let response = response.ok_or_else(|| laravel::Error::msg("the model stopped in the middle of its answer"))?;
        if response.stopped_by == StoppedBy::MaxSteps {
            return Err(mistake(format!(
                "the model used tools {} times without answering. Give it fewer or clearer tools",
                self.limits.model_turns
            )));
        }

        if response.finish_reason == FinishReason::Length {
            return Err(mistake(
                "the model's answer was cut off, because it was too long. Ask for a shorter one, or split the question",
            ));
        }

        Ok(json!({
            "text": response.output,
            "model": response.model,
            "input_tokens": response.usage.input_tokens,
            "output_tokens": response.usage.output_tokens,
        }))
    }

    async fn call_tool(
        self: Arc<Self>,
        step_key: String,
        prompt: u64,
        call: String,
        name: String,
        args: Value,
    ) -> laravel::Result<ToolOutput> {
        let _turn = self.tool_turn.lock().await;
        let id = self.last_tool_call.fetch_add(1, Ordering::Relaxed) + 1;
        self.instance
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .call_tool(&ToolCall { id, prompt, name, args })?;
        let (_, result) = Arc::clone(&self)
            .work(step_key, Until::ToolResult { call: id, name: call })
            .await?;

        Ok(ToolOutput::text(match result {
            Ok(Value::String(text)) => text,
            Ok(output) => output.to_string(),
            Err(failure) => format!("The tool failed: {}", failure.message),
        }))
    }
}
