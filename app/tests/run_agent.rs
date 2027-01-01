//! Run `scripts/build-example-agent.sh` first.

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use app::models::Project;
use app::services::agents::{Agents, FunctionCall, Functions};
use app::services::failures::mistake;
use app::services::project_database::Caller;
use app::services::run_slots::RunSlots;
use app::services::secrets::Use;
use app::services::{secrets, step_answers};
use app::workflows::{Decision, RunAgent, approval_token};
use futures_util::future::BoxFuture;
use laravel::ai::{self, Reply};
use laravel::config::ai::{Ai, ProviderConfig};
use laravel::db;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};

const WASM: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../examples/proof-agent/target/wasm32-unknown-unknown/release/proof_agent.wasm"
);

/// Records what the agent did, and returns how many things it had done by then.
#[derive(Default)]
struct Effects(Mutex<Vec<String>>);

impl Functions for Effects {
    fn call<'a>(&'a self, call: FunctionCall<'a>) -> BoxFuture<'a, laravel::Result<Value>> {
        Box::pin(async move {
            if call.function != "proof.effect" {
                return Err(mistake(format!("there is no function `{}`", call.function)));
            }
            let mut effects = self.0.lock().unwrap();
            effects.push(call.args["name"].as_str().unwrap_or_default().into());
            Ok(json!(effects.len()))
        })
    }
}

fn with_two_slots() -> Application {
    app::testing::configure().with_env("LIMIT_RUNS", "2").create()
}

fn install(app: &Application) -> laravel::Result<Arc<Effects>> {
    Ok(install_with_slots(app)?.0)
}

fn install_with_slots(app: &Application) -> laravel::Result<(Arc<Effects>, RunSlots)> {
    let effects = Arc::new(Effects::default());
    let mut agents = Agents::new(effects.clone())?;
    agents.limits.step = Duration::from_secs(1);
    agents.add(
        1,
        1,
        &std::fs::read(WASM).expect("run scripts/build-example-agent.sh first"),
    )?;
    let slots = agents.slots.clone();
    app.swap(agents);

    Ok((effects, slots))
}

fn agent(mode: &str) -> RunAgent {
    RunAgent {
        project_id: 1,
        version_id: 1,
        agent: "proof".into(),
        caller: Caller::Service,
        skips_policies: false,
        input: json!({ "mode": mode }),
    }
}

/// A run that may ask models, which are faked.
async fn asking(agent: &str, input: Value) -> laravel::Result<RunAgent> {
    let project = support::ready_project("Shop").await?.1;
    secrets::set(&project, "ANTHROPIC_API_KEY", "model-key-for-tests", Use::Name).await?;
    let wasm = std::fs::read(WASM).expect("run scripts/build-example-agent.sh first");
    laravel::resolve::<Agents>().await?.add(project.id, 1, &wasm)?;

    Ok(RunAgent {
        project_id: project.id,
        version_id: 1,
        agent: agent.into(),
        caller: Caller::Service,
        skips_policies: false,
        input,
    })
}

#[laravel::test]
async fn an_agents_steps_are_saved_as_workflow_steps(app: Application) -> laravel::Result<()> {
    let effects = install(&app)?;

    let run = app.workflow(agent("steps")).await;

    run.assert_step_ran("one")
        .assert_step_ran("three")
        .assert_completed_with(json!([1, 2, 3]));
    assert_eq!(*effects.0.lock().unwrap(), ["one", "two", "three"]);

    Ok(())
}

#[laravel::test]
async fn an_agent_sleeps_and_waits_for_approval(app: Application) -> laravel::Result<()> {
    let effects = install(&app)?;

    let run = app.workflow(agent("approval")).await;
    run.assert_sleeping();
    app.travel(1.hours());
    run.advance().await;
    let token = approval_token(run.id(), "publish");
    run.assert_waiting_for(&token);
    assert!(effects.0.lock().unwrap().is_empty());

    run.resume(&token, Decision::Approved)
        .await
        .assert_completed_with(json!(1));

    Ok(())
}

#[laravel::test]
async fn a_rejection_reaches_the_agent(app: Application) -> laravel::Result<()> {
    let effects = install(&app)?;

    let run = app.workflow(agent("approval")).await;
    app.travel(1.hours());
    run.advance().await;
    let token = approval_token(run.id(), "publish");
    let rejected = Decision::Rejected {
        reason: "wrong prices".into(),
    };

    run.resume(&token, rejected)
        .await
        .assert_failed_with("`publish` was rejected: wrong prices");
    assert!(effects.0.lock().unwrap().is_empty());

    Ok(())
}

#[laravel::test]
async fn the_model_can_call_a_tool_written_in_the_agent(app: Application) -> laravel::Result<()> {
    let effects = install(&app)?;
    let _fake = ai::fake()
        .script::<ai::AnonymousAgent<String>>([
            Reply::call("price", json!({ "dish": "soup" })),
            Reply::text("The soup costs 8."),
        ])
        .prevent_stray_prompts();

    app.workflow(asking("proof", json!({ "mode": "tools" })).await?)
        .await
        .assert_completed_with(json!("The soup costs 8."));
    assert_eq!(*effects.0.lock().unwrap(), ["soup"]);

    Ok(())
}

/// `scripts/crash-test.sh prompt` stops the worker in the middle of this.
#[laravel::test]
async fn a_model_uses_a_tool_several_times_and_answers_in_a_format(app: Application) -> laravel::Result<()> {
    let effects = install(&app)?;
    let _fake = ai::fake()
        .script::<ai::AnonymousAgent<String>>([
            Reply::call("price", json!({ "dish": "soup" })),
            Reply::call("price", json!({ "dish": "cake" })),
            Reply::text(r#"{"total": 13}"#),
        ])
        .prevent_stray_prompts();

    let run = app
        .workflow(asking("price_finder", json!({ "dishes": ["soup", "cake"] })).await?)
        .await;

    run.assert_completed_with(json!({ "total": 13 }));
    assert_eq!(*effects.0.lock().unwrap(), ["soup", "cake"]);
    // Saved turns are for a run that has to go on. `scripts/crash-test.sh prompt` checks that they're used...
    let saved = db::query!("SELECT count(*) FROM step_answers").scalar::<i64>().await?;
    assert_eq!(saved, Some(0));

    Ok(())
}

/// Costs less than a cent. Put `ANTHROPIC_API_KEY` in `app/.env`, then run
/// `cargo test -p app --test run_agent -- --ignored`.
#[laravel::test]
#[ignore = "calls a real model"]
async fn a_real_model_uses_a_tool_and_answers_in_a_format(app: Application) -> laravel::Result<()> {
    let effects = install(&app)?;
    let run = asking("price_finder", json!({ "dishes": ["soup", "cake"] })).await?;
    let project = Project::find_or_fail(run.project_id).await?;
    let key = match laravel::config().section::<Ai>().providers.get("anthropic") {
        Some(ProviderConfig::Anthropic(config)) => config.api_key.clone(),
        _ => None,
    };
    let key = key.expect("ANTHROPIC_API_KEY is in app/.env");
    secrets::set(&project, "ANTHROPIC_API_KEY", &key, Use::Name).await?;

    let run = app.workflow(run).await;

    // The tool answers with how often it was called, so the prices are 1 and 2.
    run.assert_completed_with(json!({ "total": 3 }));
    let mut dishes = effects.0.lock().unwrap().clone();
    dishes.sort();
    assert_eq!(dishes, ["cake", "soup"]);

    Ok(())
}

#[laravel::test(app = with_two_slots)]
async fn a_run_waits_while_its_project_uses_all_slots(app: Application) -> laravel::Result<()> {
    let (effects, slots) = install_with_slots(&app)?;
    let taken: Vec<_> = std::iter::from_fn(|| slots.take(1, 2)).collect();
    assert_eq!(taken.len(), 2);

    let run = app.workflow(agent("steps")).await;
    assert!(effects.0.lock().unwrap().is_empty());

    drop(taken);
    app.travel(1.minutes());
    run.advance().await.assert_completed_with(json!([1, 2, 3]));

    Ok(())
}

#[laravel::test]
async fn only_what_may_work_later_is_tried_again(app: Application) -> laravel::Result<()> {
    install(&app)?;

    let mistake = app.workflow(agent("mistake")).await;
    mistake.assert_failed_with("the menu is empty");

    let busy = app.workflow(agent("busy")).await;
    for backoff in [10.seconds(), 1.minutes()] {
        busy.assert_retrying("check");
        app.travel(backoff);
        busy.advance().await;
    }
    busy.assert_failed_with("the kitchen is busy");

    Ok(())
}

#[laravel::test(app = with_two_slots)]
async fn a_step_that_stopped_its_worker_three_times_is_given_up(app: Application) -> laravel::Result<()> {
    let (effects, slots) = install_with_slots(&app)?;
    let taken: Vec<_> = std::iter::from_fn(|| slots.take(1, 2)).collect();
    // It waits for its turn, so nothing has started yet...
    let run = app.workflow(agent("steps")).await;
    let key = format!("{}:one", run.id());
    for start in 1..=3 {
        assert_eq!(step_answers::count_start(&key).await?, start);
    }

    drop(taken);
    app.travel(1.minutes());

    run.advance().await.assert_failed_with("isn't tried again");
    assert!(effects.0.lock().unwrap().is_empty());

    Ok(())
}

#[laravel::test]
async fn watchers_see_each_step_and_how_the_run_ended(app: Application) -> laravel::Result<()> {
    install(&app)?;

    let run = app.workflow(agent("steps")).await;

    let id = run.id().to_string();
    let kinds: Vec<String> = db::query!("SELECT kind FROM run_events WHERE run_id = {id} ORDER BY id")
        .select()
        .await?
        .iter()
        .map(|event| event.try_get("kind"))
        .collect::<Result<_, _>>()?;
    let step = ["step_started", "step_finished"];
    assert_eq!(kinds, [&step[..], &step, &step, &["ended"]].concat());

    Ok(())
}

#[laravel::test]
async fn mistakes_explain_how_to_fix_them(app: Application) -> laravel::Result<()> {
    install(&app)?;

    app.workflow(agent("outside_step"))
        .await
        .assert_failed_with("Wrap it in `run.step");
    app.workflow(agent("loop"))
        .await
        .assert_failed_with("Look for an endless loop");
    app.workflow(agent("panic"))
        .await
        .assert_failed_with("the menu has no items");

    Ok(())
}

#[laravel::test]
async fn an_agent_cant_use_more_than_its_share(app: Application) -> laravel::Result<()> {
    install(&app)?;

    for (mode, problem) in [
        ("many_steps", "more than 1000 steps"),
        ("large_output", "output is larger than 1 MB"),
        ("large_message", "more than 2 MB at once"),
        ("large_answer", "output is larger than 1 MB"),
        ("long_sleep", "366 days at most"),
        ("memory", "more than its 64 MB of memory"),
        ("pestering", "took longer than 1 seconds"),
        ("pestering_outside", "more than 1000 steps"),
        ("bad_name", "on one line"),
        ("reserved_name", "can't start with `stacship:`"),
        // Postgres can't store what the agent said...
        ("null_error", "ab"),
    ] {
        app.workflow(agent(mode)).await.assert_failed_with(problem);
    }

    Ok(())
}

#[laravel::test]
async fn a_model_that_only_uses_tools_is_stopped(app: Application) -> laravel::Result<()> {
    let effects = install(&app)?;
    let _fake = ai::fake()
        .script::<ai::AnonymousAgent<String>>(vec![Reply::call("price", json!({ "dish": "soup" })); 25])
        .prevent_stray_prompts();

    app.workflow(asking("proof", json!({ "mode": "tools" })).await?)
        .await
        .assert_failed_with("used tools 20 times without answering");
    assert!(effects.0.lock().unwrap().len() <= 20);

    Ok(())
}
