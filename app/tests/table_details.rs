//! `/api/v1/tables`: what programs need to write types for a project's tables.

mod support;

use std::path::Path;
use std::{env, fs};

use app::models::{KeyKind, Project, Scope, User};
use app::services::api_keys;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::{Server, openapi};

const SHOP: &str = r#"
    CREATE TYPE order_status AS ENUM ('open', 'in progress', 'done');
    CREATE TYPE place AS (street text, number int);
    CREATE DOMAIN positive AS int CHECK (VALUE > 0);
    CREATE DOMAIN amount AS positive NOT NULL DEFAULT 1;
    CREATE TABLE orders (
        shop int, id bigint GENERATED ALWAYS AS IDENTITY, status order_status NOT NULL DEFAULT 'open',
        history order_status[], count amount, price numeric(8, 2) NOT NULL, tax numeric GENERATED ALWAYS AS (price / 5) STORED,
        rate real, paid boolean NOT NULL, note varchar(20), tags text[] NOT NULL DEFAULT '{}', grid int[][], place place,
        details jsonb, "due-date" date, created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (id, shop)
    );
    COMMENT ON TABLE orders IS 'What people buy';
    COMMENT ON COLUMN orders.note IS E'For the kitchen\n*/ line 2';
    CREATE TABLE secrets (id int PRIMARY KEY, code text);
    REVOKE ALL ON secrets FROM PUBLIC;
    CREATE VIEW open_orders AS SELECT id, status FROM orders WHERE status = 'open';
    CREATE VIEW new_orders AS SELECT o.shop, o.price, o.paid FROM orders o JOIN secrets s ON s.id = o.shop;
    CREATE FUNCTION add_order() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
        INSERT INTO orders (shop, price, paid) VALUES (NEW.shop, NEW.price, NEW.paid); RETURN NEW; END $$;
    CREATE TRIGGER add_order INSTEAD OF INSERT ON new_orders FOR EACH ROW EXECUTE FUNCTION add_order();
    CREATE VIEW totals AS SELECT shop, sum(price) AS total FROM orders GROUP BY shop;
"#;

async fn add_project(app: &Application, server: &mut Server, sql: &'static str) -> laravel::Result<Project> {
    let owner = User::factory().create().await?;
    let (_, project) = server.dashboard_project(app, &owner, "Shop").await?;
    server
        .connections
        .open(&project)?
        .run_as_owner(async |tx| tx.query(sql).unprepared().await.map(drop))
        .await?;

    Ok(project)
}

async fn key(project: &Project, kind: KeyKind, scopes: &[Scope]) -> laravel::Result<String> {
    Ok(api_keys::create(project, "Types", kind, scopes, None).await?.1)
}

async fn ask(app: &Application, key: &str) -> TestResponse {
    let response = app.get("/api/v1/tables").token(key).await;
    openapi::check(&response, "get", "/tables");

    response
}

fn names(answer: &Value) -> Vec<&str> {
    let tables = answer["tables"].as_array().unwrap();
    tables.iter().map(|table| table["name"].as_str().unwrap()).collect()
}

#[laravel::test]
async fn tables_say_what_their_columns_hold(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let project = add_project(&app, &mut server, SHOP).await?;
    let service = format!("REVOKE SELECT ON secrets FROM {}_service", project.reference);
    let database = server.connections.open(&project)?;
    database
        .run_as_owner(async |tx| {
            tx.query(laravel::db::AssertSqlSafe(service))
                .unprepared()
                .await
                .map(drop)
        })
        .await?;
    let key = key(&project, KeyKind::Secret, &[Scope::Deploy]).await?;

    let answer = ask(&app, &key).await.json();
    // Without `secrets`, which no request can read...
    assert_eq!(names(&answer), ["new_orders", "open_orders", "orders", "totals"]);

    let orders = &answer["tables"][2];
    assert_eq!(orders["primary_key"], json!(["id", "shop"]));
    assert_eq!(orders["comment"], "What people buy");
    assert_eq!((&orders["view"], &orders["writable"]), (&json!(false), &json!(true)));
    let columns: Vec<_> = orders["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|column| {
            let marks = ["list", "nullable", "has_default", "read_only"];
            let marks: Vec<_> = marks.into_iter().filter(|mark| column[mark] == true).collect();
            format!(
                "{}: {} = {} {}",
                column["name"].as_str().unwrap(),
                column["type"].as_str().unwrap(),
                column["kind"].as_str().unwrap(),
                marks.join(" ")
            )
        })
        .collect();
    assert_eq!(
        columns,
        [
            "shop: integer = integer ",
            "id: bigint = bigint has_default read_only",
            "status: order_status = enum has_default",
            "history: order_status[] = enum list nullable",
            "count: amount = integer has_default",
            "price: numeric(8,2) = numeric ",
            "tax: numeric = numeric nullable has_default read_only",
            "rate: real = float nullable",
            "paid: boolean = boolean ",
            "note: character varying(20) = text nullable",
            "tags: text[] = text list has_default",
            "grid: integer[] = json nullable",
            "place: place = json nullable",
            "details: jsonb = json nullable",
            "due-date: date = text nullable",
            "created_at: timestamp with time zone = timestamptz has_default",
        ]
    );
    let choices = json!({ "name": "order_status", "values": ["open", "in progress", "done"] });
    assert_eq!(orders["columns"][2]["enum"], choices);
    assert_eq!(orders["columns"][3]["enum"], choices);
    assert_eq!(orders["columns"][9]["comment"], "For the kitchen\n*/ line 2");

    let views = [0, 1, 3].map(|number| &answer["tables"][number]);
    assert_eq!(views.map(|view| view["view"] == true), [true; 3]);
    assert_eq!(views.map(|view| view["writable"] == true), [true, true, false]);

    server.remove().await
}

/// The kinds are only right if they are what the Data API really sends.
#[laravel::test]
async fn kinds_are_what_rows_have(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let project = add_project(&app, &mut server, SHOP).await?;
    let database = server.connections.open(&project)?;
    let row = "INSERT INTO orders (shop, history, price, rate, paid, note, tags, grid, place, details, \"due-date\")
        VALUES (1, '{open,done}', 12.5, 0.5, true, 'x', '{a,b}', '{{1,2},{3,4}}', ('Main St', 5), '[1]', '2027-01-01')";
    database
        .run_as_owner(async |tx| tx.query(row).unprepared().await.map(drop))
        .await?;
    let key = key(
        &project,
        KeyKind::Secret,
        &[Scope::Deploy, Scope::DataRead, Scope::DataWrite],
    )
    .await?;

    // A view whose trigger adds the rows takes them, as `writable` says...
    let order = json!({ "shop": 2, "price": 3, "paid": false });
    app.post("/api/v1/data/new_orders")
        .token(&key)
        .json(order)
        .await
        .assert_created();
    let added = app.get("/api/v1/data/orders?shop=eq.2").token(&key).await.json();
    assert_eq!(added["data"].as_array().map(Vec::len), Some(1), "{added}");

    let tables = ask(&app, &key).await.json();
    let rows = app.get("/api/v1/data/orders").token(&key).await.json();
    for column in tables["tables"][2]["columns"].as_array().unwrap() {
        let name = column["name"].as_str().unwrap();
        let value = &rows["data"][0][name];
        let values = if column["list"] == true {
            value.as_array().unwrap().clone()
        } else {
            vec![value.clone()]
        };
        for value in values {
            let fits = match column["kind"].as_str().unwrap() {
                "boolean" => value.is_boolean(),
                "integer" | "bigint" => value.is_i64(),
                "numeric" | "float" => value.is_number(),
                "json" => value.is_array() || value.is_object(),
                _ => value.is_string(),
            };
            assert!(fits, "{column} has {value}");
        }
    }

    server.remove().await
}

/// `sdk/example/` has what the server says about hard tables, and both SDKs are tested with it.
#[laravel::test]
async fn the_example_of_the_sdks_is_up_to_date(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let project = add_project(&app, &mut server, include_str!("../../sdk/example/tables.sql")).await?;
    let key = key(&project, KeyKind::Secret, &[Scope::Deploy, Scope::DataRead]).await?;

    let rows = app.get("/api/v1/data/menus?order=id").token(&key).await.json();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sdk/example");
    for (name, answer) in [("tables.json", ask(&app, &key).await.json()), ("menus.json", rows)] {
        let path = folder.join(name);
        if env::var_os("WRITE_SDK_FILES").is_some() {
            fs::write(&path, format!("{answer:#}\n"))?;
        }
        let known: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        assert_eq!(known, answer, "{name} is old. `scripts/sdk-test.sh --write` writes it.");
    }

    server.remove().await
}

#[laravel::test]
async fn only_a_key_for_deploys_sees_its_own_tables(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let mine = add_project(&app, &mut server, "CREATE TABLE menus (id int PRIMARY KEY)").await?;
    let other = add_project(&app, &mut server, "CREATE TABLE salaries (id int PRIMARY KEY)").await?;

    let deploy = [Scope::Deploy];
    let answer = ask(&app, &key(&mine, KeyKind::Secret, &deploy).await?).await;
    assert_eq!(names(&answer.json()), ["menus"]);
    let answer = ask(&app, &key(&other, KeyKind::Secret, &deploy).await?).await;
    assert_eq!(names(&answer.json()), ["salaries"]);

    for (kind, scopes) in [
        (KeyKind::Secret, [Scope::DataRead, Scope::DataWrite]),
        (KeyKind::Public, [Scope::DataRead, Scope::DataWrite]),
    ] {
        let refused = ask(&app, &key(&mine, kind, &scopes).await?).await;
        refused.assert_status(403);
        assert_eq!(openapi::error(&refused).0, "scope_missing");
    }
    // The dashboard and the API give no public key this scope...
    assert!(!Scope::Deploy.fits_public_keys());
    ask(&app, "wrong").await.assert_status(401);

    server.remove().await
}
