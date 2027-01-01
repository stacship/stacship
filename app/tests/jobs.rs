//! Jobs: queued by a server, done by an agent, the customer's server or a worker. Run `scripts/build-example-agent.sh` first.

mod support;

use app::models::{KeyKind, Project, ProjectStatus, Scope};
use app::services::job_delivery::JobDelivery;
use app::services::project_database::Caller;
use app::services::project_jobs::{self, NewJob, Source};
use app::services::work_settings::Jobs;
use app::services::{agent_versions, job_secrets, projects};
use app::workflows::DeleteProject;
use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use laravel::http::client;
use laravel::model::update;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::{db, mail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::people::{self, ADA, refused};
use support::shop::{Shop, key};
use support::{Server, openapi};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

const SCOPES: [Scope; 4] = [Scope::Deploy, Scope::ReadJobs, Scope::QueueJobs, Scope::DoJobs];

async fn deploy(app: &Application, key: &str, jobs: Value) {
    let body = json!({ "files": { "migrations": {}, "policies": {}, "jobs": jobs } });
    let response = app.post("/api/v1/deploys").token(key).json(body).await;
    openapi::check(&response, "post", "/deploys");
    assert!(response.status().is_success(), "{}", response.text());
}

/// `action` is empty, or such as `/cancel`.
async fn act(app: &Application, key: &str, job: &str, action: &str, body: Value) -> TestResponse {
    let response = app
        .post(format!("/api/v1/jobs/{job}{action}"))
        .token(key)
        .json(body)
        .await;
    openapi::check(&response, "post", &format!("/jobs/{{job}}{action}"));
    response
}

async fn queue(app: &Application, key: &str, body: Value) -> String {
    let response = app.post("/api/v1/jobs").token(key).json(body).await;
    openapi::check(&response, "post", "/jobs");
    response.assert_created();
    response.json()["id"].as_str().unwrap().into()
}

async fn show(app: &Application, key: &str, job: &str) -> Value {
    let response = app.get(format!("/api/v1/jobs/{job}")).token(key).await;
    openapi::check(&response, "get", "/jobs/{job}");
    response.assert_ok();
    response.json()
}

async fn claim(app: &Application, key: &str) -> Vec<Value> {
    let response = app
        .post("/api/v1/jobs/claim")
        .token(key)
        .json(json!({ "limit": 5 }))
        .await;
    openapi::check(&response, "post", "/jobs/claim");
    response.assert_ok();
    response.json()["jobs"].as_array().unwrap().clone()
}

async fn deliver(app: &Application) -> laravel::Result<()> {
    app.tick("jobs:deliver").await?;
    laravel::resolve::<JobDelivery>().await?.idle().await
}

async fn all(project: &Project) -> laravel::Result<String> {
    key(project, KeyKind::Secret, &SCOPES).await
}

#[laravel::test]
async fn jobs_reach_agents_servers_and_workers(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Jobs").await?;
    let secret = all(&shop.project).await?;
    let jobs = json!({ "invoice": { "url": "https://app.example/jobs", "attempts": 2 }, "video": { "at_once": 1 } });
    deploy(&app, &secret, jobs).await;
    let http = client::fake()
        .with("https://app.example/*", |request: &client::Request| {
            let work: Value = request.json().unwrap();
            match work["input"]["order"].as_i64() {
                Some(1) => client::response().json(json!({ "sent": true })),
                Some(2) => client::response().status(500).body("no printer"),
                _ => client::response().status(202),
            }
        })
        .prevent_stray_requests();

    // An agent, and once although a step runs again...
    let run = queue(
        &app,
        &secret,
        json!({ "name": "starter", "input": { "name": "video", "stumble": true } }),
    )
    .await;
    deliver(&app).await?;
    let run = show(&app, &secret, &run).await;
    assert_eq!(
        (&run["status"], run["run"].is_string()),
        (&json!("succeeded"), true),
        "{run}"
    );
    support::shop::wait_an_hour(&app).await;
    let work = claim(&app, &secret).await;
    assert_eq!(work.len(), 1);
    // Only one at once...
    queue(&app, &secret, json!({ "name": "video" })).await;
    assert_eq!(claim(&app, &secret).await.len(), 0);
    let id = work[0]["id"].as_str().unwrap();
    act(&app, &secret, id, "/heartbeat", json!({ "attempt": 1 }))
        .await
        .assert_ok();
    // Too late, and someone else does it...
    app.travel(5.minutes());
    app.tick("jobs:expire").await?;
    let late = act(&app, &secret, id, "/complete", json!({ "attempt": 1 })).await;
    assert_eq!(openapi::error(&late).0, "job_conflict");
    assert_eq!(show(&app, &secret, id).await["tries"][0]["outcome"], "lease_expired");

    // Never without a signature...
    let unsigned = queue(&app, &secret, json!({ "name": "invoice", "input": { "order": 1 } })).await;
    deliver(&app).await?;
    assert_eq!(show(&app, &secret, &unsigned).await["status"], "queued");
    assert!(http.sent().is_empty());
    job_secrets::replace(&shop.project, false).await?;
    app.travel(1.minutes());
    deliver(&app).await?;
    let sent = show(&app, &secret, &unsigned).await;
    assert_eq!(
        (&sent["status"], &sent["result"]),
        (&json!("succeeded"), &json!({ "sent": true }))
    );
    assert_eq!(http.sent()[0].header("webhook-id"), Some(&*unsigned));
    assert!(http.sent()[0].header("webhook-signature").unwrap().starts_with("v1,"));

    // Dead after the last attempt, until a person tries again...
    let fails = queue(&app, &secret, json!({ "name": "invoice", "input": { "order": 2 } })).await;
    deliver(&app).await?;
    app.travel(1.minutes());
    deliver(&app).await?;
    let dead = show(&app, &secret, &fails).await;
    assert_eq!(
        (&dead["status"], &dead["attempts"]),
        (&json!("dead"), &json!(2)),
        "{dead}"
    );
    assert!(dead["error"].as_str().unwrap().contains("answered 500: no printer"));
    act(&app, &secret, &fails, "/retry", json!({})).await.assert_ok();
    act(&app, &secret, &fails, "/cancel", json!({})).await.assert_ok();

    // 202, and the server reports later...
    let slow = queue(&app, &secret, json!({ "name": "invoice", "input": { "order": 3 } })).await;
    deliver(&app).await?;
    assert_eq!(show(&app, &secret, &slow).await["status"], "running");
    let done = json!({ "attempt": 1, "result": [1] });
    act(&app, &secret, &slow, "/complete", done).await.assert_ok();
    assert_eq!(show(&app, &secret, &slow).await["result"], json!([1]));

    server.remove().await
}

#[laravel::test]
async fn a_project_never_reaches_jobs_of_another(app: Application) -> laravel::Result<()> {
    let (_, one) = support::ready_project("One").await?;
    let (_, two) = support::ready_project("Two").await?;
    let (mine, other) = (all(&one).await?, all(&two).await?);
    // Their databases are only said to exist, so this can't be deployed...
    for project in [&one, &two] {
        set_jobs(project, json!({ "video": {} })).await?;
    }
    let job = queue(&app, &mine, json!({ "name": "video" })).await;

    assert!(claim(&app, &other).await.is_empty());
    app.get(format!("/api/v1/jobs/{job}"))
        .token(&other)
        .await
        .assert_not_found();
    for action in ["/cancel", "/retry", "/heartbeat", "/complete"] {
        let body = json!({ "attempt": 1 });
        act(&app, &other, &job, action, body).await.assert_not_found();
    }
    assert_eq!(claim(&app, &mine).await[0]["id"], json!(job));
    act(&app, &other, &job, "/complete", json!({ "attempt": 1 }))
        .await
        .assert_not_found();
    // A key without the scope, of the same project...
    let reader = key(&one, KeyKind::Secret, &[Scope::ReadJobs]).await?;
    act(&app, &reader, &job, "/complete", json!({ "attempt": 1 }))
        .await
        .assert_forbidden();

    Ok(())
}

/// Give the project these jobs without a deploy, for what a deploy would refuse or for a project without a database.
async fn set_jobs(project: &Project, jobs: Value) -> laravel::Result<()> {
    Project::query()
        .filter(Project::id.eq(project.id))
        .update()
        .job_settings(serde_json::from_value::<Jobs>(jobs)?)
        .await?;

    Ok(())
}

async fn count(status: &str) -> laravel::Result<i64> {
    Ok(db::query!("SELECT count(*) FROM project_jobs WHERE status = {status}")
        .scalar::<i64>()
        .await?
        .unwrap_or_default())
}

async fn send(app: &Application, path: &str, key: &str, once: &str, body: Value) -> TestResponse {
    let response = app
        .post(format!("/api/v1{path}"))
        .token(key)
        .header("idempotency-key", once)
        .json(body)
        .await;
    let documented = if path == "/jobs" { path } else { "/agents/{agent}/runs" };
    openapi::check(&response, "post", documented);
    response
}

fn id(response: &TestResponse) -> String {
    response.json()["id"].as_str().unwrap().into()
}

#[laravel::test]
async fn the_same_idempotency_key_starts_something_once(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Once").await?;
    let secret = all(&shop.project).await?;
    set_jobs(&shop.project, json!({ "video": {} })).await?;
    let (_, other) = support::ready_project("Other").await?;
    set_jobs(&other, json!({ "video": {} })).await?;

    let body = json!({ "name": "video", "input": { "order": 42 } });
    let first = send(&app, "/jobs", &secret, "order-42", body.clone()).await;
    first.assert_created();
    let again = send(&app, "/jobs", &secret, "order-42", body.clone()).await;
    again.assert_ok();
    assert_eq!(id(&first), id(&again));
    let changed = json!({ "name": "video", "input": { "order": 43 } });
    refused(
        &send(&app, "/jobs", &secret, "order-42", changed).await,
        409,
        "already_exists",
    );
    let elsewhere = send(&app, "/jobs", &all(&other).await?, "order-42", body.clone()).await;
    elsewhere.assert_created();
    for wrong in ["", &"x".repeat(256)] {
        refused(
            &send(&app, "/jobs", &secret, wrong, body.clone()).await,
            400,
            "invalid_request",
        );
    }

    let path = "/agents/guest_book/runs";
    let entry = json!({ "input": { "body": "hello" } });
    let first = send(&app, path, &shop.secret, "order-42", entry.clone()).await;
    first.assert_created();
    let again = send(&app, path, &shop.secret, "order-42", entry.clone()).await;
    again.assert_ok();
    assert_eq!(id(&first), id(&again));
    let changed = json!({ "input": { "body": "bye" } });
    refused(
        &send(&app, path, &shop.secret, "order-42", changed).await,
        409,
        "already_exists",
    );
    // Anyone could try short ones with the public key, to see runs of others...
    refused(
        &send(&app, path, &shop.public, "order-42", entry.clone()).await,
        400,
        "invalid_request",
    );
    let long = "5f0c1f8e-7a55-4a9d-8a51-0f7f8a0f1c11";
    let public = send(&app, path, &shop.public, long, entry.clone()).await;
    public.assert_created();
    let service = send(&app, path, &shop.secret, long, entry).await;
    service.assert_created();
    assert_ne!(id(&public), id(&service), "a server's run isn't shown to the public");
    assert_eq!(shop.entries().await?.len(), 3);

    server.remove().await
}

#[laravel::test]
async fn what_is_wrong_is_refused(app: Application) -> laravel::Result<()> {
    let (_, project) = support::ready_project("Shop").await?;
    set_jobs(
        &project,
        json!({ "video": {}, "invoice": { "url": "https://app.example" } }),
    )
    .await?;
    let secret = all(&project).await?;
    let post = async |key: &str, body: Value| {
        let response = app.post("/api/v1/jobs").token(key).json(body).await;
        openapi::check(&response, "post", "/jobs");
        response
    };

    for (body, status, code) in [
        (json!({ "name": "unknown" }), 404, "not_found"),
        (json!({ "input": {} }), 400, "invalid_body"),
        (json!({ "name": "video", "retries": 3 }), 400, "invalid_body"),
        (json!({ "name": "video", "priority": 101 }), 400, "invalid_request"),
        (json!({ "name": "video", "run_at": "tomorrow" }), 400, "invalid_body"),
        (
            json!({ "name": "video", "run_at": "2099-01-01T00:00:00Z" }),
            400,
            "invalid_request",
        ),
        (
            json!({ "name": "video", "input": "x".repeat(256_001) }),
            413,
            "body_too_large",
        ),
    ] {
        refused(&post(&secret, body).await, status, code);
    }
    assert_eq!(count("queued").await?, 0);

    // Each scope only does its own part, and only a secret key can have one...
    let job = queue(&app, &secret, json!({ "name": "video" })).await;
    let mut keys = Vec::new();
    for scope in [Scope::ReadJobs, Scope::QueueJobs, Scope::DoJobs] {
        assert!(!scope.fits_public_keys());
        keys.push(key(&project, KeyKind::Secret, &[scope]).await?);
    }
    let (reads, queues, works) = (&keys[0], &keys[1], &keys[2]);
    refused(&post(reads, json!({ "name": "video" })).await, 403, "scope_missing");
    refused(&post(works, json!({ "name": "video" })).await, 403, "scope_missing");
    for (key, action) in [
        (reads, "/cancel"),
        (works, "/retry"),
        (queues, "/heartbeat"),
        (queues, "/complete"),
    ] {
        let response = act(&app, key, &job, action, json!({ "attempt": 1 })).await;
        refused(&response, 403, "scope_missing");
    }
    for key in [queues, works] {
        let response = app.get("/api/v1/jobs").token(key).await;
        refused(&response, 403, "scope_missing");
    }

    // Workers only get what waits for them...
    let names = json!({ "names": ["invoice"] });
    let response = app.post("/api/v1/jobs/claim").token(works).json(names).await;
    openapi::check(&response, "post", "/jobs/claim");
    refused(&response, 400, "invalid_request");
    for limit in [0, 21] {
        let response = app
            .post("/api/v1/jobs/claim")
            .token(works)
            .json(json!({ "limit": limit }))
            .await;
        refused(&response, 400, "invalid_request");
    }
    let empty = app.post("/api/v1/jobs/claim").token(works).await;
    assert_eq!(empty.json()["jobs"].as_array().unwrap().len(), 1);
    // A key that only does jobs isn't shown the rest...
    let done = act(&app, works, &job, "/complete", json!({ "attempt": 1, "result": 3 })).await;
    assert_eq!(done.json().as_object().unwrap().len(), 3);
    refused(
        &act(&app, &secret, &job, "/cancel", json!({})).await,
        409,
        "job_conflict",
    );
    refused(
        &act(&app, &secret, &job, "/retry", json!({})).await,
        409,
        "job_conflict",
    );
    let both = json!({ "attempt": 1, "result": 3, "error": "no" });
    refused(&act(&app, works, &job, "/complete", both).await, 400, "invalid_body");

    // Pages and filters...
    for _ in 0..3 {
        queue(&app, &secret, json!({ "name": "invoice" })).await;
    }
    let list = async |query: &str| {
        let response = app.get(format!("/api/v1/jobs{query}")).token(&secret).await;
        openapi::check(&response, "get", "/jobs");
        response
    };
    let page = list("?name=invoice&limit=2").await.json();
    assert_eq!(
        (page["jobs"].as_array().unwrap().len(), &page["has_more"]),
        (2, &json!(true))
    );
    let last = page["jobs"][1]["id"].as_str().unwrap();
    let rest = list(&format!("?before={last}")).await.json();
    assert_eq!(
        (rest["jobs"].as_array().unwrap().len(), &rest["has_more"]),
        (2, &json!(false))
    );
    assert_eq!(list("?status=succeeded").await.json()["jobs"][0]["id"], json!(job));
    for wrong in ["?status=done", "?limit=0", "?user=1"] {
        refused(&list(wrong).await, 400, "invalid_query");
    }

    // The queue doesn't grow for ever...
    db::query!(
        "INSERT INTO project_jobs (id, project_id, name, input, caller, source, source_name, status, priority, due,
             run_at, created_at)
         SELECT 'x' || n, {project.id}, 'video', '1', '1', 'key', 'x', 'queued', 0, true, '2026-01-01', '2026-01-01'
         FROM generate_series(1, 10000) n"
    )
    .insert()
    .await?;
    refused(&post(&secret, json!({ "name": "video" })).await, 429, "rate_limited");

    Ok(())
}

#[laravel::test]
async fn projects_take_turns(_app: Application) -> laravel::Result<()> {
    let (_, busy) = support::ready_project("Busy").await?;
    let (_, quiet) = support::ready_project("Quiet").await?;
    let mut ids = Vec::new();
    for (project, times, name) in [(&busy, 30, "many"), (&busy, 8, "few"), (&quiet, 3, "many")] {
        set_jobs(
            project,
            json!({ "many": { "url": "https://a.example" }, "few": { "url": "https://a.example", "at_once": 2 } }),
        )
        .await?;
        for number in 0..times {
            let new = NewJob {
                name,
                input: &json!(number),
                caller: &Caller::Service,
                source: Source::Key("Tests"),
                run_at: None,
                priority: if number == 20 { 5 } else { 0 },
                once: None,
            };
            ids.push(project_jobs::enqueue(project.id, &new).await?.0);
        }
    }

    // With few places left, only the first of each project gets one...
    let first = project_jobs::claim_due(5).await?;
    assert_eq!(first.iter().map(|(project, _)| *project).collect::<Vec<_>>().len(), 2);
    assert_eq!(first[0].1.id, ids[20], "the most urgent one is first");
    assert_eq!(first[1].0, quiet.id);
    // Then all that a project may have at once...
    let second = project_jobs::claim_due(32).await?;
    let of = |project: &Project| second.iter().filter(|(id, _)| *id == project.id).count();
    assert_eq!((of(&busy), of(&quiet)), (9, 2));
    assert_eq!(second.iter().filter(|(_, work)| work.name == "few").count(), 0);
    assert!(project_jobs::claim_due(32).await?.is_empty());
    // One that goes on elsewhere takes no place, but it still counts for `at_once`...
    db::query!("UPDATE project_jobs SET status = 'succeeded' WHERE status = 'queued' AND name = 'many'")
        .update()
        .await?;
    db::query!("UPDATE project_jobs SET handed_over = true WHERE status = 'running'")
        .update()
        .await?;
    let third = project_jobs::claim_due(32).await?;
    assert_eq!(third.len(), 2, "`few` has `at_once = 2`");
    db::query!("UPDATE project_jobs SET handed_over = true WHERE status = 'running'")
        .update()
        .await?;
    assert!(project_jobs::claim_due(32).await?.is_empty());

    Ok(())
}

/// HMAC with SHA-256, written out so that it doesn't rely on what it checks.
fn signature(secret: &str, content: &str) -> String {
    let mut key = BASE64.decode(secret.strip_prefix("whsec_").unwrap()).unwrap();
    key.resize(64, 0);
    let pad = |byte: u8| key.iter().map(|key| key ^ byte).collect::<Vec<_>>();
    let inner = Sha256::digest([&pad(0x36)[..], content.as_bytes()].concat());

    format!(
        "v1,{}",
        BASE64.encode(Sha256::digest([&pad(0x5c)[..], &inner[..]].concat()))
    )
}

#[laravel::test]
async fn calls_are_signed_so_that_the_server_can_check_them(app: Application) -> laravel::Result<()> {
    let (owner, project) = support::ready_project("Shop").await?;
    set_jobs(&project, json!({ "invoice": { "url": "https://app.example/x?key=1" } })).await?;
    let secret = all(&project).await?;
    let http = client::fake()
        .with("https://app.example/*", "ok")
        .prevent_stray_requests();
    let login = support::login(&owner).await?;
    let replace = async |login: &str, at_once: bool| {
        let response = app
            .post(format!("/api/v1/projects/{}/job-secret", project.reference))
            .token(login)
            .json(json!({ "at_once": at_once }))
            .await;
        openapi::check(&response, "post", "/projects/{project}/job-secret");
        response
    };
    let deliver_one = async || -> laravel::Result<Vec<String>> {
        queue(&app, &secret, json!({ "name": "invoice" })).await;
        deliver(&app).await?;
        let sent = http.sent().pop().unwrap();
        let header = |name: &str| sent.header(name).unwrap().to_owned();
        let body = String::from_utf8(sent.body().to_vec()).unwrap();
        let content = format!("{}.{}.{body}", header("webhook-id"), header("webhook-timestamp"));
        let signatures = header("webhook-signature");

        Ok([vec![content], signatures.split(' ').map(str::to_owned).collect()].concat())
    };
    let text = |response: &TestResponse| response.json()["secret"].as_str().unwrap().to_owned();

    // Only a person who manages the project, and not a key...
    let (stranger, _) = support::ready_project("Other").await?;
    replace(&support::login(&stranger).await?, false)
        .await
        .assert_not_found();
    replace(&secret, false).await.assert_unauthorized();

    let first = replace(&login, false).await;
    assert_eq!(first.json()["old_works_until"], Value::Null);
    let sent = deliver_one().await?;
    assert_eq!(sent[1..], [signature(&text(&first), &sent[0])]);
    let stored = db::query!("SELECT job_secret FROM projects WHERE id = {project.id}")
        .scalar::<String>()
        .await?
        .unwrap();
    assert!(!stored.contains("whsec_"), "it's stored encrypted");
    let second = replace(&login, false).await;
    let sent = deliver_one().await?;
    let both = [&second, &first].map(|made| signature(&text(made), &sent[0]));
    assert_eq!(sent[1..], both);
    app.travel(25.hours());
    let sent = deliver_one().await?;
    assert_eq!(
        sent[1..],
        both[..1]
            .iter()
            .map(|_| signature(&text(&second), &sent[0]))
            .collect::<Vec<_>>()
    );
    let third = replace(&login, true).await;
    let sent = deliver_one().await?;
    assert_eq!(sent[1..], [signature(&text(&third), &sent[0])]);

    Ok(())
}

#[laravel::test]
async fn a_server_can_answer_anything(app: Application) -> laravel::Result<()> {
    let (_, project) = support::ready_project("Shop").await?;
    set_jobs(&project, json!({ "invoice": { "url": "https://app.example/x?key=1" } })).await?;
    let secret = all(&project).await?;
    job_secrets::replace(&project, false).await?;
    let http = client::fake()
        .with("https://app.example/*", |request: &client::Request| {
            let work: Value = request.json().unwrap();
            let response = client::response();
            match work["input"].as_str().unwrap() {
                "text" => response.body("<b>\0done</b>"),
                "large" => response.body("x".repeat(300_000)),
                "large error" => response.status(400).body("y".repeat(300_000)),
                "nothing" => response.status(204),
                _ => response.status(307).header("location", "https://169.254.169.254/keys"),
            }
        })
        .prevent_stray_requests();

    let answer = async |input: &str| -> laravel::Result<Value> {
        let job = queue(&app, &secret, json!({ "name": "invoice", "input": input })).await;
        deliver(&app).await?;
        Ok(show(&app, &secret, &job).await)
    };
    for (input, result) in [
        ("text", json!("<b>done</b>")),
        ("large", Value::Null),
        ("nothing", Value::Null),
    ] {
        let job = answer(input).await?;
        assert_eq!(
            (&job["status"], &job["result"]),
            (&json!("succeeded"), &result),
            "{input}"
        );
    }
    let job = answer("large error").await?;
    assert_eq!(job["status"], "queued");
    assert!(job["error"].as_str().unwrap().len() < 600);
    let job = answer("moved").await?;
    let error = job["error"].as_str().unwrap();
    assert!(
        error.contains("answered 307") && error.contains("doesn't follow redirects"),
        "{error}"
    );
    assert!(!job.to_string().contains("key=1"), "the address may have a secret");
    assert!(
        http.sent()
            .iter()
            .all(|sent| sent.url().starts_with("https://app.example/"))
    );

    Ok(())
}

#[laravel::test]
async fn jobs_never_reach_private_networks(app: Application) -> laravel::Result<()> {
    let (_, project) = support::ready_project("Shop").await?;
    let secret = all(&project).await?;
    job_secrets::replace(&project, false).await?;
    // The first ones are refused by a deploy, and the name is only found out when it's looked up...
    for url in ["https://127.0.0.1/x", "http://app.example/x", "https://localhost/x"] {
        set_jobs(&project, json!({ "invoice": { "url": url } })).await?;
        let job = queue(&app, &secret, json!({ "name": "invoice" })).await;
        deliver(&app).await?;
        let error = show(&app, &secret, &job).await["error"].to_string();
        assert!(error.contains("isn't a public address"), "{url}: {error}");
    }

    Ok(())
}

fn with_local_urls() -> Application {
    app::testing::configure()
        .with_env("STACSHIP_LOCAL_JOB_URLS", "true")
        .create()
}

#[laravel::test(app = with_local_urls)]
async fn a_server_has_a_limited_time(app: Application) -> laravel::Result<()> {
    let (_, project) = support::ready_project("Shop").await?;
    let secret = all(&project).await?;
    job_secrets::replace(&project, false).await?;
    // Starts an answer and never ends it...
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/jobs", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nwait")
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    });
    set_jobs(&project, json!({ "invoice": { "url": url, "timeout": "1s" } })).await?;
    let job = queue(&app, &secret, json!({ "name": "invoice" })).await;
    deliver(&app).await?;
    server.abort();

    let job = show(&app, &secret, &job).await;
    assert_eq!(job["tries"][0]["outcome"], "timed_out", "{job}");
    assert_eq!(job["status"], "queued");

    Ok(())
}

#[laravel::test]
async fn an_agent_that_starts_something_gives_it_no_more_than_it_has(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = people::Shop::new(&app, &mut server, "Start").await?;
    support::shop::deploy(&shop.project, 0).await?;
    let secret = all(&shop.project).await?;
    let (ada, ben) = (shop.join(&mail, ADA).await, shop.join(&mail, "ben@example.com").await);
    let ada_id = id(&shop.user(&ada).await);
    let start = async |key: &str, session: Option<&Value>, input: Value| {
        let token = session.map(|session| session["access_token"].as_str().unwrap());
        let body = json!({ "input": input });
        let response = shop.ask("post", "/agents/starter/runs", key, token, body).await;
        response.assert_created();
        response.json()
    };
    let queued = async || -> laravel::Result<Value> {
        let jobs = app.get("/api/v1/jobs?limit=1").token(&secret).await.json();
        Ok(jobs["jobs"][0].clone())
    };

    let who = json!({ "name": "librarian", "input": { "task": "who" } });
    start(&shop.public, Some(&ada), who.clone()).await;
    deliver(&app).await?;
    let job = queued().await?;
    assert_eq!(
        (&job["status"], &job["user_id"]),
        (&json!("succeeded"), &json!(ada_id)),
        "{job}"
    );
    assert_eq!(job["started_by"]["kind"], "run");
    let run = format!("/runs/{}", job["run"].as_str().unwrap());
    let run = shop.ask("get", &run, &shop.secret, None, Value::Null).await.json();
    assert_eq!((&run["as"], &run["output"]), (&json!("user"), &json!(ada_id)));
    assert!(run["key_name"].as_str().unwrap().starts_with("job "));

    // An agent for servers can be started, as this user. Not if it reaches everything...
    let sent = start(
        &shop.public,
        Some(&ada),
        json!({ "name": "messenger", "input": { "url": "x" } }),
    )
    .await;
    assert_eq!(sent["status"], "completed", "{sent}");
    let mut version = agent_versions::active(shop.project.id).await?.unwrap();
    let mut agents = version.agents.0.clone();
    for agent in agents.iter_mut().filter(|agent| agent.name == "messenger") {
        agent.skips_policies = true;
    }
    update!(version { agents }).await?;
    let sent = start(&shop.public, Some(&ada), json!({ "name": "messenger", "input": {} })).await;
    assert_eq!(sent["status"], "failed", "{sent}");
    let sent = start(&shop.public, None, json!({ "name": "messenger", "input": {} })).await;
    assert_eq!(sent["status"], "failed", "{sent}");
    let sent = start(
        &shop.secret,
        None,
        json!({ "name": "messenger", "input": {}, "after": 60 }),
    )
    .await;
    assert_eq!(sent["status"], "completed", "{sent}");
    // Also when it got this permission after the job was queued...
    deliver(&app).await?;
    let failed = db::query!("SELECT error FROM project_jobs WHERE user_id = {ada_id} AND name = 'messenger'")
        .scalar::<String>()
        .await?
        .unwrap_or_default();
    assert!(failed.contains("skips policies"), "{failed}");

    // What waits for a user goes with them...
    let mut later = who;
    later["at"] = json!("2027-06-01T08:00:00Z");
    start(&shop.public, Some(&ben), later.clone()).await;
    let bens = queued().await?;
    assert_eq!(bens["run_at"], "2027-06-01T08:00:00Z");
    start(&shop.public, Some(&ada), later).await;
    let adas = queued().await?;
    let blocked = json!({ "blocked": true });
    shop.manage("patch", &format!("/{ada_id}"), blocked).await.assert_ok();
    let status = async |job: &Value| show(&app, &secret, job["id"].as_str().unwrap()).await["status"].clone();
    assert_eq!(
        (status(&adas).await, status(&bens).await),
        (json!("cancelled"), json!("queued"))
    );

    // With a user's token, a secret key can't queue, see or do jobs...
    let token = ben["access_token"].as_str();
    let body = json!({ "name": "librarian" });
    assert!(
        shop.ask("post", "/jobs", &secret, token, body)
            .await
            .status()
            .is_client_error()
    );
    assert!(
        shop.ask("get", "/jobs", &secret, token, Value::Null)
            .await
            .status()
            .is_client_error()
    );
    let claim = shop.ask("post", "/jobs/claim", &secret, token, json!({})).await;
    assert!(claim.status().is_client_error());

    // Nothing stays when the project goes, and other projects keep theirs...
    let (_, other) = support::ready_project("Other").await?;
    set_jobs(&other, json!({ "video": {} })).await?;
    queue(&app, &all(&other).await?, json!({ "name": "video" })).await;
    projects::change_status(shop.project.id, &[ProjectStatus::Ready], ProjectStatus::Deleting).await?;
    app.workflow(DeleteProject {
        project_id: shop.project.id,
        reference: shop.project.reference.clone(),
    })
    .await
    .assert_completed();
    let left = db::query!("SELECT DISTINCT project_id FROM project_jobs")
        .scalar::<u64>()
        .await?;
    assert_eq!(left, Some(other.id));

    server.remove().await
}

#[laravel::test]
async fn a_job_waits_while_a_project_has_too_many_runs(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Full").await?;
    let secret = all(&shop.project).await?;
    let version = shop.project.fresh().await?.unwrap().agent_version_id;
    db::query!(
        "WITH new AS (
             INSERT INTO workflow_runs (id, workflow, status, input, context, connection, queue, created_at)
             SELECT gen_random_uuid()::text, 'x', 'running', '{{}}', '{{}}', 'x', 'x', now() FROM generate_series(1, 100) RETURNING id
         )
         INSERT INTO runs (id, project_id, agent_version_id, version, agent, caller, key_name, created_at)
         SELECT id, {shop.project.id}, {version}, 1, 'proof', 'service', 'x', now() FROM new"
    )
    .insert()
    .await?;
    let job = queue(
        &app,
        &secret,
        json!({ "name": "guest_book", "input": { "body": "hi" } }),
    )
    .await;
    deliver(&app).await?;
    let waiting = show(&app, &secret, &job).await;
    // That isn't its fault, so it isn't an attempt...
    assert_eq!(
        (&waiting["status"], &waiting["attempts"]),
        (&json!("queued"), &json!(0)),
        "{waiting}"
    );
    assert_eq!(waiting["tries"], json!([]));

    db::query!("DELETE FROM workflow_runs WHERE workflow = 'x'")
        .delete()
        .await?;
    app.travel(11.seconds());
    deliver(&app).await?;
    assert_eq!(show(&app, &secret, &job).await["status"], "succeeded");
    assert_eq!(shop.entries().await?, [json!({ "body": "hi" })]);
    // Old ones are removed, and newer ones and those that wait aren't...
    let later = json!({ "name": "guest_book", "run_at": laravel::now() + (60 * 24).hours() });
    queue(&app, &secret, later).await;
    app.travel((29 * 24).hours());
    assert_eq!(project_jobs::prune().await?, 0);
    app.travel((2 * 24).hours());
    assert_eq!(project_jobs::prune().await?, 1);
    assert_eq!(count("queued").await?, 1);

    server.remove().await
}

#[laravel::test]
async fn a_deploy_changes_jobs_and_says_so(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Deploy").await?;
    let secret = all(&shop.project).await?;
    let send = async |plan: bool, files: Value| {
        let body = json!({ "plan": plan, "files": files });
        let response = app.post("/api/v1/deploys").token(&secret).json(body).await;
        openapi::check(&response, "post", "/deploys");
        response
    };
    let files = |jobs: Value| json!({ "migrations": {}, "policies": {}, "jobs": jobs });

    let jobs = json!({ "video": { "timeout": "2h" }, "invoice": { "url": "https://a.example/x" } });
    let planned = send(true, files(jobs.clone())).await.json();
    assert_eq!(planned["plan"]["changes"].as_array().unwrap().len(), 2);
    assert!(planned["plan"]["notes"].to_string().contains("stacship jobs secret"));
    let before = shop.project.fresh().await?.unwrap();
    assert!(before.job_settings.is_none());
    send(false, files(jobs)).await.assert_ok();
    queue(&app, &secret, json!({ "name": "video" })).await;
    // Not mentioned, so they stay...
    let silent = send(false, json!({ "migrations": {}, "policies": {} })).await.json();
    assert_eq!(silent["plan"]["changes"], json!([]));
    let removed = send(true, files(Value::Null)).await.json();
    assert!(
        removed["plan"]["notes"]
            .to_string()
            .contains("1 jobs video are still waiting"),
        "{removed}"
    );

    for wrong in [
        json!({ "starter": {} }),
        json!({ "a": { "url": "http://a.example" } }),
        json!({ "a": { "timeout": "1d" } }),
        json!({ "a": { "retry": 1 } }),
    ] {
        let response = send(true, files(wrong.clone())).await;
        assert!(response.status().is_client_error(), "{wrong}");
    }

    server.remove().await
}

/// Prints the numbers in `docs/06-findings.md`: `cargo test -p app --test jobs -- --ignored --nocapture`.
#[laravel::test]
#[ignore = "measures, with 100,000 waiting jobs"]
async fn many_waiting_jobs_slow_nobody_down(_app: Application) -> laravel::Result<()> {
    let mut projects = Vec::new();
    for number in 0..20 {
        let (_, project) = support::ready_project(&format!("Project {number}")).await?;
        set_jobs(
            &project,
            json!({ "invoice": { "url": "https://a.example" }, "video": {} }),
        )
        .await?;
        projects.push(project);
    }
    // 60,000 that wait for one project, 20,000 for the others, 20,000 for later, and 100,000 that are done...
    for (number, project) in projects.iter().enumerate() {
        let times = if number == 0 { 60_000 } else { 1_000 };
        db::query!(
            "INSERT INTO project_jobs (id, project_id, name, input, caller, source, source_name, status, priority, due,
                 run_at, created_at, finished_at)
             SELECT gen_random_uuid(), {project.id}, CASE WHEN n % 2 = 0 THEN 'invoice' ELSE 'video' END, '1', '1',
                 'key', 'x', CASE WHEN kind = 'done' THEN 'succeeded' ELSE 'queued' END, 0, kind = 'due',
                 CASE WHEN kind = 'later' THEN timestamp '2030-01-01' ELSE timestamp '2026-01-01' END, now(),
                 CASE WHEN kind = 'done' THEN timestamp '2026-01-01' END
             FROM generate_series(1, {times}) n, (VALUES ('due'), ('done')) k (kind)
             UNION ALL
             SELECT gen_random_uuid(), {project.id}, 'video', '1', '1', 'key', 'x', 'queued', 0, false,
                 timestamp '2030-01-01', now(), NULL FROM generate_series(1, 1000)"
        )
        .insert()
        .await?;
    }
    db::query!("ANALYZE project_jobs").statement().await?;

    let mut times = Vec::new();
    for _ in 0..30 {
        let start = std::time::Instant::now();
        let found = project_jobs::claim_due(32).await?;
        times.push((start.elapsed().as_secs_f64() * 1_000.0, found.len()));
        db::query!("UPDATE project_jobs SET status = 'succeeded', lease_until = NULL WHERE status = 'running'")
            .update()
            .await?;
    }
    times.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!(
        "claiming {} due jobs: median {:.1} ms, slowest {:.1} ms",
        times[0].1, times[15].0, times[29].0
    );

    let mut times = Vec::new();
    let first = projects[0].fresh().await?.unwrap();
    for _ in 0..30 {
        let start = std::time::Instant::now();
        assert_eq!(project_jobs::claim(&first, None, 10).await?.len(), 10);
        times.push(start.elapsed().as_secs_f64() * 1_000.0);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "a worker fetching 10: median {:.1} ms, slowest {:.1} ms",
        times[15], times[29]
    );

    Ok(())
}
