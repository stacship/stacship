//! Limits that keep others safe from a project: what it sends to other servers and to people, and what strangers send to
//! it. Run `scripts/build-example-agent.sh` first.

mod support;

use std::time::{Duration, Instant};

use app::models::{KeyKind, Scope, User};
use app::services::job_delivery::JobDelivery;
use app::services::{job_secrets, teams};
use laravel::db;
use laravel::http::client;
use laravel::mail;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use support::people::{self, refused};
use support::shop::{self, key};
use support::{Server, openapi};

fn with_one_request_a_second() -> Application {
    app::testing::configure()
        .with_env("LIMIT_OUTSIDE_REQUESTS", "1")
        .create()
}

fn with_few_emails() -> Application {
    app::testing::configure()
        .with_env("LIMIT_EMAILS", "3")
        .with_env("SHARED_EMAILS_A_DAY", "5")
        .create()
}

fn with_many_emails() -> Application {
    app::testing::configure()
        .with_env("LIMIT_EMAILS", "1000")
        .with_env("SHARED_EMAILS_A_DAY", "1000")
        .create()
}

fn with_two_requests_a_second() -> Application {
    app::testing::configure().with_env("LIMIT_REQUESTS", "2").create()
}

#[laravel::test(app = with_one_request_a_second)]
async fn nobody_attacks_other_servers_through_us(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop::Shop::new(&app, &mut server, "Attacks").await?;
    let other = shop::Shop::new(&app, &mut server, "Other").await?;
    let secret = key(&shop.project, KeyKind::Secret, &[Scope::Deploy, Scope::QueueJobs]).await?;
    let http = client::fake().with("https://victim.example/*", "ok");
    let input = json!({ "url": "https://victim.example/" });

    // An agent waits for its turn, and loses nothing...
    let start = Instant::now();
    for _ in 0..3 {
        let run = shop::started(&app, &shop.secret, "messenger", input.clone()).await;
        let run = shop::show(&app, &shop.secret, &run).await.json();
        assert_eq!(run["status"], "completed", "{run}");
    }
    assert!(start.elapsed() > Duration::from_millis(1_900), "{:?}", start.elapsed());
    http.assert_sent_count(3);

    // Jobs for a server share the same limit, and other projects don't...
    let files =
        json!({ "migrations": {}, "policies": {}, "jobs": { "call": { "url": "https://victim.example/job" } } });
    app.post("/api/v1/deploys")
        .token(&secret)
        .json(json!({ "files": files }))
        .await
        .assert_ok();
    job_secrets::replace(&shop.project, true).await?;
    for _ in 0..4 {
        let queued = app
            .post("/api/v1/jobs")
            .token(&secret)
            .json(json!({ "name": "call" }))
            .await;
        openapi::check(&queued, "post", "/jobs");
        queued.assert_created();
    }
    app.tick("jobs:deliver").await?;
    laravel::resolve::<JobDelivery>().await?.idle().await?;
    let sent = http.sent().len();
    assert!((3..=5).contains(&sent), "{sent}");
    let start = Instant::now();
    shop::started(&app, &other.secret, "messenger", input).await;
    assert!(start.elapsed() < Duration::from_millis(900), "{:?}", start.elapsed());
    // Waiting isn't a failed attempt, and in the end all are done...
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(1_050)).await;
        app.travel(2.seconds());
        app.tick("jobs:deliver").await?;
        laravel::resolve::<JobDelivery>().await?.idle().await?;
    }
    let done = db::query!(
        "SELECT count(*) FROM project_jobs WHERE project_id = {shop.project.id} AND status = 'succeeded' AND attempts = 1"
    )
    .scalar::<i64>()
    .await?;
    let tries = db::query!("SELECT outcome || ' ' || coalesce(error, '') FROM job_attempts")
        .select()
        .await?;
    let tries: Vec<Option<String>> = tries.iter().map(|row| row.try_get(0)).collect::<Result<_, _>>()?;
    assert_eq!(done, Some(4), "{tries:?}");

    server.remove().await
}

#[laravel::test(app = with_few_emails)]
async fn our_address_is_shared_fairly(app: Application) -> laravel::Result<()> {
    let (mut server, _mail) = (Server::new().await?, mail::fake());
    let first = people::Shop::new(&app, &mut server, "First").await?;
    let second = people::Shop::new(&app, &mut server, "Second").await?;
    let sign_up = async |shop: &people::Shop<'_>, name: &str| {
        shop.post("sign-up", json!({ "email": format!("{name}@example.com") }))
            .await
    };
    for name in ["a", "b", "c"] {
        sign_up(&first, name).await.assert_status(202);
    }
    let answer = sign_up(&first, "d").await;
    refused(&answer, 429, "rate_limited");
    assert!(answer.text().contains("This project sent all"), "{}", answer.text());
    // An hour later it's still the same day...
    app.travel(2.hours());
    refused(&sign_up(&first, "e").await, 429, "rate_limited");

    // Together they reach the limit of the server...
    sign_up(&second, "a").await.assert_status(202);
    sign_up(&second, "b").await.assert_status(202);
    let answer = sign_up(&second, "c").await;
    refused(&answer, 429, "rate_limited");
    assert!(answer.text().contains("for any project"), "{}", answer.text());
    app.travel(25.hours());
    sign_up(&second, "d").await.assert_status(202);

    server.remove().await
}

#[laravel::test(app = with_many_emails)]
async fn nobody_is_flooded_with_emails(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let mut shops = Vec::new();
    for name in ["One", "Two", "Three"] {
        shops.push(people::Shop::new(&app, &mut server, name).await?);
    }
    let mut refusals = 0;
    for _ in 0..14 {
        app.travel(1.hour());
        for shop in &shops {
            let answer = shop.post("sign-up", json!({ "email": "victim@example.com" })).await;
            refusals += u8::from(answer.status().as_u16() == 429);
        }
    }
    let sent = people::emails_to(&mail, "victim@example.com").len();
    // 20 at once, and then one more after every 72 minutes, instead of 42...
    assert!((20..=32).contains(&sent), "{sent} emails, {refusals} refused");

    // Neither with invitations to a team...
    let owner = User::factory().create().await?;
    let mut sent = 0;
    for name in ["A", "B", "C", "D", "E", "F", "G"] {
        let team = teams::create(&owner, name).await?;
        let answer = app
            .post(format!("/teams/{}/invitations", team.slug))
            .acting_as(&owner)
            .form([("email", "victim@example.com"), ("role", "viewer")])
            .await;
        answer.assert_redirect();
        sent = mail.queued::<app::mail::TeamInvitation>().len();
    }
    assert_eq!(sent, 5);

    server.remove().await
}

#[laravel::test(app = with_two_requests_a_second)]
async fn strangers_cannot_use_up_an_apps_requests(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = people::Shop::new(&app, &mut server, "Open").await?;
    db::query!(r#"UPDATE projects SET buckets = '{{"logos": {{"public": true}}}}' WHERE id = {shop.project.id}"#)
        .update()
        .await?;
    let address = format!("/api/v1/public/{}/logos/a.png", shop.project.reference);
    let mut refusals = 0;
    for _ in 0..12 {
        refusals += u8::from(app.get(&address).await.status().as_u16() == 429);
    }
    assert!(refusals > 0, "a stranger has a limit");
    shop.ask("get", "/data/posts", &shop.secret, None, Value::Null)
        .await
        .assert_ok();

    server.remove().await
}
