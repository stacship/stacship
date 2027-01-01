//! Changes to rows and files that start something: whose permissions it gets, that each change starts exactly one job, what
//! a deploy does, and that nobody can pretend. Run `scripts/build-example-agent.sh` first.

mod support;

use app::models::{AgentVersion, Deploy, KeyKind, Project, Scope};
use app::services::project_connections::ProjectConnections;
use app::services::project_database::{Caller, ProjectDatabase};
use app::services::{agent_versions, deploys};
use laravel::db::{self, AssertSqlSafe};
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use support::people::{self, ADA};
use support::shop::{self, key, started};
use support::{Server, openapi};

const SCOPES: [Scope; 5] = [
    Scope::Deploy,
    Scope::ReadJobs,
    Scope::QueueJobs,
    Scope::DoJobs,
    Scope::RunAgents,
];
/// Jobs for a worker, which wait until someone fetches them.
const JOBS: &str = r#"{ "tag": {}, "log": {} }"#;

async fn deploy(app: &Application, key: &str, plan: bool, files: Value) -> TestResponse {
    let mut body = json!({ "plan": plan, "files": { "migrations": {}, "policies": {} } });
    for (name, part) in files.as_object().unwrap() {
        body["files"][name] = part.clone();
    }
    let response = app.post("/api/v1/deploys").token(key).json(body).await;
    openapi::check(&response, "post", "/deploys");
    response
}

/// A deploy that must take effect.
async fn apply(app: &Application, key: &str, files: Value) -> Value {
    let response = deploy(app, key, false, files).await;
    response.assert_ok();
    assert_eq!(response.json()["status"], "applied", "{}", response.text());
    response.json()
}

/// Deploy changes for the jobs `tag` and `log`.
async fn set(app: &Application, key: &str, changes: Value) {
    let jobs: Value = serde_json::from_str(JOBS).unwrap();
    apply(app, key, json!({ "jobs": jobs, "changes": changes })).await;
}

/// All jobs, oldest first, with what they get.
async fn jobs(app: &Application, key: &str) -> Vec<Value> {
    let response = app.get("/api/v1/jobs").token(key).await;
    openapi::check(&response, "get", "/jobs");
    let mut all = Vec::new();
    for job in response.json()["jobs"].as_array().unwrap().iter().rev() {
        let id = job["id"].as_str().unwrap();
        let job = app.get(format!("/api/v1/jobs/{id}")).token(key).await;
        openapi::check(&job, "get", "/jobs/{job}");
        all.push(job.json());
    }
    all
}

async fn deliver(app: &Application) -> laravel::Result<()> {
    app.tick("jobs:deliver").await?;
    laravel::resolve::<app::services::job_delivery::JobDelivery>()
        .await?
        .idle()
        .await
}

async fn open(project: &Project) -> laravel::Result<ProjectDatabase> {
    laravel::resolve::<ProjectConnections>()
        .await?
        .open(&project.fresh().await?.unwrap())
}

async fn as_owner(project: &Project, sql: &str) -> laravel::Result<()> {
    open(project)
        .await?
        .run_as_owner(async |tx| tx.query(AssertSqlSafe(sql.to_owned())).unprepared().await.map(drop))
        .await
}

async fn notes() -> laravel::Result<i64> {
    Ok(db::query!("SELECT count(*) FROM change_notes")
        .scalar::<i64>()
        .await?
        .unwrap())
}

const LINES: &str = "SELECT count(*)::text FROM stacship_work.outbox";

#[laravel::test]
async fn a_change_starts_one_job_for_whoever_makes_it(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = people::Shop::new(&app, &mut server, "Changes").await?;
    let other = people::Shop::new(&app, &mut server, "Other").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let stranger = key(&other.project, KeyKind::Secret, &SCOPES).await?;
    let ada = shop.join(&mail, ADA).await;
    let (token, id) = (people::text(&ada, "access_token"), ada["user"]["id"].clone());
    let changes = json!({
        "tag-notes": { "table": "notes", "on": ["insert"], "when": "NEW.body <> 'quiet' -- not all", "starts": "tag" },
        "log-notes": { "table": "notes", "on": ["update", "delete"], "starts": "log" },
    });
    set(&app, &secret, changes.clone()).await;
    // The other project has the same, and must never notice anything...
    set(&app, &stranger, changes).await;

    let add = async |key: &str, token: Option<&str>, body: &str| {
        shop.ask("post", "/data/notes", key, token, json!({ "body": body }))
            .await
    };
    add(&shop.public, Some(token), "hello").await.assert_created();
    add(&shop.public, Some(token), "quiet").await.assert_created();
    // Policies refuse this one, so nothing starts...
    assert!(!add(&shop.public, None, "nobody").await.status().is_success());
    let all = jobs(&app, &secret).await;
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(
        (&all[0]["name"], &all[0]["user_id"], &all[0]["status"]),
        (&json!("tag"), &id, &json!("queued"))
    );
    assert_eq!(all[0]["started_by"], json!({ "kind": "change", "name": "tag-notes" }));
    // Only the key, because the row itself could be read by people who mustn't...
    assert_eq!(
        all[0]["input"],
        json!({ "change": "tag-notes", "table": "notes", "event": "insert", "key": { "id": 1 } })
    );

    // Everything that a server changes at once, in every way that it can...
    let changed = shop
        .ask(
            "patch",
            "/data/notes?body=in.(hello,quiet)",
            &shop.secret,
            None,
            json!({ "body": "new" }),
        )
        .await;
    changed.assert_ok();
    open(&shop.project)
        .await?
        .run_sql(&Caller::Service, true, async |tx| {
            tx.query("DELETE FROM notes WHERE id = 2").delete().await
        })
        .await?;
    as_owner(&shop.project, "INSERT INTO notes (body) VALUES ('from the dashboard')").await?;
    let all = jobs(&app, &secret).await;
    let events: Vec<_> = all[1..]
        .iter()
        .map(|job| {
            (
                job["input"]["event"].as_str().unwrap(),
                job["input"]["key"]["id"].clone(),
            )
        })
        .collect();
    assert_eq!(
        events,
        [
            ("update", json!(1)),
            ("update", json!(2)),
            ("delete", json!(2)),
            ("insert", json!(4))
        ]
    );
    assert!(all[1..].iter().all(|job| job["user_id"].is_null()));

    // Undone changes start nothing, and nothing is left over...
    let undone = open(&shop.project)
        .await?
        .run(&Caller::Service, async |tx| {
            tx.query("DELETE FROM notes").delete().await?;

            Err::<(), _>(laravel::Error::msg("stop"))
        })
        .await;
    assert!(undone.is_err());
    assert_eq!(jobs(&app, &secret).await.len(), 5);
    assert_eq!((shop.text(LINES).await?, notes().await?), ("0".into(), 0));
    assert!(jobs(&app, &stranger).await.is_empty());

    // Rows that go with their user are changes, too...
    shop.manage("delete", &format!("/{}", id.as_str().unwrap()), Value::Null)
        .await
        .assert_ok();
    let last = jobs(&app, &secret).await.pop().unwrap();
    assert_eq!(
        (&last["input"]["event"], &last["input"]["key"]),
        (&json!("delete"), &json!({ "id": 1 }))
    );

    server.remove().await
}

#[laravel::test]
async fn sql_starts_things_only_if_it_is_saved(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = people::Shop::new(&app, &mut server, "Start").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let ada = shop.join(&mail, ADA).await;
    let function = "CREATE FUNCTION on_note() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             PERFORM stacship.start('tag', jsonb_build_object('note', NEW.id)); RETURN NULL; END $$;
         CREATE CONSTRAINT TRIGGER at_the_end AFTER INSERT ON notes DEFERRABLE INITIALLY DEFERRED
             FOR EACH ROW EXECUTE FUNCTION on_note();
         SELECT stacship.start('log');";
    let jobs_settings: Value = serde_json::from_str(JOBS)?;
    let files = json!({ "migrations": { "1.sql": function }, "jobs": jobs_settings });
    // A plan undoes everything, so it starts nothing...
    deploy(&app, &secret, true, files.clone()).await.assert_ok();
    assert!(jobs(&app, &secret).await.is_empty());
    apply(&app, &secret, files).await;
    let note = json!({ "body": "x" });
    shop.ask(
        "post",
        "/data/notes",
        &shop.public,
        Some(people::text(&ada, "access_token")),
        note,
    )
    .await
    .assert_created();

    let all = jobs(&app, &secret).await;
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!((&all[0]["name"], &all[0]["input"]), (&json!("log"), &json!({})));
    assert_eq!(
        (&all[1]["name"], &all[1]["input"]),
        (&json!("tag"), &json!({ "note": 1 }))
    );
    assert_eq!(all[1]["user_id"], ada["user"]["id"]);
    assert_eq!(all[1]["started_by"], json!({ "kind": "sql", "name": "stacship.start" }));

    // Mistakes are errors right away, so the change that they belong to isn't saved...
    for wrong in [
        "SELECT stacship.start('Not a name')",
        "SELECT stacship.start(NULL)",
        "SELECT stacship.start('tag', to_jsonb(repeat('x', 256001)))",
    ] {
        assert!(as_owner(&shop.project, wrong).await.is_err(), "{wrong}");
    }
    // What doesn't exist can only be noticed later, and then it's a job that failed...
    as_owner(&shop.project, "SELECT stacship.start('nobody')").await?;
    deliver(&app).await?;
    let missing = jobs(&app, &secret).await.pop().unwrap();
    assert!(missing["error"].as_str().unwrap().contains("nobody"), "{missing}");

    server.remove().await
}

#[laravel::test]
async fn a_deploy_sets_changes_up_or_says_what_is_wrong(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = people::Shop::new(&app, &mut server, "Deploys").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let settings: Value = serde_json::from_str(JOBS)?;
    let tables = "CREATE TABLE photos (id int PRIMARY KEY, \"odd 'name\" text, state text);
         CREATE TABLE pairs (b int, a int, PRIMARY KEY (b, a)); CREATE VIEW seen AS SELECT id FROM photos;
         CREATE TABLE parts (id int PRIMARY KEY) PARTITION BY RANGE (id); INSERT INTO photos VALUES (1);";
    let with = |changes: Value| json!({ "migrations": { "1.sql": tables }, "jobs": settings, "changes": changes });
    let change = |table: &str, when: Option<&str>, starts: &str| {
        let mut change = json!({ "table": table, "on": ["insert"], "starts": starts });
        if let Some(when) = when {
            change["when"] = when.into();
        }
        json!({ "a": change })
    };

    for (changes, says) in [
        (change("nothing", None, "tag"), "isn't a table"),
        (change("seen", None, "tag"), "isn't a table"),
        (change("parts", None, "tag"), "isn't a table"),
        (change("posts", None, "tag"), "no primary key"),
        (change("photos", None, "nobody"), "doesn't exist"),
        (change("auth.users", None, "tag"), "`table`"),
        (change("photos", Some("NEW.nothing"), "tag"), "nothing"),
        (change("photos", Some("OLD.id = 1"), "tag"), "OLD"),
        (
            change(
                "photos",
                Some("true) EXECUTE FUNCTION f(); DROP TABLE photos; --"),
                "tag",
            ),
            "can't be set up",
        ),
        (
            json!({ "Bad name": { "table": "photos", "on": ["insert"], "starts": "tag" } }),
            "name",
        ),
        (
            json!({ "a".repeat(51): { "table": "photos", "on": ["insert"], "starts": "tag" } }),
            "name",
        ),
    ] {
        let response = deploy(&app, &secret, false, with(changes.clone())).await;
        response.assert_status(400);
        assert!(response.text().contains(says), "{changes}: {}", response.text());
    }

    // An older project says what to do, and works as before...
    let schema = |version| app::services::projects::set_schema_version(shop.project.id, version);
    schema(5).await?;
    let old = deploy(&app, &secret, false, with(change("photos", None, "tag"))).await;
    assert_eq!(openapi::error(&old).0, "project_not_ready");
    apply(
        &app,
        &secret,
        json!({ "migrations": { "1.sql": tables }, "jobs": settings }),
    )
    .await;
    schema(6).await?;

    let right = json!({
        "a": { "table": "photos", "on": ["insert"], "when": "NEW.state = 'it''s'", "starts": "tag" },
        "b": { "table": "pairs", "on": ["insert"], "starts": "log" },
    });
    let plan = deploy(&app, &secret, true, with(right.clone())).await.json();
    assert_eq!(
        plan["plan"]["changes"].as_array().unwrap().last().unwrap(),
        "Adds change b, which starts log when a row of pairs is added"
    );
    apply(&app, &secret, with(right.clone())).await;
    // The rows of the migration started nothing. These do...
    assert!(jobs(&app, &secret).await.is_empty());
    as_owner(
        &shop.project,
        "INSERT INTO photos VALUES (2, 'x', 'it''s'), (3, 'x', 'other'); INSERT INTO pairs VALUES (1, 2)",
    )
    .await?;
    let keys: Vec<_> = jobs(&app, &secret)
        .await
        .iter()
        .map(|job| job["input"]["key"].clone())
        .collect();
    assert_eq!(keys, [json!({ "id": 2 }), json!({ "a": 2, "b": 1 })]);

    // A migration can change what a condition uses, and fill it, without starting anything...
    let mut next = with(right.clone());
    next["migrations"]["2.sql"] =
        json!("ALTER TABLE photos ALTER state TYPE text COLLATE \"C\"; INSERT INTO photos VALUES (4, 'x', 'it''s')");
    // Settings that aren't sent stay...
    next.as_object_mut().unwrap().remove("changes");
    apply(&app, &secret, next.clone()).await;
    assert_eq!(jobs(&app, &secret).await.len(), 2);
    as_owner(&shop.project, "INSERT INTO photos VALUES (5, 'x', 'it''s')").await?;
    assert_eq!(jobs(&app, &secret).await.len(), 3);
    // But not when the table goes...
    let mut gone = next.clone();
    gone["migrations"]["3.sql"] = json!("DROP TABLE pairs");
    let refused = deploy(&app, &secret, false, gone).await;
    refused.assert_status(400);
    assert!(refused.text().contains("pairs"), "{}", refused.text());

    // Without them, nothing starts any more...
    next["changes"] = Value::Null;
    let removed = apply(&app, &secret, next).await;
    assert_eq!(
        removed["plan"]["changes"],
        json!(["Removes change a", "Removes change b"])
    );
    as_owner(&shop.project, "INSERT INTO photos VALUES (6, 'x', 'it''s')").await?;
    assert_eq!(jobs(&app, &secret).await.len(), 3);

    server.remove().await
}

#[laravel::test]
async fn nobody_reads_or_forges_lines(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = people::Shop::new(&app, &mut server, "Forged").await?;
    let database = open(&shop.project).await?;
    // A line that stays, because no note says that it's there...
    shop.sql("SELECT stacship_work.start('tag', '{}')").await?;
    let user = Caller::User(json!({ "sub": "a", "role": "authenticated" }));

    for sql in [
        "SELECT * FROM stacship_work.outbox",
        "INSERT INTO stacship_work.outbox (change, starts, input) VALUES ('a', 'tag', '{}')",
        "UPDATE stacship_work.outbox SET starts = 'other'",
        "DELETE FROM stacship_work.outbox",
        "TRUNCATE stacship_work.outbox",
        "CREATE OR REPLACE FUNCTION stacship_work.changed() RETURNS text LANGUAGE sql AS $$ SELECT NULL $$",
        "SELECT stacship_work.record()",
        "DROP SCHEMA stacship_work CASCADE",
    ] {
        let run = async |caller: &Caller| {
            database
                .run(caller, async |tx| tx.query(sql).unprepared().await.map(drop))
                .await
        };
        for caller in [&user, &Caller::Anonymous, &Caller::Service] {
            assert!(run(caller).await.is_err(), "{caller:?}: {sql}");
        }
        let by_sql = database
            .run_sql(&Caller::Service, true, async |tx| {
                tx.query(sql).unprepared().await.map(drop)
            })
            .await;
        assert!(by_sql.is_err(), "SQL: {sql}");
        assert!(as_owner(&shop.project, sql).await.is_err(), "owner: {sql}");
    }
    assert_eq!(shop.text(LINES).await?, "1");

    // Our trigger function with other arguments can't leave lines that nothing can be done with...
    for (number, arguments) in ["", "'a', 'tag'", "'a', 'Not a name', 'id'", "'a', 'tag', 'body'"]
        .iter()
        .enumerate()
    {
        let table = format!("odd_{number}");
        as_owner(
            &shop.project,
            &format!(
                "CREATE TABLE {table} (id int, body text);
                 CREATE TRIGGER odd AFTER INSERT ON {table} FOR EACH ROW EXECUTE FUNCTION stacship_work.record({arguments})"
            ),
        )
        .await?;
        let write = format!("INSERT INTO {table} VALUES (1, repeat('x', 300000))");
        assert!(as_owner(&shop.project, &write).await.is_err(), "{arguments}");
    }

    // The trigger that frees the space of files can't be taken away, and other people's can't be added...
    for sql in [
        "DROP TRIGGER stacship_file_deleted ON storage.files",
        "ALTER TABLE storage.files DISABLE TRIGGER ALL",
        "CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NULL; END';
         CREATE TRIGGER f AFTER INSERT ON storage.files FOR EACH ROW EXECUTE FUNCTION f()",
    ] {
        assert!(as_owner(&shop.project, sql).await.is_err(), "{sql}");
    }

    server.remove().await
}

#[laravel::test]
async fn an_agent_that_skips_policies_needs_a_person(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop::Shop::new(&app, &mut server, "Approval").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let public = key(&shop.project, KeyKind::Public, &[Scope::DataWrite]).await?;
    // Only servers can start it, so until now nobody had to approve that it skips policies...
    let strict = async |id: u64| {
        let mut agents = AgentVersion::find_or_fail(id).await?.agents.to_vec();
        let agent = agents.iter_mut().find(|agent| agent.name == "guest_book").unwrap();
        (agent.public, agent.skips_policies) = (false, true);
        AgentVersion::query()
            .filter(AgentVersion::id.eq(id))
            .update()
            .agents(agents)
            .await
    };
    let version = shop.project.fresh().await?.unwrap().agent_version_id.unwrap();
    strict(version).await?;
    let change = json!({ "a": { "table": "guests", "on": ["insert"], "starts": "guest_book" } });
    let files = json!({
        "migrations": { "1.sql": "CREATE TABLE guests (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name text);
             CREATE POLICY anyone ON guests FOR INSERT TO PUBLIC WITH CHECK (true);
             CREATE TABLE decoys (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name text);
             CREATE POLICY anyone ON decoys FOR INSERT TO PUBLIC WITH CHECK (true);" },
        "changes": change,
    });
    let visit = async |table: &str| -> laravel::Result<Value> {
        app.post(format!("/api/v1/data/{table}"))
            .token(&public)
            .json(json!({ "name": "Ben" }))
            .await
            .assert_created();
        deliver(&app).await?;
        Ok(jobs(&app, &secret).await.pop().unwrap())
    };

    let waits = deploy(&app, &secret, false, files.clone()).await;
    assert_eq!(waits.json()["status"], "waiting");
    let why = waits.json()["plan"]["needs_approval"][0].as_str().unwrap().to_owned();
    assert!(
        why.contains("guest_book skips policies") && why.contains("guests is added"),
        "{why}"
    );
    let decision = Deploy::query().first_or_fail().await?;
    let connections = laravel::resolve::<ProjectConnections>().await?;
    deploys::approve(&connections, &shop.project.fresh().await?.unwrap(), &decision, "Ada").await?;
    let job = visit("guests").await?;
    assert!(job["run"].is_string(), "{job}");
    // Approved once is enough...
    apply(&app, &secret, files.clone()).await;

    // SQL that uses our trigger with the approved name, but for another table, doesn't get that...
    let mut forged = files.clone();
    forged["migrations"]["2.sql"] = json!(
        "CREATE TRIGGER fake AFTER INSERT ON decoys FOR EACH ROW
             EXECUTE FUNCTION stacship_work.record('a', 'guest_book', 'id');
         CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             PERFORM stacship.start('guest_book', '{\"change\": \"a\", \"table\": \"guests\", \"event\": \"insert\"}'); RETURN NULL; END $$;
         CREATE TRIGGER by_hand AFTER INSERT ON guests FOR EACH ROW EXECUTE FUNCTION f();"
    );
    apply(&app, &secret, forged).await;
    // The deploy's own triggers are made last, and take away what isn't theirs only the next time...
    as_owner(
        &shop.project,
        "DROP TRIGGER IF EXISTS fake ON decoys;
         CREATE TRIGGER fake AFTER INSERT ON decoys FOR EACH ROW EXECUTE FUNCTION stacship_work.record('a', 'guest_book', 'id')",
    )
    .await?;
    let refused = visit("decoys").await?;
    assert_eq!(refused["started_by"]["kind"], "change");
    assert!(
        refused["run"].is_null() && refused["error"].as_str().unwrap().contains("skips policies"),
        "{refused}"
    );
    visit("guests").await?;
    let by_sql = jobs(&app, &secret)
        .await
        .into_iter()
        .rfind(|job| job["started_by"]["kind"] == "sql")
        .unwrap();
    assert!(by_sql["run"].is_null() && by_sql["error"].is_string(), "{by_sql}");

    // Going back to agents that skip policies needs a person again...
    shop.deploy(1).await?;
    strict(version).await?;
    assert!(agent_versions::roll_back(shop.project.id, None, false).await.is_err());
    let team = people::Team::of(&shop.project).await?;
    let page = app.get(format!("{}/agents", team.url)).acting_as(&team.admin).await;
    assert!(
        page.text().contains("guest_book skips policies"),
        "the page doesn't say it"
    );
    agent_versions::roll_back(shop.project.id, None, true).await?;

    server.remove().await
}

#[laravel::test]
async fn an_agent_never_starts_itself_and_circles_end(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop::Shop::new(&app, &mut server, "Circles").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let files = json!({
        "migrations": { "1.sql": "ALTER TABLE entries ADD PRIMARY KEY (id);
             CREATE FUNCTION again() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 PERFORM stacship.start('guest_book', '{\"body\": \"circle\"}'); RETURN NULL; END $$;
             CREATE TRIGGER again AFTER INSERT ON entries FOR EACH ROW WHEN (NEW.body = 'circle') EXECUTE FUNCTION again();" },
        "changes": { "a": { "table": "entries", "on": ["insert"], "starts": "guest_book" } },
    });
    apply(&app, &secret, files).await;

    started(&app, &secret, "guest_book", json!({ "body": "hello" })).await;
    assert_eq!(shop.entries().await?.len(), 1);
    assert!(jobs(&app, &secret).await.is_empty());
    assert_eq!(notes().await?, 0);

    // `stacship.start()` does start the same agent, and each run writes the next entry...
    started(&app, &secret, "guest_book", json!({ "body": "circle" })).await;
    for _ in 0..12 {
        deliver(&app).await?;
    }
    let all = jobs(&app, &secret).await;
    assert_eq!(all.len(), 9);
    assert!(all[..8].iter().all(|job| job["status"] == "succeeded"), "{all:?}");
    assert_eq!(all[8]["status"], "dead");
    assert!(all[8]["error"].as_str().unwrap().contains("circle"), "{}", all[8]);

    server.remove().await
}

/// What the worker does when a server stopped right after its change.
#[laravel::test]
async fn the_worker_finishes_what_a_server_left(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = people::Shop::new(&app, &mut server, "Recover").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    set(
        &app,
        &secret,
        json!({ "a": { "table": "notes", "on": ["insert"], "starts": "tag" } }),
    )
    .await;
    let leave = async |xid: &str| {
        let (project_id, now) = (shop.project.id, Timestamp::from(laravel::now()));
        db::query!(
            "INSERT INTO change_notes (project_id, xid, caller, check_at) VALUES ({project_id}, {xid}, '\"service\"', {now})"
        )
        .insert()
        .await
        .map(drop)
    };

    // The note is there before the change is saved. A look at this moment must not say that there was nothing...
    let xid = shop
        .database
        .transaction(async |tx| {
            tx.query("INSERT INTO notes (body) SELECT 'x' FROM generate_series(1, 250)")
                .insert()
                .await?;
            let xid = tx
                .query("SELECT pg_current_xact_id()::text")
                .scalar::<String>()
                .await?
                .unwrap();
            leave(&xid).await?;
            app.tick("changes:recover").await?;

            Ok(xid)
        })
        .await?;
    assert!(jobs(&app, &secret).await.is_empty());
    assert_eq!(notes().await?, 1);
    let first = shop
        .text("SELECT format('INSERT INTO stacship_work.outbox (id, xid, change, starts, input) VALUES (%L, %L, %L, %L, %L)',
             id, xid, change, starts, input) FROM stacship_work.outbox ORDER BY place LIMIT 1")
        .await?;
    app.travel(10.seconds());
    app.tick("changes:recover").await?;
    let count = async || {
        db::query!("SELECT count(*) FROM project_jobs WHERE status = 'queued'")
            .scalar::<i64>()
            .await
    };
    assert_eq!(count().await?, Some(250));
    assert_eq!((shop.text(LINES).await?, notes().await?), ("0".into(), 0));

    // It stopped after the jobs were saved, and before the lines were removed...
    shop.sql(&first).await?;
    leave(&xid).await?;
    app.tick("changes:recover").await?;
    assert_eq!(count().await?, Some(250));
    assert_eq!((shop.text(LINES).await?, notes().await?), ("0".into(), 0));

    // Its change was never saved...
    leave("999").await?;
    app.tick("changes:recover").await?;
    assert_eq!((count().await?, notes().await?), (Some(250), 0));

    // With too many jobs, changes wait where they are and the app goes on...
    db::query!(
        "INSERT INTO project_jobs (id, project_id, name, input, caller, source, source_name, status, priority, due, run_at, created_at)
         SELECT 'full-' || n, project_id, name, input, caller, source, source_name, status, priority, due, run_at, created_at
         FROM (SELECT * FROM project_jobs LIMIT 1) j, generate_series(1, 9749) n"
    )
    .insert()
    .await?;
    as_owner(&shop.project, "INSERT INTO notes (body) VALUES ('a'), ('b'), ('c')").await?;
    assert_eq!((count().await?, notes().await?), (Some(10_000), 1));
    assert_eq!(shop.text(LINES).await?, "2");
    app.travel(10.seconds());
    app.tick("changes:recover").await?;
    assert_eq!((count().await?, notes().await?), (Some(10_000), 1));
    db::query!("DELETE FROM project_jobs WHERE id LIKE 'full-%'")
        .delete()
        .await?;
    app.travel(10.seconds());
    app.tick("changes:recover").await?;
    assert_eq!((count().await?, notes().await?), (Some(253), 0));

    server.remove().await
}
