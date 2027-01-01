//! Models, secrets and requests to other servers. Run `scripts/build-example-agent.sh` first.

mod support;

use app::models::{Membership, Project, ProjectStatus, Role, Secret, Team, User};
use app::services::agents::Agents;
use app::services::project_database::Caller;
use app::services::secrets::Use;
use app::services::{projects, secrets, usage};
use app::workflows::{DeleteProject, RunAgent};
use laravel::ai::{self, Reply, Usage};
use laravel::db;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::TestRun;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use support::{Server, openapi};

const WASM: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../examples/proof-agent/target/wasm32-unknown-unknown/release/proof_agent.wasm"
);
/// Has what each way of sending it writes differently.
const SECRET: &str = "sk_\"test\"+42/top secret";
const MODEL_KEY: &str = "model-key-for-tests";

/// A project that can run the example agents.
async fn project(name: &str) -> laravel::Result<(User, Project)> {
    let (owner, project) = support::ready_project(name).await?;
    let wasm = std::fs::read(WASM).expect("run scripts/build-example-agent.sh first");
    laravel::resolve::<Agents>().await?.add(project.id, 1, &wasm)?;

    Ok((owner, project))
}

async fn run(app: &Application, project: &Project, agent: &str, input: Value) -> TestRun {
    app.workflow(RunAgent {
        project_id: project.id,
        version_id: 1,
        agent: agent.into(),
        caller: Caller::Service,
        skips_policies: false,
        input,
    })
    .await
}

async fn send(app: &Application, project: &Project, url: &str, place: &str) -> TestRun {
    let input = json!({ "url": url, "secret": "SHOP_KEY", "place": place });

    run(app, project, "messenger", input).await
}

/// Everything in the control database, as text.
async fn everything_saved() -> laravel::Result<String> {
    let tables = db::query!("SELECT tablename FROM pg_tables WHERE schemaname = 'public'")
        .select()
        .await?;
    let mut all = String::new();
    for table in tables {
        let name: String = table.try_get("tablename")?;
        let sql = format!("SELECT coalesce(string_agg(t::text, ' '), '') FROM \"{name}\" t");
        all += &db::default_connection()?
            .query(db::AssertSqlSafe(sql))
            .scalar::<String>()
            .await?
            .unwrap_or_default();
    }

    Ok(all)
}

/// `text` as it is, as in JSON, as in addresses and as in basic authentication.
fn assert_hidden(place: &str, text: &str) {
    for form in [
        SECRET,
        "sk_\\\"test\\\"+42",
        "sk_%22test%22%2B42%2Ftop+secret",
        "bWU6c2tf",
        "sk_",
        MODEL_KEY,
    ] {
        assert!(!text.contains(form), "{place} has {form}");
    }
}

#[laravel::test]
async fn secrets_can_be_saved_and_removed_but_not_read(app: Application) -> laravel::Result<()> {
    let (owner, shop) = project("Shop").await?;
    let (stranger, other) = project("Other").await?;
    let viewer = User::factory().create().await?;
    create!(Membership {
        team_id: shop.team_id,
        user: &viewer,
        role: Role::Viewer,
    })
    .await?;
    let (mine, views, theirs) = (
        support::login(&owner).await?,
        support::login(&viewer).await?,
        support::login(&stranger).await?,
    );
    let all = format!("/api/v1/projects/{}/secrets", shop.reference);
    let one = format!("{all}/SHOP_KEY");
    let body = json!({ "value": SECRET, "host": "API.shop.example" });

    let saved = app.put(&one).token(&mine).json(body.clone()).await;
    openapi::check(&saved, "put", "/projects/{project}/secrets/{name}");
    saved.assert_ok();
    assert_eq!(saved.json()["host"], "api.shop.example");
    let key = app
        .put(format!("{all}/ANTHROPIC_API_KEY"))
        .token(&mine)
        .json(json!({ "value": MODEL_KEY }))
        .await;
    key.assert_ok();
    // Again, which replaces it...
    app.put(&one).token(&mine).json(body.clone()).await.assert_ok();

    let listed = app.get(&all).token(&views).await;
    openapi::check(&listed, "get", "/projects/{project}/secrets");
    let names: Vec<_> = listed.json()["secrets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|secret| json!([secret["name"], secret["host"]]))
        .collect();
    assert_eq!(
        names,
        [
            json!(["ANTHROPIC_API_KEY", null]),
            json!(["SHOP_KEY", "api.shop.example"])
        ]
    );
    for answer in [&saved, &key, &listed] {
        assert_hidden("an answer", &answer.text());
    }
    assert_hidden("the database", &everything_saved().await?);

    for (name, body) in [
        ("shop_key", body.clone()),
        ("SHOP_KEY", json!({ "value": "short", "host": "api.shop.example" })),
        ("SHOP_KEY", json!({ "value": SECRET })),
        (
            "SHOP_KEY",
            json!({ "value": SECRET, "host": "https://api.shop.example" }),
        ),
        ("SHOP_KEY", json!({ "host": "api.shop.example" })),
        ("OPENAI_API_KEY", body.clone()),
        // Either it's sent somewhere, or it checks what webhooks receive...
        (
            "SHOP_KEY",
            json!({ "value": SECRET, "host": "api.shop.example", "webhook": true }),
        ),
        ("OPENAI_API_KEY", json!({ "value": SECRET, "webhook": true })),
    ] {
        let refused = app.put(format!("{all}/{name}")).token(&mine).json(body).await;
        openapi::check(&refused, "put", "/projects/{project}/secrets/{name}");
        refused.assert_bad_request();
        assert_hidden("an error", &refused.text());
    }

    // Viewers only look, and people of other teams don't even do that...
    app.put(&one).token(&views).json(body.clone()).await.assert_forbidden();
    app.delete(&one).token(&views).await.assert_forbidden();
    app.put(&one).token(&theirs).json(body).await.assert_not_found();
    app.delete(&one).token(&theirs).await.assert_not_found();
    app.get(&all).token(&theirs).await.assert_not_found();
    let usage = format!("/api/v1/projects/{}/usage", shop.reference);
    app.get(&usage).token(&theirs).await.assert_not_found();
    assert!(secrets::list(&other).await?.is_empty());

    let removed = app.delete(&one).token(&mine).await;
    openapi::check(&removed, "delete", "/projects/{project}/secrets/{name}");
    removed.assert_ok();
    let gone = app.delete(&one).token(&mine).await;
    openapi::check(&gone, "delete", "/projects/{project}/secrets/{name}");
    gone.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn a_secret_for_webhooks_is_never_sent(app: Application) -> laravel::Result<()> {
    let (owner, shop) = project("Shop").await?;
    let mine = support::login(&owner).await?;
    let saved = app
        .put(format!("/api/v1/projects/{}/secrets/SHOP_KEY", shop.reference))
        .token(&mine)
        .json(json!({ "value": SECRET, "webhook": true }))
        .await;
    openapi::check(&saved, "put", "/projects/{project}/secrets/{name}");
    assert_eq!(
        (&saved.json()["host"], &saved.json()["webhook"]),
        (&Value::Null, &json!(true))
    );
    assert_hidden("an answer", &saved.text());

    let http = client::fake().prevent_stray_requests();
    let run = send(&app, &shop, "https://api.shop.example/items", "bearer").await;
    let error = run.info().unwrap().error().unwrap_or_default().to_string();
    assert!(error.contains("only checks what a webhook receives"), "{error}");
    assert!(http.sent().is_empty());
    assert_hidden("the database", &everything_saved().await?);

    Ok(())
}

#[laravel::test]
async fn an_agent_sends_a_secret_that_it_never_sees(app: Application) -> laravel::Result<()> {
    let (owner, shop) = project("Shop").await?;
    secrets::set(&shop, "SHOP_KEY", SECRET, Use::Host("api.shop.example")).await?;
    // Repeats everything it gets, which is the worst that a server can do...
    let http = client::fake()
        .with("https://api.shop.example/*", |request: &client::Request| {
            let headers: Vec<_> = request
                .headers()
                .iter()
                .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
                .collect();
            let text = format!("{} {}", request.url(), String::from_utf8_lossy(request.body()));
            client::response()
                .status(201)
                .header("x-id", request.header("authorization").unwrap_or("none"))
                .json(json!({ "headers": headers, "text": text, "plain": SECRET }))
        })
        .prevent_stray_requests();

    for place in ["bearer", "header", "query", "form", "basic"] {
        let run = send(&app, &shop, "https://api.shop.example/items", place).await;
        run.assert_completed();
        let answer = run.info().unwrap().output::<Value>()?.unwrap();
        assert_eq!(answer["status"], 201, "{place}");
        assert!(
            answer["body"].as_str().unwrap().contains("[secret"),
            "{place}: {answer}"
        );
        assert_hidden(place, &answer.to_string());
    }
    let sent = http.sent();
    assert_eq!(sent[0].header("authorization"), Some(&*format!("Bearer {SECRET}")));
    assert_eq!(sent[0].json::<Value>().unwrap(), json!({ "text": "hi" }));
    assert_eq!(sent[1].header("x-api-key"), Some(&*format!("key {SECRET}")));
    assert!(
        sent[2]
            .url()
            .ends_with("/items?key=sk_%22test%22%2B42%2Ftop+secret&q=a+b")
    );
    assert_eq!(sent[3].body(), b"key=sk_%22test%22%2B42%2Ftop+secret&q=a+b");
    assert!(sent[4].header("authorization").unwrap().starts_with("Basic bWU6c2tf"));
    // Only what changes something needs a key, and each run has its own...
    let key = |index: usize| sent[index].header("idempotency-key");
    assert!(key(0).is_some() && key(3).is_some() && key(0) != key(3));
    assert_eq!((key(1), key(2), key(4)), (None, None, None));

    let logs = db::query!("SELECT count(*) FROM run_events WHERE kind = 'log' AND data LIKE '%201: %'")
        .scalar::<i64>()
        .await?;
    assert_eq!(logs, Some(5), "the agent logs all it gets");
    assert_hidden("the database", &everything_saved().await?);
    let token = support::login(&owner).await?;
    let secrets = app
        .get(format!("/api/v1/projects/{}/secrets", shop.reference))
        .token(&token)
        .await;
    assert_hidden("an answer", &secrets.text());

    Ok(())
}

#[laravel::test]
async fn a_secret_only_goes_where_it_belongs(app: Application) -> laravel::Result<()> {
    let (_, shop) = project("Shop").await?;
    let (_, other) = project("Other").await?;
    secrets::set(&shop, "SHOP_KEY", SECRET, Use::Host("api.shop.example")).await?;
    secrets::set(&shop, "ANTHROPIC_API_KEY", MODEL_KEY, Use::Name).await?;
    let http = client::fake()
        .with(
            "https://api.shop.example/moved",
            client::response()
                .status(307)
                .header("location", "https://files.example/x"),
        )
        .with(
            "https://api.shop.example/loop",
            client::response().status(302).header("location", "/loop"),
        )
        .with(
            "https://api.shop.example/inside",
            client::response()
                .status(302)
                .header("location", "https://169.254.169.254/keys"),
        )
        .with(
            "https://api.shop.example/plain",
            client::response()
                .status(302)
                .header("location", "http://api.shop.example/"),
        )
        .with("https://files.example/*", "done")
        .prevent_stray_requests();

    let api = |path: &str| format!("https://api.shop.example/{path}");
    for (project, url, place, problem) in [
        (
            &shop,
            "https://evil.example/".to_owned(),
            "bearer",
            "is only for api.shop.example",
        ),
        (
            &shop,
            "https://api.shop.example.evil.example/".into(),
            "query",
            "is only for",
        ),
        (&shop, "https://api.shop.example:8443/".into(), "bearer", "is only for"),
        (&other, api("moved"), "bearer", "has no secret `SHOP_KEY`"),
        (&shop, api("moved"), "form", "is only for api.shop.example"),
        (&shop, api("loop"), "header", "redirected more than 5 times"),
        (&shop, api("inside"), "bearer", "isn't a public address"),
        (&shop, api("plain"), "bearer", "https://"),
        (&shop, api("moved"), "host", "can't set the header `host`"),
    ] {
        send(&app, project, &url, place).await.assert_failed_with(problem);
    }
    let sent = http.sent();
    assert!(sent.iter().all(|request| request.url().starts_with(&api(""))));

    // Another server gets the request, but not the secret...
    for place in ["bearer", "header", "basic"] {
        let run = send(&app, &shop, &api("moved"), place).await;
        run.assert_completed();
        assert_eq!(run.info().unwrap().output::<Value>()?.unwrap()["body"], "done");
        let last = http.sent().pop().unwrap();
        assert_eq!(last.url(), "https://files.example/x");
        assert_eq!((last.header("authorization"), last.header("x-api-key")), (None, None));
    }

    // Models are only asked with `run.ai()`, which counts what they cost...
    let input =
        json!({ "url": "https://api.anthropic.com/v1/messages", "secret": "ANTHROPIC_API_KEY", "place": "bearer" });
    run(&app, &shop, "messenger", input)
        .await
        .assert_failed_with("only used for Anthropic's models");
    assert_hidden("the database", &everything_saved().await?);

    Ok(())
}

/// Nothing is faked here, so the name is really looked up.
#[laravel::test]
async fn an_agent_cant_reach_private_networks(app: Application) -> laravel::Result<()> {
    let (_, shop) = project("Shop").await?;

    for url in [
        "https://localhost:54318/",
        "https://127.0.0.1/",
        "https://2130706433/",
        "https://[::1]/",
        "https://[::ffff:10.0.0.1]/",
        "https://169.254.169.254/latest/meta-data",
    ] {
        run(&app, &shop, "messenger", json!({ "url": url }))
            .await
            .assert_failed_with("isn't a public address");
    }
    run(&app, &shop, "messenger", json!({ "url": "http://example.com" }))
        .await
        .assert_failed_with("start with `https://`");

    Ok(())
}

#[laravel::test]
async fn an_answer_can_be_too_large_or_not_text(app: Application) -> laravel::Result<()> {
    let (_, shop) = project("Shop").await?;
    let _http = client::fake()
        .with("https://large.example/*", "x".repeat(5_000_001))
        .with("https://image.example/*", client::response().body(vec![0xff, 0xd8]))
        .prevent_stray_requests();

    for (url, problem) in [
        ("https://large.example/", "more than 5 MB"),
        ("https://image.example/", "isn't text"),
    ] {
        run(&app, &shop, "messenger", json!({ "url": url }))
            .await
            .assert_failed_with(problem);
    }

    Ok(())
}

fn tokens(input: u64, output: u64) -> Usage {
    Usage {
        input_tokens: input,
        output_tokens: output,
        ..Usage::default()
    }
}

#[laravel::test]
async fn a_model_is_paid_with_the_projects_own_key(app: Application) -> laravel::Result<()> {
    let (_, shop) = project("Shop").await?;
    let (_, other) = project("Other").await?;
    secrets::set(&other, "ANTHROPIC_API_KEY", MODEL_KEY, Use::Name).await?;
    let fake = ai::fake()
        .script::<ai::AnonymousAgent<String>>([Reply::text("8")])
        .prevent_stray_prompts();

    // Never with another project's, or with one of the server...
    run(&app, &shop, "proof", json!({ "mode": "tools" }))
        .await
        .assert_failed_with("stacship secrets set ANTHROPIC_API_KEY");
    fake.assert_nothing_prompted();

    run(&app, &other, "proof", json!({ "mode": "tools" }))
        .await
        .assert_completed();
    assert_eq!(usage::this_month(&shop).await?.models, []);

    Ok(())
}

#[laravel::test]
async fn tokens_and_costs_are_counted_until_the_limit(app: Application) -> laravel::Result<()> {
    let (owner, shop) = project("Shop").await?;
    let viewer = User::factory().create().await?;
    create!(Membership {
        team_id: shop.team_id,
        user: &viewer,
        role: Role::Viewer,
    })
    .await?;
    secrets::set(&shop, "ANTHROPIC_API_KEY", MODEL_KEY, Use::Name).await?;
    // At $0.10 and $0.50 per million tokens, $0.005 and $0.006...
    let _fake = ai::fake()
        .script::<ai::AnonymousAgent<String>>([
            Reply::call("price", json!({ "dish": "soup" })).with_usage(tokens(50_000, 0)),
            Reply::text("8").with_usage(tokens(10_000, 10_000)),
        ])
        .script::<ai::AnonymousAgent<String>>([Reply::text("the limit stops this one")])
        .script::<ai::AnonymousAgent<String>>([Reply::text("9").with_usage(tokens(0, 0))])
        .prevent_stray_prompts();
    let page = format!(
        "/teams/{}/projects/{}",
        Team::find_or_fail(shop.team_id).await?.slug,
        shop.reference
    );
    let limit = async |user: &User, cents: Value| {
        app.put(format!("{page}/monthly-limit"))
            .json(json!({ "cents": cents }))
            .acting_as(user)
            .await
    };
    limit(&viewer, json!(500)).await.assert_forbidden();
    limit(&owner, json!(-1)).await.assert_unprocessable();
    limit(&owner, json!(1)).await.assert_redirect();

    let ask = json!({ "mode": "tools" });
    run(&app, &shop, "proof", ask.clone()).await.assert_completed();
    let token = support::login(&owner).await?;
    let spent = app
        .get(format!("/api/v1/projects/{}/usage", shop.reference))
        .token(&token)
        .await;
    openapi::check(&spent, "get", "/projects/{project}/usage");
    let spent = &spent.json()["models"];
    assert_eq!((&spent["cost"], &spent["limit"]), (&json!(0.011), &json!(0.01)));
    assert_eq!(
        spent["models"],
        json!([{ "model": "claude-haiku-5-5", "turns": 2, "input_tokens": 60_000, "output_tokens": 10_000, "cost": 0.011 }])
    );
    app.get(format!("{page}/agents"))
        .acting_as(&viewer)
        .await
        .assert_ok()
        .assert_see("claude-haiku-5-5");

    run(&app, &shop, "proof", ask.clone())
        .await
        .assert_failed_with("has spent its monthly limit for models, $0.01");
    limit(&owner, Value::Null).await.assert_redirect();
    // A provider that doesn't say how many tokens it used...
    run(&app, &shop, "proof", ask).await.assert_completed();
    let month = usage::this_month(&shop).await?;
    assert!(month.has_unknown_costs && month.models[0].cost.is_none());
    assert_eq!((month.cost, month.limit), (0.011, None));

    // The next month starts from nothing...
    app.travel(32.days());
    assert_eq!(usage::this_month(&shop).await?.models, []);

    Ok(())
}

#[laravel::test]
async fn deleting_a_project_removes_its_secrets_and_usage(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let owner = User::factory().create().await?;
    let (_, shop) = server.dashboard_project(&app, &owner, "Shop").await?;
    let (_, other) = project("Other").await?;
    for project in [&shop, &other] {
        secrets::set(project, "ANTHROPIC_API_KEY", MODEL_KEY, Use::Name).await?;
        db::query!("INSERT INTO usage_days VALUES ({project.id}, '2026-12-01', 'm', 1, 1, 1, 1, 0)")
            .insert()
            .await?;
    }

    projects::change_status(shop.id, &[ProjectStatus::Ready], ProjectStatus::Deleting).await?;
    assert!(
        secrets::set(&shop, "OPENAI_API_KEY", MODEL_KEY, Use::Name)
            .await
            .is_err()
    );
    app.workflow(DeleteProject {
        project_id: shop.id,
        reference: shop.reference.clone(),
    })
    .await
    .assert_completed();

    let left: Vec<_> = Secret::query().get().await?;
    assert_eq!(
        left.iter().map(|secret| secret.project_id).collect::<Vec<_>>(),
        [other.id]
    );
    let used = db::query!("SELECT count(*) FROM usage_days").scalar::<i64>().await?;
    assert_eq!(used, Some(1));

    server.remove().await
}
