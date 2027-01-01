//! Starting agents through the API and following their runs. Run `scripts/build-example-agent.sh` first.

mod support;

use app::models::{KeyKind, Scope};
use app::services::agents::Agents;
use app::services::project_connections::ProjectConnections;
use app::services::{agent_versions, deleted_projects, runs};
use app::workflows::DeleteProject;
use laravel::db;
use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::workflow::{self, Status};
use serde_json::{Value, json};
use support::shop::{Shop, act, decide, key, list, show, start, started, wait_an_hour};
use support::{Server, openapi};

/// So that a fast computer reaches the limit of runs first.
fn with_many_requests() -> Application {
    app::testing::configure().with_env("LIMIT_REQUESTS", "10000").create()
}

#[laravel::test]
async fn a_run_starts_with_one_request_and_shows_what_happened(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;

    let run = started(&app, &shop.secret, "guest_book", json!({ "body": "Hello" })).await;
    let details = show(&app, &shop.secret, &run).await.json();
    assert_eq!(details["status"], "completed");
    assert_eq!(details["input"], json!({ "body": "Hello" }));
    assert_eq!(details["output"], 1);
    assert_eq!((&details["as"], &details["version"]), (&json!("service"), &json!(1)));
    assert_eq!(details["steps"].as_array().unwrap().len(), 1);
    assert_eq!(details["steps"][0]["name"], "add");
    let page = format!("/projects/{}/runs/{run}", shop.project.reference);
    assert!(details["url"].as_str().unwrap().ends_with(&page), "{details}");
    assert_eq!(shop.entries().await?, [json!({ "body": "Hello" })]);

    // Mistakes in the agent and in the request explain themselves...
    let failed = started(&app, &shop.secret, "guest_book", json!({ "text": "Hello" })).await;
    let details = show(&app, &shop.secret, &failed).await.json();
    assert_eq!(details["status"], "failed");
    assert!(details["error"].as_str().unwrap().contains("missing field `body`"));
    let unknown = start(&app, &shop.secret, "nobody", json!({})).await;
    assert_eq!(openapi::error(&unknown).0, "not_found");
    let bare = start(&app, &shop.secret, "guest_book", json!({ "body": "Hello" })).await;
    assert_eq!(openapi::error(&bare).0, "invalid_body");
    assert!(bare.text().contains("unknown field `body`"));
    let large = json!({ "input": { "body": "x".repeat(1_100_000) } });
    let large = start(&app, &shop.secret, "guest_book", large).await;
    assert_eq!(openapi::error(&large).0, "body_too_large");

    // Newest first, in pages...
    let page = list(&app, &shop.secret, "?limit=1").await.json();
    assert_eq!(
        (&page["runs"][0]["id"], &page["has_more"]),
        (&json!(failed), &json!(true))
    );
    let page = list(&app, &shop.secret, &format!("?before={failed}")).await.json();
    assert_eq!(
        (&page["runs"][0]["id"], &page["has_more"]),
        (&json!(run), &json!(false))
    );
    let page = list(&app, &shop.secret, "?status=failed&agent=guest_book").await.json();
    assert_eq!(page["runs"].as_array().unwrap().len(), 1);
    for query in ["?status=done", "?limit=0", "?before=yesterday", "?color=red"] {
        assert_eq!(
            openapi::error(&list(&app, &shop.secret, query).await).0,
            "invalid_query"
        );
    }

    server.remove().await
}

#[laravel::test]
async fn a_public_key_gets_only_what_is_public(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;

    let private = start(&app, &shop.public, "proof", json!({ "input": { "mode": "steps" } })).await;
    assert_eq!(openapi::error(&private).0, "permission_denied");
    let as_service = start(&app, &shop.public, "guest_book", json!({ "as": "service" })).await;
    assert_eq!(openapi::error(&as_service).0, "permission_denied");

    let run = started(&app, &shop.public, "guest_book", json!({ "body": "Hello" })).await;
    let seen = show(&app, &shop.public, &run).await.json();
    assert_eq!((&seen["status"], &seen["output"]), (&json!("completed"), &json!(1)));
    // Policies apply to it, and only the developers see how the agent works...
    let forbidden = started(&app, &shop.public, "guest_book", json!({ "body": "forbidden" })).await;
    let seen = show(&app, &shop.public, &forbidden).await;
    assert_eq!(seen.json()["status"], "failed");
    assert!(!seen.text().contains("row-level security") && !seen.text().contains("steps"));
    assert_eq!(seen.json()["url"], Value::Null);
    let details = show(&app, &shop.secret, &forbidden).await.json();
    assert!(details["error"].as_str().unwrap().contains("row-level security"));

    // A server can start one with the permissions of a public key...
    let body = json!({ "input": { "body": "forbidden" }, "as": "public" });
    let careful = start(&app, &shop.secret, "guest_book", body).await.json();
    assert_eq!(
        (&careful["as"], &careful["status"]),
        (&json!("public"), &json!("failed"))
    );

    // The runs of servers stay hidden, and so does everyone else's...
    let own = started(&app, &shop.secret, "guest_book", json!({ "body": "Internal" })).await;
    assert_eq!(openapi::error(&show(&app, &shop.public, &own).await).0, "not_found");
    assert_eq!(
        openapi::error(&act(&app, &shop.public, &own, "cancel").await).0,
        "not_found"
    );
    assert_eq!(
        openapi::error(&list(&app, &shop.public, "").await).0,
        "permission_denied"
    );
    let retry = act(&app, &shop.public, &forbidden, "retry").await;
    assert_eq!(openapi::error(&retry).0, "permission_denied");

    // An agent that skips policies does so for everyone...
    let mut version = agent_versions::active(shop.project.id).await?.unwrap();
    let mut agents = version.agents.0.clone();
    for agent in agents.iter_mut().filter(|agent| agent.name == "guest_book") {
        agent.skips_policies = true;
    }
    update!(version { agents }).await?;
    let run = started(&app, &shop.public, "guest_book", json!({ "body": "forbidden" })).await;
    assert_eq!(show(&app, &shop.public, &run).await.json()["status"], "completed");

    server.remove().await
}

#[laravel::test]
async fn a_project_cant_reach_another_ones_runs(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let approver = key(&other.project, KeyKind::Secret, &[Scope::ApproveAgents]).await?;

    let run = started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await;
    wait_an_hour(&app).await;
    let before = show(&app, &shop.secret, &run).await.json();
    assert_eq!(before["approvals"][0]["approved"], Value::Null);

    for answer in [
        show(&app, &other.secret, &run).await,
        act(&app, &other.secret, &run, "cancel").await,
        act(&app, &other.secret, &run, "retry").await,
        decide(&app, &approver, &run, json!({ "approved": true })).await,
    ] {
        assert_eq!(openapi::error(&answer).0, "not_found");
    }
    assert_eq!(list(&app, &other.secret, "").await.json()["runs"], json!([]));
    assert_eq!(show(&app, &shop.secret, &run).await.json(), before);

    // Its agents write in their own project's database...
    started(&app, &other.secret, "guest_book", json!({ "body": "Other" })).await;
    assert_eq!(shop.entries().await?, Vec::<Value>::new());
    assert_eq!(other.entries().await?, [json!({ "body": "Other" })]);

    server.remove().await
}

#[laravel::test]
async fn each_action_needs_its_scope(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let all_but_run = [Scope::DataRead, Scope::DataWrite, Scope::Deploy, Scope::ApproveAgents];
    let other = key(&shop.project, KeyKind::Secret, &all_but_run).await?;
    let run = started(&app, &shop.secret, "guest_book", json!({ "body": "Hello" })).await;

    for answer in [
        start(&app, &other, "guest_book", json!({})).await,
        list(&app, &other, "").await,
        show(&app, &other, &run).await,
        act(&app, &other, &run, "cancel").await,
        act(&app, &other, &run, "retry").await,
        // The key of a coding agent can't approve what its own agent asks...
        decide(&app, &shop.secret, &run, json!({ "approved": true })).await,
    ] {
        assert_eq!(openapi::error(&answer).0, "scope_missing");
    }

    server.remove().await
}

#[laravel::test]
async fn a_person_decides_through_the_apps_server(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let approver = key(
        &shop.project,
        KeyKind::Secret,
        &[Scope::RunAgents, Scope::ApproveAgents],
    )
    .await?;
    let run = started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await;
    let details = show(&app, &shop.secret, &run).await.json();
    assert_eq!(
        (&details["status"], &details["steps"][0]["kind"]),
        (&json!("waiting"), &json!("sleep"))
    );

    // It sleeps first, so there is nothing to decide yet...
    let early = decide(&app, &approver, &run, json!({ "approved": true })).await;
    assert_eq!(openapi::error(&early).0, "run_conflict");
    wait_an_hour(&app).await;
    let details = show(&app, &shop.secret, &run).await.json();
    let asked = json!({
        "name": "publish",
        "details": { "title": "New menu" },
        "approved": null,
        "reason": null,
        "decided_by": null,
    });
    assert_eq!(details["approvals"], json!([asked]));
    let names: Vec<_> = details["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| &step["name"])
        .collect();
    assert_eq!(names, ["sleep 1", "publish"], "nothing that StacShip added");

    let vague = decide(&app, &approver, &run, json!({})).await;
    assert_eq!(openapi::error(&vague).0, "invalid_body");
    let answer = decide(
        &app,
        &approver,
        &run,
        json!({ "approved": false, "reason": "wrong\0prices" }),
    )
    .await;
    answer.assert_ok();
    let details = show(&app, &shop.secret, &run).await.json();
    assert_eq!(details["approvals"][0]["approved"], false);
    assert_eq!(details["approvals"][0]["reason"], "wrongprices");
    assert!(
        details["error"]
            .as_str()
            .unwrap()
            .contains("`publish` was rejected: wrongprices")
    );
    let late = decide(&app, &approver, &run, json!({ "approved": true })).await;
    assert_eq!(openapi::error(&late).0, "run_conflict");

    server.remove().await
}

#[laravel::test]
async fn a_run_can_be_cancelled_and_a_failed_one_tried_again(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;

    let run = started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await;
    for _ in 0..2 {
        let cancelled = act(&app, &shop.secret, &run, "cancel").await;
        cancelled.assert_ok();
        assert_eq!(cancelled.json()["status"], "cancelled");
        assert_eq!(cancelled.json()["error"], "Cancelled with the key Tests.");
    }
    assert_eq!(
        openapi::error(&act(&app, &shop.secret, &run, "retry").await).0,
        "run_conflict"
    );

    // The check on the table refuses this, until the developers remove it...
    let failed = started(&app, &shop.secret, "guest_book", json!({ "body": "spam" })).await;
    assert_eq!(
        openapi::error(&act(&app, &shop.secret, &failed, "cancel").await).0,
        "run_conflict"
    );
    let again = act(&app, &shop.secret, &failed, "retry").await;
    again.assert_ok();
    assert_eq!(again.json()["status"], "failed");
    let connections = laravel::resolve::<ProjectConnections>().await?;
    connections
        .open(&shop.project)?
        .run_as_owner(async |tx| {
            tx.query("ALTER TABLE entries DROP CONSTRAINT entries_body_check")
                .unprepared()
                .await?;
            Ok(())
        })
        .await?;
    // More often than a step is tried by itself...
    let third = act(&app, &shop.secret, &failed, "retry").await.json();
    assert_eq!((&third["status"], &third["error"]), (&json!("completed"), &Value::Null));
    assert_eq!(shop.entries().await?, [json!({ "body": "spam" })]);
    assert_eq!(
        openapi::error(&act(&app, &shop.secret, &failed, "retry").await).0,
        "run_conflict"
    );

    // Nothing is kept for a run that can't go on...
    let left = db::query!("SELECT count(*) FROM step_answers").scalar::<i64>().await?;
    assert_eq!(left, Some(0));

    server.remove().await
}

#[laravel::test]
async fn a_run_stays_on_its_version_and_unused_versions_go(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let sleeping = started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await;
    let ended = {
        shop.deploy(1).await?;
        started(&app, &shop.secret, "proof", json!({ "mode": "mistake" })).await
    };
    for number in 2..=13 {
        shop.deploy(number).await?;
    }
    let run = show(&app, &shop.secret, &sleeping).await.json();
    assert_eq!(run["version"], 1);

    assert_eq!(
        runs::prune().await?,
        (0, 3),
        "of 14 versions, 2 to 4: the first is still in use"
    );
    let retry = act(&app, &shop.secret, &ended, "retry").await;
    assert!(
        openapi::error(&retry).1.contains("Version 2 of the agents was removed"),
        "{}",
        retry.text()
    );

    server.remove().await
}

#[laravel::test(app = with_many_requests)]
async fn a_project_can_only_have_so_many_runs_in_line(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let slots = laravel::resolve::<Agents>().await?.slots.clone();
    let taken: Vec<_> = std::iter::from_fn(|| slots.take(shop.project.id, 5)).collect();

    let mut last = String::new();
    for _ in 0..100 {
        last = started(&app, &shop.secret, "guest_book", json!({ "body": "Hello" })).await;
    }
    let details = show(&app, &shop.secret, &last).await.json();
    assert_eq!((&details["status"], &details["steps"]), (&json!("waiting"), &json!([])));
    let refused = start(&app, &shop.secret, "guest_book", json!({ "input": { "body": "x" } })).await;
    assert_eq!(openapi::error(&refused).0, "rate_limited");
    assert!(refused.header("retry-after").is_some());

    drop(taken);
    wait_an_hour(&app).await;
    assert_eq!(show(&app, &shop.secret, &last).await.json()["status"], "completed");

    server.remove().await
}

#[laravel::test]
async fn deleting_a_project_stops_its_runs_and_removes_them(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let run = started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await;
    started(&app, &shop.secret, "guest_book", json!({ "body": "Hello" })).await;
    let kept = started(&app, &other.secret, "proof", json!({ "mode": "approval" })).await;

    {
        let _workflows = workflow::fake();
        deleted_projects::delete(&server.projects_server, &shop.project).await?;
    }
    assert_eq!(
        openapi::error(&start(&app, &shop.secret, "guest_book", json!({})).await).0,
        "project_deleted"
    );
    {
        let _workflows = workflow::fake();
        deleted_projects::remove(&shop.project).await?;
    }
    app.workflow(DeleteProject {
        project_id: shop.project.id,
        reference: shop.project.reference.clone(),
    })
    .await
    .assert_step_ran("stop its agents")
    .assert_completed();

    assert!(workflow::find(run.parse()?).await?.is_none());
    for table in ["runs", "run_events", "step_answers", "agent_versions", "agent_files"] {
        let query = format!("SELECT count(*) FROM {table}");
        let left = db::default_connection()?
            .query(db::AssertSqlSafe(query))
            .scalar::<i64>()
            .await?;
        // The other project's run has one event: it sleeps...
        let others = i64::from(table != "step_answers");
        assert_eq!(left, Some(others), "{table}");
    }
    let kept = workflow::find(kept.parse()?).await?.unwrap();
    assert_eq!(kept.status(), Status::Waiting);

    server.remove().await
}
