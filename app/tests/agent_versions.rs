//! Uploading, checking, deploying and going back to agents. Run `scripts/build-example-agent.sh` first.

mod support;

use std::sync::Arc;

use app::models::{AgentVersion, AgentVersionStatus, Deploy, KeyKind, Membership, Project, Role, Scope, Team, User};
use app::services::agents::{Agents, FunctionCall, Functions};
use app::services::{agent_versions, api_keys};
use futures_util::future::BoxFuture;
use laravel::db;
use laravel::model::{create, update};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::{Server, openapi};

const EMPTY: &[u8] = b"\0asm\x01\0\0\0";
const WITH_IMPORT: &[u8] = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x02\x07\x01\x01a\x01b\0\0";

/// The example agents. Each number gives another file, with the same agents.
fn file(number: u8) -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../examples/proof-agent/target/wasm32-unknown-unknown/release/proof_agent.wasm"
    );
    let mut wasm = std::fs::read(path).expect("run scripts/build-example-agent.sh first");
    // A section that WebAssembly ignores, named `n`...
    wasm.extend([0, 3, 1, b'n', number]);
    wasm
}

fn hash(file: &[u8]) -> String {
    hex::encode(Sha256::digest(file))
}

struct Shop {
    owner: User,
    team: Team,
    project: Project,
    key: String,
}

impl Shop {
    async fn new(app: &Application, server: &mut Server, name: &str) -> laravel::Result<Self> {
        let owner = User::factory().create().await?;
        let (team, project) = server.dashboard_project(app, &owner, name).await?;
        let (_, key) = api_keys::create(&project, "Agent", KeyKind::Secret, &[Scope::Deploy], None).await?;

        Ok(Self {
            owner,
            team,
            project,
            key,
        })
    }

    async fn upload(&self, app: &Application, sha256: &str, file: &[u8]) -> TestResponse {
        let response = app
            .put(format!("/api/v1/agents/files/{sha256}"))
            .token(&self.key)
            .header("content-type", "application/wasm")
            .body(file.to_vec())
            .await;
        openapi::check(&response, "put", "/agents/files/{sha256}");
        response
    }

    async fn file(&self, app: &Application, sha256: &str) -> TestResponse {
        let response = app.get(format!("/api/v1/agents/files/{sha256}")).token(&self.key).await;
        openapi::check(&response, "get", "/agents/files/{sha256}");
        response
    }

    async fn send(&self, app: &Application, plan: bool, files: Value) -> TestResponse {
        let response = app
            .post("/api/v1/deploys")
            .token(&self.key)
            .json(json!({ "plan": plan, "files": files }))
            .await;
        openapi::check(&response, "post", "/deploys");
        response
    }

    /// Upload the file with this number and deploy it.
    async fn deploy(&self, app: &Application, number: u8) -> Value {
        let file = file(number);
        self.upload(app, &hash(&file), &file).await.assert_ok();
        let response = self.send(app, false, json!({ "agents": hash(&file) })).await;
        response.assert_ok();
        response.json()
    }

    async fn roll_back(&self, app: &Application, body: Value) -> TestResponse {
        let response = app.post("/api/v1/agents/rollback").token(&self.key).json(body).await;
        openapi::check(&response, "post", "/agents/rollback");
        response
    }

    async fn list(&self, app: &Application) -> Value {
        let response = app.get("/api/v1/agents").token(&self.key).await;
        openapi::check(&response, "get", "/agents");
        response.assert_ok();
        response.json()
    }

    fn page(&self, path: &str) -> String {
        format!("/teams/{}/projects/{}/{path}", self.team.slug, self.project.reference)
    }

    /// Upload a file whose agent `proof` is open to everyone and skips policies.
    async fn upload_open(&self, app: &Application, number: u8) -> laravel::Result<String> {
        let file = file(number);
        let sha256 = hash(&file);
        self.upload(app, &sha256, &file).await.assert_ok();
        let mut version = agent_versions::find(self.project.id, &sha256).await?.unwrap();
        let mut agents = version.agents.0.clone();
        for agent in agents.iter_mut().filter(|agent| agent.name == "proof") {
            (agent.public, agent.skips_policies) = (true, true);
        }
        update!(version { agents }).await?;

        Ok(sha256)
    }
}

#[laravel::test]
async fn a_checked_file_becomes_the_active_version(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let first = file(1);
    let sha256 = hash(&first);

    let missing = shop.file(&app, &sha256).await;
    assert_eq!(openapi::error(&missing).0, "not_found");
    let early = shop.send(&app, false, json!({ "agents": sha256 })).await;
    assert_eq!(openapi::error(&early).0, "agents_not_ready");

    shop.upload(&app, &sha256, &first).await.assert_ok();
    let checked = shop.file(&app, &sha256).await.json();
    assert_eq!(checked["status"], "ready");
    let names: Vec<_> = checked["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| &agent["name"])
        .collect();
    assert_eq!(
        names,
        [
            "guest_book",
            "librarian",
            "menu_editor",
            "messenger",
            "price_finder",
            "proof",
            "starter"
        ]
    );
    // Nothing runs before a deploy...
    assert_eq!(
        shop.list(&app).await,
        json!({ "version": null, "agents": [], "versions": [] })
    );

    let files = json!({ "migrations": { "1.sql": "CREATE TABLE menus (id int);" }, "agents": sha256 });
    let planned = shop.send(&app, true, files.clone()).await.json();
    assert_eq!(planned["plan"]["files"], json!(["migrations/1.sql", "agents"]));
    assert_eq!(shop.list(&app).await["version"], json!(null));
    let done = shop.send(&app, false, files.clone()).await.json();
    assert_eq!((&done["status"], &done["plan"]), (&json!("applied"), &planned["plan"]));
    assert_eq!(
        done["plan"]["notes"],
        json!([
            "menus has no policies, so only secret keys can use it",
            "Each run of guest_book can use your model budget, and anyone with a public key can start one",
            "Each run of librarian can use your model budget, and signed-in users can start one",
            "Each run of price_finder can use your model budget, and anyone with a public key can start one",
            "Each run of starter can use your model budget, and anyone with a public key can start one",
        ])
    );
    let list = shop.list(&app).await;
    assert_eq!(list["version"], 1);
    let deployed_at = AgentVersion::query().first_or_fail().await?.deployed_at.unwrap();
    assert!(deployed_at <= laravel::now().into() && deployed_at > (laravel::now() - 1.minutes()).into());

    // The same again changes nothing, and sending the file again keeps the one that's there...
    shop.upload(&app, &sha256, &first)
        .await
        .assert_ok()
        .assert_json_path("status", "ready");
    let again = shop.send(&app, false, files.clone()).await.json();
    assert_eq!(again["plan"]["files"], json!([]));
    assert_eq!(AgentVersion::query().count().await?, 1);

    let migrations = json!({ "1.sql": "CREATE TABLE menus (id int);" });
    let second = file(2);
    shop.upload(&app, &hash(&second), &second).await.assert_ok();
    let files = json!({ "migrations": migrations, "agents": hash(&second) });
    let changed = shop.send(&app, false, files).await.json();
    assert_eq!(changed["status"], "applied");
    assert_eq!(
        changed["plan"]["changes"],
        json!(["Replaces the code of guest_book, librarian, menu_editor, messenger, price_finder, proof, starter"])
    );
    assert_eq!(shop.list(&app).await["version"], 2);

    // Older clients don't know about agents, and leave them alone. Null means that there are none...
    shop.send(&app, false, json!({ "migrations": migrations }))
        .await
        .assert_ok();
    assert_eq!(shop.list(&app).await["version"], 2);
    let files = json!({ "migrations": migrations, "agents": null });
    let removed = shop.send(&app, false, files).await.json();
    assert_eq!(removed["plan"]["files"], json!(["agents (removed)"]));
    let list = shop.list(&app).await;
    assert_eq!((&list["version"], &list["agents"]), (&json!(null), &json!([])));
    assert_eq!(list["versions"].as_array().unwrap().len(), 2);

    server.remove().await
}

#[laravel::test]
async fn files_that_cant_run_are_refused(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    shop.deploy(&app, 1).await;

    for (file, expected) in [(&b"hello"[..], ""), (EMPTY, "agent"), (WITH_IMPORT, "import")] {
        shop.upload(&app, &hash(file), file).await.assert_ok();
        let checked = shop.file(&app, &hash(file)).await.json();
        assert_eq!(checked["status"], "refused", "{checked}");
        assert!(checked["problem"].as_str().unwrap().contains(expected), "{checked}");
        let response = shop.send(&app, false, json!({ "agents": hash(file) })).await;
        let (code, message) = openapi::error(&response);
        assert_eq!(code, "agents_not_ready");
        assert!(message.contains("StacShip can't run these agents"), "{message}");
    }

    // Another file under the hash of a good one...
    let response = shop.upload(&app, &hash(&file(2)), &file(3)).await;
    assert_eq!(openapi::error(&response).0, "invalid_body");
    let large = vec![0; 11_000_000];
    let response = shop.upload(&app, &hash(&large), &large).await;
    assert_eq!(openapi::error(&response).0, "body_too_large");

    assert_eq!(shop.list(&app).await["version"], 1);

    server.remove().await
}

#[laravel::test]
async fn a_failed_deploy_keeps_the_old_agents(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    shop.deploy(&app, 1).await;

    let new = file(2);
    shop.upload(&app, &hash(&new), &new).await.assert_ok();
    let files = json!({ "migrations": { "1.sql": "DROP TABLE nope" }, "agents": hash(&new) });
    let response = shop.send(&app, false, files).await;
    assert_eq!(openapi::error(&response).0, "sql_failed");
    assert_eq!(shop.list(&app).await["version"], 1);

    server.remove().await
}

#[laravel::test]
async fn an_open_agent_that_skips_policies_waits_for_a_person(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    shop.deploy(&app, 1).await;
    let sha256 = shop.upload_open(&app, 2).await?;

    let files = json!({ "agents": sha256 });
    let answer = shop.send(&app, false, files.clone()).await.json();
    assert_eq!(answer["status"], "waiting");
    let risk = "Agent proof skips policies, and anyone with a public key can start it";
    assert_eq!(answer["plan"]["needs_approval"], json!([risk]));
    assert_eq!(shop.list(&app).await["version"], 1);

    // Files that come after it don't push out the one that waits...
    for number in 10..20 {
        let file = file(number);
        shop.upload(&app, &hash(&file), &file).await.assert_ok();
    }
    assert_eq!(AgentVersion::query().count().await?, 1 + 5 + 1);

    let deploy = Deploy::query().first_or_fail().await?;
    app.post(shop.page(&format!("deploys/{}/reject", deploy.id)))
        .acting_as(&shop.owner)
        .await
        .assert_redirect();
    assert_eq!(shop.list(&app).await["version"], 1);

    shop.send(&app, false, files)
        .await
        .assert_json_path("status", "waiting");
    let deploy = Deploy::query().order_by(Deploy::id.desc()).first_or_fail().await?;
    app.post(shop.page(&format!("deploys/{}/approve", deploy.id)))
        .acting_as(&shop.owner)
        .await
        .assert_redirect();
    assert_eq!(shop.list(&app).await["version"], 2);

    // It was approved, so new code for it doesn't ask again. Leaving and coming back does...
    let next = shop.upload_open(&app, 3).await?;
    shop.send(&app, false, json!({ "agents": next }))
        .await
        .assert_json_path("status", "applied");
    shop.roll_back(&app, json!({ "version": 1 })).await.assert_ok();
    let response = shop.roll_back(&app, json!({ "version": 3 })).await;
    assert_eq!(openapi::error(&response).0, "permission_denied");
    assert_eq!(shop.list(&app).await["version"], 1);
    let version = agent_versions::find(shop.project.id, &next).await?.unwrap();
    app.post(shop.page(&format!("agent-versions/{}/activate", version.id)))
        .acting_as(&shop.owner)
        .await
        .assert_redirect();
    assert_eq!(shop.list(&app).await["version"], 3);

    server.remove().await
}

#[laravel::test]
async fn going_back_changes_only_the_agents(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let response = shop.roll_back(&app, json!({})).await;
    assert_eq!(openapi::error(&response).0, "not_found");
    for number in 1..=3 {
        shop.deploy(&app, number).await;
    }

    let back = shop.roll_back(&app, json!({})).await.json();
    assert_eq!(back["version"], 2);
    assert_eq!(shop.roll_back(&app, json!({})).await.json()["version"], 1);
    let response = shop.roll_back(&app, json!({})).await;
    assert!(openapi::error(&response).1.contains("no earlier version"));
    let forward = shop.roll_back(&app, json!({ "version": 3 })).await.json();
    assert_eq!(forward["version"], 3);
    for body in [
        json!({ "version": 9 }),
        json!({ "version": "x" }),
        json!({ "number": 1 }),
    ] {
        assert!(shop.roll_back(&app, body).await.status().is_client_error());
    }

    // An old file that's deployed again keeps its number...
    shop.deploy(&app, 1).await;
    let list = shop.list(&app).await;
    assert_eq!(list["version"], 1);
    assert_eq!(list["versions"].as_array().unwrap().len(), 3);

    server.remove().await
}

#[laravel::test]
async fn people_see_the_versions_and_managers_switch(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    shop.deploy(&app, 1).await;
    shop.deploy(&app, 2).await;
    let viewer = User::factory().create().await?;
    create!(Membership {
        team: &shop.team,
        user: &viewer,
        role: Role::Viewer
    })
    .await?;
    let outsider = User::factory().create().await?;

    app.get(shop.page("agents"))
        .acting_as(&viewer)
        .await
        .assert_ok()
        .assert_inertia()
        .has_count("agents", 7)
        .has_count("versions", 2)
        .equals("versions.0.active", true);
    app.get(shop.page("agents"))
        .acting_as(&outsider)
        .await
        .assert_not_found();

    let first = AgentVersion::first_where(AgentVersion::number.eq(1)).await?.unwrap();
    let activate = shop.page(&format!("agent-versions/{}/activate", first.id));
    for (user, status) in [(&viewer, 403), (&outsider, 404)] {
        app.post(&activate).acting_as(user).await.assert_status(status);
    }
    assert_eq!(shop.list(&app).await["version"], 2);
    app.post(&activate).acting_as(&shop.owner).await.assert_redirect();
    assert_eq!(shop.list(&app).await["version"], 1);

    server.remove().await
}

struct NoFunctions;

impl Functions for NoFunctions {
    fn call<'a>(&'a self, call: FunctionCall<'a>) -> BoxFuture<'a, laravel::Result<Value>> {
        Box::pin(async move { Err(laravel::Error::msg(format!("there is no function `{}`", call.function))) })
    }
}

#[laravel::test]
async fn projects_cant_reach_each_others_agents(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    shop.deploy(&app, 1).await;
    let sha256 = hash(&file(1));

    // Knowing the hash of someone's file isn't enough to see it, deploy it or go back to it...
    let hidden = other.file(&app, &sha256).await;
    assert_eq!(openapi::error(&hidden).0, "not_found");
    let refused = other.send(&app, false, json!({ "agents": sha256 })).await;
    assert_eq!(openapi::error(&refused).0, "agents_not_ready");
    let refused = other.roll_back(&app, json!({ "version": 1 })).await;
    assert_eq!(openapi::error(&refused).0, "not_found");
    assert_eq!(
        other.list(&app).await,
        json!({ "version": null, "agents": [], "versions": [] })
    );

    // An owner of both can't use one project's version in the other either...
    let version = agent_versions::find(shop.project.id, &sha256).await?.unwrap();
    app.post(other.page(&format!("agent-versions/{}/activate", version.id)))
        .acting_as(&other.owner)
        .await
        .assert_not_found();

    // And a worker that already has it loaded doesn't run it for another project...
    let agents = Agents::new(Arc::new(NoFunctions))?;
    assert_eq!(agents.load(shop.project.id, version.id).await?.names().count(), 7);
    assert!(agents.load(other.project.id, version.id).await.is_err());

    // The same file in both projects is two versions, so deleting one keeps the other...
    other.deploy(&app, 1).await;
    shop.project.clone().delete().await?;
    let files = db::query!("SELECT count(*) FROM agent_files").scalar::<i64>().await?;
    assert_eq!(files, Some(1));
    assert_eq!(other.list(&app).await["version"], 1);

    server.remove().await
}

#[laravel::test]
async fn only_deploy_keys_reach_agents(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let mut shop = Shop::new(&app, &mut server, "Shop").await?;
    shop.deploy(&app, 1).await;
    let scopes = [Scope::DataRead, Scope::DataWrite];
    shop.key = api_keys::create(&shop.project, "App", KeyKind::Secret, &scopes, None)
        .await?
        .1;

    let file = file(2);
    for response in [
        shop.file(&app, &hash(&file)).await,
        shop.upload(&app, &hash(&file), &file).await,
        shop.roll_back(&app, json!({})).await,
    ] {
        assert_eq!(openapi::error(&response).0, "scope_missing");
    }
    app.get("/api/v1/agents").token(&shop.key).await.assert_forbidden();

    server.remove().await
}

#[laravel::test]
async fn a_check_that_stopped_can_be_repeated(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let file = file(1);
    shop.upload(&app, &hash(&file), &file).await.assert_ok();
    let version = agent_versions::find(shop.project.id, &hash(&file)).await?.unwrap();

    let checking = AgentVersionStatus::Checking;
    db::query!("UPDATE agent_versions SET status = {checking}")
        .update()
        .await?;
    agent_versions::finish_check(version.id, Err("it couldn't be checked".into())).await?;
    assert_eq!(shop.file(&app, &hash(&file)).await.json()["status"], "refused");
    shop.upload(&app, &hash(&file), &file).await.assert_ok();
    let state = shop.file(&app, &hash(&file)).await.json();
    assert_eq!((&state["status"], &state["problem"]), (&json!("ready"), &json!(null)));

    server.remove().await
}
