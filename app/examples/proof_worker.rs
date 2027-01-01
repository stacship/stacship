//! StacShip with the example agents installed, for `scripts/crash-test.sh`. It takes the same
//! commands as the real binary, and a few that start what the script interrupts. Its server also stands in for
//! a model provider, and shows the events of a run.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use app::models::{KeyKind, Project, ProjectStatus, Scope, User};
use app::services::agent_functions::ProjectFunctions;
use app::services::agents::{Agents, FunctionCall, Functions};
use app::services::project_connections::ProjectConnections;
use app::services::project_database::Caller;
use app::services::provisioning::ProjectServer;
use app::services::{
    agent_versions, api_keys, backups, deleted_projects, job_secrets, projects, restores, run_events, secrets, teams,
};
use app::workflows::RunAgent;
use futures_util::future::BoxFuture;
use laravel::console::{Console, clap};
use laravel::container::Inject;
use laravel::db;
use laravel::http::Streamed;
use laravel::http::sse::EventStream;
use laravel::model::create;
use laravel::prelude::*;
use laravel::workflow::RunId;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The real functions, and effects: each writes a row when it starts and another when it ends. The effect `two` takes
/// a while.
struct Effects;

impl Functions for Effects {
    fn call<'a>(&'a self, call: FunctionCall<'a>) -> BoxFuture<'a, laravel::Result<Value>> {
        Box::pin(async move {
            if call.function.starts_with("db.") || call.function.starts_with("storage.") {
                let connections = laravel::resolve::<ProjectConnections>().await?;
                return ProjectFunctions::new((*connections).clone()).call(call).await;
            }
            let (step_key, args) = (format!("{}:{}", call.run, call.key), call.args);
            let name = args["name"].as_str().unwrap_or_default();
            db::query!("INSERT INTO effects (step_key, name, moment) VALUES ({step_key}, {name}, 'start')")
                .insert()
                .await?;
            if name == "two" {
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
            db::query!("INSERT INTO effects (step_key, name, moment) VALUES ({step_key}, {name}, 'end')")
                .insert()
                .await?;

            Ok(json!(name))
        })
    }
}

/// Answers like Anthropic's API: asks for the price of one dish in each turn, then answers slowly.
async fn model(request: Request) -> laravel::Result<Streamed> {
    let body: Value = request.json()?;
    let turn = body["messages"].as_array().map_or(0, |messages| {
        messages.iter().filter(|message| message["role"] == "assistant").count()
    });
    let format = body.pointer("/output_config/format/schema/properties/total").is_some();
    let number = i64::try_from(turn)?;
    db::query!("INSERT INTO model_calls (turn, has_format) VALUES ({number}, {format})")
        .insert()
        .await?;

    let start = json!({ "type": "message_start", "message": { "id": "m", "model": "stand-in", "usage": { "input_tokens": 10, "output_tokens": 1 } } });
    let mut events = vec![start];
    let reason = if let Some(dish) = ["soup", "pasta", "cake"].get(turn) {
        let call =
            json!({ "type": "tool_use", "id": format!("call_{turn}"), "name": "price", "input": { "dish": dish } });
        events.push(json!({ "type": "content_block_start", "index": 0, "content_block": call }));
        "tool_use"
    } else {
        events.push(
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        );
        for piece in ["{", "\"total\"", ":", " 2", "4", "}"] {
            events.push(
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": piece } }),
            );
        }
        "end_turn"
    };
    events.push(json!({ "type": "content_block_stop", "index": 0 }));
    events
        .push(json!({ "type": "message_delta", "delta": { "stop_reason": reason }, "usage": { "output_tokens": 5 } }));
    events.push(json!({ "type": "message_stop" }));

    Ok(Streamed::channel(async move |sender| {
        for event in events {
            if event["type"] == "content_block_delta" {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            let kind = event["type"].as_str().unwrap_or_default();
            sender.send(format!("event: {kind}\ndata: {event}\n\n")).await?;
        }

        Ok(())
    })
    .content_type("text/event-stream"))
}

async fn watch(Params(run): Params<RunId>) -> EventStream {
    run_events::watch(run, 0)
}

/// Give the project the example agents, so that workers load them like any customer's.
async fn install(project_id: u64) -> laravel::Result<u64> {
    let project = loop {
        match Project::find(project_id).await? {
            Some(project) => break project,
            None => {
                let team = teams::create(&User::factory().create().await?, "Proof").await?;
                create!(Project {
                    team: &team,
                    name: "Agents",
                    reference: format!("p_proof_{}", team.id),
                    status: ProjectStatus::Provisioning,
                    database_password: "unused",
                    schema_version: 0,
                })
                .await?;
            }
        }
    };
    // The stand-in takes any key...
    secrets::set(&project, "ANTHROPIC_API_KEY", "stand-in", secrets::Use::Name).await?;
    let wasm = std::fs::read(std::env::var("PROOF_AGENT")?)?;
    let sha256 = hex::encode(Sha256::digest(&wasm));
    let version = agent_versions::upload(&project, "Proof", &sha256, &wasm).await?;
    agent_versions::check(version.id).await?;

    Ok(version.id)
}

/// Start one of the example agents.
#[derive(clap::Parser)]
#[command(name = "proof:start")]
struct Start {
    agent: String,
    input: String,
    #[arg(long, default_value_t = 1)]
    project: u64,
    #[arg(long, default_value_t = 1)]
    times: u32,
}

// Laravel only discovers command functions in the `app` library, so this one is registered below...
#[laravel::console::command]
impl Start {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let version_id = install(self.project).await?;
        for _ in 0..self.times {
            let id = RunAgent {
                project_id: self.project,
                version_id,
                agent: self.agent.clone(),
                caller: Caller::Service,
                skips_policies: false,
                input: serde_json::from_str(&self.input)?,
            }
            .start()
            .await?;
            console.line(id.to_string());
        }

        Ok(())
    }
}

/// Create a project, or delete the one with the given reference.
#[derive(clap::Parser)]
#[command(name = "proof:project")]
struct ChangeProject {
    delete: Option<String>,
}

#[laravel::console::command]
impl ChangeProject {
    async fn handle(self, console: &mut Console, server: Inject<ProjectServer>) -> laravel::Result<()> {
        if let Some(reference) = self.delete {
            let project = Project::query()
                .filter(Project::reference.eq(&reference))
                .first_or_fail()
                .await?;

            deleted_projects::delete(&server, &project).await?;

            return deleted_projects::remove(&project).await;
        }
        let team = teams::create(&User::factory().create().await?, "Proof").await?;
        let project = projects::create(&team, "Menus").await?;
        job_secrets::replace(&project, false).await?;
        console.line(project.reference);

        Ok(())
    }
}

/// Start to restore the newest copy of a project's database.
#[derive(clap::Parser)]
#[command(name = "proof:restore")]
struct Restore {
    reference: String,
}

#[laravel::console::command]
impl Restore {
    async fn handle(self) -> laravel::Result<()> {
        let project = Project::query()
            .filter(Project::reference.eq(&self.reference))
            .first_or_fail()
            .await?;
        let newest = backups::list(&project).await?.remove(0);

        restores::start(&project, newest.id, "proof@example.test")
            .await
            .map(drop)
    }
}

/// Save the secret that `scripts/crash-test.sh webhooks` signs with.
#[derive(clap::Parser)]
#[command(name = "proof:webhook-secret")]
struct SaveSecret {
    reference: String,
    value: String,
}

#[laravel::console::command]
impl SaveSecret {
    async fn handle(self) -> laravel::Result<()> {
        let project = Project::query()
            .filter(Project::reference.eq(&self.reference))
            .first_or_fail()
            .await?;
        secrets::set(&project, "WEBHOOK", &self.value, secrets::Use::Webhook).await?;

        Ok(())
    }
}

/// A key that `scripts/crash-test.sh` writes rows with, or a public one that only reads them.
#[derive(clap::Parser)]
#[command(name = "proof:key")]
struct MakeKey {
    reference: String,
    #[arg(long)]
    public: bool,
}

#[laravel::console::command]
impl MakeKey {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let project = Project::query()
            .filter(Project::reference.eq(&self.reference))
            .first_or_fail()
            .await?;
        let (kind, scopes) = if self.public {
            (KeyKind::Public, vec![Scope::DataRead])
        } else {
            (KeyKind::Secret, vec![Scope::DataRead, Scope::DataWrite])
        };
        console.line(api_keys::create(&project, "Proof", kind, &scopes, None).await?.1);

        Ok(())
    }
}

fn main() -> ExitCode {
    app::configure()
        .with_commands(|commands, _| {
            commands.add::<Start>();
            commands.add::<ChangeProject>();
            commands.add::<Restore>();
            commands.add::<SaveSecret>();
            commands.add::<MakeKey>();
        })
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/proof/messages", model);
                route.get("/proof/runs/{run}/events", watch);
            });
        })
        .with_services(|app| {
            app.singleton(async |_app| Agents::new(Arc::new(Effects)));
        })
        .run()
}
