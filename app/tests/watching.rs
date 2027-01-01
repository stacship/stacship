//! Watching runs, and deciding what agents ask: through the API and in the dashboard.

mod support;

use std::time::{Duration, Instant};

use app::models::{KeyKind, Membership, Role, Scope, Team, User};
use app::services::{run_events, secrets};
use laravel::db;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::shop::{Shop, act, decide, key, show, started, wait_an_hour};
use support::{Server, openapi};

async fn events(app: &Application, key: &str, run: &str, query: &str) -> TestResponse {
    let response = app.get(format!("/api/v1/runs/{run}/events{query}")).token(key).await;
    openapi::check(&response, "get", "/runs/{run}/events");
    response
}

/// The ID, name and data of each event in a stream that has ended.
fn sent(stream: &TestResponse) -> Vec<(Option<i64>, String, Value)> {
    let line = |event: &str, field: &str| {
        event
            .lines()
            .find_map(|line| line.strip_prefix(field)?.strip_prefix(':'))
            .map(|text| text.trim().to_owned())
    };

    stream
        .text()
        .split("\n\n")
        .filter_map(|event| {
            let data: Value = serde_json::from_str(&line(event, "data")?).unwrap();
            let id = line(event, "id").map(|id| id.parse().unwrap());
            assert_eq!((data["id"].as_i64(), &data["kind"]), (id, &json!(line(event, "event"))));

            Some((id, line(event, "event")?, data["data"].clone()))
        })
        .collect()
}

fn logged(events: &TestResponse) -> Vec<String> {
    events.json()["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["data"]["message"].as_str().unwrap().to_owned())
        .collect()
}

#[laravel::test]
async fn a_line_is_logged_once_although_the_agent_runs_again(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;

    let run = started(&app, &shop.secret, "proof", json!({ "mode": "logs" })).await;
    let before = logged(&events(&app, &shop.secret, &run, "?kind=log").await);
    assert_eq!(before, ["before the pause"]);
    wait_an_hour(&app).await;
    assert_eq!(show(&app, &shop.secret, &run).await.json()["output"], "done");
    let lines = logged(&events(&app, &shop.secret, &run, "?kind=log").await);
    assert_eq!(lines[..3], ["before the pause", "after the pause", "in the step"]);
    // The last line comes right before the agent ends, and is too long and has a character that Postgres refuses...
    assert_eq!((lines.len(), lines[3].chars().count()), (4, 5_000));
    assert!(lines[3].starts_with("the end x"));

    let all = events(&app, &shop.secret, &run, "").await.json();
    let kinds: Vec<&str> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["kind"].as_str().unwrap())
        .collect();
    let expected = [
        "log",
        "sleeping",
        "log",
        "step_started",
        "log",
        "step_finished",
        "log",
        "ended",
    ];
    assert_eq!(kinds, expected);

    // An agent in an endless loop can't fill the database...
    let run = started(&app, &shop.secret, "proof", json!({ "mode": "many_logs" })).await;
    let lines = logged(&events(&app, &shop.secret, &run, "?kind=log&limit=1000&after=0").await);
    assert_eq!(lines.len(), 1_000);
    let left = events(&app, &shop.secret, &run, "?limit=1000").await.json();
    assert_eq!(left["has_more"], true);
    let last = left["events"][999]["id"].as_i64().unwrap();
    let left = events(&app, &shop.secret, &run, &format!("?after={last}&kind=log")).await;
    assert_eq!(
        logged(&left),
        ["This run has logged 1000 lines. StacShip leaves out the rest."]
    );

    server.remove().await
}

#[laravel::test]
async fn a_watcher_continues_where_it_stopped(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let run = started(&app, &shop.secret, "guest_book", json!({ "body": "Hello" })).await;
    let url = format!("/api/v1/runs/{run}/events");
    let watch = async |query: &str| {
        app.get(format!("{url}{query}"))
            .token(&shop.secret)
            .header("accept", "text/event-stream")
    };

    let all = watch("").await.await;
    all.assert_ok();
    let all = sent(&all);
    let kinds: Vec<&str> = all.iter().map(|(_, kind, _)| kind.as_str()).collect();
    assert_eq!(kinds, ["step_started", "step_finished", "ended"]);
    assert_eq!(all[2].2, json!({ "status": "completed", "reason": null }));

    let first = all[0].0.unwrap();
    // What a browser sends is newer than the address...
    let rest = watch("?after=0").await.header("last-event-id", first.to_string()).await;
    assert_eq!(sent(&rest), all[1..]);
    assert_eq!(sent(&watch(&format!("?after={first}")).await.await), all[1..]);

    // The end always comes, also when its event was never saved...
    db::query!("DELETE FROM run_events WHERE run_id = {run} AND kind = 'ended'")
        .delete()
        .await?;
    let ended = sent(&watch(&format!("?after={first}")).await.await);
    assert_eq!(ended.last().unwrap(), &(None, "ended".into(), all[2].2.clone()));

    for query in ["?after=x", "?limit=0", "?limit=1001", "?kind=secret", "?color=red"] {
        let refused = events(&app, &shop.secret, &run, query).await;
        assert_eq!(openapi::error(&refused).0, "invalid_query", "{query}");
    }
    let refused = watch("?kind=log").await.await;
    assert_eq!(openapi::error(&refused).0, "invalid_query");

    server.remove().await
}

/// The watcher connects while the run waits, and sees the decision and the end without asking again.
#[laravel::test]
async fn a_watcher_sees_what_happens_while_it_watches(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let run = started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await;
    wait_an_hour(&app).await;

    let started = Instant::now();
    let watch = async {
        app.get(format!("/api/v1/runs/{run}/events"))
            .token(&shop.secret)
            .header("accept", "text/event-stream")
            .await
    };
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(600)).await;
        act(&app, &shop.secret, &run, "cancel").await
    };
    let (stream, cancelled) = tokio::join!(watch, cancel);

    assert_eq!(cancelled.json()["status"], "cancelled");
    assert!(started.elapsed() > Duration::from_millis(600));
    let kinds: Vec<_> = sent(&stream).into_iter().map(|(_, kind, _)| kind).collect();
    assert_eq!(kinds, ["status", "sleeping", "approval_asked", "ended"]);

    server.remove().await
}

#[laravel::test]
async fn only_the_projects_own_people_and_secret_keys_can_watch(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let run = started(&app, &shop.public, "guest_book", json!({ "body": "Hello" })).await;
    let run_url = format!("/api/v1/runs/{run}/events");

    let without_scope = key(&shop.project, KeyKind::Secret, &[Scope::DataRead]).await?;
    for (key, code) in [
        (&other.secret, "not_found"),
        // Even for a run it started, because events show how the agent works...
        (&shop.public, "permission_denied"),
        (&other.public, "permission_denied"),
        (&without_scope, "scope_missing"),
    ] {
        assert_eq!(openapi::error(&events(&app, key, &run, "").await).0, code);
        let live = app.get(&run_url).token(key).header("accept", "text/event-stream").await;
        assert_eq!(openapi::error(&live).0, code);
    }
    app.get(&run_url).await.assert_unauthorized();

    // In the dashboard, someone else's project isn't there at all. Its address doesn't open another project's run...
    let (owner, stranger) = (owner(&shop).await?, owner(&other).await?);
    let pages = |shop: &Shop, slug: &str| format!("/teams/{slug}/projects/{}/runs", shop.project.reference);
    let (mine, theirs) = (pages(&shop, &slug(&shop).await?), pages(&other, &slug(&other).await?));
    app.get(&mine).acting_as(&owner).await.assert_ok();
    app.get(format!("{mine}/{run}/events"))
        .acting_as(&owner)
        .await
        .assert_ok();
    for path in ["", "/events"] {
        for (address, user) in [(&mine, &stranger), (&theirs, &stranger), (&theirs, &owner)] {
            app.get(format!("{address}/{run}{path}"))
                .acting_as(user)
                .await
                .assert_not_found();
        }
        app.get(format!("{mine}/{run}{path}")).await.assert_redirect();
    }
    for action in ["cancel", "retry", "decision"] {
        for (address, user) in [(&mine, &stranger), (&theirs, &stranger), (&theirs, &owner)] {
            app.post(format!("{address}/{run}/{action}"))
                .json(json!({ "name": "publish", "approved": true }))
                .acting_as(user)
                .await
                .assert_not_found();
        }
    }

    server.remove().await
}

async fn join(team: &Team, user: &User, role: Role) -> laravel::Result<()> {
    create!(Membership { team, user, role }).await?;

    Ok(())
}

async fn owner(shop: &Shop) -> laravel::Result<User> {
    let team = Team::find_or_fail(shop.project.team_id).await?;
    let id = db::query!("SELECT user_id FROM memberships WHERE team_id = {team.id} AND role = 'owner'")
        .scalar::<u64>()
        .await?
        .unwrap();

    User::find_or_fail(id).await
}

async fn slug(shop: &Shop) -> laravel::Result<String> {
    Ok(Team::find_or_fail(shop.project.team_id).await?.slug)
}

#[laravel::test]
async fn owners_and_admins_decide_in_the_dashboard(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let team = Team::find_or_fail(shop.project.team_id).await?;
    let (admin, viewer) = (User::factory().create().await?, User::factory().create().await?);
    join(&team, &admin, Role::Admin).await?;
    join(&team, &viewer, Role::Viewer).await?;
    let url = format!("/teams/{}/projects/{}/runs", team.slug, shop.project.reference);

    let mut runs = Vec::new();
    for _ in 0..3 {
        runs.push(started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await);
    }
    let page = app.get(&url).acting_as(&viewer).await;
    page.assert_inertia().component("Projects/Runs").has_count("waiting", 0);
    wait_an_hour(&app).await;
    let page = app.get(&url).acting_as(&viewer).await;
    page.assert_inertia().has_count("waiting", 3).has_count("runs", 3);
    let first = json!({ "run": runs[0], "agent": "proof", "approval": "publish" });
    assert_eq!(page.assert_inertia().prop("waiting.0"), Some(&first));

    let act = async |user: &User, run: &str, action: &str, body: Value| {
        app.post(format!("{url}/{run}/{action}"))
            .json(body)
            .acting_as(user)
            .await
    };
    let approve = json!({ "name": "publish", "approved": true });
    for (action, body) in [
        ("decision", approve.clone()),
        ("cancel", json!({})),
        ("retry", json!({})),
    ] {
        act(&viewer, &runs[0], action, body).await.assert_forbidden();
    }
    app.get(format!("{url}/{}", runs[0]))
        .acting_as(&viewer)
        .await
        .assert_ok();

    // A rejection needs a reason, and an approval that the agent asked for...
    let silent = json!({ "name": "publish", "approved": false });
    act(&admin, &runs[1], "decision", silent)
        .await
        .assert_invalid(&["reason"]);
    let unknown = json!({ "name": "launch", "approved": true });
    act(&admin, &runs[1], "decision", unknown)
        .await
        .assert_invalid(&["run"]);

    act(&admin, &runs[0], "decision", approve.clone()).await;
    let no = json!({ "name": "publish", "approved": false, "reason": "Too early" });
    act(&admin, &runs[1], "decision", no).await;
    act(&admin, &runs[2], "cancel", json!({})).await;
    act(&admin, &runs[0], "decision", approve)
        .await
        .assert_invalid(&["run"]);

    let approval = async |run: &str| show(&app, &shop.secret, run).await.json()["approvals"][0].clone();
    let approved = approval(&runs[0]).await;
    assert_eq!(
        (&approved["approved"], &approved["decided_by"]),
        (&json!(true), &json!(admin.name))
    );
    let rejected = approval(&runs[1]).await;
    assert_eq!(
        (&rejected["approved"], &rejected["reason"]),
        (&json!(false), &json!("Too early"))
    );
    let cancelled = show(&app, &shop.secret, &runs[2]).await.json();
    assert_eq!(cancelled["status"], "cancelled");
    let ended = events(&app, &shop.secret, &runs[2], "?kind=ended").await.json();
    assert_eq!(
        ended["events"][0]["data"]["reason"],
        format!("Cancelled by {}.", admin.name)
    );
    let page = app.get(&url).acting_as(&viewer).await;
    page.assert_inertia().has_count("waiting", 0);

    // A key's decision has the key's name...
    let approver = key(&shop.project, KeyKind::Secret, &[Scope::ApproveAgents]).await?;
    let run = started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await;
    wait_an_hour(&app).await;
    decide(&app, &approver, &run, json!({ "approved": true })).await;
    assert_eq!(approval(&run).await["decided_by"], "Tests");

    server.remove().await
}

#[laravel::test]
async fn the_dashboard_saves_secrets_but_never_shows_them(app: Application) -> laravel::Result<()> {
    const VALUE: &str = "a-secret-for-this-test";

    let (owner, project) = support::ready_project("Shop").await?;
    let (stranger, _) = support::ready_project("Other").await?;
    let team = Team::find_or_fail(project.team_id).await?;
    let viewer = User::factory().create().await?;
    join(&team, &viewer, Role::Viewer).await?;
    let url = format!("/teams/{}/projects/{}/secrets", team.slug, project.reference);
    let form = json!({ "name": "SHOP_KEY", "value": VALUE, "host": "api.example.com" });

    app.post(&url)
        .json(form.clone())
        .acting_as(&viewer)
        .await
        .assert_forbidden();
    app.post(&url)
        .json(form.clone())
        .acting_as(&stranger)
        .await
        .assert_not_found();
    app.get(&url).acting_as(&stranger).await.assert_not_found();
    assert!(secrets::list(&project).await?.is_empty());

    // A form that is refused goes into the session, and to the page again...
    for (name, host) in [
        ("shop key", "api.example.com"),
        ("SHOP_KEY", "not a host"),
        ("SHOP_KEY", ""),
    ] {
        let refused = app
            .post(&url)
            .form([("name", name), ("value", VALUE), ("host", host)])
            .header("referer", &url)
            .acting_as(&owner)
            .await;
        refused.assert_redirect();
        refused
            .assert_session_has_input("name", name)
            .assert_session_missing_input("value");
        assert!(!refused.text().contains(VALUE));
    }

    app.post(&url).json(form.clone()).acting_as(&owner).await;
    let saved = secrets::list(&project).await?;
    assert_eq!((saved.len(), saved[0].host.as_deref()), (1, Some("api.example.com")));
    for user in [&owner, &viewer] {
        let page = app.get(&url).acting_as(user).await;
        page.assert_inertia().has_count("secrets", 1);
        assert_eq!(page.assert_inertia().prop("secrets.0.name"), Some(&json!("SHOP_KEY")));
        assert!(!page.text().contains(VALUE));
    }

    let one = format!("{url}/SHOP_KEY");
    app.delete(&one).acting_as(&viewer).await.assert_forbidden();
    app.delete(&one).acting_as(&stranger).await.assert_not_found();
    app.delete(&one).acting_as(&owner).await;
    assert!(secrets::list(&project).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn every_kind_of_event_is_described(_app: Application) -> laravel::Result<()> {
    let document: Value = serde_json::from_str(app::http::handlers::api::openapi::DOCUMENT)?;
    let kind = &document["components"]["schemas"]["RunEvent"]["properties"]["kind"]["enum"];
    let described: Vec<&str> = kind.as_array().unwrap().iter().filter_map(Value::as_str).collect();

    assert_eq!(described, [&run_events::KINDS[..], &["status"]].concat());

    Ok(())
}

#[laravel::test]
async fn the_menu_finds_what_is_in_this_project_only(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let run = started(&app, &shop.secret, "proof", json!({ "mode": "approval" })).await;
    wait_an_hour(&app).await;
    let team = Team::find_or_fail(shop.project.team_id).await?;
    let viewer = User::factory().create().await?;
    join(&team, &viewer, Role::Viewer).await?;
    let (owner, stranger) = (owner(&shop).await?, owner(&other).await?);
    let menu = |slug: &str, shop: &Shop| format!("/teams/{slug}/projects/{}/menu", shop.project.reference);
    let (mine, theirs) = (menu(&team.slug, &shop), menu(&slug(&other).await?, &other));

    let found = app.get(&mine).acting_as(&viewer).await;
    found.assert_ok();
    let found = found.json();
    assert_eq!(found["tables"], json!(["entries"]));
    assert_eq!(found["runs"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&found["runs"][0]["id"], &found["waiting"][0]["run"]),
        (&json!(run), &json!(run))
    );
    let found = app.get(&theirs).acting_as(&stranger).await.json();
    assert_eq!(found, json!({ "tables": ["entries"], "runs": [], "waiting": [] }));

    let projects = format!("/teams/{}/menu", team.slug);
    let found = app.get(&projects).acting_as(&owner).await.json();
    assert_eq!(
        found,
        json!({ "projects": [{ "name": "Shop", "reference": shop.project.reference }] })
    );

    // Neither someone else's team nor another project under the own team's address...
    for (address, user) in [
        (&mine, &stranger),
        (&theirs, &owner),
        (&menu(&team.slug, &other), &owner),
        (&projects, &stranger),
    ] {
        app.get(address).acting_as(user).await.assert_not_found();
    }
    for address in [&mine, &projects] {
        app.get(address).await.assert_redirect_to("/login");
    }

    server.remove().await
}
