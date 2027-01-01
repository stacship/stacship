//! Migrations and policies from files: what they may do, and what a person has to approve.

mod support;

use app::models::{Deploy, DeployStatus, KeyKind, Membership, Project, Role, Scope, Team, User};
use app::services::api_keys;
use app::services::project_database::{Caller, ProjectDatabase};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::{Server, openapi};

const MENUS: &str = "CREATE TABLE menus (id int PRIMARY KEY, owner_id text, title text);";
const OWN: &str = "CREATE POLICY own ON menus USING (owner_id = auth.user_id());";

struct Shop {
    server: Server,
    owner: User,
    team: Team,
    project: Project,
    database: ProjectDatabase,
    key: String,
}

async fn shop(app: &Application) -> laravel::Result<Shop> {
    let mut server = Server::new().await?;
    let owner = User::factory().create().await?;
    let (team, project) = server.dashboard_project(app, &owner, "Shop").await?;
    let (_, key) = api_keys::create(&project, "Agent", KeyKind::Secret, &[Scope::Deploy], None).await?;
    let database = server.connections.open(&project)?;

    Ok(Shop {
        server,
        owner,
        team,
        project,
        database,
        key,
    })
}

impl Shop {
    async fn send(&self, app: &Application, plan: bool, migrations: Value, policies: Value) -> TestResponse {
        let response = app
            .post("/api/v1/deploys")
            .token(&self.key)
            .json(json!({ "plan": plan, "files": { "migrations": migrations, "policies": policies } }))
            .await;
        openapi::check(&response, "post", "/deploys");
        response
    }

    async fn deploy(&self, app: &Application, migrations: Value, policies: Value) -> Value {
        let response = self.send(app, false, migrations, policies).await;
        response.assert_ok();
        response.json()
    }

    /// The message of a deploy that must be refused.
    async fn refusal(&self, app: &Application, migrations: Value) -> String {
        let response = self.send(app, false, migrations, json!({})).await;
        assert!(response.status().is_client_error(), "{}", response.text());
        openapi::error(&response).1
    }

    async fn sql(&self, sql: &'static str) -> laravel::Result<()> {
        self.database
            .run_as_owner(async |tx| tx.query(sql).unprepared().await.map(drop))
            .await
    }

    async fn scalar(&self, sql: &'static str) -> laravel::Result<Option<String>> {
        self.database
            .run(&Caller::Service, async |tx| {
                Ok(tx.query(sql).scalar::<Option<String>>().await?.flatten())
            })
            .await
    }

    fn decide(&self, deploy: &Deploy, decision: &str) -> String {
        format!(
            "/teams/{}/projects/{}/deploys/{}/{decision}",
            self.team.slug, self.project.reference, deploy.id
        )
    }
}

#[laravel::test]
async fn files_are_applied_once(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    let migrations = json!({ "0002_price.sql": "ALTER TABLE menus ADD price int;", "0001_menus.sql": MENUS });
    let policies = json!({ "menus.sql": OWN });

    let planned = shop.send(&app, true, migrations.clone(), policies.clone()).await;
    planned.assert_ok().assert_json_path("status", "planned");
    assert_eq!(shop.scalar("SELECT to_regclass('menus')::text").await?, None);
    assert_eq!(Deploy::query().count().await?, 0);

    let done = shop.deploy(&app, migrations.clone(), policies.clone()).await;
    assert_eq!(done["status"], "applied");
    assert_eq!(done["plan"], planned.json()["plan"]);
    assert_eq!(
        done["plan"],
        json!({
            "files": ["migrations/0001_menus.sql", "migrations/0002_price.sql", "policies/menus.sql"],
            "changes": ["Adds table menus (id, owner_id, title, price) with 1 policy"],
            "needs_approval": [],
            "notes": [],
        })
    );
    // New tables are closed until a policy opens them, also when they come from a file...
    let secured = shop
        .scalar("SELECT relrowsecurity::text FROM pg_class WHERE relname = 'menus'")
        .await?;
    assert_eq!(secured.as_deref(), Some("true"));

    let again = shop.deploy(&app, migrations, policies).await;
    assert_eq!(again["plan"]["files"], json!([]));

    shop.server.remove().await
}

#[laravel::test]
async fn a_failed_deploy_changes_nothing_and_says_where_it_failed(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    let broken = "\n\nCREATE TABLE a (id int);\n\nINSERT INTO a VALUES ('x');";

    for (second, expected) in [
        (
            broken,
            "`migrations/2.sql`, line 5: invalid input syntax for type integer",
        ),
        ("DROP TABLE nope", "line 1: table \"nope\" does not exist"),
        // Would otherwise keep half a deploy, and skip the approval...
        ("SELECT 1;\nCOMMIT;", "line 2: leave out BEGIN, COMMIT"),
        ("COMMIT; DROP TABLE menus;", "leave out BEGIN, COMMIT"),
        ("DO $$ BEGIN COMMIT; END $$", "invalid transaction termination"),
    ] {
        let message = shop.refusal(&app, json!({ "1.sql": MENUS, "2.sql": second })).await;
        assert!(message.contains(expected), "{message}");
        assert!(
            message.ends_with("Nothing was applied. Correct that file and deploy again."),
            "{message}"
        );
        assert_eq!(shop.scalar("SELECT to_regclass('menus')::text").await?, None);
    }

    for name in ["../1.sql", "1.txt", "a\\b.sql"] {
        let message = shop.refusal(&app, json!({ name: "SELECT 1" })).await;
        assert!(message.contains("isn't a file name"), "{message}");
    }

    shop.server.remove().await
}

#[laravel::test]
async fn a_table_in_use_is_a_reason_to_try_again(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    shop.deploy(&app, json!({ "1.sql": MENUS }), json!({})).await;

    let (locked, is_locked) = tokio::sync::oneshot::channel();
    let (finish, finished) = tokio::sync::oneshot::channel::<()>();
    let other = shop.database.run_as_owner(async |tx| {
        tx.query("LOCK TABLE menus").unprepared().await?;
        locked.send(()).unwrap();
        finished.await?;
        Ok(())
    });
    let deploy = async {
        is_locked.await.unwrap();
        let change = json!({ "1.sql": MENUS, "2.sql": "ALTER TABLE menus ADD price int" });
        let response = shop.send(&app, false, change, json!({})).await;
        finish.send(()).unwrap();
        response
    };
    let (other, response) = tokio::join!(other, deploy);
    other?;
    response.assert_status(503).assert_header("retry-after", "1");
    assert_eq!(openapi::error(&response).0, "table_locked");

    shop.server.remove().await
}

#[laravel::test]
async fn applied_migrations_stay_as_they_are(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    shop.deploy(&app, json!({ "1.sql": MENUS }), json!({})).await;

    let message = shop.refusal(&app, json!({ "1.sql": "SELECT 1" })).await;
    assert!(message.contains("`migrations/1.sql` changed after"), "{message}");
    let message = shop.refusal(&app, json!({ "2.sql": "SELECT 1" })).await;
    assert!(
        message.contains("`migrations/1.sql` was applied but is missing"),
        "{message}"
    );

    // Checked out on Windows, it's still the same file...
    let lines = "SELECT 1;\nSELECT 2;";
    shop.deploy(&app, json!({ "1.sql": MENUS, "2.sql": lines }), json!({}))
        .await;
    let windows = json!({ "1.sql": MENUS, "2.sql": lines.replace('\n', "\r\n") });
    let again = shop.deploy(&app, windows, json!({})).await;
    assert_eq!(again["plan"]["files"], json!([]));

    shop.server.remove().await
}

#[laravel::test]
async fn policy_files_replace_only_their_own_policies(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    let names = "SELECT string_agg(polname, ',' ORDER BY polname) FROM pg_policy";
    let first = "CREATE TABLE menus (id int, owner_id text); CREATE POLICY by_migration ON menus USING (true);";
    shop.deploy(&app, json!({ "1.sql": first }), json!({ "a.sql": OWN }))
        .await;
    shop.sql("CREATE POLICY by_hand ON menus USING (false)").await?;
    assert_eq!(shop.scalar(names).await?.as_deref(), Some("by_hand,by_migration,own"));

    // The old policy uses a column that goes away in the same deploy...
    let migrations =
        json!({ "1.sql": first, "2.sql": "ALTER TABLE menus DROP owner_id; ALTER TABLE menus RENAME TO dishes;" });
    let changed = json!({ "a.sql": "CREATE POLICY everyone ON dishes FOR SELECT USING (true);" });
    let done = shop.deploy(&app, migrations.clone(), changed).await;
    assert_eq!(done["plan"]["files"], json!(["migrations/2.sql", "policies/a.sql"]));
    assert_eq!(
        shop.scalar(names).await?.as_deref(),
        Some("by_hand,by_migration,everyone")
    );

    let done = shop.deploy(&app, migrations, json!({})).await;
    assert_eq!(done["plan"]["files"], json!(["policies/a.sql (removed)"]));
    assert_eq!(shop.scalar(names).await?.as_deref(), Some("by_hand,by_migration"));

    shop.server.remove().await
}

#[laravel::test]
async fn policies_that_ask_each_other_are_refused(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    // Generated and identity columns can't be set...
    let tables = "CREATE TABLE things (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, owner uuid, photo uuid);
                  CREATE TABLE \"My members\" (team int, person uuid);";
    let migrations = json!({ "1.sql": tables });
    // Postgres looks into policies that have a `SELECT`, also when it only asks who it is...
    let reads = "CREATE POLICY reads ON things FOR SELECT USING ((SELECT auth.uid()) IS NOT NULL);";
    let photos = "CREATE POLICY photos ON storage.files FOR SELECT
                  USING (EXISTS (SELECT 1 FROM things WHERE photo = files.id AND things.owner = files.owner));";
    let circles = [
        (
            format!(
                "{reads} CREATE POLICY adds ON things FOR INSERT WITH CHECK (photo IN (SELECT id FROM storage.files));"
            ),
            "add rows to `things`",
        ),
        (
            "CREATE POLICY members ON \"My members\" FOR SELECT USING (team IN (SELECT team FROM \"My members\"));"
                .into(),
            "read `\"My members\"`",
        ),
    ];
    for (policies, problem) in circles {
        for plan in [true, false] {
            let files = json!({ "photos.sql": photos, "things.sql": policies });
            let refused = shop.send(&app, plan, migrations.clone(), files).await;
            let (code, message) = openapi::error(&refused);
            assert_eq!(code, "sql_failed");
            assert!(message.contains(problem), "{message}");
        }
    }
    assert_eq!(shop.scalar("SELECT to_regclass('things')::text").await?, None);

    // One of them may look into the other...
    let files = json!({ "photos.sql": photos, "things.sql": reads });
    shop.deploy(&app, migrations, files).await;
    assert_eq!(
        shop.scalar("SELECT count(*)::text FROM things").await?.as_deref(),
        Some("0")
    );

    // Made by hand, it's refused when it's used
    shop.sql("CREATE POLICY adds ON things FOR INSERT WITH CHECK (photo IN (SELECT id FROM storage.files))")
        .await?;
    let (_, key) = api_keys::create(&shop.project, "App", KeyKind::Public, &[Scope::DataWrite], None).await?;
    let refused = app
        .post("/api/v1/data/things")
        .token(&key)
        .json(json!({ "owner": null }))
        .await;
    let (code, message) = openapi::error(&refused);
    assert_eq!(code, "refused_by_database");
    assert!(message.contains("whose policies look back"), "{message}");

    shop.server.remove().await
}

#[laravel::test]
async fn losing_or_exposing_data_waits_for_a_person(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    let start = "CREATE TABLE menus (id int PRIMARY KEY, title text); CREATE TABLE empty (id int);
                 INSERT INTO menus VALUES (1, 'Lunch'), (2, 'Dinner');";
    shop.deploy(&app, json!({ "1.sql": start }), json!({})).await;

    let late =
        "CREATE FUNCTION wipe() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN DELETE FROM menus; RETURN NULL; END $$;
                CREATE CONSTRAINT TRIGGER late AFTER INSERT ON empty DEFERRABLE INITIALLY DEFERRED
                    FOR EACH ROW EXECUTE FUNCTION wipe();
                INSERT INTO empty VALUES (1);";
    for (sql, expected) in [
        ("DROP TABLE menus", "Drops table menus and its rows"),
        (
            "DO $$ BEGIN EXECUTE 'DROP TABLE me' || 'nus'; END $$",
            "Drops table menus and its rows",
        ),
        (
            "ALTER TABLE menus DROP title",
            "Drops column menus.title and its values",
        ),
        ("DELETE FROM menus WHERE id = 1", "Deletes rows of menus"),
        ("TRUNCATE menus", "Removes all rows of menus"),
        (
            "TRUNCATE menus; INSERT INTO menus VALUES (3, 'New')",
            "Empties menus or writes all of its rows again",
        ),
        (
            "ALTER TABLE menus ALTER title TYPE int USING NULL",
            "Empties menus or writes all of its rows again",
        ),
        (late, "Removes all rows of menus"),
        (
            "ALTER TABLE menus DISABLE ROW LEVEL SECURITY",
            "Turns off row-level security for menus, so anyone with a public key can read and change it",
        ),
        (
            "CREATE TABLE open (id int); ALTER TABLE open DISABLE ROW LEVEL SECURITY",
            "Turns off row-level security for open, so anyone with a public key can read and change it",
        ),
    ] {
        let answer = shop
            .deploy(&app, json!({ "1.sql": start, "2.sql": sql }), json!({}))
            .await;
        assert_eq!(answer["status"], "waiting", "{sql}");
        assert_eq!(answer["plan"]["needs_approval"], json!([expected]), "{sql}");
        assert_eq!(
            shop.scalar("SELECT count(title)::text FROM menus").await?.as_deref(),
            Some("2")
        );
    }
    // Only the latest one waits...
    assert_eq!(Deploy::query().count().await?, 1);

    // A table without rows can go, so agents can still change their mind early on...
    let answer = shop
        .deploy(&app, json!({ "1.sql": start, "2.sql": "DROP TABLE empty" }), json!({}))
        .await;
    assert_eq!(answer["status"], "applied");
    assert_eq!(Deploy::query().count().await?, 0);

    shop.server.remove().await
}

#[laravel::test]
async fn views_follow_policies_unless_a_person_agrees(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    let start = "CREATE TABLE menus (id int PRIMARY KEY, title text, published bool);
                 INSERT INTO menus VALUES (1, 'Lunch', true), (2, 'Secret', false);
                 CREATE VIEW titles AS SELECT id, title FROM menus;";
    let policies = json!({ "1.sql": "CREATE POLICY shown ON menus USING (published)" });
    let guest = async |sql: &'static str| {
        shop.database
            .run(&Caller::Anonymous, async |tx| {
                Ok(tx.query(sql).scalar::<Option<String>>().await?.flatten())
            })
            .await
    };
    let titles = "SELECT string_agg(title, ',') FROM titles";

    let answer = shop.deploy(&app, json!({ "1.sql": start }), policies.clone()).await;
    assert_eq!(answer["status"], "applied");
    let changes = json!([
        "Adds table menus (id, title, published) with 1 policy",
        "Adds view titles (id, title)",
    ]);
    assert_eq!(answer["plan"]["changes"], changes);
    // Hidden rows can't be read, changed or deleted through the view...
    assert_eq!(guest(titles).await?.as_deref(), Some("Lunch"));
    guest("WITH gone AS (DELETE FROM titles WHERE id = 2 RETURNING 1) SELECT count(*)::text FROM gone").await?;
    guest("WITH new AS (UPDATE titles SET title = 'x' WHERE id = 2 RETURNING 1) SELECT count(*)::text FROM new")
        .await?;
    assert_eq!(shop.scalar(titles).await?.as_deref(), Some("Lunch,Secret"));

    let replaced = "CREATE OR REPLACE VIEW titles AS SELECT id, upper(title) AS title FROM menus";
    let answer = shop
        .deploy(&app, json!({ "1.sql": start, "2.sql": replaced }), policies.clone())
        .await;
    assert_eq!(answer["status"], "applied");
    assert_eq!(answer["plan"]["changes"], json!(["Changes view titles"]));
    assert_eq!(guest(titles).await?.as_deref(), Some("LUNCH"));

    let anon = format!("{}_anon", shop.project.reference);
    for (sql, kind, name) in [
        (
            "CREATE VIEW leak WITH (security_invoker = false) AS SELECT * FROM menus".to_owned(),
            "View",
            "leak",
        ),
        (
            "CREATE VIEW leak WITH (security_invoker = off) AS SELECT * FROM menus".into(),
            "View",
            "leak",
        ),
        (
            "CREATE VIEW leak AS SELECT * FROM menus; ALTER VIEW leak RESET (security_invoker)".into(),
            "View",
            "leak",
        ),
        (
            "ALTER VIEW titles SET (security_invoker = false)".into(),
            "View",
            "titles",
        ),
        (
            "CREATE MATERIALIZED VIEW leak AS SELECT * FROM menus".into(),
            "Materialized view",
            "leak",
        ),
        (
            format!(
                "CREATE SCHEMA inner_part; CREATE VIEW inner_part.leak AS SELECT * FROM menus;
                 GRANT SELECT ON inner_part.leak TO {anon}; ALTER VIEW inner_part.leak SET SCHEMA public"
            ),
            "View",
            "leak",
        ),
        (
            format!(
                "CREATE SCHEMA inner_part; CREATE VIEW inner_part.leak AS SELECT * FROM menus;
                 GRANT SELECT (title) ON inner_part.leak TO {anon};
                 CREATE VIEW outside AS SELECT title FROM inner_part.leak"
            ),
            "View",
            "inner_part.leak",
        ),
    ] {
        let answer = shop
            .deploy(
                &app,
                json!({ "1.sql": start, "2.sql": replaced, "3.sql": sql }),
                policies.clone(),
            )
            .await;
        assert_eq!(answer["status"], "waiting", "{sql}");
        let expected = format!("{kind} {name} skips policies, so anyone with a public key can use every row in it");
        assert_eq!(answer["plan"]["needs_approval"], json!([expected]), "{sql}");
    }

    // Approved once, it still can't start to show something else...
    let open = "CREATE VIEW leak WITH (security_invoker = false) AS SELECT id FROM menus";
    let files = json!({ "1.sql": start, "2.sql": replaced, "3.sql": open });
    shop.deploy(&app, files, policies.clone()).await;
    let waiting = Deploy::query().first().await?.unwrap();
    app.post(shop.decide(&waiting, "approve"))
        .acting_as(&shop.owner)
        .await
        .assert_redirect();
    assert_eq!(guest("SELECT count(*)::text FROM leak").await?.as_deref(), Some("2"));
    let more = "CREATE OR REPLACE VIEW leak WITH (security_invoker = false) AS SELECT id, title FROM menus";
    for (sql, status) in [(more, "waiting"), ("CREATE TABLE other (id int)", "applied")] {
        let files = json!({ "1.sql": start, "2.sql": replaced, "3.sql": open, "4.sql": sql });
        assert_eq!(
            shop.deploy(&app, files, policies.clone()).await["status"],
            status,
            "{sql}"
        );
    }

    shop.server.remove().await
}

#[laravel::test]
async fn owners_and_admins_decide(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    let start = "CREATE TABLE menus (id int); INSERT INTO menus VALUES (1);";
    shop.deploy(&app, json!({ "1.sql": start }), json!({})).await;
    let risky = json!({ "1.sql": start, "2.sql": "DROP TABLE menus" });
    let answer = shop.deploy(&app, risky.clone(), json!({})).await;
    let review = format!(
        "/teams/{}/projects/{}/migrations",
        shop.team.slug, shop.project.reference
    );
    assert!(answer["review_url"].as_str().unwrap().ends_with(&review), "{answer}");

    let (admin, viewer) = (User::factory().create().await?, User::factory().create().await?);
    for (user, role) in [(&admin, Role::Admin), (&viewer, Role::Viewer)] {
        create!(Membership {
            team: &shop.team,
            user,
            role
        })
        .await?;
    }
    let outsider = User::factory().create().await?;
    let deploy = Deploy::query().first_or_fail().await?;
    for decision in ["approve", "reject"] {
        for (user, status) in [(&viewer, 403), (&outsider, 404)] {
            app.post(shop.decide(&deploy, decision))
                .acting_as(user)
                .await
                .assert_status(status);
        }
    }
    let page = app.get(&review).acting_as(&viewer).await;
    page.assert_ok()
        .assert_inertia()
        .equals("waiting.id", deploy.id)
        .has_count("applied", 1);
    app.get(&review).acting_as(&outsider).await.assert_not_found();

    // Rejecting changes nothing, and it can't be approved after all...
    app.post(shop.decide(&deploy, "reject"))
        .acting_as(&admin)
        .await
        .assert_redirect();
    let rejected = deploy.fresh().await?.unwrap();
    assert_eq!(rejected.status, DeployStatus::Rejected);
    assert_eq!(rejected.decided_by.as_deref(), Some(&*admin.email));
    app.post(shop.decide(&deploy, "approve")).acting_as(&admin).await;
    assert!(shop.scalar("SELECT to_regclass('menus')::text").await?.is_some());

    // A later deploy of the same files can be approved...
    shop.deploy(&app, risky, json!({})).await;
    let deploy = Deploy::query()
        .filter(Deploy::status.eq(DeployStatus::Waiting))
        .first_or_fail()
        .await?;
    app.post(shop.decide(&deploy, "approve"))
        .acting_as(&admin)
        .await
        .assert_redirect();
    assert_eq!(shop.scalar("SELECT to_regclass('menus')::text").await?, None);
    assert_eq!(deploy.fresh().await?.unwrap().status, DeployStatus::Approved);

    shop.server.remove().await
}

#[laravel::test]
async fn an_approval_covers_only_what_was_shown(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    // Drops whatever is called `old...` by the time it runs...
    let start = "CREATE TABLE old_a (id int); INSERT INTO old_a VALUES (1);";
    let clean_up = "DO $$ DECLARE t text; BEGIN FOR t IN SELECT tablename FROM pg_tables WHERE tablename LIKE 'old%'
                    LOOP EXECUTE 'DROP TABLE ' || t; END LOOP; END $$";
    shop.deploy(&app, json!({ "1.sql": start }), json!({})).await;
    shop.deploy(&app, json!({ "1.sql": start, "2.sql": clean_up }), json!({}))
        .await;
    let deploy = Deploy::query().first_or_fail().await?;

    shop.sql("CREATE TABLE old_b (id int); INSERT INTO old_b VALUES (1)")
        .await?;
    app.post(shop.decide(&deploy, "approve"))
        .acting_as(&shop.owner)
        .await
        .assert_invalid(&["deploy"]);
    assert!(shop.scalar("SELECT to_regclass('old_a')::text").await?.is_some());
    let deploy = deploy.fresh().await?.unwrap();
    assert_eq!(deploy.status, DeployStatus::Waiting);
    assert_eq!(deploy.plan.needs_approval.len(), 2);

    app.post(shop.decide(&deploy, "approve"))
        .acting_as(&shop.owner)
        .await
        .assert_redirect();
    assert_eq!(shop.scalar("SELECT to_regclass('old_b')::text").await?, None);

    shop.server.remove().await
}

#[laravel::test]
async fn only_a_secret_key_that_may_deploy_deploys(app: Application) -> laravel::Result<()> {
    let shop = shop(&app).await?;
    let body = json!({ "files": { "migrations": { "1.sql": MENUS } } });
    let all_but_deploy = [Scope::DataRead, Scope::DataWrite];
    let (_, plain) = api_keys::create(&shop.project, "Data", KeyKind::Secret, &all_but_deploy, None).await?;
    app.post("/api/v1/deploys")
        .token(&plain)
        .json(body.clone())
        .await
        .assert_forbidden()
        .assert_see("`deploy` scope");
    app.post("/api/v1/deploys").json(body).await.assert_unauthorized();

    app.post(format!(
        "/teams/{}/projects/{}/keys",
        shop.team.slug, shop.project.reference
    ))
    .json(json!({ "name": "App", "kind": "public", "scopes": ["deploy"] }))
    .acting_as(&shop.owner)
    .await
    .assert_invalid(&["scopes"]);

    app.post("/api/v1/deploys")
        .token(&shop.key)
        .json(json!({ "files": { "tables": {} } }))
        .await
        .assert_status(400)
        .assert_see("unknown field `tables`");

    shop.server.remove().await
}

#[laravel::test]
async fn a_deploy_stays_inside_its_project(app: Application) -> laravel::Result<()> {
    let mut shop = shop(&app).await?;
    let start = "CREATE TABLE menus (id int); INSERT INTO menus VALUES (1);";
    shop.deploy(&app, json!({ "1.sql": start }), json!({})).await;
    let neighbor_owner = User::factory().create().await?;
    let (neighbor_team, neighbor) = shop.server.dashboard_project(&app, &neighbor_owner, "Neighbor").await?;
    let secret = shop.server.control_database.clone();

    for (sql, expected) in [
        (
            format!("SET ROLE {}_service", neighbor.reference),
            "permission denied to set role",
        ),
        (
            format!(
                "GRANT {0}_owner TO {1}_owner",
                neighbor.reference, shop.project.reference
            ),
            "permission denied",
        ),
        (format!("DROP DATABASE {}", neighbor.reference), "cannot"),
        ("SET SESSION AUTHORIZATION postgres".into(), "permission denied"),
        ("CREATE ROLE intruder SUPERUSER".into(), "permission denied"),
        (
            "ALTER SYSTEM SET work_mem = '1GB'".into(),
            "cannot run inside a transaction",
        ),
        ("COPY menus TO PROGRAM 'cat'".into(), "permission denied"),
        ("SELECT pg_read_file('/etc/passwd')".into(), "permission denied"),
        ("CREATE EXTENSION dblink".into(), "permission denied"),
        (format!("SELECT * FROM {secret}.public.users"), "cross-database"),
        ("DROP EVENT TRIGGER secure_new_relation".into(), "must be owner"),
        (
            "CREATE OR REPLACE FUNCTION auth.user_id() RETURNS text LANGUAGE sql AS 'SELECT 1::text'".into(),
            "permission denied",
        ),
    ] {
        let message = shop.refusal(&app, json!({ "1.sql": start, "2.sql": sql })).await;
        assert!(message.contains(expected), "{sql}: {message}");
    }

    // The neighbor can't decide for this project, not even through their own...
    shop.deploy(&app, json!({ "1.sql": start, "2.sql": "DROP TABLE menus" }), json!({}))
        .await;
    let deploy = Deploy::query().first_or_fail().await?;
    let through_neighbor = format!(
        "/teams/{}/projects/{}/deploys/{}/approve",
        neighbor_team.slug, neighbor.reference, deploy.id
    );
    app.post(through_neighbor)
        .acting_as(&neighbor_owner)
        .await
        .assert_not_found();
    app.post(shop.decide(&deploy, "approve"))
        .acting_as(&neighbor_owner)
        .await
        .assert_not_found();
    assert!(shop.scalar("SELECT to_regclass('menus')::text").await?.is_some());

    shop.server.remove().await
}
