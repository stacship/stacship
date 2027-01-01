//! Rows, files, runs and jobs as they change: that everyone gets their own and never hears of others, that nothing is
//! missed, and when a connection ends. Run `scripts/build-example-agent.sh` first.

mod support;

use std::time::{Duration, Instant};

use app::models::{ApiKey, KeyKind, Project, Scope};
use app::services::api_keys;
use app::services::live::{Event, Limits, Live, Stream};
use app::services::project_connections::ProjectConnections;
use app::services::project_database::Caller;
use app::services::tokens::{self, Person};
use laravel::db::{self, AssertSqlSafe};
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::people::{self, ADA, refused, text};
use support::shop::{self, started};
use support::{Server, openapi};

const BOB: &str = "bob@example.com";
const SCOPES: [Scope; 6] = [
    Scope::Deploy,
    Scope::DataRead,
    Scope::StorageRead,
    Scope::RunAgents,
    Scope::ReadJobs,
    Scope::QueueJobs,
];

fn quick() -> Live {
    Live::new(Limits {
        pace: Duration::from_millis(50),
        check: Duration::from_millis(300),
        ..Limits::default()
    })
}

async fn deploy(app: &Application, key: &str, files: Value) -> TestResponse {
    let mut body = json!({ "files": { "migrations": {}, "policies": {} } });
    for (name, part) in files.as_object().unwrap() {
        body["files"][name] = part.clone();
    }
    let response = app.post("/api/v1/deploys").token(key).json(body).await;
    openapi::check(&response, "post", "/deploys");
    response
}

async fn apply(app: &Application, key: &str, files: Value) -> Value {
    let response = deploy(app, key, files).await;
    assert_eq!(response.json()["status"], "applied", "{}", response.text());
    response.json()
}

/// Someone with a key, and maybe a user's token.
struct Watcher<'a> {
    live: &'a Live,
    project: &'a Project,
    key: &'a str,
    session: Option<&'a Value>,
}

impl Watcher<'_> {
    async fn watch(&self, wanted: Value) -> laravel::Result<Connection> {
        let project = self.project.fresh().await?.unwrap();
        let key: ApiKey = api_keys::find(self.key).await?.unwrap();
        let caller = match (self.session, key.kind) {
            (Some(session), _) => match tokens::check(&project, text(session, "access_token")).await? {
                Person::SignedIn(signed_in) => Caller::SignedIn(signed_in),
                Person::Outside(outside) => Caller::Outside(outside),
            },
            (None, KeyKind::Public) => Caller::Anonymous,
            (None, KeyKind::Secret) => Caller::Service,
        };
        let connections = laravel::resolve::<ProjectConnections>().await?;
        let wanted = serde_json::from_value(wanted)?;

        Ok(Connection(
            self.live.watch(&connections, &project, &key, &caller, wanted).await?,
        ))
    }
}

struct Connection(Stream);

impl Connection {
    /// The next event, which has to come soon.
    async fn next(&mut self) -> (&'static str, Value) {
        let event = tokio::time::timeout(Duration::from_secs(5), self.0.next())
            .await
            .expect("nothing came")
            .expect("the connection ended");
        read(event)
    }

    /// Everything that comes within a moment, which is several looks.
    async fn rest(&mut self) -> Vec<(&'static str, Value)> {
        let mut all = Vec::new();
        while let Ok(event) = tokio::time::timeout(Duration::from_millis(400), self.0.next()).await {
            all.push(read(event.expect("the connection ended")));
        }
        all
    }

    async fn ends(&mut self) {
        let end = async { while self.0.next().await.is_some() {} };
        tokio::time::timeout(Duration::from_secs(5), end)
            .await
            .expect("the connection goes on");
    }
}

fn read(event: Event) -> (&'static str, Value) {
    let data = serde_json::from_str(&event.data).unwrap();
    let schema = match event.name {
        "rows" => "LiveRows",
        "row" => "LiveRow",
        "gone" => "LiveGone",
        "run" => "LiveRun",
        "job" => "LiveJob",
        other => panic!("{other} isn't an event"),
    };
    openapi::fits(&data, &format!("#/components/schemas/{schema}"), &event.data);

    (event.name, data)
}

fn problem(result: laravel::Result<Connection>) -> String {
    match result {
        Ok(_) => panic!("this can be watched"),
        Err(error) => format!("{error:#}"),
    }
}

#[laravel::test]
async fn everyone_gets_their_own_rows_and_never_hears_of_others(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = people::Shop::new(&app, &mut server, "Live").await?;
    let other = people::Shop::new(&app, &mut server, "Other").await?;
    let (secret, stranger) = (
        shop::key(&shop.project, KeyKind::Secret, &SCOPES).await?,
        shop::key(&other.project, KeyKind::Secret, &SCOPES).await?,
    );
    let (ada, bob) = (shop.join(&mail, ADA).await, shop.join(&mail, BOB).await);
    let (ada_id, bob_id) = (ada["user"]["id"].clone(), bob["user"]["id"].clone());
    let done = apply(&app, &secret, json!({ "live": { "tables": ["notes"] } })).await;
    assert_eq!(done["plan"]["changes"], json!(["Lets apps watch table notes"]));
    apply(&app, &stranger, json!({ "live": { "tables": ["notes"] } })).await;

    let add = async |session: &Value, body: &str| {
        let added = shop
            .ask(
                "post",
                "/data/notes?select=id",
                &shop.public,
                Some(text(session, "access_token")),
                json!({ "body": body }),
            )
            .await;
        added.assert_created();
        added.json()["data"][0]["id"].clone()
    };
    add(&ada, "before").await;

    let live = quick();
    let watcher = |key, session| Watcher {
        live: &live,
        project: &shop.project,
        key,
        session,
    };
    let all = json!({ "rows": { "all": "notes" } });
    let mut ada_sees = watcher(&shop.public, Some(&ada)).watch(all.clone()).await?;
    let mut bob_sees = watcher(&shop.public, Some(&bob)).watch(all.clone()).await?;
    let mut server_sees = watcher(&shop.secret, None)
        .watch(json!({ "rows": { "new": "notes?select=id,body&body=like.new*" } }))
        .await?;
    let mut nobody_sees = watcher(&shop.public, None).watch(all.clone()).await?;
    let elsewhere = Watcher {
        live: &live,
        project: &other.project,
        key: &other.secret,
        session: None,
    };
    let mut other_sees = elsewhere.watch(all.clone()).await?;

    let first = json!({ "id": 1, "body": "before", "owner": ada_id });
    assert_eq!(
        ada_sees.next().await,
        (
            "rows",
            json!({ "query": "all", "key": ["id"], "rows": [first], "has_more": false })
        )
    );
    let nothing = (
        "rows",
        json!({ "query": "all", "key": ["id"], "rows": [], "has_more": false }),
    );
    assert_eq!(bob_sees.next().await, nothing);
    assert_eq!(nobody_sees.next().await, nothing);
    assert_eq!(other_sees.next().await, nothing);
    server_sees.next().await;
    // The first to come hears of the last seconds again, so that nothing falls between...
    for connection in [
        &mut ada_sees,
        &mut bob_sees,
        &mut server_sees,
        &mut nobody_sees,
        &mut other_sees,
    ] {
        connection.rest().await;
    }

    // Added, changed and handed to someone else...
    let id = add(&ada, "new one").await;
    let row = |body: &str, owner: &Value| json!({ "query": "all", "row": { "id": id, "body": body, "owner": owner } });
    assert_eq!(ada_sees.next().await, ("row", row("new one", &ada_id)));
    assert_eq!(
        server_sees.next().await,
        ("row", json!({ "query": "new", "row": { "id": id, "body": "new one" } }))
    );
    shop.sql(&format!("UPDATE notes SET body = 'quiet' WHERE id = {id}"))
        .await?;
    // Nobody but us can do that, and it isn't noticed: changes only count when they come through our server...
    assert_eq!(ada_sees.rest().await, []);
    let change = async |changes: Value| {
        shop.ask("patch", &format!("/data/notes?id=eq.{id}"), &shop.secret, None, changes)
            .await
            .assert_ok();
    };
    change(json!({ "owner": bob_id })).await;
    let gone = ("gone", json!({ "query": "all", "key": { "id": id } }));
    assert_eq!(ada_sees.rest().await, std::slice::from_ref(&gone));
    assert_eq!(bob_sees.rest().await, [("row", row("quiet", &bob_id))]);
    // It doesn't match the filter any more...
    assert_eq!(
        server_sees.rest().await,
        [("gone", json!({ "query": "new", "key": { "id": id } }))]
    );
    // Ada hears no more about it, not even that it's gone...
    change(json!({ "body": "new again" })).await;
    shop.ask(
        "delete",
        &format!("/data/notes?id=eq.{id}"),
        &shop.secret,
        None,
        Value::Null,
    )
    .await
    .assert_ok();
    let bobs = bob_sees.rest().await;
    assert_eq!(bobs.last(), Some(&gone));
    assert_eq!(ada_sees.rest().await, []);
    assert_eq!(nobody_sees.rest().await, []);
    assert_eq!(other_sees.rest().await, []);

    // Someone who leaves costs nothing, and the last one stops everything...
    assert_eq!(live.count(), 5);
    drop((ada_sees, bob_sees, server_sees, nobody_sees));
    assert_eq!((live.count(), live.is_reading()), (1, true));
    drop(other_sees);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!((live.count(), live.is_reading()), (0, false));

    server.remove().await
}

#[laravel::test]
async fn nothing_is_missed_however_it_changes(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = people::Shop::new(&app, &mut server, "Everything").await?;
    let secret = shop::key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let tables = "CREATE TABLE seats (room text, \"day's\" date, person text, PRIMARY KEY (room, \"day's\"));
        CREATE TABLE prices (amount numeric PRIMARY KEY); CREATE TABLE plain (id int PRIMARY KEY);";
    let tables = json!({ "1.sql": tables });
    let live_tables = json!({ "tables": ["seats", "prices", "notes"] });
    apply(&app, &secret, json!({ "migrations": tables, "live": live_tables })).await;
    let database = laravel::resolve::<ProjectConnections>()
        .await?
        .open(&shop.project.fresh().await?.unwrap())?;
    let run = async |sql: &str| {
        database
            .run(&Caller::Service, async |tx| {
                tx.query(AssertSqlSafe(sql.to_owned())).unprepared().await.map(drop)
            })
            .await
    };
    let live = quick();
    let watcher = Watcher {
        live: &live,
        project: &shop.project,
        key: &secret,
        session: None,
    };
    let mut sees = watcher
        .watch(json!({ "rows": { "a": "prices", "b": "seats?order=person", "c": "notes?limit=2" } }))
        .await?;
    for _ in 0..3 {
        assert_eq!(sees.next().await.0, "rows");
    }

    // Keys of several columns, with odd names, and one that changes...
    let seat =
        "INSERT INTO seats VALUES ('a', '2027-01-02', 'Ada'), ('a', '2027-01-03', 'Bob'), ('b', '2027-01-02', 'Cy')";
    run(seat).await?;
    assert_eq!(sees.rest().await.len(), 3);
    run("UPDATE seats SET \"day's\" = '2027-01-09' WHERE person = 'Ada'").await?;
    let mut moved = sees.rest().await;
    moved.sort_by_key(|(name, _)| *name);
    let key = json!({ "room": "a", "day's": "2027-01-02" });
    let row = json!({ "room": "a", "day's": "2027-01-09", "person": "Ada" });
    assert_eq!(
        moved,
        [
            ("gone", json!({ "query": "b", "key": key })),
            ("row", json!({ "query": "b", "row": row }))
        ]
    );
    run("INSERT INTO prices VALUES (1.50), (12345678901234567890.123)").await?;
    assert_eq!(sees.rest().await.len(), 2);
    run("DELETE FROM prices WHERE amount = 1.5").await?;
    assert_eq!(sees.rest().await[0].1["key"], json!({ "amount": 1.50 }));

    // Several changes at once, undone ones, and none at all...
    run("INSERT INTO notes (body) VALUES ('x'); UPDATE notes SET body = 'y'; DELETE FROM seats WHERE room = 'b'")
        .await?;
    let events = sees.rest().await;
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(
        run("INSERT INTO notes (body) VALUES ('undone'); SELECT 1 / 0")
            .await
            .is_err()
    );
    run("UPDATE notes SET body = 'z' WHERE id = 99; DELETE FROM plain").await?;
    assert_eq!(sees.rest().await, []);

    // So many that reading everything again is better, and all of them...
    run("INSERT INTO notes (body) SELECT 'many' FROM generate_series(1, 1500)").await?;
    let events = sees.rest().await;
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].0, &events[0].1["has_more"]), ("rows", &json!(true)));
    assert_eq!(events[0].1["rows"].as_array().unwrap().len(), 2);
    database
        .run_as_owner(async |tx| tx.query("TRUNCATE notes").unprepared().await.map(drop))
        .await?;
    assert_eq!(
        sees.rest().await,
        [(
            "rows",
            json!({ "query": "c", "key": ["id"], "rows": [], "has_more": false })
        )]
    );
    assert_eq!(shop.text("SELECT count(*)::text FROM stacship_work.outbox").await?, "0");

    // A deploy with new tables or policies lets everyone read again, and one without changes nothing...
    apply(&app, &secret, json!({ "migrations": tables, "live": live_tables })).await;
    assert_eq!(sees.rest().await, []);
    let mut more = tables.clone();
    more["2.sql"] =
        "ALTER TABLE notes ADD COLUMN stars int; INSERT INTO notes (body) VALUES ('from a migration')".into();
    apply(&app, &secret, json!({ "migrations": more, "live": live_tables })).await;
    let events = sees.rest().await;
    assert_eq!(events.iter().map(|(name, _)| *name).collect::<Vec<_>>(), ["rows"; 3]);
    assert!(events.iter().any(|(_, data)| data["rows"][0].get("stars").is_some()));
    // The triggers are there again...
    run("INSERT INTO notes (body, stars) VALUES ('after', 5)").await?;
    assert_eq!(sees.next().await.1["row"]["stars"], 5);

    // Whoever watches a table that isn't live any more has to connect again, and learns why...
    apply(&app, &secret, json!({ "migrations": more, "live": null })).await;
    let refused = problem(watcher.watch(json!({ "rows": { "a": "notes" } })).await);
    assert!(refused.contains("`notes` can't be watched"), "{refused}");
    run("INSERT INTO notes (body) VALUES ('unseen')").await?;
    assert_eq!(
        db::query!("SELECT count(*) FROM change_notes").scalar::<i64>().await?,
        Some(0)
    );

    // What was read goes away...
    app.travel(2.minutes());
    app.tick("live:clean").await?;
    assert_eq!(
        db::query!("SELECT count(*) FROM live_changes").scalar::<i64>().await?,
        Some(0)
    );

    server.remove().await
}

fn with_room_for_six() -> Application {
    app::testing::configure().with_env("LIMIT_WATCHERS", "6").create()
}

#[laravel::test(app = with_room_for_six)]
async fn a_connection_ends_with_the_right_to_it(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = people::Shop::new(&app, &mut server, "Ends").await?;
    let secret = shop::key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    apply(&app, &secret, json!({ "live": { "tables": ["notes"] } })).await;
    let (ada, bob) = (shop.join(&mail, ADA).await, shop.join(&mail, BOB).await);
    let live = quick();
    let watcher = |key, session| Watcher {
        live: &live,
        project: &shop.project,
        key,
        session,
    };
    let all = json!({ "rows": { "all": "notes" } });

    // Signing out, although nothing changes in the table...
    let mut ada_sees = watcher(&shop.public, Some(&ada)).watch(all.clone()).await?;
    let mut bob_sees = watcher(&shop.public, Some(&bob)).watch(all.clone()).await?;
    let token = json!({ "refresh_token": text(&ada, "refresh_token") });
    shop.post("sign-out", token).await.assert_successful();
    ada_sees.ends().await;
    assert!(watcher(&shop.public, Some(&ada)).watch(all.clone()).await.is_err());
    bob_sees.rest().await;

    // Another role, and being blocked...
    let bobs = format!("/{}", text(&bob["user"], "id"));
    shop.manage("patch", &bobs, json!({ "role": "editor" }))
        .await
        .assert_ok();
    bob_sees.ends().await;
    let mut bob_sees = watcher(&shop.public, Some(&bob)).watch(all.clone()).await?;
    bob_sees.next().await;
    shop.manage("patch", &bobs, json!({ "blocked": true }))
        .await
        .assert_ok();
    bob_sees.ends().await;

    // A key that's gone...
    let (key, plain) = api_keys::create(&shop.project, "Old", KeyKind::Public, &[Scope::DataRead], None).await?;
    let mut key_sees = watcher(&plain, None).watch(all.clone()).await?;
    let mut other_sees = watcher(&shop.public, None).watch(all.clone()).await?;
    db::query!("DELETE FROM api_keys WHERE id = {key.id}").delete().await?;
    key_sees.ends().await;
    other_sees.rest().await;
    drop((ada_sees, bob_sees, key_sees, other_sees));

    // At the latest after a while, and not more than there is room for...
    let short = Live::new(Limits {
        pace: Duration::from_millis(50),
        longest: Duration::from_millis(500),
        ..Limits::default()
    });
    let watcher = Watcher {
        live: &short,
        project: &shop.project,
        key: &secret,
        session: None,
    };
    let started = Instant::now();
    let mut people = Vec::new();
    for _ in 0..6 {
        people.push(watcher.watch(all.clone()).await?);
    }
    let refused = problem(watcher.watch(all.clone()).await);
    assert!(refused.contains("already has 6 live connections"), "{refused}");
    let mut one = people.remove(0);
    one.ends().await;
    assert!(started.elapsed() > Duration::from_millis(400));
    drop(one);
    watcher.watch(all).await?;

    server.remove().await
}

#[laravel::test]
async fn files_runs_and_jobs_use_the_same_connection(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = people::Shop::new(&app, &mut server, "Mixed").await?;
    let other = people::Shop::new(&app, &mut server, "Other").await?;
    let (secret, stranger) = (
        shop::key(&shop.project, KeyKind::Secret, &SCOPES).await?,
        shop::key(&other.project, KeyKind::Secret, &SCOPES).await?,
    );
    let ada = shop.join(&mail, ADA).await;
    let policy = "CREATE POLICY own ON storage.files USING (owner = auth.uid());";
    let files = json!({
        "policies": { "files.sql": policy },
        "live": { "tables": ["storage.files"] },
        "buckets": { "photos": {} },
        "jobs": { "tag": {} },
    });
    apply(&app, &secret, files).await;
    shop::deploy(&shop.project, 0).await?;
    let run = started(&app, &secret, "proof", json!({ "mode": "approval" })).await;
    let queued = app
        .post("/api/v1/jobs")
        .token(&secret)
        .json(json!({ "name": "tag" }))
        .await;
    let job = queued.json()["id"].as_str().unwrap().to_owned();

    let live = quick();
    let watcher = |key, session| Watcher {
        live: &live,
        project: &shop.project,
        key,
        session,
    };
    let trips = json!({ "files": { "trips": "photos?prefix=trips/" } });
    let mut everything = trips.clone();
    (everything["runs"], everything["jobs"]) = (json!([run]), json!([job]));
    let mut server_sees = watcher(&secret, None).watch(everything.clone()).await?;
    let mut ada_sees = watcher(&shop.public, Some(&ada)).watch(trips).await?;
    let first = [
        server_sees.next().await,
        server_sees.next().await,
        server_sees.next().await,
    ];
    assert_eq!(first.each_ref().map(|(name, _)| *name), ["run", "job", "rows"]);
    assert_eq!(
        (&first[0].1["id"], &first[0].1["agent"]),
        (&json!(run), &json!("proof"))
    );
    assert_eq!(
        (&first[1].1["id"], &first[1].1["status"]),
        (&json!(job), &json!("queued"))
    );
    ada_sees.next().await;

    let database = laravel::resolve::<ProjectConnections>()
        .await?
        .open(&shop.project.fresh().await?.unwrap())?;
    let change = async |sql: String| {
        database
            .run(&Caller::Service, async |tx| {
                tx.query(AssertSqlSafe(sql)).unprepared().await.map(drop)
            })
            .await
    };
    for (path, owner) in [
        ("trips/a.jpg", format!("'{}'", text(&ada["user"], "id"))),
        ("trips/b.jpg", "NULL".into()),
        ("other.jpg", "NULL".into()),
    ] {
        change(format!(
            "INSERT INTO storage.files (id, bucket, path, owner, size, type, version)
             VALUES (gen_random_uuid(), 'photos', '{path}', {owner}, 5, 'image/jpeg', gen_random_uuid())"
        ))
        .await?;
    }
    let paths = |events: Vec<(&'static str, Value)>| -> Vec<String> {
        events
            .iter()
            .map(|(name, data)| format!("{name} {}", data["row"]["path"].as_str().unwrap_or_default()))
            .collect()
    };
    assert_eq!(paths(server_sees.rest().await), ["row trips/a.jpg", "row trips/b.jpg"]);
    assert_eq!(paths(ada_sees.rest().await), ["row trips/a.jpg"]);
    change("DELETE FROM storage.files".into()).await?;
    assert_eq!(server_sees.rest().await.len(), 2);
    assert_eq!(ada_sees.rest().await.len(), 1);

    app.post(format!("/api/v1/jobs/{job}/cancel"))
        .token(&secret)
        .await
        .assert_ok();
    app.post(format!("/api/v1/runs/{run}/cancel"))
        .token(&secret)
        .await
        .assert_ok();
    let mut ended = server_sees.rest().await;
    ended.sort_by_key(|(name, _)| *name);
    assert_eq!(
        ended
            .iter()
            .map(|(name, data)| (*name, &data["status"]))
            .collect::<Vec<_>>(),
        [("job", &json!("cancelled")), ("run", &json!("cancelled"))]
    );

    // Only their own: not for a user, a public key or another project...
    for (key, session) in [(&shop.public, Some(&ada)), (&shop.public, None)] {
        let refused = problem(watcher(key, session).watch(json!({ "runs": [run] })).await);
        assert!(refused.contains("run with this ID"), "{refused}");
        let refused = problem(watcher(key, session).watch(json!({ "jobs": [job] })).await);
        assert!(refused.contains("Jobs can't be watched"), "{refused}");
    }
    let elsewhere = Watcher {
        live: &live,
        project: &other.project,
        key: &stranger,
        session: None,
    };
    for wanted in [
        json!({ "runs": [run] }),
        json!({ "jobs": [job] }),
        json!({ "jobs": ["a,b"] }),
    ] {
        assert!(elsewhere.watch(wanted).await.is_err());
    }

    server.remove().await
}

/// What an app sends and gets, compared with the document.
#[laravel::test]
async fn the_api_says_what_is_wrong(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    app.swap(Live::new(Limits {
        longest: Duration::from_millis(600),
        ..Limits::default()
    }));
    let shop = people::Shop::new(&app, &mut server, "Api").await?;
    let secret = shop::key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let changes = "CREATE TABLE hours (at timestamptz PRIMARY KEY); CREATE TABLE lists (body text);
        CREATE VIEW short WITH (security_invoker) AS SELECT id FROM notes;";
    let migrations = json!({ "1.sql": changes });
    let ask = async |key: &str, body: Value| {
        let response = app.post("/api/v1/live").header("apikey", key).json(body).await;
        openapi::check(&response, "post", "/live");
        response
    };

    for (table, reason) in [
        ("hours", "a time is part of its key"),
        ("lists", "has no primary key"),
        ("short", "isn't a table"),
        ("nothing", "isn't a table"),
        ("auth.users", "isn't a table that apps can watch"),
    ] {
        let refused = deploy(
            &app,
            &secret,
            json!({ "migrations": migrations, "live": { "tables": [table] } }),
        )
        .await;
        assert_eq!(openapi::error(&refused).0, "invalid_files", "{}", refused.text());
        assert!(refused.text().contains(reason), "{}", refused.text());
    }
    apply(
        &app,
        &secret,
        json!({ "migrations": migrations, "live": { "tables": ["notes"] } }),
    )
    .await;

    let stream = ask(&secret, json!({ "rows": { "all": "notes?order=id.desc&limit=5" } })).await;
    stream
        .assert_ok()
        .assert_header_contains("content-type", "text/event-stream")
        .assert_header_contains("cache-control", "no-transform");
    assert_eq!(
        stream.text().trim(),
        "event: rows\ndata: {\"query\":\"all\",\"key\":[\"id\"],\"rows\":[],\"has_more\":false}"
    );
    for (body, code) in [
        (json!({}), "invalid_body"),
        (json!({ "rows": { "a": 5 } }), "invalid_body"),
        (json!({ "tables": ["notes"] }), "invalid_body"),
        (
            json!({ "rows": (0..11).map(|n| (n.to_string(), "notes".into())).collect::<serde_json::Map<_, Value>>() }),
            "invalid_body",
        ),
        (
            json!({ "rows": { "a": "notes" }, "files": { "a": "photos" } }),
            "invalid_body",
        ),
        (json!({ "rows": { "a": "receipts" } }), "invalid_query"),
        (json!({ "rows": { "a": "storage.files" } }), "invalid_query"),
        (json!({ "rows": { "a": "notes?offset=5" } }), "invalid_query"),
        (json!({ "rows": { "a": "notes?limit=1001" } }), "invalid_query"),
        (json!({ "rows": { "a": "notes?select=body" } }), "invalid_query"),
        (json!({ "rows": { "a": "notes?color=eq.red" } }), "column_not_found"),
        (json!({ "files": { "a": "photos" } }), "invalid_query"),
        (json!({ "runs": ["x"] }), "not_found"),
        (json!({ "jobs": ["x"] }), "not_found"),
    ] {
        let response = ask(&secret, body.clone()).await;
        assert_eq!(openapi::error(&response).0, code, "{body} {}", response.text());
    }
    let blind = shop::key(&shop.project, KeyKind::Public, &[Scope::StorageRead]).await?;
    refused(
        &ask(&blind, json!({ "rows": { "a": "notes" } })).await,
        403,
        "scope_missing",
    );
    refused(
        &ask("stacship_public_no", json!({ "rows": { "a": "notes" } })).await,
        401,
        "key_invalid",
    );

    server.remove().await
}
