//! What a project's runs, jobs and agents take in StacShip's own database. Run `scripts/build-example-agent.sh` first.

mod support;

use app::models::{KeyKind, Scope};
use app::services::project_database::Caller;
use app::services::project_jobs::{self, NewJob, Source};
use app::services::{agent_versions, kept_space, metering};
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::shop::{Shop, key, show, start, started};
use support::{Server, openapi};

fn with_little_space() -> Application {
    app::testing::configure().with_env("LIMIT_KEPT_MB", "4").create()
}

/// Text that Postgres can't make smaller.
fn noise(length: usize, seed: usize) -> String {
    (0..length / 64)
        .map(|part| hex::encode(Sha256::digest(format!("{seed} {part}"))))
        .collect()
}

async fn queue(app: &Application, key: &str, body: Value) -> TestResponse {
    let response = app.post("/api/v1/jobs").token(key).json(body).await;
    openapi::check(&response, "post", "/jobs");
    response
}

async fn jobs(project_id: u64) -> laravel::Result<i64> {
    let count = db::query!("SELECT count(*) FROM project_jobs WHERE project_id = {project_id}")
        .scalar::<i64>()
        .await?;

    Ok(count.unwrap_or_default())
}

async fn save_what_was_counted() -> laravel::Result<()> {
    metering::save(laravel::resolve::<metering::Meter>().await?).await
}

#[laravel::test(app = with_little_space)]
async fn one_project_cannot_fill_the_servers_own_database(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let scopes = [Scope::Deploy, Scope::ReadJobs, Scope::QueueJobs, Scope::DoJobs];
    let secret = key(&shop.project, KeyKind::Secret, &scopes).await?;
    let neighbor = key(&other.project, KeyKind::Secret, &scopes).await?;
    for key in [&secret, &neighbor] {
        let files = json!({ "migrations": {}, "policies": {}, "jobs": { "video": {} } });
        app.post("/api/v1/deploys")
            .token(key)
            .json(json!({ "files": files }))
            .await
            .assert_ok();
    }
    let run = started(&app, &shop.secret, "guest_book", json!({ "body": "Hello" })).await;
    let id = shop.project.id;

    // It can't save much more than it may...
    let mut refused = None;
    for number in 0..30 {
        let body = json!({ "name": "video", "input": { "text": noise(200_000, number) } });
        let response = queue(&app, &secret, body).await;
        if response.status() != 201 {
            refused = Some(response);
            break;
        }
    }
    let refused = refused.expect("30 jobs of 200 KB aren't 4 MB");
    refused.assert_status(409);
    let (code, fix) = openapi::error(&refused);
    assert_eq!(code, "limit_reached");
    assert!(fix.contains("Save large data in a table"), "{fix}");
    let size = kept_space::measure(id).await?;
    assert!((3_000_000..4_300_000).contains(&size), "{size}");
    save_what_was_counted().await?;
    let counted = db::query!("SELECT bytes FROM kept_totals WHERE project_id = {id}")
        .scalar::<i64>()
        .await?
        .unwrap();
    assert!((size - counted).abs() < size / 10, "counted {counted}, takes {size}");
    let all = jobs(id).await?;

    // Neither in another way, and its neighbor doesn't notice...
    let another = start(&app, &shop.secret, "guest_book", json!({ "input": { "body": "Hi" } })).await;
    assert_eq!(openapi::error(&another).0, "limit_reached");
    let nothing = json!({});
    let hook = NewJob {
        name: "video",
        input: &nothing,
        caller: &Caller::Service,
        source: Source::Webhook("till"),
        run_at: None,
        priority: 0,
        once: Some("event 1"),
    };
    assert!(project_jobs::enqueue(id, &hook).await.is_err());
    let wasm = b"another file";
    let upload = agent_versions::upload(&shop.project, "key", &hex::encode(Sha256::digest(wasm)), wasm).await;
    assert!(upload.is_err());
    queue(&app, &neighbor, json!({ "name": "video" }))
        .await
        .assert_created();
    started(&app, &other.secret, "guest_book", json!({ "body": "Hello" })).await;
    save_what_was_counted().await?;

    // What hasn't ended stays, and so does what ended less than three days ago...
    app.travel(2.hours());
    kept_space::make_room().await?;
    assert_eq!(jobs(id).await?, all);
    let half = all / 2;
    let now = laravel::time::Timestamp::from(laravel::now());
    db::query!(
        "UPDATE project_jobs SET status = 'succeeded', finished_at = {now} WHERE id IN
             (SELECT id FROM project_jobs WHERE project_id = {id} ORDER BY created_at LIMIT {half})"
    )
    .update()
    .await?;
    app.travel((2 * 24).hours());
    kept_space::make_room().await?;
    assert_eq!(jobs(id).await?, all);
    show(&app, &shop.secret, &run).await.assert_ok();

    // Then the old ones go, long before the usual 30 days, and there is room again...
    app.travel(25.hours());
    assert_eq!(kept_space::make_room().await?, 1);
    assert_eq!(jobs(id).await?, all - half);
    show(&app, &shop.secret, &run).await.assert_status(404);
    let left = db::query!("SELECT count(*) FROM run_events WHERE run_id = {run}")
        .scalar::<i64>()
        .await?;
    assert_eq!(left, Some(0));
    queue(&app, &secret, json!({ "name": "video" })).await.assert_created();
    // Nothing of the neighbor, although it's as old.
    assert_eq!(jobs(other.project.id).await?, 1);
    let runs = db::query!("SELECT count(*) FROM runs WHERE project_id = {other.project.id}")
        .scalar::<i64>()
        .await?;
    assert_eq!(runs, Some(1));

    server.remove().await
}

#[laravel::test(app = with_little_space)]
async fn a_run_ends_when_it_would_save_too_much(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let id = shop.project.id;
    // Almost full: enough for the run's input, but not for its steps...
    let text = noise(4_000_000 - usize::try_from(kept_space::measure(id).await?)? - 3_000, 1);
    let now = laravel::time::Timestamp::from(laravel::now());
    db::query!(
        "INSERT INTO project_jobs (id, project_id, name, input, caller, source, source_name, status, priority, due, run_at, created_at)
         VALUES ('large', {id}, 'video', {text}, '\"Service\"', 'key', '', 'queued', 0, false, {now}, {now})"
    )
    .insert()
    .await?;
    save_what_was_counted().await?;
    db::query!("UPDATE kept_totals SET bytes = 4000000 WHERE project_id = {id}")
        .update()
        .await?;
    kept_space::make_room().await?;
    let run = start(
        &app,
        &shop.secret,
        "guest_book",
        json!({ "input": { "body": "x".repeat(5_000) } }),
    )
    .await;
    run.assert_created();
    let details = show(&app, &shop.secret, run.json()["id"].as_str().unwrap())
        .await
        .json();
    assert_eq!(details["status"], "failed");
    assert!(
        details["error"].as_str().unwrap().contains("which is all they may"),
        "{details}"
    );
    assert_eq!(shop.entries().await?, Vec::<Value>::new());

    server.remove().await
}
