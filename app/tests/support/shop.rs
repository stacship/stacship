//! A project that runs the example agents, and what its keys do with them. Run `scripts/build-example-agent.sh` first.

use app::models::{KeyKind, Project, Scope, User};
use app::services::agents::Agents;
use app::services::data_api::{self, Select};
use app::services::project_connections::ProjectConnections;
use app::services::project_database::Caller;
use app::services::{agent_versions, api_keys};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Server, openapi};

const WASM: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../examples/proof-agent/target/wasm32-unknown-unknown/release/proof_agent.wasm"
);

/// A project with the example agents and a guest book that anyone may write in, but not read.
pub struct Shop {
    pub project: Project,
    pub secret: String,
    pub public: String,
}

impl Shop {
    pub async fn new(app: &Application, server: &mut Server, name: &str) -> laravel::Result<Self> {
        let owner = User::factory().create().await?;
        let (_, project) = server.dashboard_project(app, &owner, name).await?;
        let connections = laravel::resolve::<ProjectConnections>().await?;
        connections
            .open(&project)?
            .run_as_owner(async |tx| {
                tx.query(
                    "CREATE TABLE entries (id int GENERATED ALWAYS AS IDENTITY, body text CHECK (body <> 'spam'));
                     CREATE POLICY anyone_writes ON entries FOR INSERT TO PUBLIC WITH CHECK (body <> 'forbidden')",
                )
                .unprepared()
                .await?;
                Ok(())
            })
            .await?;

        let shop = Self {
            secret: key(&project, KeyKind::Secret, &[Scope::RunAgents]).await?,
            public: key(&project, KeyKind::Public, &[Scope::RunAgents]).await?,
            project,
        };
        shop.deploy(0).await?;
        Ok(shop)
    }

    /// Deploy another file with the same agents.
    pub async fn deploy(&self, number: u8) -> laravel::Result<u64> {
        deploy(&self.project, number).await
    }

    pub async fn entries(&self) -> laravel::Result<Vec<Value>> {
        let all = Select {
            table: "entries".into(),
            columns: vec!["body".into()],
            ..Select::default()
        };
        let connections = laravel::resolve::<ProjectConnections>().await?;
        let rows = connections
            .open(&self.project)?
            .read(&Caller::Service, async |tx| data_api::select(tx, &all).await)
            .await?;

        Ok(super::rows(rows))
    }
}

/// Deploy the example agents. Each number is another file.
pub async fn deploy(project: &Project, number: u8) -> laravel::Result<u64> {
    let mut wasm = std::fs::read(WASM).expect("run scripts/build-example-agent.sh first");
    wasm.extend([0, 3, 1, b'n', number]);
    let sha256 = hex::encode(Sha256::digest(&wasm));
    let version = agent_versions::upload(project, "Deployer", &sha256, &wasm).await?;
    agent_versions::Change::to_file(project.id, Some(&sha256))
        .await?
        .activate()
        .await?;
    // A test has only one thread, which can't wait for this in the middle of a workflow...
    laravel::resolve::<Agents>().await?.load(project.id, version.id).await?;

    Ok(version.id)
}

pub async fn key(project: &Project, kind: KeyKind, scopes: &[Scope]) -> laravel::Result<String> {
    Ok(api_keys::create(project, "Tests", kind, scopes, None).await?.1)
}

pub async fn start(app: &Application, key: &str, agent: &str, body: Value) -> TestResponse {
    let response = app
        .post(format!("/api/v1/agents/{agent}/runs"))
        .token(key)
        .json(body)
        .await;
    openapi::check(&response, "post", "/agents/{agent}/runs");
    response
}

pub async fn started(app: &Application, key: &str, agent: &str, input: Value) -> String {
    let response = start(app, key, agent, json!({ "input": input })).await;
    response.assert_created();
    response.json()["id"].as_str().unwrap().into()
}

pub async fn show(app: &Application, key: &str, run: &str) -> TestResponse {
    let response = app.get(format!("/api/v1/runs/{run}")).token(key).await;
    openapi::check(&response, "get", "/runs/{run}");
    response
}

pub async fn list(app: &Application, key: &str, query: &str) -> TestResponse {
    let response = app.get(format!("/api/v1/runs{query}")).token(key).await;
    openapi::check(&response, "get", "/runs");
    response
}

/// `action` is `cancel` or `retry`.
pub async fn act(app: &Application, key: &str, run: &str, action: &str) -> TestResponse {
    let response = app.post(format!("/api/v1/runs/{run}/{action}")).token(key).await;
    openapi::check(&response, "post", &format!("/runs/{{run}}/{action}"));
    response
}

pub async fn decide(app: &Application, key: &str, run: &str, body: Value) -> TestResponse {
    let response = app
        .post(format!("/api/v1/runs/{run}/approvals/publish"))
        .token(key)
        .json(body)
        .await;
    openapi::check(&response, "post", "/runs/{run}/approvals/{name}");
    response
}

/// Let time pass, and continue the runs whose sleep is over.
pub async fn wait_an_hour(app: &Application) {
    app.travel(1.hours());
    app.command("workflow:recover").await.assert_successful();
}
