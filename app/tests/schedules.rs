//! Schedules: what they start and when, pausing them, and what a deploy does to them. How times are calculated is tested in
//! `services/schedules.rs`. Run `scripts/build-example-agent.sh` first.

mod support;

use app::models::{KeyKind, Project, ProjectStatus, Scope};
use app::services::agent_versions;
use app::services::job_delivery::JobDelivery;
use app::services::work_settings::Jobs;
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use support::shop::{Shop, key};
use support::{Server, openapi};

const SCOPES: [Scope; 4] = [Scope::Deploy, Scope::ReadJobs, Scope::QueueJobs, Scope::DoJobs];

async fn deploy(app: &Application, key: &str, plan: bool, files: Value) -> TestResponse {
    let mut body = json!({ "plan": plan, "files": { "migrations": {}, "policies": {} } });
    for (name, part) in files.as_object().unwrap() {
        body["files"][name] = part.clone();
    }
    let response = app.post("/api/v1/deploys").token(key).json(body).await;
    openapi::check(&response, "post", "/deploys");
    response
}

async fn schedules(app: &Application, key: &str) -> Vec<Value> {
    let response = app.get("/api/v1/schedules").token(key).await;
    openapi::check(&response, "get", "/schedules");
    response.assert_ok();
    response.json()["schedules"].as_array().unwrap().clone()
}

/// `action` is `pause` or `resume`.
async fn act(app: &Application, key: &str, schedule: &str, action: &str) -> TestResponse {
    let response = app
        .post(format!("/api/v1/schedules/{schedule}/{action}"))
        .token(key)
        .await;
    openapi::check(&response, "post", &format!("/schedules/{{schedule}}/{action}"));
    response
}

/// The jobs of a project, the oldest first.
async fn jobs(app: &Application, key: &str) -> Vec<Value> {
    let response = app.get("/api/v1/jobs").token(key).await;
    openapi::check(&response, "get", "/jobs");
    let mut jobs = response.json()["jobs"].as_array().unwrap().clone();
    jobs.reverse();
    jobs
}

async fn tick(app: &Application) -> laravel::Result<()> {
    app.tick("schedules:start").await
}

fn now() -> Timestamp {
    laravel::now().into()
}

fn time(value: &Value) -> Timestamp {
    value.as_str().unwrap().parse().unwrap()
}

/// A schedule for projects whose database is only said to exist, so that nothing can be deployed.
async fn add(project: &Project, name: &str, cron: &str, starts: &str) -> laravel::Result<()> {
    let (input, next) = ("{}", Timestamp::from(laravel::now() + 1.minute()));
    Project::query()
        .filter(Project::id.eq(project.id))
        .update()
        .job_settings(serde_json::from_value::<Jobs>(json!({ "video": {}, "slow": {} }))?)
        .await?;
    db::query!(
        "INSERT INTO project_schedules (project_id, name, cron, timezone, starts, input, next_at)
         VALUES ({project.id}, {name}, {cron}, 'UTC', {starts}, {input}, {next})"
    )
    .insert()
    .await?;

    Ok(())
}

#[laravel::test]
async fn a_schedule_starts_agents_and_jobs_at_its_times(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Times").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let files = json!({
        "jobs": { "video": {} },
        "schedules": {
            "daily": { "cron": "0 8 * * *", "timezone": "Asia/Karachi", "starts": "video", "input": { "kind": "daily" } },
            "hourly": { "cron": "0 * * * *", "starts": "starter", "input": { "name": "video", "input": 1 } },
        },
    });
    let planned = deploy(&app, &secret, true, files.clone()).await.json();
    let changes = planned["plan"]["changes"].to_string();
    assert!(
        changes.contains("Adds schedule daily, which starts video at `0 8 * * *` in Asia/Karachi, next on "),
        "{changes}"
    );
    assert!(schedules(&app, &secret).await.is_empty());
    deploy(&app, &secret, false, files.clone()).await.assert_ok();
    let first = schedules(&app, &secret).await;
    assert_eq!(
        (&first[0]["name"], &first[1]["name"]),
        (&json!("daily"), &json!("hourly"))
    );
    assert_eq!(first[1]["last_at"], Value::Null);
    let due = time(&first[1]["next_at"]);
    assert!(due > now() && due <= (laravel::now() + 1.hours()).into());

    // Not a moment too early...
    tick(&app).await?;
    assert!(jobs(&app, &secret).await.is_empty());
    app.travel(1.hours());
    tick(&app).await?;
    tick(&app).await?;
    let started = jobs(&app, &secret).await;
    let started: Vec<_> = started.iter().filter(|job| job["name"] == "starter").collect();
    assert_eq!(started.len(), 1);
    assert_eq!(
        started[0]["started_by"],
        json!({ "kind": "schedule", "name": "hourly" })
    );
    let id = started[0]["id"].as_str().unwrap();
    let input = app.get(format!("/api/v1/jobs/{id}")).token(&secret).await.json()["input"].clone();
    assert_eq!((&input["name"], time(&input["scheduled_at"])), (&json!("video"), due));

    // The agent runs, although its input has one field more than it asks for...
    app.tick("jobs:deliver").await?;
    laravel::resolve::<JobDelivery>().await?.idle().await?;
    let run = &jobs(&app, &secret)
        .await
        .into_iter()
        .find(|job| job["id"] == id)
        .unwrap()["run"];
    let run = support::shop::show(&app, &shop.secret, run.as_str().unwrap())
        .await
        .json();
    assert_eq!(run["status"], "completed", "{run}");

    let hourly = &schedules(&app, &secret).await[1];
    assert_eq!(hourly["last_job"], id);
    assert_eq!(hourly["last_error"], Value::Null);
    assert!(time(&hourly["next_at"]) > now());

    // What was missed for three days runs once, and tells the time it was for...
    let missed = time(&schedules(&app, &secret).await[0]["next_at"]);
    app.travel(72.hours());
    tick(&app).await?;
    tick(&app).await?;
    let all = jobs(&app, &secret).await;
    let daily: Vec<_> = all.iter().filter(|job| job["started_by"]["name"] == "daily").collect();
    let last = daily.last().unwrap()["id"].as_str().unwrap();
    let input = app.get(format!("/api/v1/jobs/{last}")).token(&secret).await.json()["input"].clone();
    assert_eq!(time(&input["scheduled_at"]), missed);
    assert!(
        input["scheduled_at"].as_str().unwrap().ends_with("T08:00:00+05:00"),
        "{input}"
    );
    assert!(daily.len() <= 2, "{daily:?}");
    assert_eq!(all.iter().filter(|job| job["name"] == "starter").count(), 2);

    // Deploying the same again changes nothing, and new times count from now...
    let before = schedules(&app, &secret).await;
    let again = deploy(&app, &secret, false, files.clone()).await.json();
    assert_eq!(again["plan"]["changes"], json!([]));
    assert_eq!(schedules(&app, &secret).await, before);
    let mut changed = files.clone();
    changed["schedules"]["hourly"]["cron"] = json!("*/5 * * * *");
    changed["schedules"]["daily"]["input"] = json!({ "kind": "short" });
    deploy(&app, &secret, false, changed.clone()).await.assert_ok();
    let after = schedules(&app, &secret).await;
    assert_eq!(after[0]["next_at"], before[0]["next_at"]);
    assert_eq!(after[0]["input"], json!({ "kind": "short" }));
    assert!(time(&after[1]["next_at"]) <= (laravel::now() + 5.minutes()).into());

    // Paused ones stay so when they are deployed...
    act(&app, &secret, "hourly", "pause").await.assert_ok();
    let planned = deploy(&app, &secret, false, files).await.json();
    assert!(
        planned["plan"]["notes"]
            .to_string()
            .contains("Schedule hourly is paused")
    );
    let paused = schedules(&app, &secret).await[1].clone();
    assert_eq!(
        (&paused["next_at"], &paused["cron"]),
        (&Value::Null, &json!("0 * * * *"))
    );
    assert_eq!(paused["paused_by"], "key Tests");

    // Not mentioned they stay, and null removes them...
    deploy(&app, &secret, false, json!({})).await.assert_ok();
    assert_eq!(schedules(&app, &secret).await.len(), 2);
    let gone = deploy(&app, &secret, false, json!({ "schedules": null })).await.json();
    assert_eq!(
        gone["plan"]["changes"],
        json!(["Removes schedule daily", "Removes schedule hourly"])
    );
    assert!(schedules(&app, &secret).await.is_empty());

    server.remove().await
}

#[laravel::test]
async fn a_deploy_refuses_schedules_that_cant_work(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Mistakes").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let one = |settings: Value| json!({ "schedules": { "a": settings } });
    for (wrong, says) in [
        (json!({ "cron": "0 8 * *", "starts": "starter" }), "`cron`"),
        (json!({ "cron": "0 0 31 4 *", "starts": "starter" }), "never"),
        (
            json!({ "cron": "0 8 * * *", "timezone": "Mars", "starts": "starter" }),
            "`timezone`",
        ),
        (json!({ "cron": "0 8 * * *", "starts": "nobody" }), "`nobody`"),
        (json!({ "cron": "0 8 * * *", "starts": "starter", "input": 1 }), ""),
        (json!({ "cron": "0 8 * * *", "starts": "starter", "every": 1 }), ""),
    ] {
        let response = deploy(&app, &secret, true, one(wrong.clone())).await;
        assert!(response.status().is_client_error(), "{wrong}");
        assert!(response.text().contains(says), "{wrong}: {}", response.text());
    }
    let named = json!({ "schedules": { "A b": { "cron": "0 8 * * *", "starts": "starter" } } });
    assert!(deploy(&app, &secret, true, named).await.status().is_client_error());
    let many: serde_json::Map<_, _> = (0..51)
        .map(|n| (format!("s{n}"), json!({ "cron": "0 8 * * *", "starts": "starter" })))
        .collect();
    let many = deploy(&app, &secret, true, json!({ "schedules": many })).await;
    assert!(many.text().contains("50 schedules"), "{}", many.text());

    // What a schedule starts can't be taken away from it, whether the deploy mentions schedules or not...
    let good = json!({ "schedules": {
        "a": { "cron": "0 8 * * *", "starts": "video" }, "b": { "cron": "0 8 * * *", "starts": "starter" } },
        "jobs": { "video": {} } });
    deploy(&app, &secret, false, good).await.assert_ok();
    for less in [json!({ "jobs": null }), json!({ "agents": null })] {
        let response = deploy(&app, &secret, false, less).await;
        assert!(response.text().contains("which doesn't exist"), "{}", response.text());
    }
    assert_eq!(schedules(&app, &secret).await.len(), 2);

    // Going back to agents without it is still possible, and the schedule says what's wrong...
    agent_versions::Change::to_file(shop.project.id, None)
        .await?
        .activate()
        .await?;
    app.travel(25.hours());
    tick(&app).await?;
    let all = schedules(&app, &secret).await;
    assert_eq!(all[0]["last_error"], Value::Null);
    assert!(
        all[1]["last_error"]
            .as_str()
            .unwrap()
            .contains("no agent or job `starter`")
    );
    assert!(time(&all[1]["next_at"]) > now());

    server.remove().await
}

#[laravel::test]
async fn a_paused_schedule_starts_nothing(app: Application) -> laravel::Result<()> {
    let (_, project) = support::ready_project("Pause").await?;
    let secret = key(&project, KeyKind::Secret, &SCOPES).await?;
    add(&project, "often", "* * * * *", "video").await?;

    let paused = act(&app, &secret, "often", "pause").await.json();
    assert_eq!(paused["next_at"], Value::Null);
    app.travel(1.hours());
    tick(&app).await?;
    assert!(jobs(&app, &secret).await.is_empty());
    // Twice is fine, and it stays who did it first...
    let again = act(&app, &secret, "often", "pause").await.json();
    assert_eq!(again["paused_at"], paused["paused_at"]);

    // The hour in between is over...
    let resumed = act(&app, &secret, "often", "resume").await.json();
    assert!(resumed["paused_at"].is_null() && time(&resumed["next_at"]) > now());
    assert_eq!(act(&app, &secret, "often", "resume").await.json(), resumed);
    tick(&app).await?;
    assert!(jobs(&app, &secret).await.is_empty());
    app.travel(1.minute());
    tick(&app).await?;
    assert_eq!(jobs(&app, &secret).await.len(), 1);

    Ok(())
}

#[laravel::test]
async fn jobs_dont_pile_up_when_nobody_does_them(app: Application) -> laravel::Result<()> {
    let (_, project) = support::ready_project("Pile").await?;
    let secret = key(&project, KeyKind::Secret, &SCOPES).await?;
    add(&project, "often", "* * * * *", "video").await?;
    for _ in 0..5 {
        app.travel(1.minute());
        tick(&app).await?;
    }
    assert_eq!(jobs(&app, &secret).await.len(), 1);
    let error = schedules(&app, &secret).await[0]["last_error"].clone();
    assert!(error.as_str().unwrap().contains("hadn't started yet"), "{error}");

    // Someone does it, so there can be another...
    let claimed = app.post("/api/v1/jobs/claim").token(&secret).json(json!({})).await;
    assert_eq!(claimed.json()["jobs"].as_array().unwrap().len(), 1);
    app.travel(1.minute());
    tick(&app).await?;
    assert_eq!(jobs(&app, &secret).await.len(), 2);
    assert_eq!(schedules(&app, &secret).await[0]["last_error"], Value::Null);

    // Too many others wait. A yearly one isn't lost for a year...
    add(&project, "yearly", "0 0 1 6 *", "slow").await?;
    db::query!(
        "INSERT INTO project_jobs (id, project_id, name, input, caller, source, source_name, status, priority, due,
             run_at, created_at)
         SELECT gen_random_uuid(), {project.id}, 'slow', '1', '1', 'key', 'x', 'queued', 0, true, now(), now()
         FROM generate_series(1, 10000)"
    )
    .insert()
    .await?;
    app.travel(1.minute());
    tick(&app).await?;
    let yearly = schedules(&app, &secret).await[1].clone();
    assert!(
        yearly["last_error"].as_str().unwrap().contains("already waiting"),
        "{yearly}"
    );
    assert!(time(&yearly["next_at"]) <= (laravel::now() + 1.minute()).into());
    db::query!("DELETE FROM project_jobs WHERE source_name = 'x'")
        .delete()
        .await?;
    app.travel(1.minute());
    tick(&app).await?;
    let yearly = schedules(&app, &secret).await[1].clone();
    assert!(yearly["last_job"].is_string() && time(&yearly["next_at"]) > (laravel::now() + 240.hours()).into());

    Ok(())
}

#[laravel::test]
async fn a_project_never_reaches_schedules_of_another(app: Application) -> laravel::Result<()> {
    let (_, one) = support::ready_project("One").await?;
    let (_, two) = support::ready_project("Two").await?;
    let mine = key(&one, KeyKind::Secret, &SCOPES).await?;
    let other = key(&two, KeyKind::Secret, &SCOPES).await?;
    add(&one, "secret-plan", "* * * * *", "video").await?;

    assert!(schedules(&app, &other).await.is_empty());
    for action in ["pause", "resume"] {
        act(&app, &other, "secret-plan", action).await.assert_not_found();
    }
    app.travel(1.minute());
    tick(&app).await?;
    assert_eq!(jobs(&app, &mine).await.len(), 1);
    assert!(jobs(&app, &other).await.is_empty());

    // Each scope only does its own part, and a public key has none of them...
    let reader = key(&one, KeyKind::Secret, &[Scope::ReadJobs]).await?;
    assert_eq!(schedules(&app, &reader).await.len(), 1);
    act(&app, &reader, "secret-plan", "pause").await.assert_forbidden();
    let writer = key(&one, KeyKind::Secret, &[Scope::QueueJobs]).await?;
    act(&app, &writer, "secret-plan", "pause").await.assert_ok();
    act(&app, &writer, "secret-plan", "resume").await.assert_ok();
    let hidden = app.get("/api/v1/schedules").token(&writer).await;
    hidden.assert_forbidden();
    let public = key(&one, KeyKind::Public, &[Scope::DataRead]).await?;
    app.get("/api/v1/schedules").token(&public).await.assert_forbidden();

    // Nothing starts while a project is being deleted...
    Project::query()
        .filter(Project::id.eq(one.id))
        .update()
        .status(ProjectStatus::Deleting)
        .await?;
    app.travel(5.minutes());
    tick(&app).await?;
    let count = db::query!("SELECT count(*) FROM project_jobs").scalar::<i64>().await?;
    assert_eq!(count, Some(1));

    Ok(())
}
