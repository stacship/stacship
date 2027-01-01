//! Emails to teams about dead jobs and failed runs. Run `scripts/build-example-agent.sh` first.

mod support;

use app::mail::WorkFailed;
use app::models::{KeyKind, Membership, Project, Role, Scope, Team, User};
use app::services::job_delivery::JobDelivery;
use app::services::{job_secrets, project_jobs};
use laravel::http::client;
use laravel::mail::{self, MailFake};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use support::Server;
use support::shop::{Shop, key, started};

async fn joins(project: &Project, role: Role) -> laravel::Result<User> {
    let user = User::factory().create().await?;
    let team_id = project.team_id;
    create!(Membership {
        team_id,
        user_id: user.id,
        role
    })
    .await?;

    Ok(user)
}

async fn owner_of(project: &Project) -> laravel::Result<User> {
    let id = Team::find_or_fail(project.team_id)
        .await?
        .memberships()
        .filter(Membership::role.eq(Role::Owner))
        .value(Membership::user_id)
        .await?;

    User::find_or_fail(id.unwrap()).await
}

/// Let one job of this name die.
async fn dies(app: &Application, key: &str, name: &str) -> laravel::Result<String> {
    let queued = app.post("/api/v1/jobs").token(key).json(json!({ "name": name })).await;
    queued.assert_created();
    app.tick("jobs:deliver").await?;
    laravel::resolve::<JobDelivery>().await?.idle().await?;

    Ok(queued.json()["id"].as_str().unwrap().to_owned())
}

fn told(mail: &MailFake) -> usize {
    mail.queued::<WorkFailed>().len()
}

#[laravel::test]
async fn a_team_hears_of_dead_jobs_once_an_hour(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let _http = client::fake().with(
        "https://app.example/*",
        client::response().status(500).body("no printer"),
    );
    let settings: Value = (0..12)
        .map(|n| {
            (
                format!("job{n}"),
                json!({ "url": "https://app.example/jobs", "attempts": 1 }),
            )
        })
        .chain([(
            "retried".into(),
            json!({ "url": "https://app.example/jobs", "attempts": 2 }),
        )])
        .collect::<serde_json::Map<_, _>>()
        .into();
    let mut keys = Vec::new();
    for project in [&shop.project, &other.project] {
        let key = key(
            project,
            KeyKind::Secret,
            &[Scope::Deploy, Scope::ReadJobs, Scope::QueueJobs],
        )
        .await?;
        let files = json!({ "files": { "migrations": {}, "policies": {}, "jobs": settings } });
        app.post("/api/v1/deploys")
            .token(&key)
            .json(files)
            .await
            .assert_successful();
        job_secrets::replace(project, false).await?;
        keys.push(key);
    }
    let owner = owner_of(&shop.project).await?;
    let admin = joins(&shop.project, Role::Admin).await?;
    let viewer = joins(&shop.project, Role::Viewer).await?;
    let quiet = joins(&shop.project, Role::Admin).await?;
    let turn_off = json!({ "failures": false });
    app.put("/account/notices")
        .acting_as(&quiet)
        .json(turn_off)
        .await
        .assert_redirect();

    let mail = mail::fake();
    let job = dies(&app, &keys[0], "job0").await?;
    assert_eq!(told(&mail), 2);
    for (user, is_told) in [(&owner, true), (&admin, true), (&viewer, false), (&quiet, false)] {
        let found = mail.queued::<WorkFailed>().iter().any(|sent| sent.has_to(&user.email));
        assert_eq!(found, is_told, "{}", user.email);
    }
    let sent = &mail.queued::<WorkFailed>()[0];
    assert_eq!(sent.subject(), "A job “job0” in Shop is dead");
    let page = format!("/projects/{}/jobs/{job}", shop.project.reference);
    assert!(sent.mailable().url.ends_with(&page), "{}", sent.mailable().url);
    assert!(sent.text().unwrap().contains("no printer") && sent.text().unwrap().contains("/account"));
    app.get(
        sent.mailable()
            .url
            .split_once("://")
            .unwrap()
            .1
            .split_once('/')
            .map(|(_, path)| format!("/{path}"))
            .unwrap(),
    )
    .acting_as(&admin)
    .await
    .assert_ok();

    // Not again within the hour, but another job is news, and so is one of another team...
    dies(&app, &keys[0], "job0").await?;
    dies(&app, &keys[0], "job0").await?;
    assert_eq!(told(&mail), 2);
    dies(&app, &keys[0], "job1").await?;
    assert_eq!(told(&mail), 4);
    dies(&app, &keys[1], "job0").await?;
    assert_eq!(told(&mail), 5);
    assert!(mail.queued::<WorkFailed>()[4].has_to(&owner_of(&other.project).await?.email));

    // One that is tried again isn't dead yet...
    dies(&app, &keys[0], "retried").await?;
    assert_eq!(told(&mail), 5);

    app.travel(61.minutes());
    // The attempt that is due by now fails too, and that's the last one...
    dies(&app, &keys[0], "job0").await?;
    let texts: Vec<String> = mail.queued::<WorkFailed>()[5..]
        .iter()
        .filter(|sent| sent.has_to(&owner.email))
        .map(|sent| sent.mailable().text.clone())
        .collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(
        texts
            .iter()
            .any(|text| text.ends_with("2 more failed since our last email about it.")),
        "{texts:?}"
    );

    // However many jobs a project has, nobody gets more than ten...
    let before = told(&mail);
    for n in 1..12 {
        dies(&app, &keys[0], &format!("job{n}")).await?;
    }
    assert_eq!(told(&mail) - before, 2 * 8);

    app.travel((31 * 24).hours());
    app.command("jobs:prune").await.assert_successful();
    app.assert_database_count("failure_notices", 0).await;

    server.remove().await
}

#[laravel::test]
async fn a_team_hears_of_failed_runs(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let mail = mail::fake();
    started(&app, &shop.secret, "guest_book", json!({ "body": "Hello" })).await;
    assert_eq!(told(&mail), 0);
    let run = started(&app, &shop.secret, "guest_book", json!({ "text": "Hello" })).await;
    started(&app, &shop.secret, "guest_book", json!({ "text": "Hello" })).await;
    assert_eq!(told(&mail), 1);
    let sent = &mail.queued::<WorkFailed>()[0];
    assert_eq!(sent.subject(), "A run of “guest_book” in Shop failed");
    assert!(sent.mailable().url.ends_with(&format!("/runs/{run}")));
    assert!(sent.mailable().error.contains("missing field `body`"));
    // The settings of these emails...
    let user = owner_of(&shop.project).await?;
    let account = async || app.get("/account").acting_as(&user).await;
    account().await.assert_inertia().equals("failure_emails", true);
    for wanted in [false, true] {
        let form = json!({ "failures": wanted });
        app.put("/account/notices")
            .acting_as(&User::find_or_fail(user.id).await?)
            .json(form)
            .await
            .assert_redirect();
        assert_eq!(User::find_or_fail(user.id).await?.failure_emails, wanted);
    }
    let _ = project_jobs::prune().await?;

    server.remove().await
}
