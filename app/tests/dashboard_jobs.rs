//! What a team sees and does about jobs, schedules and webhooks in the dashboard.

mod support;

use app::models::Project;
use app::services::project_database::Caller;
use app::services::project_jobs::{self, NewJob, Source};
use app::services::secrets::{self, Use};
use app::services::work_settings::Jobs;
use laravel::db;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use support::people::Team;

const SECRET: &str = "whsec_only-for-tests";

/// A project with a job, a schedule and a webhook, whose database is only said to exist.
async fn project(name: &str) -> laravel::Result<Project> {
    let (_, project) = support::ready_project(name).await?;
    Project::query()
        .filter(Project::id.eq(project.id))
        .update()
        .job_settings(serde_json::from_value::<Jobs>(json!({
            "pay": { "url": "https://app.example.com/pay", "at_once": 3 }, "video": { "attempts": 2 },
        }))?)
        .await?;
    let next = Timestamp::from(laravel::now() + 1.minute());
    db::query!(
        "INSERT INTO project_schedules (project_id, name, cron, timezone, starts, input, next_at)
         VALUES ({project.id}, 'daily', '0 8 * * *', 'Europe/Berlin', 'video', '{{}}', {next})"
    )
    .insert()
    .await?;
    let settings = json!({ "verify": "stripe", "secret": "STRIPE_WEBHOOK", "starts": "pay" }).to_string();
    db::query!("INSERT INTO project_webhooks (project_id, name, settings) VALUES ({project.id}, 'stripe', {settings})")
        .insert()
        .await?;

    Ok(project.fresh().await?.unwrap())
}

async fn queue(project: &Project, name: &str) -> laravel::Result<String> {
    let new = NewJob {
        name,
        input: &json!({ "order": 42 }),
        caller: &Caller::Service,
        source: Source::Key("Shop"),
        run_at: None,
        priority: 0,
        once: None,
    };

    Ok(project_jobs::enqueue(project.id, &new).await?.0)
}

#[laravel::test]
async fn a_team_follows_its_jobs(app: Application) -> laravel::Result<()> {
    let shop = project("Shop").await?;
    let other = project("Other").await?;
    let team = Team::of(&shop).await?;
    let jobs = format!("{}/jobs", team.url);
    let (pay, video) = (queue(&shop, "pay").await?, queue(&shop, "video").await?);
    let theirs = queue(&other, "pay").await?;

    app.get(&jobs).await.assert_redirect_to("/login");
    for page in ["", "/schedules", "/webhooks", "/settings", &format!("/{pay}")] {
        let address = format!("{jobs}{page}");
        app.get(&address).acting_as(&team.outsider).await.assert_not_found();
        app.get(&address).acting_as(&team.viewer).await.assert_ok();
    }
    let shown = async |query: &str| {
        let page = app.get(format!("{jobs}?{query}")).acting_as(&team.viewer).await;
        let page = page.assert_ok().assert_inertia();
        page.component("Projects/Jobs");
        page.prop("jobs")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|job| job["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(shown("").await, [video.as_str(), &pay]);
    assert_eq!(shown("name=pay").await, [pay.as_str()]);
    assert_eq!(shown(&format!("before={video}")).await, [pay.as_str()]);
    assert!(shown("status=dead").await.is_empty());
    assert_eq!(shown("status=nonsense").await.len(), 2);

    app.get(format!("{jobs}/{pay}"))
        .acting_as(&team.viewer)
        .await
        .assert_inertia()
        .component("Projects/Job")
        .equals("job.input.order", 42)
        .equals("job.started_by.name", "Shop");
    app.get(format!("{jobs}/{theirs}"))
        .acting_as(&team.admin)
        .await
        .assert_not_found();

    let act = async |job: &str, action: &str, user| {
        app.post(format!("{jobs}/{job}/{action}"))
            .header("referer", &jobs)
            .acting_as(user)
            .await
    };
    act(&pay, "cancel", &team.viewer).await.assert_forbidden();
    act(&theirs, "cancel", &team.admin)
        .await
        .assert_redirect_back_with_errors(&["job"]);
    act(&pay, "cancel", &team.admin)
        .await
        .assert_redirect_back_without_errors();
    act(&video, "retry", &team.admin)
        .await
        .assert_redirect_back_with_errors(&["job"]);
    db::query!("UPDATE project_jobs SET status = 'dead' WHERE id = {video}")
        .update()
        .await?;
    act(&video, "retry", &team.viewer).await.assert_forbidden();
    act(&video, "retry", &team.admin)
        .await
        .assert_redirect_back_without_errors();
    assert_eq!(shown("status=queued").await, [video.as_str()]);
    assert_eq!(shown("status=cancelled").await, [pay.as_str()]);
    let untouched = db::query!("SELECT status FROM project_jobs WHERE id = {theirs}")
        .scalar::<String>()
        .await?;
    assert_eq!(untouched.as_deref(), Some("queued"));

    Ok(())
}

#[laravel::test]
async fn a_team_pauses_a_schedule_and_tries_a_webhook(app: Application) -> laravel::Result<()> {
    let shop = project("Shop").await?;
    let team = Team::of(&shop).await?;
    let jobs = format!("{}/jobs", team.url);
    let send = async |path: &str, body: Value, user| {
        app.post(format!("{jobs}/{path}"))
            .header("referer", &jobs)
            .json(body)
            .acting_as(user)
            .await
    };
    let paused = async || {
        let page = app
            .get(format!("{jobs}/schedules"))
            .acting_as(&team.viewer)
            .await
            .assert_inertia();
        page.component("Projects/Schedules");
        page.prop("schedules").unwrap()[0]["paused_by"].clone()
    };

    send("schedules/daily/pause", json!({}), &team.viewer)
        .await
        .assert_forbidden();
    assert!(paused().await.is_null());
    send("schedules/daily/pause", json!({}), &team.admin).await;
    assert_eq!(paused().await, team.admin.name.as_str());
    send("schedules/daily/resume", json!({}), &team.admin).await;
    assert!(paused().await.is_null());

    let test = async |body: Value, user| send("webhooks/stripe/test", body, user).await;
    test(json!({}), &team.viewer).await.assert_forbidden();
    test(json!({}), &team.outsider).await.assert_not_found();
    let missing = test(json!({}), &team.admin).await;
    assert!(missing.text().contains("STRIPE_WEBHOOK"), "{}", missing.text());
    secrets::set(&shop, "STRIPE_WEBHOOK", SECRET, Use::Webhook).await?;
    let wrong = test(json!({ "body": "{not json" }), &team.admin).await;
    assert!(wrong.text().contains("isn't JSON"), "{}", wrong.text());
    let sent = test(
        json!({ "event": "", "body": r#"{"id": "evt_1", "type": "order.paid"}"# }),
        &team.admin,
    )
    .await;
    let (started, _) = project_jobs::list(
        &shop,
        &project_jobs::Filter {
            limit: 10,
            ..Default::default()
        },
    )
    .await?;
    assert_eq!(started.len(), 1);
    sent.assert_redirect_to(format!("{jobs}/{}", started[0].id));
    let page = app.get(format!("{jobs}/webhooks")).acting_as(&team.viewer).await;
    assert!(!page.text().contains(SECRET));
    page.assert_inertia()
        .component("Projects/Webhooks")
        .equals("webhooks.0.starts", "pay");

    Ok(())
}

#[laravel::test]
async fn the_signing_secret_is_shown_once(app: Application) -> laravel::Result<()> {
    let shop = project("Shop").await?;
    let team = Team::of(&shop).await?;
    let settings = format!("{}/jobs/settings", team.url);
    let replace = async |user| {
        app.post(&settings)
            .json(json!({ "at_once": false }))
            .acting_as(user)
            .await
    };
    let page = async || app.get(&settings).acting_as(&team.viewer).await;

    page()
        .await
        .assert_inertia()
        .component("Projects/JobSettings")
        .equals("settings.jobs.0.at_once", 3)
        .equals("settings.jobs.0.attempts", 5)
        .equals("settings.jobs.0.timeout", "60s")
        .equals("settings.has_secret", false);
    replace(&team.viewer).await.assert_forbidden();
    replace(&team.outsider).await.assert_not_found();
    assert!(replace(&team.admin).await.assert_ok().text().contains("whsec_"));
    let later = page().await;
    assert!(!later.text().contains("whsec_"));
    later
        .assert_inertia()
        .equals("settings.has_secret", true)
        .equals("settings.old_secret_until", Value::Null);
    replace(&team.admin).await.assert_ok();
    assert!(page().await.assert_inertia().prop("settings").unwrap()["old_secret_until"].is_string());

    Ok(())
}
