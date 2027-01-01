//! The dashboard's table browser and SQL editor.

mod support;

use app::models::{Membership, Project, Role, Team, User};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;
use support::Server;

struct People {
    owner: User,
    viewer: User,
    outsider: User,
}

async fn people(team: &Team, owner: User) -> laravel::Result<People> {
    let viewer = User::factory().create().await?;
    create!(Membership {
        team,
        user: &viewer,
        role: Role::Viewer
    })
    .await?;

    Ok(People {
        owner,
        viewer,
        outsider: User::factory().create().await?,
    })
}

fn url(team: &Team, project: &Project, page: &str) -> String {
    format!("/teams/{}/projects/{}/{page}", team.slug, project.reference)
}

async fn run(app: &Application, url: &str, user: &User, sql: &str) -> TestResponse {
    app.post(url).json(json!({ "sql": sql })).acting_as(user).await
}

#[laravel::test]
async fn members_browse_tables_page_by_page(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let owner = User::factory().create().await?;
    let (team, project) = server.dashboard_project(&app, &owner, "Shop").await?;
    let People {
        owner,
        viewer,
        outsider,
    } = people(&team, owner).await?;
    let (tables, sql) = (url(&team, &project, "tables"), url(&team, &project, "sql"));

    let empty = app.get(&tables).acting_as(&viewer).await;
    empty
        .assert_ok()
        .assert_inertia()
        .has_count("tables", 0)
        .equals("rows", json!(null));

    let setup = r#"CREATE TABLE "odd ""name; --" ("a b" text, "T" timestamptz);
        CREATE TABLE menus (tags text[], id int PRIMARY KEY, body text, extra jsonb);
        INSERT INTO menus SELECT '{x,y}', g, repeat('é', 500), NULL FROM generate_series(120, 1, -1) g;"#;
    run(&app, &sql, &owner, setup).await.assert_ok();

    let page = app.get(format!("{tables}?table=menus&page=3")).acting_as(&viewer).await;
    page.assert_ok()
        .assert_inertia()
        .has_count("tables", 2)
        .has_count("rows.rows", 20)
        .equals("rows.has_more", false)
        .equals("rows.columns.1", json!({ "name": "id", "data_type": "integer" }))
        .equals("rows.rows.0", json!(["{x,y}", "101", "é".repeat(300), null]));
    let odd = app
        .get(format!("{tables}?table=odd%20%22name%3B%20--"))
        .acting_as(&viewer)
        .await;
    odd.assert_ok().assert_inertia().has_count("rows.rows", 0);

    for missing in ["nope", "pg_authid", "menus%20--"] {
        app.get(format!("{tables}?table={missing}"))
            .acting_as(&viewer)
            .await
            .assert_not_found();
    }
    app.get(format!("{tables}?table=menus"))
        .acting_as(&outsider)
        .await
        .assert_not_found();
    app.get(&tables).await.assert_redirect_to("/login");

    server.remove().await
}

#[laravel::test]
async fn owners_run_sql(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let owner = User::factory().create().await?;
    let (team, project) = server.dashboard_project(&app, &owner, "Shop").await?;
    let People {
        owner,
        viewer,
        outsider,
    } = people(&team, owner).await?;
    let sql = url(&team, &project, "sql");

    for (user, status) in [(&viewer, 403), (&outsider, 404)] {
        app.get(&sql).acting_as(user).await.assert_status(status);
        run(&app, &sql, user, "CREATE TABLE theirs (id int)")
            .await
            .assert_status(status);
    }

    let several = "CREATE TABLE notes (id int, body text);
        INSERT INTO notes SELECT g, 'n' FROM generate_series(1, 300) g;
        UPDATE notes SET body = 'm' WHERE id < 3 RETURNING id;
        SELECT 1 AS a, NULL AS a; SELECT * FROM notes ORDER BY id; SELECT * FROM theirs_not WHERE false";
    let failed = run(&app, &sql, &owner, several).await;
    failed.assert_ok().assert_inertia().equals("outputs", json!(null));
    assert!(failed.text().contains("theirs_not"));

    // None of it took effect, so it can run again without its mistake...
    let done = run(&app, &sql, &owner, several.rsplit_once(';').unwrap().0).await;
    done.assert_ok()
        .assert_inertia()
        .equals("error", json!(null))
        .equals("outputs.0", json!({ "affected": 0 }))
        .equals("outputs.1", json!({ "affected": 300 }))
        .equals(
            "outputs.2",
            json!({ "columns": ["id"], "rows": [["1"], ["2"]], "total": 2 }),
        )
        .equals(
            "outputs.3",
            json!({ "columns": ["a", "a"], "rows": [["1", null]], "total": 1 }),
        )
        .has_count("outputs.4.rows", 200)
        .equals("outputs.4.total", 300);

    // Blank lines at the start count too...
    let wrong = run(&app, &sql, &owner, "\n\nSELECT 1;\nSELECT nope").await;
    wrong
        .assert_inertia()
        .equals("error", "line 4: column \"nope\" does not exist");
    let commit = run(&app, &sql, &owner, "DROP TABLE notes; COMMIT").await;
    assert!(commit.text().contains("leave out BEGIN"));
    run(&app, &sql, &owner, "SELECT count(*) FROM notes")
        .await
        .assert_see("300");

    server.remove().await
}

#[laravel::test]
async fn large_results_are_cut_off(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let owner = User::factory().create().await?;
    let (team, project) = server.dashboard_project(&app, &owner, "Shop").await?;
    let sql = url(&team, &project, "sql");

    let huge = "SELECT repeat('x', 100000000) AS body; SELECT repeat('y', 3000) FROM generate_series(1, 100000), generate_series(1, 2) c";
    let page = run(&app, &sql, &owner, huge).await;
    page.assert_ok().assert_inertia().equals("outputs.1.total", 200_000);
    assert!(page.text().len() < 3_000_000, "{}", page.text().len());

    server.remove().await
}
