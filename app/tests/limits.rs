//! What happens at each limit of a project. The numbers are from the server's settings, which come before everything else.

mod support;

use std::time::Duration;

use app::mail::LimitReached;
use app::models::{KeyKind, Membership, Project, Role, Scope, Team, User};
use app::services::agent_functions::ProjectFunctions;
use app::services::agents::{FunctionCall, Functions};
use app::services::limits::{self, Used};
use app::services::metering::Meter;
use app::services::project_database::Caller;
use app::services::{api_keys, projects, teams};
use futures_util::future::join_all;
use laravel::db;
use laravel::mail::{self, MailFake};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow;
use serde_json::{Value, json};
use support::people::{ADA, PASSWORD, Shop};
use support::{Server, login, openapi, ready_project, shop};

/// How much fuel counts as a second of computing.
const SECOND: u64 = 3_000_000_000;

fn with_limits() -> Application {
    app::testing::configure()
        .with_env("LIMIT_PROJECTS", "2")
        .with_env("LIMIT_REQUESTS", "50")
        .with_env("LIMIT_COMPUTING_MINUTES", "60")
        .create()
}

/// An empty database takes almost 9 MB.
fn with_small_databases() -> Application {
    app::testing::configure().with_env("LIMIT_DATABASE_MB", "13").create()
}

async fn meter() -> laravel::Result<Inject<Meter>> {
    laravel::resolve::<Meter>().await
}

async fn team_of(project: &Project) -> laravel::Result<Team> {
    Team::find_or_fail(project.team_id).await
}

fn refused(response: &TestResponse, code: &str) {
    assert_eq!(openapi::error(response).0, code, "{}", response.text());
}

fn titles(mail: &MailFake) -> Vec<String> {
    mail.queued::<LimitReached>()
        .iter()
        .map(|sent| sent.subject().to_owned())
        .collect()
}

#[laravel::test(app = with_small_databases)]
async fn a_full_database_can_be_read_and_emptied(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = Shop::new(&app, &mut server, "Full").await?;
    let database = server.connections.open(&shop.project)?;
    let ada = shop.join(&mail, ADA).await;
    let session = Some(ada["access_token"].as_str().unwrap());
    let ask = async |method: &str, path: &str, body: Value| shop.ask(method, path, &shop.secret, None, body).await;
    let sql = async |sql: &str, write: bool| {
        app.post("/api/v1/sql")
            .header("apikey", &sql_key(&shop.project).await)
            .json(json!({ "sql": sql, "write": write }))
            .await
    };
    let deploy = async |migrations: Value| {
        let files = json!({ "plan": false, "files": { "migrations": migrations, "policies": {} } });
        ask("post", "/deploys", files).await
    };
    let first = "CREATE TABLE old (id int); CREATE FUNCTION public.never(a bigint, b bigint) RETURNS bool LANGUAGE sql
        IMMUTABLE AS 'SELECT false'; CREATE OPERATOR public.> (LEFTARG = bigint, RIGHTARG = bigint, FUNCTION = never);";
    deploy(json!({ "1.sql": first })).await.assert_ok();

    // Just below the limit, everything works...
    ask("post", "/data/posts", json!({ "body": "small" }))
        .await
        .assert_created();
    let fill = "INSERT INTO posts (body) SELECT string_agg(md5(random()::text), '') FROM generate_series(1, 40000) i GROUP BY i % 500";
    for _ in 0..12 {
        let filled = database
            .run(&Caller::Service, async |tx| tx.query(fill).unprepared().await.map(drop))
            .await;
        if filled.is_err() {
            break;
        }
        // Otherwise it's only looked at once a second...
        limits::now(&server.connections, &shop.project).await?;
    }
    let size: i64 = shop
        .text("SELECT pg_database_size(current_database())::text")
        .await?
        .parse()?;
    assert!((13_000_000..18_000_000).contains(&size), "{size}");

    // Whoever adds or changes something, and in whatever way...
    let add = ask("post", "/data/posts", json!({ "body": "more" })).await;
    refused(&add, "database_full");
    add.assert_status(409);
    assert!(openapi::error(&add).1.contains("Delete rows"), "{}", add.text());
    refused(
        &shop
            .ask("post", "/data/notes", &shop.public, session, json!({ "body": "mine" }))
            .await,
        "database_full",
    );
    refused(
        &ask("patch", "/data/posts?body=eq.small", json!({ "body": "larger" })).await,
        "database_full",
    );
    for text in [
        "INSERT INTO posts (body) VALUES ('more')",
        "WITH gone AS (DELETE FROM posts WHERE body = 'nothing' RETURNING 1) INSERT INTO posts (body) VALUES ('more')",
        "SET LOCAL search_path = public, pg_catalog; INSERT INTO posts (body) VALUES ('more')",
        "SELECT lo_from_bytea(0, 'more')",
    ] {
        refused(&sql(text, true).await, "database_full");
    }
    for more in [
        "CREATE TABLE more (id int);",
        "CREATE INDEX more ON posts (role);",
        "UPDATE posts SET role = 'x';",
    ] {
        refused(&deploy(json!({ "1.sql": first, "2.sql": more })).await, "database_full");
    }
    let functions = ProjectFunctions::new(server.connections.clone());
    let call = FunctionCall {
        project_id: shop.project.id,
        caller: &Caller::Service,
        run: "01942000-0000-7000-8000-000000000001".parse()?,
        key: "save call 1".into(),
        function: "db.insert",
        args: json!({ "table": "posts", "rows": [{ "body": "more" }] }),
    };
    let error = functions.call(call).await.unwrap_err();
    assert!(format!("{error:#}").contains("database is full"), "{error:#}");
    let new = json!({ "email": "ben@example.com", "password": PASSWORD });
    refused(&shop.manage("post", "", new).await, "database_full");

    // Reading, signing in and out, and other projects go on...
    ask("get", "/data/posts?select=body&limit=1", Value::Null)
        .await
        .assert_ok();
    sql("SELECT count(*) FROM posts", true).await.assert_ok();
    let again = shop.sign_in(ADA, PASSWORD).await;
    again.assert_ok();
    shop.refresh(again.json()["refresh_token"].as_str().unwrap())
        .await
        .assert_ok();
    shop.manage(
        "patch",
        &format!("/{}", ada["user"]["id"].as_str().unwrap()),
        json!({ "role": "editor" }),
    )
    .await
    .assert_ok();

    // Removing something works, and makes space...
    deploy(json!({ "1.sql": first, "2.sql": "DROP TABLE old;" }))
        .await
        .assert_ok();
    ask("delete", "/data/posts?body=eq.small", Value::Null)
        .await
        .assert_ok();
    sql(
        "DELETE FROM posts WHERE ctid IN (SELECT ctid FROM posts LIMIT (SELECT count(*) - 100 FROM posts))",
        true,
    )
    .await
    .assert_ok();
    refused(
        &ask("post", "/data/posts", json!({ "body": "too soon" })).await,
        "database_full",
    );
    app.travel(2.seconds());
    app.tick("databases:clean").await?;
    let after: i64 = shop
        .text("SELECT pg_database_size(current_database())::text")
        .await?
        .parse()?;
    assert!(after < size - 1_000_000, "{size} {after}");
    let left: i64 = shop.text("SELECT count(*)::text FROM posts").await?.parse()?;
    assert_eq!(left, 100, "only what was deleted is gone");
    ask("post", "/data/posts", json!({ "body": "fits again" }))
        .await
        .assert_created();
    let cleanups = db::query!("SELECT count(*) FROM table_cleanups")
        .scalar::<i64>()
        .await?;
    assert_eq!(cleanups, Some(0));

    server.remove().await
}

async fn sql_key(project: &Project) -> String {
    api_keys::create(project, "SQL", KeyKind::Secret, Scope::VARIANTS, None)
        .await
        .unwrap()
        .1
}

#[laravel::test(app = with_limits)]
async fn requests_have_a_pace(app: Application) -> laravel::Result<()> {
    let (_, project) = ready_project("Fast").await?;
    let (_, other) = ready_project("Slow").await?;
    let key = shop::key(&project, KeyKind::Secret, &[Scope::RunAgents]).await?;
    let others = shop::key(&other, KeyKind::Public, &[Scope::RunAgents]).await?;
    let send = async |key: &str, count: usize| -> Vec<TestResponse> {
        join_all((0..count).map(|_| app.get("/api/v1/project").header("apikey", key).into_future())).await
    };

    let answers = send(&key, 400).await;
    let (taken, left): (Vec<_>, Vec<_>) = answers.iter().partition(|answer| answer.status().is_success());
    assert!(taken.len() >= 50, "{}", taken.len());
    assert!(!left.is_empty());
    for answer in &left {
        refused(answer, "rate_limited");
        assert_eq!(answer.header("retry-after"), Some("1"));
    }
    // Others notice nothing...
    assert!(
        send(&others, 20)
            .await
            .iter()
            .all(|answer| answer.status().is_success())
    );
    // It isn't a punishment...
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(send(&key, 5).await.iter().all(|answer| answer.status().is_success()));

    app.tick("usage:save").await?;
    let usage = limits::of(&project).await?;
    assert_eq!(usage.requests.today, i64::try_from(taken.len() + 5)?);
    assert_eq!(usage.requests.refused, i64::try_from(left.len())?);
    assert_eq!(usage.days.len(), 30);
    assert_eq!(limits::of(&other).await?.requests.today, 20);

    Ok(())
}

#[laravel::test(app = with_limits)]
async fn runs_wait_when_the_computing_time_is_used_up(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop::Shop::new(&app, &mut server, "Computing").await?;
    let other = shop::Shop::new(&app, &mut server, "Other").await?;
    let hello = json!({ "body": "Hello" });
    let (meter, id) = (meter().await?, shop.project.id);
    assert!(meter.may_compute(id).await?);
    assert!(meter.may_compute(other.project.id).await?);
    meter.count_fuel(id, 3_599 * SECOND);

    // The last second...
    let run = shop::started(&app, &shop.secret, "guest_book", hello.clone()).await;
    assert_eq!(shop::show(&app, &shop.secret, &run).await.json()["status"], "completed");
    app.tick("usage:save").await?;
    let usage = limits::of(&shop.project).await?;
    assert_eq!((usage.computing.used, usage.computing.limit), (3_599, Some(3_600)));

    meter.count_fuel(id, SECOND);
    let run = shop::started(&app, &shop.secret, "guest_book", hello.clone()).await;
    let waits = shop::show(&app, &shop.secret, &run).await.json();
    assert_eq!(waits["status"], "waiting", "{waits}");
    let logs = app
        .get(format!("/api/v1/runs/{run}/events?kind=log"))
        .token(&shop.secret)
        .await;
    assert!(logs.text().contains("used up its computing time"), "{}", logs.text());
    assert_eq!(shop.entries().await?.len(), 1);
    let theirs = shop::started(&app, &other.secret, "guest_book", hello.clone()).await;
    assert_eq!(
        shop::show(&app, &other.secret, &theirs).await.json()["status"],
        "completed"
    );

    // A new month begins at zero, and what waited goes on...
    app.travel(32.days());
    assert_eq!(limits::of(&shop.project).await?.computing.used, 0);
    // The process remembers for ten seconds what was used...
    app.swap(Meter::default());
    shop::wait_an_hour(&app).await;
    assert_eq!(shop::show(&app, &shop.secret, &run).await.json()["status"], "completed");
    assert_eq!(shop.entries().await?.len(), 2);

    server.remove().await
}

#[laravel::test]
async fn agents_leave_their_computing_time_behind(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop::Shop::new(&app, &mut server, "Loop").await?;
    let run = shop::started(&app, &shop.secret, "proof", json!({ "mode": "loop" })).await;
    assert_eq!(shop::show(&app, &shop.secret, &run).await.json()["status"], "failed");
    app.tick("usage:save").await?;

    // An endless loop is stopped after a billion instructions...
    let id = shop.project.id;
    let computed = db::query!("SELECT computing FROM project_days WHERE project_id = {id}")
        .scalar::<i64>()
        .await?
        .unwrap_or_default();
    assert!((333..=400).contains(&computed), "{computed}");

    server.remove().await
}

#[laravel::test(app = with_limits)]
async fn owners_hear_once_at_80_and_at_100_percent(app: Application) -> laravel::Result<()> {
    let (owner, project) = ready_project("Mails").await?;
    let (_, other) = ready_project("Other").await?;
    let team = team_of(&project).await?;
    let (second, viewer) = (User::factory().create().await?, User::factory().create().await?);
    create!(Membership {
        team: &team,
        user: &second,
        role: Role::Owner
    })
    .await?;
    create!(Membership {
        team: &team,
        user: &viewer,
        role: Role::Viewer
    })
    .await?;
    let (mail, meter) = (mail::fake(), meter().await?);
    let compute = async |seconds: u64| {
        meter.count_fuel(project.id, seconds * SECOND);
        app.tick("usage:save").await.map(drop)
    };

    compute(2_879).await?;
    meter.count_fuel(other.id, SECOND);
    assert!(titles(&mail).is_empty(), "one second below 80%");
    compute(1).await?;
    compute(1).await?;
    let sent = mail.queued::<LimitReached>();
    assert_eq!(sent.len(), 2, "one for each owner");
    assert!(sent.iter().any(|mail| mail.has_to(&owner.email)) && sent.iter().any(|mail| mail.has_to(&second.email)));
    assert_eq!(
        sent[0].subject(),
        "The agents of Mails have almost used up this month's computing"
    );
    let html = sent[0].html().unwrap();
    let page = format!("/teams/{}/projects/{}/usage", team.slug, project.reference);
    for part in ["They computed for 48 minutes of 1 hour.", &page] {
        assert!(html.contains(part), "{part}: {html}");
    }

    compute(718).await?;
    assert_eq!(titles(&mail).len(), 2, "one second below 100%");
    compute(1).await?;
    compute(100).await?;
    assert_eq!(titles(&mail).len(), 4);
    assert_eq!(
        titles(&mail)[2],
        "The agents of Mails have used up this month's computing"
    );

    // Next month, everyone starts again...
    app.travel(32.days());
    compute(1).await?;
    assert_eq!(titles(&mail).len(), 4);
    compute(2_900).await?;
    assert_eq!(titles(&mail).len(), 6);

    Ok(())
}

#[laravel::test]
async fn usage_is_only_for_the_team(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Mine").await?;
    let theirs = Shop::new(&app, &mut server, "Theirs").await?;
    let team = team_of(&shop.project).await?;
    let membership = team.memberships().first_or_fail().await?;
    let owner = User::find_or_fail(membership.user_id).await?;
    let stranger = User::factory().create().await?;
    let path = |project: &Project| format!("/api/v1/projects/{}/usage", project.reference);
    shop.ask("get", "/data/notes", &shop.secret, None, Value::Null)
        .await
        .assert_ok();
    app.tick("usage:save").await?;

    let answer = app.get(path(&shop.project)).token(&login(&owner).await?).await;
    openapi::check(&answer, "get", "/projects/{project}/usage");
    let usage = answer.json();
    assert_eq!(usage["requests"]["this_month"], 1);
    assert_eq!(usage["days"][29]["requests"], 1);
    assert!(usage["database"]["used"].as_i64().unwrap() > 7_000_000);
    assert_eq!(usage["models"]["cost"], 0.0);

    for login in [login(&stranger).await?, login(&owner).await?] {
        app.get(path(&theirs.project)).token(&login).await.assert_not_found();
    }
    for key in [&shop.secret, &shop.public, &theirs.secret] {
        app.get(path(&shop.project)).token(key).await.assert_unauthorized();
    }
    let pages = [
        format!("/teams/{}/usage", team.slug),
        format!("/teams/{}/projects/{}/usage", team.slug, shop.project.reference),
    ];
    for page in &pages {
        app.get(page).acting_as(&owner).await.assert_ok();
        app.get(page).acting_as(&stranger).await.assert_not_found();
    }
    // Not through their own team either...
    let crossed = format!("/teams/{}/projects/{}/usage", team.slug, theirs.project.reference);
    app.get(crossed).acting_as(&owner).await.assert_not_found();

    server.remove().await
}

#[laravel::test(app = with_limits)]
async fn many_projects_at_once_stay_within_the_limit(_app: Application) -> laravel::Result<()> {
    let _workflows = workflow::fake();
    let owner = User::factory().create().await?;
    let team = teams::create(&owner, "One").await?;

    let made = join_all((0..50).map(|_| projects::create(&team, "Shop"))).await;
    assert_eq!(made.iter().filter(|project| project.is_ok()).count(), 2);
    assert_eq!(limits::projects(&team).await?, Used::new(2, Some(2)));

    Ok(())
}
