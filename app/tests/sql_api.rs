//! `/api/v1/sql`: it reads rows, changes them when asked to, and never gets further than that.

mod support;

use app::models::{KeyKind, Project, Scope, User};
use app::services::api_keys;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;
use support::{Server, openapi};

const MENUS: &str = "CREATE TABLE menus (id int PRIMARY KEY, title text);
    INSERT INTO menus VALUES (1, 'Lunch'), (2, 'Dinner');
    CREATE FUNCTION sneaky() RETURNS int LANGUAGE sql VOLATILE AS 'INSERT INTO menus VALUES (99, NULL) RETURNING id';";

async fn add_project(app: &Application, server: &mut Server, sql: &'static str) -> laravel::Result<(Project, String)> {
    let owner = User::factory().create().await?;
    let (_, project) = server.dashboard_project(app, &owner, "Shop").await?;
    server
        .connections
        .open(&project)?
        .run_as_owner(async |tx| tx.query(sql).unprepared().await.map(drop))
        .await?;
    let (_, key) = api_keys::create(&project, "Agent", KeyKind::Secret, Scope::VARIANTS, None).await?;

    Ok((project, key))
}

async fn run(app: &Application, key: &str, sql: &str, write: bool) -> TestResponse {
    let response = app
        .post("/api/v1/sql")
        .token(key)
        .json(json!({ "sql": sql, "write": write }))
        .await;
    openapi::check(&response, "post", "/sql");

    response
}

#[laravel::test]
async fn sql_reads_and_only_changes_rows_when_asked(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (_, key) = add_project(&app, &mut server, MENUS).await?;

    let read = run(&app, &key, "SELECT * FROM menus ORDER BY id;\nSELECT 1 AS one", false).await;
    let expected = json!({ "results": [
        { "columns": ["id", "title"], "rows": [["1", "Lunch"], ["2", "Dinner"]], "total": 2 },
        { "columns": ["one"], "rows": [["1"]], "total": 1 },
    ] });
    assert_eq!(read.json(), expected);

    for sql in [
        "INSERT INTO menus VALUES (3)",
        "SELECT sneaky()",
        "SELECT set_config('transaction_read_only', 'off', true); INSERT INTO menus VALUES (3)",
        "SET TRANSACTION READ WRITE; INSERT INTO menus VALUES (3)",
        "DO $$ BEGIN SET LOCAL transaction_read_only = off; DELETE FROM menus; END $$",
    ] {
        let refused = run(&app, &key, sql, false).await;
        refused.assert_status(400);
        let (code, _) = openapi::error(&refused);
        assert!(["read_only", "sql_failed"].contains(&code.as_str()), "{sql}: {code}");
    }

    // All of it or nothing...
    let half = run(&app, &key, "DELETE FROM menus;\nSELECT nope", true).await;
    let (code, text) = openapi::error(&half);
    assert!(
        code == "sql_failed" && text.contains("line 2: column \"nope\""),
        "{text}"
    );
    let changed = run(&app, &key, "UPDATE menus SET title = 'Late' WHERE id = 2", true).await;
    assert_eq!(changed.json(), json!({ "results": [{ "affected": 1 }] }));
    let left = run(
        &app,
        &key,
        "SELECT string_agg(title, ',' ORDER BY id) FROM menus",
        false,
    )
    .await;
    assert_eq!(left.json()["results"][0]["rows"], json!([["Lunch,Late"]]));

    server.remove().await
}

#[laravel::test]
async fn sql_cannot_get_around_approvals(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, key) = add_project(&app, &mut server, MENUS).await?;
    let owner = format!("{}_owner", project.reference);

    for sql in [
        "DROP TABLE menus".to_owned(),
        "TRUNCATE menus".into(),
        "ALTER TABLE menus DISABLE ROW LEVEL SECURITY".into(),
        "CREATE POLICY open ON menus USING (true)".into(),
        "CREATE TABLE mine (id int)".into(),
        "RESET ROLE; DROP TABLE menus".into(),
        format!("SET ROLE {owner}; DROP TABLE menus"),
        format!("RESET ROLE; SET ROLE {owner}; DROP TABLE menus"),
        format!("SELECT set_config('role', '{owner}', true); DROP TABLE menus"),
        format!("SET SESSION AUTHORIZATION {owner}; DROP TABLE menus"),
        format!("DO $$ BEGIN RESET ROLE; SET LOCAL ROLE {owner}; DROP TABLE menus; END $$"),
        format!("GRANT {owner} TO {}_service", project.reference),
        "SELECT * FROM stacship.files".into(),
        "SELECT pg_read_file('/etc/passwd')".into(),
    ] {
        let refused = run(&app, &key, &sql, true).await;
        assert!(refused.status().is_client_error(), "{sql}: {}", refused.text());
    }
    let refused = run(&app, &key, "DROP TABLE menus", true).await;
    let (code, text) = openapi::error(&refused);
    assert!(
        code == "permission_denied" && text.contains("stacship deploy"),
        "{text}"
    );
    let left = run(&app, &key, "SELECT count(*) FROM menus", false).await;
    assert_eq!(left.json()["results"][0]["rows"], json!([["2"]]));

    server.remove().await
}

#[laravel::test]
async fn sql_can_run_as_a_public_key_to_test_policies(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let tables =
        "CREATE TABLE menus (id int PRIMARY KEY, title text); INSERT INTO menus VALUES (1, 'Lunch'), (2, 'Secret');
        CREATE POLICY shown ON menus FOR SELECT USING (id = 1);
        CREATE TABLE ratings (stars int); CREATE POLICY rate ON ratings FOR INSERT WITH CHECK (stars < 6);";
    let (project, key) = add_project(&app, &mut server, tables).await?;
    let guest = async |sql: &str, write: bool| {
        let body = json!({ "sql": sql, "write": write, "as": "public" });
        let response = app.post("/api/v1/sql").token(&key).json(body).await;
        openapi::check(&response, "post", "/sql");
        response
    };

    let seen = guest("SELECT title, auth.claims() ->> 'role' AS role FROM menus", false).await;
    assert_eq!(seen.json()["results"][0]["rows"], json!([["Lunch", "anon"]]));
    assert_eq!(
        openapi::error(&guest("INSERT INTO ratings VALUES (5)", false).await).0,
        "read_only"
    );
    let rated = guest("INSERT INTO ratings VALUES (5)", true).await;
    assert_eq!(rated.json(), json!({ "results": [{ "affected": 1 }] }));
    let hidden = guest("DELETE FROM menus WHERE id = 2", true).await;
    assert_eq!(hidden.json(), json!({ "results": [{ "affected": 0 }] }));

    let refused = guest("INSERT INTO ratings VALUES (6)", true).await;
    let (code, text) = openapi::error(&refused);
    assert!(code == "permission_denied" && text.contains("add a policy"), "{text}");
    for sql in [
        "DROP TABLE menus".to_owned(),
        format!("RESET ROLE; SET ROLE {}_owner; DROP TABLE menus", project.reference),
    ] {
        assert!(guest(&sql, true).await.status().is_client_error(), "{sql}");
    }

    // Testing policies takes the same key as other SQL...
    let (_, public) = api_keys::create(&project, "App", KeyKind::Public, &[Scope::DataRead], None).await?;
    let body = json!({ "sql": "SELECT 1", "as": "public" });
    app.post("/api/v1/sql")
        .token(&public)
        .json(body)
        .await
        .assert_forbidden();
    let wrong = app
        .post("/api/v1/sql")
        .token(&key)
        .json(json!({ "sql": "SELECT 1", "as": "owner" }))
        .await;
    assert_eq!(openapi::error(&wrong).0, "invalid_body");

    server.remove().await
}

#[laravel::test]
async fn only_a_secret_key_of_the_project_runs_sql(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, key) = add_project(&app, &mut server, MENUS).await?;
    let (neighbor, other) = add_project(
        &app,
        &mut server,
        "CREATE TABLE menus (id int); INSERT INTO menus VALUES (7)",
    )
    .await?;

    for (kind, scopes, write, expected) in [
        (
            KeyKind::Public,
            vec![Scope::DataRead, Scope::DataWrite],
            false,
            "permission_denied",
        ),
        (KeyKind::Secret, vec![Scope::DataRead], true, "scope_missing"),
        (KeyKind::Secret, vec![Scope::DataWrite], true, "scope_missing"),
        (KeyKind::Secret, vec![Scope::Deploy], false, "scope_missing"),
    ] {
        let (_, plain) = api_keys::create(&project, "Key", kind, &scopes, None).await?;
        let refused = run(&app, &plain, "SELECT 1", write).await;
        refused.assert_forbidden();
        assert_eq!(openapi::error(&refused).0, expected);
    }

    // Neither the other project's rows nor its roles and database are in reach...
    for _ in 0..2 {
        let count = "SELECT count(*) FROM menus";
        assert_eq!(
            run(&app, &key, count, false).await.json()["results"][0]["rows"],
            json!([["2"]])
        );
        assert_eq!(
            run(&app, &other, count, false).await.json()["results"][0]["rows"],
            json!([["1"]])
        );
    }
    for sql in [
        format!("SET ROLE {}_service", neighbor.reference),
        format!("SET ROLE {}_sql", neighbor.reference),
        format!("SELECT * FROM {}.public.menus", neighbor.reference),
    ] {
        assert!(run(&app, &key, &sql, true).await.status().is_client_error(), "{sql}");
    }

    let wrong = app
        .post("/api/v1/sql")
        .token(&key)
        .json(json!({ "query": "SELECT 1" }))
        .await;
    openapi::check(&wrong, "post", "/sql");
    assert_eq!(openapi::error(&wrong).0, "invalid_body");

    server.remove().await
}
