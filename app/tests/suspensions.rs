//! Stopping everything of a team at once, and letting it go on. Run `scripts/build-example-agent.sh` first.

mod support;

use app::mail::AccountChanged;
use app::models::{KeyKind, Membership, Project, ProjectStatus, Role, Scope, Team, User};
use app::services::job_delivery::JobDelivery;
use app::services::provisioning::ProjectServer;
use app::services::{audit, plans, suspensions};
use laravel::db;
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use support::shop::{self, Shop, key};
use support::{Server, openapi};

const WHY: &str = "It sent unwanted emails.";
const SCOPES: [Scope; 7] = [
    Scope::Deploy,
    Scope::DataRead,
    Scope::DataWrite,
    Scope::RunAgents,
    Scope::ReadJobs,
    Scope::QueueJobs,
    Scope::DoJobs,
];

async fn team_of(project: &Project) -> laravel::Result<Team> {
    Team::find_or_fail(project.team_id).await
}

async fn owner_of(team: &Team) -> laravel::Result<User> {
    let id = team
        .memberships()
        .filter(Membership::role.eq(Role::Owner))
        .value(Membership::user_id)
        .await?;

    User::find_or_fail(id.unwrap()).await
}

async fn ask(app: &Application, key: &str, method: &str, path: &str, body: Value) -> TestResponse {
    let address = format!("/api/v1{path}");
    let request = match method {
        "get" => app.get(&address).token(key),
        _ => app.post(&address).token(key).json(body),
    };

    request.await
}

fn is_refused(answer: &TestResponse) {
    assert_eq!(answer.status().as_u16(), 403, "{}", answer.text());
    assert_eq!(openapi::error(answer).0, "project_suspended");
}

async fn deliver(app: &Application) -> laravel::Result<()> {
    app.tick("jobs:deliver").await?;
    laravel::resolve::<JobDelivery>().await?.idle().await
}

#[laravel::test]
async fn a_suspended_team_stops_and_loses_nothing(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = Shop::new(&app, &mut server, "Spam").await?;
    let other = Shop::new(&app, &mut server, "Honest").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let theirs = key(&other.project, KeyKind::Secret, &SCOPES).await?;
    let team = team_of(&shop.project).await?;
    let owner = owner_of(&team).await?;
    let job = json!({ "name": "guest_book", "input": { "body": "Later" } });
    ask(&app, &secret, "post", "/jobs", job.clone()).await.assert_created();

    let said = app
        .command(&format!("teams:suspend {} --why \"{WHY}\"", team.slug))
        .await;
    said.assert_successful().assert_error_output_contains("with 1 projects");
    let project = shop.project.fresh().await?.unwrap();
    assert_eq!(project.status, ProjectStatus::Suspended);

    // Nothing answers, not even right away...
    for (method, path, body) in [
        ("get", "/data/entries", Value::Null),
        ("post", "/data/entries", json!({ "body": "Hello" })),
        ("post", "/sql", json!({ "sql": "SELECT 1" })),
        ("get", "/tables", Value::Null),
        (
            "post",
            "/deploys",
            json!({ "files": { "migrations": {}, "policies": {} } }),
        ),
        ("post", "/agents/guest_book/runs", json!({ "input": { "body": "Now" } })),
        ("post", "/jobs", job.clone()),
        ("post", "/jobs/claim", json!({ "limit": 1 })),
        ("get", "/runs", Value::Null),
    ] {
        let answer = ask(&app, &secret, method, path, body).await;
        openapi::check(
            &answer,
            method,
            &path.replace("entries", "{table}").replace("guest_book", "{agent}"),
        );
        is_refused(&answer);
    }
    let answer = app
        .post("/api/v1/auth/sign-in")
        .header("apikey", &shop.public)
        .json(json!({ "email": "ada@example.com", "password": "correct horse 7 " }))
        .await;
    is_refused(&answer);

    // What was queued waits, also over an hour...
    deliver(&app).await?;
    app.travel(1.hour());
    deliver(&app).await?;
    let status = async || {
        db::query!("SELECT status FROM project_jobs WHERE project_id = {shop.project.id}")
            .scalar::<String>()
            .await
    };
    assert_eq!(status().await?.as_deref(), Some("queued"));

    // Others don't notice...
    ask(&app, &theirs, "get", "/data/entries", Value::Null)
        .await
        .assert_ok();
    ask(&app, &theirs, "post", "/jobs", job).await.assert_created();
    deliver(&app).await?;
    assert_eq!(other.entries().await?.len(), 1);

    // Its people learn why, can look, and can't change anything...
    let notes = mail.queued::<AccountChanged>();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].has_to(&owner.email) && notes[0].html().unwrap().contains(WHY));
    app.get(format!("/teams/{}/projects", team.slug))
        .acting_as(&owner)
        .await
        .assert_ok();
    let made = app
        .post(format!("/teams/{}/projects", team.slug))
        .acting_as(&owner)
        .form([("name", "Next")])
        .await;
    assert!(!made.status().is_success(), "{}", made.text());
    assert_eq!(team.projects().count().await?, 1);
    let latest = audit::of_team(team.id, &audit::Filter::default()).await?.0;
    assert!(
        latest
            .iter()
            .any(|entry| entry.action == "team.suspended" && entry.summary.contains(WHY))
    );

    // And everything goes on...
    app.command(&format!("teams:resume {}", team.slug))
        .await
        .assert_successful();
    ask(&app, &secret, "get", "/data/entries", Value::Null)
        .await
        .assert_ok();
    deliver(&app).await?;
    assert_eq!(status().await?.as_deref(), Some("succeeded"));
    assert_eq!(shop.entries().await?.len(), 1);
    app.command(&format!("teams:resume {}", team.slug))
        .await
        .assert_failed();

    server.remove().await
}

#[laravel::test]
async fn runs_wait_until_the_team_goes_on(app: Application) -> laravel::Result<()> {
    let (mut server, _mail) = (Server::new().await?, mail::fake());
    let shop = Shop::new(&app, &mut server, "Runs").await?;
    let team = team_of(&shop.project).await?;
    // It sleeps for an hour, then asks for an approval...
    let run = shop::started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await;
    let asks = async || shop::show(&app, &shop.secret, &run).await.text().contains("publish");
    let project_server = laravel::resolve::<ProjectServer>().await?;
    suspensions::suspend(&project_server, &team, WHY).await?;
    // A workflow can't wait for the answer in a test, which has one thread...
    assert!(plans::of_project(shop.project.id).await?.stopped.is_some());
    shop::wait_an_hour(&app).await;
    suspensions::resume(&team).await?;
    assert!(!asks().await, "it went on although the team was suspended");
    shop::wait_an_hour(&app).await;
    assert!(asks().await);

    server.remove().await
}
