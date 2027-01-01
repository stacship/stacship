//! Agents that the users of a customer's app start. Run `scripts/build-example-agent.sh` first.

mod support;

use app::models::{Project, Scope};
use app::services::auth_settings::AuthSettings;
use app::services::project_database::Caller;
use app::services::tokens::Outside;
use app::services::{agent_versions, api_keys, runs};
use laravel::mail;
use laravel::model::update;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::Server;
use support::people::{ADA, Shop, refused, text};
use support::shop::{deploy, wait_an_hour};

const BEN: &str = "ben@example.com";

async fn shop<'a>(app: &'a Application, server: &mut Server, name: &str) -> laravel::Result<Shop<'a>> {
    let shop = Shop::new(app, server, name).await?;
    deploy(&shop.project, 0).await?;

    Ok(shop)
}

/// Start an agent as the user of `session`.
async fn start(shop: &Shop<'_>, key: &str, session: &Value, agent: &str, input: Value) -> TestResponse {
    let token = Some(text(session, "access_token"));

    shop.ask(
        "post",
        &format!("/agents/{agent}/runs"),
        key,
        token,
        json!({ "input": input }),
    )
    .await
}

async fn librarian(shop: &Shop<'_>, session: &Value, input: Value) -> Value {
    let started = start(shop, &shop.public, session, "librarian", input).await;
    started.assert_created();

    started.json()
}

/// What the developers see.
async fn details(shop: &Shop<'_>, run: &Value) -> Value {
    let path = format!("/runs/{}", text(run, "id"));

    shop.ask("get", &path, &shop.secret, None, Value::Null).await.json()
}

async fn id_of(shop: &Shop<'_>, session: &Value) -> String {
    text(&shop.user(session).await.json(), "id").to_owned()
}

#[laravel::test]
async fn a_run_is_the_user_who_started_it_also_after_signing_out(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Runs").await?;
    let (ada, ben) = (shop.join(&mail, ADA).await, shop.join(&mail, BEN).await);
    let (ada_id, ben_id) = (id_of(&shop, &ada).await, id_of(&shop, &ben).await);

    let who = librarian(&shop, &ada, json!({ "task": "who" })).await;
    assert_eq!((&who["status"], &who["output"]), (&json!("completed"), &json!(ada_id)));
    let seen = details(&shop, &who).await;
    assert_eq!((&seen["as"], &seen["user_id"]), (&json!("user"), &json!(ada_id)));
    // A server that sends a user's token along gets no more than the user...
    let sent = start(&shop, &shop.secret, &ben, "librarian", json!({ "task": "who" })).await;
    assert_eq!(
        (&sent.json()["output"], &sent.json()["steps"]),
        (&json!(ben_id), &Value::Null)
    );
    // Without a user, there is nobody to name...
    let body = json!({ "input": { "task": "who" } });
    let alone = shop
        .ask("post", "/agents/librarian/runs", &shop.secret, None, body)
        .await;
    assert_eq!(
        (&alone.json()["output"], &alone.json()["as"]),
        (&Value::Null, &json!("service"))
    );

    let waiting = librarian(&shop, &ada, json!({ "task": "wait", "text": "from the agent" })).await;
    assert_eq!(waiting["status"], "waiting");
    shop.post("sign-out", json!({ "refresh_token": ada["refresh_token"] }))
        .await
        .assert_ok();
    wait_an_hour(&app).await;
    assert_eq!(details(&shop, &waiting).await["status"], "completed");
    let owner = shop
        .text("SELECT owner::text FROM notes WHERE body = 'from the agent'")
        .await?;
    assert_eq!(owner, ada_id);

    server.remove().await
}

#[laravel::test]
async fn users_have_their_own_runs_and_no_others(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Runs").await?;
    let other = self::shop(&app, &mut server, "Other").await?;
    let (ada, ben) = (shop.join(&mail, ADA).await, shop.join(&mail, BEN).await);
    let elsewhere = other.join(&mail, ADA).await;
    let token = |session| Some(text(session, "access_token"));

    let run = librarian(&shop, &ada, json!({ "task": "wait", "text": "a" })).await;
    let bens = librarian(&shop, &ben, json!({ "task": "who" })).await;
    let place = format!("/runs/{}", text(&run, "id"));
    let cancel = format!("{place}/cancel");

    // Everyone else, with every key that they could have...
    for (shop, key, token) in [
        (&shop, &shop.public, token(&ben)),
        (&shop, &shop.secret, token(&ben)),
        (&shop, &shop.public, None),
        (&other, &other.public, token(&elsewhere)),
        (&other, &other.secret, None),
    ] {
        refused(
            &shop.ask("get", &place, key, token, Value::Null).await,
            404,
            "not_found",
        );
        refused(
            &shop.ask("post", &cancel, key, token, Value::Null).await,
            404,
            "not_found",
        );
    }
    let foreign = shop
        .ask("get", &place, &shop.public, token(&elsewhere), Value::Null)
        .await;
    refused(&foreign, 401, "token_invalid");

    // A list has only their own, and says as little as a run does...
    for key in [&shop.public, &shop.secret] {
        let list = shop.ask("get", "/runs", key, token(&ada), Value::Null).await.json();
        assert_eq!(list["runs"].as_array().unwrap().len(), 1);
        assert_eq!(list["runs"][0]["id"], run["id"]);
        assert_eq!(
            (&list["runs"][0]["key_name"], &list["runs"][0]["as"]),
            (&Value::Null, &Value::Null)
        );
    }
    let filtered = shop
        .ask(
            "get",
            "/runs?status=completed&limit=5",
            &shop.public,
            token(&ben),
            Value::Null,
        )
        .await;
    assert_eq!(filtered.json()["runs"][0]["id"], bens["id"]);
    let list = shop.ask("get", "/runs", &other.secret, None, Value::Null).await;
    assert_eq!(list.json()["runs"], json!([]));
    refused(
        &shop.ask("get", "/runs", &shop.public, None, Value::Null).await,
        403,
        "permission_denied",
    );

    // How the agent works, and what it asks, is for the developers...
    for (method, path) in [("get", "events"), ("post", "retry"), ("post", "approvals/publish")] {
        let answer = app_request(&shop, method, &format!("{place}/{path}"), &shop.secret, token(&ada)).await;
        refused(&answer, 403, "permission_denied");
    }

    let cancelled = shop.ask("post", &cancel, &shop.public, token(&ada), Value::Null).await;
    assert_eq!(cancelled.json()["status"], "cancelled");
    assert_eq!(
        details(&shop, &run).await["error"],
        "Cancelled by the user who started it."
    );

    // A token that hasn't expired is worth nothing after signing out...
    shop.post("sign-out", json!({ "refresh_token": ada["refresh_token"] }))
        .await
        .assert_ok();
    for (method, path) in [
        ("get", "/runs"),
        ("get", &place),
        ("post", &cancel),
        ("post", "/agents/librarian/runs"),
    ] {
        let body = if path.starts_with("/agents") {
            json!({ "input": { "task": "who" } })
        } else {
            Value::Null
        };
        refused(
            &shop.ask(method, path, &shop.public, token(&ada), body).await,
            401,
            "token_invalid",
        );
    }

    server.remove().await
}

/// Like [`Shop::ask`], for addresses whose name has a part of its own.
async fn app_request(shop: &Shop<'_>, method: &str, path: &str, key: &str, token: Option<&str>) -> TestResponse {
    let address = format!("/api/v1{path}");
    let request = if method == "get" {
        shop.app.get(&address)
    } else {
        shop.app.post(&address)
    };

    request.header("apikey", key).token(token.unwrap()).await
}

#[laravel::test]
async fn an_agent_says_who_can_start_it(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Runs").await?;
    let ada = shop.join(&mail, ADA).await;
    let steps = json!({ "mode": "steps" });

    // Only for servers, and a user's token next to the secret key makes it a user's request...
    for key in [&shop.public, &shop.secret] {
        refused(
            &start(&shop, key, &ada, "proof", steps.clone()).await,
            403,
            "permission_denied",
        );
    }
    // For users, but not for everyone...
    let body = json!({ "input": { "task": "who" } });
    let nobody = shop
        .ask("post", "/agents/librarian/runs", &shop.public, None, body)
        .await;
    refused(&nobody, 403, "permission_denied");
    assert!(nobody.text().contains("Only signed-in users"));
    // For everyone, so for users as well...
    start(&shop, &shop.public, &ada, "price_finder", json!({ "dishes": [] }))
        .await
        .assert_created();

    // Nobody gets more by asking for it...
    for wanted in ["service", "public"] {
        for key in [&shop.public, &shop.secret] {
            let body = json!({ "input": { "task": "who" }, "as": wanted });
            let token = Some(text(&ada, "access_token"));
            let answer = shop.ask("post", "/agents/librarian/runs", key, token, body).await;
            refused(&answer, 403, "permission_denied");
        }
    }

    // The scope of the key counts for users, too...
    let (_, weak) = api_keys::create(
        &shop.project,
        "Weak",
        app::models::KeyKind::Public,
        &[Scope::DataRead],
        None,
    )
    .await?;
    refused(
        &start(&shop, &weak, &ada, "librarian", json!({ "task": "who" })).await,
        403,
        "scope_missing",
    );

    server.remove().await
}

#[laravel::test]
async fn blocking_or_deleting_a_user_stops_their_agents(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Runs").await?;
    let (ada, ben) = (shop.join(&mail, ADA).await, shop.join(&mail, BEN).await);
    let ada_id = id_of(&shop, &ada).await;
    let wait = |text: &str| json!({ "task": "wait", "text": text });

    let adas = librarian(&shop, &ada, wait("ada")).await;
    let bens = librarian(&shop, &ben, wait("ben")).await;
    // A new role is no reason to stop...
    let role = json!({ "role": "editor" });
    shop.manage("patch", &format!("/{ada_id}"), role).await.assert_ok();
    assert_eq!(details(&shop, &adas).await["status"], "waiting");
    let blocked = json!({ "blocked": true });
    shop.manage("patch", &format!("/{ada_id}"), blocked).await.assert_ok();
    let seen = details(&shop, &adas).await;
    assert_eq!(seen["status"], "cancelled");
    assert!(text(&seen, "error").contains("blocked or deleted"));
    assert_eq!(details(&shop, &bens).await["status"], "waiting");
    refused(
        &start(&shop, &shop.public, &ada, "librarian", wait("again")).await,
        401,
        "token_invalid",
    );
    shop.act("delete", "", &ben, json!({ "password": support::people::PASSWORD }))
        .await
        .assert_ok();
    assert_eq!(details(&shop, &bens).await["status"], "cancelled");

    // Even if nobody stopped the run, it can do nothing for them. Not even with an agent that may use every row...
    let cleo = shop.join(&mail, "cleo@example.com").await;
    let cleo_id = id_of(&shop, &cleo).await;
    let first = librarian(&shop, &cleo, wait("policies")).await;
    let mut version = agent_versions::active(shop.project.id).await?.unwrap();
    let mut agents = version.agents.0.clone();
    for agent in agents.iter_mut().filter(|agent| agent.name == "librarian") {
        agent.skips_policies = true;
    }
    update!(version { agents }).await?;
    let second = librarian(&shop, &cleo, wait("no policies")).await;
    shop.sql(&format!(
        "UPDATE auth.users SET blocked_at = now() WHERE id = '{cleo_id}'"
    ))
    .await?;
    wait_an_hour(&app).await;
    for run in [&first, &second] {
        let seen = details(&shop, run).await;
        assert_eq!(seen["status"], "failed", "{seen}");
        assert!(text(&seen, "error").contains("is blocked or was deleted"), "{seen}");
    }
    assert_eq!(shop.text("SELECT count(*)::text FROM notes").await?, "0");

    server.remove().await
}

#[laravel::test]
async fn one_user_cannot_take_all_turns(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Runs").await?;
    let (ada, ben) = (shop.join(&mail, ADA).await, shop.join(&mail, BEN).await);
    let wait = || json!({ "task": "wait", "text": "x" });

    let first = librarian(&shop, &ada, wait()).await;
    for _ in 1..20 {
        librarian(&shop, &ada, wait()).await;
    }
    let refusal = start(&shop, &shop.public, &ada, "librarian", wait()).await;
    refused(&refusal, 429, "rate_limited");
    refusal.assert_header("retry-after", "10");
    librarian(&shop, &ben, wait()).await;
    let cancel = format!("/runs/{}/cancel", text(&first, "id"));
    let token = Some(text(&ada, "access_token"));
    shop.ask("post", &cancel, &shop.public, token, Value::Null)
        .await
        .assert_ok();
    librarian(&shop, &ada, wait()).await;

    server.remove().await
}

#[laravel::test]
async fn users_of_another_service_have_runs_too(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Runs").await?;
    let issuer = "https://auth.example.com";
    let set_issuers = async |issuers: Value| -> laravel::Result<()> {
        let auth: AuthSettings = serde_json::from_value(json!({ "issuers": issuers }))?;
        Project::query()
            .filter(Project::id.eq(shop.project.id))
            .update()
            .auth_settings(auth)
            .await?;
        Ok(())
    };
    set_issuers(json!([{ "url": issuer }])).await?;
    let someone = |issuer: &str| {
        Caller::Outside(Outside {
            issuer: issuer.into(),
            subject: "user-7".into(),
        })
    };
    let key = api_keys::find(&shop.public).await?.unwrap();
    let input = |task: &str| json!({ "task": task, "text": "from outside" });

    let (who, _) = runs::start(&key, &someone(issuer), "librarian", input("who"), None).await?;
    let seen = runs::find(shop.project.id, &who.to_string()).await?;
    assert_eq!(
        (seen.output, seen.run.user_id),
        (json!("user-7"), Some("user-7".into()))
    );
    // Somebody with the same ID at another service is somebody else...
    let found = async |issuer| {
        runs::find_for(shop.project.id, &someone(issuer), &who.to_string())
            .await
            .is_ok()
    };
    assert!(found(issuer).await);
    assert!(!found("https://other.example.com").await);

    // Once the project doesn't accept the service any more, its users' agents stop...
    let (waiting, _) = runs::start(&key, &someone(issuer), "librarian", input("wait"), None).await?;
    set_issuers(json!([])).await?;
    wait_an_hour(&app).await;
    let seen = runs::find(shop.project.id, &waiting.to_string()).await?;
    assert_eq!(seen.run.status, "failed");
    assert!(seen.error.unwrap().contains("no longer accepts"));

    server.remove().await
}
