//! `/api/v1/data/{table}`: what each kind of key reaches, and what is refused.

mod support;

use app::models::{KeyKind, Project, Scope, User};
use app::services::api_keys;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::{Server, openapi};

const BOTH: [Scope; 2] = [Scope::DataRead, Scope::DataWrite];

const MENUS: &str = "
    CREATE TABLE menus (id int PRIMARY KEY, title varchar(20) NOT NULL UNIQUE, price numeric, published bool DEFAULT false,
        r text, \"order\" int);
    CREATE POLICY published ON menus FOR SELECT USING (published);
    INSERT INTO menus VALUES (1, 'Lunch', 9.5, true, 'x', 3), (2, 'Dinner', 20, true, NULL, 2), (3, 'Brunch', 9.5, false, 'y', 1);
    CREATE TABLE dishes (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, menu_id int REFERENCES menus, name text);
    CREATE TABLE feedback (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text NOT NULL CHECK (body <> 'spam'));
    CREATE POLICY anyone_can_write ON feedback FOR INSERT WITH CHECK (length(body) < 100);
";

struct Shop {
    server: Server,
    project: Project,
    public: String,
    secret: String,
}

async fn shop(app: &Application, sql: &'static str) -> laravel::Result<Shop> {
    let mut server = Server::new().await?;
    let (project, public, secret) = add_project(app, &mut server, sql).await?;

    Ok(Shop {
        server,
        project,
        public,
        secret,
    })
}

async fn add_project(
    app: &Application,
    server: &mut Server,
    sql: &'static str,
) -> laravel::Result<(Project, String, String)> {
    let owner = User::factory().create().await?;
    let (_, project) = server.dashboard_project(app, &owner, "Shop").await?;
    server
        .connections
        .open(&project)?
        .run_as_owner(async |tx| tx.query(sql).unprepared().await.map(drop))
        .await?;
    let public = api_keys::create(&project, "App", KeyKind::Public, &BOTH, None).await?.1;
    let secret = api_keys::create(&project, "Server", KeyKind::Secret, &BOTH, None)
        .await?
        .1;

    Ok((project, public, secret))
}

async fn get(app: &Application, key: &str, path: &str) -> TestResponse {
    let response = app.get(format!("/api/v1/data/{path}")).token(key).await;
    openapi::check(&response, "get", "/data/{table}");
    response
}

async fn post(app: &Application, key: &str, path: &str, body: Value) -> TestResponse {
    let response = app.post(format!("/api/v1/data/{path}")).token(key).json(body).await;
    openapi::check(&response, "post", "/data/{table}");
    response
}

async fn patch(app: &Application, key: &str, path: &str, body: Value) -> TestResponse {
    let response = app.patch(format!("/api/v1/data/{path}")).token(key).json(body).await;
    openapi::check(&response, "patch", "/data/{table}");
    response
}

async fn delete(app: &Application, key: &str, path: &str) -> TestResponse {
    let response = app.delete(format!("/api/v1/data/{path}")).token(key).await;
    openapi::check(&response, "delete", "/data/{table}");
    response
}

/// The ids of the rows that a read finds, in order.
async fn ids(app: &Application, key: &str, path: &str) -> Vec<i64> {
    let response = get(app, key, path).await;
    assert_eq!(response.status(), 200, "{path}: {}", response.text());

    response.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect()
}

#[laravel::test]
async fn policies_decide_what_a_public_key_reaches(app: Application) -> laravel::Result<()> {
    let shop = shop(&app, MENUS).await?;
    let (public, secret) = (&shop.public, &shop.secret);

    assert_eq!(ids(&app, public, "menus").await, [1, 2]);
    assert_eq!(ids(&app, secret, "menus").await, [1, 2, 3]);
    assert_eq!(ids(&app, public, "menus?id=eq.3").await, [0; 0]);
    let hidden = get(&app, public, "menus?count=true&limit=1").await.json();
    assert_eq!(hidden["total"], 2);

    // Nothing lets a public key write here, so nothing changes...
    let new = json!({ "id": 4, "title": "Mine" });
    post(&app, public, "menus", new)
        .await
        .assert_forbidden()
        .assert_see("row-level security");
    let changed = patch(&app, public, "menus?id=eq.1", json!({ "price": 0 })).await;
    assert_eq!(changed.json(), json!({ "affected": 0 }));
    assert_eq!(
        delete(&app, public, "menus?id=not.is.null").await.json(),
        json!({ "affected": 0 })
    );
    assert_eq!(ids(&app, secret, "menus?price=gt.1").await, [1, 2, 3]);

    // Anyone can send feedback, but nobody with this key can read it, not even their own...
    let sent = post(&app, public, "feedback", json!({ "body": "Great" })).await;
    sent.assert_created();
    assert_eq!(sent.json(), json!({ "affected": 1 }));
    post(&app, public, "feedback?select=id", json!({ "body": "Great" }))
        .await
        .assert_forbidden();
    assert_eq!(ids(&app, public, "feedback").await, [0; 0]);
    assert_eq!(ids(&app, secret, "feedback").await, [1]);

    shop.server.remove().await
}

#[laravel::test]
async fn rows_are_filtered_ordered_and_paged(app: Application) -> laravel::Result<()> {
    let shop = shop(&app, MENUS).await?;
    let key = &shop.secret;

    for (query, expected) in [
        ("price=eq.9.5", vec![1, 3]),
        ("price=neq.9.5", vec![2]),
        ("price=gte.9.5&price=lt.20", vec![1, 3]),
        ("id=gt.1&id=lte.2", vec![2]),
        ("title=like.*unch", vec![1, 3]),
        ("title=ilike.LUNCH", vec![1]),
        ("title=not.like.L*", vec![2, 3]),
        ("id=in.(3,1,99)", vec![1, 3]),
        ("title=in.(%22Lunch%22,Dinner)", vec![1, 2]),
        ("id=not.in.(1,2)", vec![3]),
        ("id=in.()", vec![]),
        ("r=is.null", vec![2]),
        ("r=not.is.null", vec![1, 3]),
        ("published=is.true", vec![1, 2]),
        ("%22order%22=eq.2", vec![2]),
        ("title=eq.x'%20OR%201=1%20--", vec![]),
        ("order=title", vec![3, 2, 1]),
        ("order=price.desc", vec![2, 1, 3]),
        ("order=price,id.desc", vec![3, 1, 2]),
        ("order=r.desc", vec![2, 3, 1]),
        ("order=r.desc.nullslast", vec![3, 1, 2]),
        ("order=%22order%22.asc", vec![3, 2, 1]),
        ("order=price&limit=2", vec![1, 3]),
        ("order=price&limit=2&offset=2", vec![2]),
        ("offset=5", vec![]),
        ("limit=0", vec![]),
    ] {
        assert_eq!(ids(&app, key, &format!("menus?{query}")).await, expected, "{query}");
    }

    let page = get(&app, key, "menus?select=title,id&price=eq.9.5&limit=1&count=true")
        .await
        .json();
    assert_eq!(
        page,
        json!({ "data": [{ "title": "Lunch", "id": 1 }], "has_more": true, "total": 2 })
    );
    let last = get(&app, key, "menus?limit=3").await.json();
    assert_eq!(last["has_more"], false);
    assert_eq!(last.get("total"), None);
    // The table has a column called `r`...
    assert_eq!(
        last["data"][0],
        json!({ "id": 1, "title": "Lunch", "price": 9.5, "published": true, "r": "x", "order": 3 })
    );

    shop.server.remove().await
}

#[laravel::test]
async fn rows_are_written(app: Application) -> laravel::Result<()> {
    let shop = shop(&app, MENUS).await?;
    let key = &shop.secret;

    let one = post(
        &app,
        key,
        "menus?select=id,published",
        json!({ "id": 4, "title": "Tea" }),
    )
    .await;
    one.assert_created();
    assert_eq!(
        one.json(),
        json!({ "affected": 1, "data": [{ "id": 4, "published": false }] })
    );
    let two = json!([{ "id": 5, "title": "Wine" }, { "title": "Beer", "id": 6 }]);
    assert_eq!(post(&app, key, "menus", two).await.json(), json!({ "affected": 2 }));

    // All rows are added or none...
    let conflict = json!([{ "id": 7, "title": "New" }, { "id": 8, "title": "Beer" }]);
    post(&app, key, "menus", conflict).await.assert_status(409);
    assert_eq!(ids(&app, key, "menus?id=gt.3").await, [4, 5, 6]);

    let changed = patch(
        &app,
        key,
        "menus?id=in.(4,5)&select=title,price",
        json!({ "price": 3, "r": null }),
    )
    .await;
    changed.assert_ok();
    let mut rows = changed.json()["data"].as_array().unwrap().clone();
    rows.sort_by_key(|row| row["title"].as_str().unwrap().to_owned());
    assert_eq!(
        rows,
        [
            json!({ "title": "Tea", "price": 3 }),
            json!({ "title": "Wine", "price": 3 })
        ]
    );
    assert_eq!(ids(&app, key, "menus?price=eq.3").await, [4, 5]);

    let gone = delete(&app, key, "menus?id=gte.5&select=id").await;
    gone.assert_ok();
    assert_eq!(gone.json()["affected"], 2);
    assert_eq!(ids(&app, key, "menus").await, [1, 2, 3, 4]);

    // Without a filter, or with one that would be ignored, nothing is changed...
    for query in [
        "menus",
        "menus?select=id",
        "menus?id=gt.0&limit=1",
        "menus?id=gt.0&order=id",
    ] {
        delete(&app, key, query).await.assert_status(400);
        patch(&app, key, query, json!({ "price": 0 })).await.assert_status(400);
    }
    assert_eq!(ids(&app, key, "menus?price=not.eq.0").await, [1, 2, 3, 4]);
    assert_eq!(delete(&app, key, "menus?id=not.is.null").await.json()["affected"], 4);

    shop.server.remove().await
}

#[laravel::test]
async fn values_arrive_and_return_exactly(app: Application) -> laravel::Result<()> {
    let shop = shop(
        &app,
        "CREATE TYPE size AS ENUM ('S', 'L');
         CREATE DOMAIN email AS text NOT NULL CHECK (VALUE LIKE '%@%');
         CREATE TABLE things (id int PRIMARY KEY, amount numeric, big bigint, body text, short varchar(5), code char(3),
             tags text[], extra jsonb, size size, mail email DEFAULT 'a@b', at timestamptz, day date);",
    )
    .await?;
    let key = &shop.secret;

    // Sent and compared as text, because reading these numbers in a test would round them...
    let row = r#"{"id":1,"amount":12345678901234567890.123456789,"big":9223372036854775807,"body":"  two\n spaces ","short":"","code":"ab","tags":["x,y","\"q\"",null],"extra":{"b":[1,"2"],"a":null},"size":"L","mail":"x@y","at":"2026-12-27T10:00:00+02:00","day":"2026-12-27"}"#;
    let added = app
        .post("/api/v1/data/things")
        .token(key)
        .header("Content-Type", "application/json")
        .body(row)
        .await;
    added.assert_created();
    let text = get(&app, key, "things").await.text().to_owned();
    for expected in [
        r#""amount":12345678901234567890.123456789"#,
        r#""big":9223372036854775807"#,
        r#""body":"  two\n spaces ""#,
        r#""short":"""#,
        r#""tags":["x,y","\"q\"",null]"#,
        r#""size":"L""#,
        r#""day":"2026-12-27""#,
    ] {
        assert!(text.contains(expected), "{expected} in {text}");
    }
    assert_eq!(
        get(&app, key, "things").await.json()["data"][0]["extra"],
        json!({ "a": null, "b": [1, "2"] })
    );

    // JSON that is only a text stays JSON, and a missing column gets its default...
    let second = json!({ "id": 2, "extra": "text", "body": 5 });
    post(&app, key, "things", second).await.assert_created();
    let second = get(&app, key, "things?id=eq.2&select=extra,body,mail").await.json();
    assert_eq!(
        second["data"][0],
        json!({ "extra": "text", "body": "5", "mail": "a@b" })
    );

    for query in [
        "amount=eq.12345678901234567890.123456789",
        "body=eq.%20%20two%0A%20spaces%20",
        "short=eq.",
        "code=eq.ab",
        "size=eq.L",
        "mail=eq.x@y",
        "at=eq.2026-12-27T08:00:00Z",
        "day=gte.2026-12-27",
        "tags=eq.{%22x,y%22,%22\\%22q\\%22%22,NULL}",
    ] {
        assert_eq!(ids(&app, key, &format!("things?{query}")).await, [1], "{query}");
    }

    // A text that is too long is refused, not cut off, and in a filter it matches nothing...
    let long = post(&app, key, "things", json!({ "id": 3, "short": "too long" })).await;
    long.assert_status(400).assert_see("too long for type");
    let long = patch(&app, key, "things?id=eq.1", json!({ "short": "too long" })).await;
    long.assert_status(400);
    patch(&app, key, "things?id=eq.1", json!({ "short": "exact" }))
        .await
        .assert_ok();
    assert_eq!(ids(&app, key, "things?short=eq.exactly").await, [0; 0]);

    shop.server.remove().await
}

#[laravel::test]
async fn mistakes_say_what_to_fix(app: Application) -> laravel::Result<()> {
    let shop = shop(&app, MENUS).await?;
    let key = &shop.secret;

    for (query, code, expected) in [
        ("nope", "table_not_found", "There is no table `nope`"),
        (
            "menus%22;%20DROP%20TABLE%20menus",
            "table_not_found",
            "There is no table",
        ),
        (
            "menus?titel=eq.x",
            "column_not_found",
            "Use one of its columns: id, title, price, published, r, order.",
        ),
        (
            "menus?select=id,dishes(name)",
            "column_not_found",
            "has no column `dishes(name)`",
        ),
        ("menus?order=nope", "column_not_found", "has no column `nope`"),
        ("menus?id=1", "invalid_query", "like `id=eq.5`"),
        (
            "menus?id=eq.abc",
            "invalid_value",
            "invalid input syntax for type integer",
        ),
        ("menus?limit=1001", "invalid_query", "1000 at most"),
        ("menus?limit=x", "invalid_query", "whole number"),
        (
            "menus?published=gt.*",
            "invalid_value",
            "invalid input syntax for type boolean",
        ),
    ] {
        let response = get(&app, key, query).await;
        let (found, message) = openapi::error(&response);
        assert_eq!(found, code, "{query}: {message}");
        assert!(message.contains(expected), "{query}: {message}");
    }

    for (table, body, code, expected) in [
        (
            "menus",
            json!({ "id": 9 }),
            "invalid_value",
            "violates not-null constraint",
        ),
        (
            "menus",
            json!({ "id": 1, "title": "x" }),
            "already_exists",
            "duplicate key",
        ),
        (
            "menus",
            json!({ "id": "x", "title": "x" }),
            "invalid_value",
            "invalid input syntax",
        ),
        ("menus", json!({}), "invalid_body", "at least one column"),
        ("menus", json!([]), "invalid_body", "at least one column"),
        ("menus", json!("x"), "invalid_body", "Send an object"),
        (
            "menus",
            json!([{ "id": 9, "title": "x" }, { "id": 10 }]),
            "invalid_body",
            "Row 2 doesn't have the same columns",
        ),
        (
            "menus",
            json!({ "id": 9, "nope\" int); --": 1 }),
            "column_not_found",
            "has no column",
        ),
        (
            "menus?id=eq.1",
            json!({ "id": 9 }),
            "invalid_query",
            "can't have the filter `id`",
        ),
        ("dishes", json!({ "menu_id": 99 }), "reference_conflict", "foreign key"),
        ("dishes", json!({ "id": 5 }), "refused_by_database", "non-DEFAULT value"),
        (
            "feedback",
            json!({ "body": "spam" }),
            "invalid_value",
            "check constraint",
        ),
    ] {
        let response = post(&app, key, table, body).await;
        let (found, message) = openapi::error(&response);
        assert_eq!(found, code, "{table}: {message}");
        assert!(message.contains(expected), "{table}: {message}");
    }
    patch(&app, key, "menus?id=eq.1", json!([{ "id": 1 }]))
        .await
        .assert_status(400);
    assert_eq!(ids(&app, key, "menus").await, [1, 2, 3]);

    shop.server.remove().await
}

#[laravel::test]
async fn scopes_limit_what_a_key_does(app: Application) -> laravel::Result<()> {
    let shop = shop(&app, MENUS).await?;
    let (_, reads) = api_keys::create(&shop.project, "Reads", KeyKind::Secret, &[Scope::DataRead], None).await?;
    let (_, writes) = api_keys::create(&shop.project, "Writes", KeyKind::Secret, &[Scope::DataWrite], None).await?;
    let (_, deploys) = api_keys::create(&shop.project, "Deploys", KeyKind::Secret, &[Scope::Deploy], None).await?;
    let new = json!({ "id": 4, "title": "Tea" });

    get(&app, &reads, "menus").await.assert_ok();
    for response in [
        post(&app, &reads, "menus", new.clone()).await,
        patch(&app, &reads, "menus?id=eq.1", json!({ "price": 0 })).await,
        delete(&app, &reads, "menus?id=eq.1").await,
    ] {
        response.assert_forbidden().assert_see("`data:write` scope");
    }

    // A key that only writes can't find out what's there, by getting rows back or by trying filters...
    post(&app, &writes, "menus", new).await.assert_created();
    for response in [
        get(&app, &writes, "menus").await,
        post(&app, &writes, "menus?select=id", json!({ "id": 5, "title": "Wine" })).await,
        patch(&app, &writes, "menus?title=eq.Lunch", json!({ "title": "Lunch" })).await,
        delete(&app, &writes, "menus?title=eq.Lunch").await,
    ] {
        response.assert_forbidden().assert_see("`data:read` scope");
    }
    get(&app, &deploys, "menus").await.assert_forbidden();
    app.get("/api/v1/data/menus").await.assert_unauthorized();
    assert_eq!(ids(&app, &reads, "menus").await, [1, 2, 3, 4]);

    shop.server.remove().await
}

#[laravel::test]
async fn a_key_reaches_only_the_tables_of_its_own_project(app: Application) -> laravel::Result<()> {
    let mut shop = shop(&app, MENUS).await?;
    let sql = "CREATE TABLE menus (id int PRIMARY KEY); INSERT INTO menus VALUES (77); CREATE TABLE only_here (id int)";
    let (_, _, neighbor) = add_project(&app, &mut shop.server, sql).await?;

    // Taking turns, so that a connection given to the wrong project would show up...
    for _ in 0..3 {
        assert_eq!(ids(&app, &shop.secret, "menus").await, [1, 2, 3]);
        assert_eq!(ids(&app, &neighbor, "menus").await, [77]);
    }
    get(&app, &shop.secret, "only_here").await.assert_not_found();
    let id = "menus?id=eq.77";
    assert_eq!(delete(&app, &shop.secret, id).await.json(), json!({ "affected": 0 }));
    assert_eq!(ids(&app, &neighbor, "menus").await, [77]);

    // Other schemas aren't reachable by any name...
    for table in [
        "pg_roles",
        "pg_catalog.pg_roles",
        "stacship.files",
        "auth.claims",
        "users",
        "pg_stat_activity",
    ] {
        get(&app, &shop.secret, table).await.assert_not_found();
    }

    shop.server.remove().await
}

#[laravel::test]
async fn columns_and_tables_can_be_closed_to_public_keys(app: Application) -> laravel::Result<()> {
    let shop = shop(
        &app,
        "CREATE TABLE people (id int PRIMARY KEY, name text, phone text);
         CREATE POLICY all_rows ON people USING (true) WITH CHECK (true);
         INSERT INTO people VALUES (1, 'Ada', '123');
         DO $$ DECLARE anon text := current_database() || '_anon'; BEGIN
             EXECUTE format('REVOKE ALL ON people FROM %I', anon);
             EXECUTE format('GRANT SELECT (id, name), INSERT ON people TO %I', anon);
         END $$;
         CREATE TABLE internal (id int);
         DO $$ BEGIN EXECUTE format('REVOKE ALL ON internal FROM %I', current_database() || '_anon'); END $$;",
    )
    .await?;

    let seen = get(&app, &shop.public, "people").await.json();
    assert_eq!(seen["data"], json!([{ "id": 1, "name": "Ada" }]));
    for query in ["people?select=phone", "people?phone=eq.123", "people?order=phone"] {
        get(&app, &shop.public, query).await.assert_forbidden();
    }
    let new = json!({ "id": 2, "phone": "456" });
    let added = post(&app, &shop.public, "people?select=*", new).await;
    assert_eq!(added.json()["data"], json!([{ "id": 2, "name": null }]));
    get(&app, &shop.public, "internal").await.assert_not_found();
    get(&app, &shop.secret, "internal").await.assert_ok();

    shop.server.remove().await
}

#[laravel::test]
async fn reading_changes_nothing_and_big_or_slow_answers_are_stopped(app: Application) -> laravel::Result<()> {
    let shop = shop(
        &app,
        "CREATE TABLE log (id int);
         CREATE FUNCTION note() RETURNS int LANGUAGE sql VOLATILE AS 'INSERT INTO log VALUES (1) RETURNING id';
         CREATE VIEW sneaky AS SELECT note() AS id;
         CREATE VIEW slow AS SELECT 1 AS id, pg_sleep(60)::text AS nap;
         CREATE VIEW big AS SELECT g AS id, repeat('x', 1000000) AS body FROM generate_series(1, 50) g;",
    )
    .await?;
    let key = &shop.secret;

    get(&app, key, "sneaky")
        .await
        .assert_status(400)
        .assert_see("read-only transaction");
    assert_eq!(ids(&app, key, "log").await, [0; 0]);

    get(&app, key, "big")
        .await
        .assert_status(400)
        .assert_see("larger than 10 MB");
    assert_eq!(ids(&app, key, "big?limit=9").await.len(), 9);
    assert_eq!(ids(&app, key, "big?select=id").await.len(), 50);

    let started = std::time::Instant::now();
    get(&app, key, "slow")
        .await
        .assert_status(400)
        .assert_see("took too long");
    assert!(started.elapsed().as_secs() < 15);

    shop.server.remove().await
}
