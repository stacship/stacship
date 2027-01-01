//! The policies that the guide for coding agents teaches do what it says.

mod support;

use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::Server;
use support::people::Shop;

const GUIDE: &str = include_str!("../../crates/cli/src/guide/SKILL.md");
/// The `owner` that the guide describes.
const OWNER: &str = "owner uuid NOT NULL DEFAULT auth.uid() REFERENCES auth.users (id) ON DELETE CASCADE";

#[laravel::test]
async fn the_policies_of_the_guide_work(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Kitchen").await?;
    let (_, section) = GUIDE.split_once("### Which policies to write").unwrap();
    assert!(section.contains(&OWNER["owner ".len()..]));
    let policies = section.split("```").nth(1).unwrap().strip_prefix("sql").unwrap();
    let (_, trigger) = GUIDE.split_once("-- migrations/0003_delete_photos.sql").unwrap();
    let trigger = trigger.split("```").next().unwrap();
    let (_, shares) = GUIDE.split_once("-- migrations/0002_shares.sql").unwrap();
    let shares = shares.split("```").next().unwrap();
    let tables = format!(
        "CREATE TABLE members (kitchen_id int, user_id uuid REFERENCES auth.users (id));
         CREATE TABLE recipes (title text PRIMARY KEY, id uuid UNIQUE DEFAULT gen_random_uuid(), kitchen_id int, published boolean NOT NULL DEFAULT false,
             photo uuid REFERENCES storage.files (id) ON DELETE SET NULL, {OWNER});"
    );
    server
        .connections
        .open(&shop.project)?
        .run_as_owner(async |tx| {
            tx.query(laravel::db::AssertSqlSafe(tables + policies + trigger + shares))
                .unprepared()
                .await
                .map(drop)
        })
        .await?;

    let mut tokens = Vec::new();
    for (name, role) in [
        ("owner", "user"),
        ("member", "user"),
        ("editor", "editor"),
        ("stranger", "user"),
    ] {
        let email = format!("{name}@example.com");
        let password = support::people::PASSWORD;
        let new = json!({ "email": email, "password": password, "role": role });
        shop.manage("post", "", new).await.assert_created();
        let session = shop.sign_in(&email, password).await.json();
        tokens.push(session["access_token"].as_str().unwrap().to_owned());
    }
    let [owner, member, editor, stranger] = &tokens[..] else {
        unreachable!()
    };
    let ask = |method: &'static str, query: &'static str, token: Option<&str>, body: Value| {
        let (shop, token) = (&shop, token.map(str::to_owned));
        async move {
            shop.ask(
                method,
                &format!("/data/recipes{query}"),
                &shop.public,
                token.as_deref(),
                body,
            )
            .await
        }
    };
    for (title, published) in [("Soup", false), ("Bread", true)] {
        let new = json!({ "title": title, "kitchen_id": 1, "published": published });
        ask("post", "", Some(owner), new).await.assert_created();
    }
    shop.sql(
        "INSERT INTO members SELECT 1, id FROM auth.users WHERE email = 'member@example.com';
         INSERT INTO storage.files (id, version, bucket, path, owner, size, type)
             SELECT gen_random_uuid(), gen_random_uuid(), 'photos', 'soup.png', id, 1, 'image/png'
             FROM auth.users WHERE email = 'owner@example.com';
         UPDATE recipes SET photo = (SELECT id FROM storage.files) WHERE title = 'Soup'",
    )
    .await?;

    let titles = async |token: Option<&str>| {
        let rows = ask("get", "?select=title&order=title", token, Value::Null).await.json();
        let rows = rows["data"].as_array().unwrap().clone();
        rows.iter()
            .map(|row| row["title"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let reads_all = [("owner", owner), ("member", member), ("editor", editor)];
    for (name, token) in reads_all {
        assert_eq!(titles(Some(token)).await, ["Bread", "Soup"], "{name}");
    }
    assert_eq!(titles(Some(stranger)).await, ["Bread"]);
    assert_eq!(titles(None).await, ["Bread"]);

    // Only the owner and editors change a recipe, and nobody makes one in someone else's name...
    for (token, changed) in [(member, 0), (stranger, 0), (editor, 1), (owner, 1)] {
        let answer = ask("patch", "?title=eq.Soup", Some(token), json!({ "kitchen_id": 1 })).await;
        assert_eq!(answer.json()["affected"], changed);
    }
    // Sharing by address, which only the owner can do...
    let soup = shop.text("SELECT id::text FROM recipes WHERE title = 'Soup'").await?;
    let share = json!({ "recipe_id": soup, "email": "stranger@example.com" });
    let shares = async |method, query: &str, token: &String, body| {
        shop.ask(method, &format!("/data/shares{query}"), &shop.public, Some(token), body)
            .await
    };
    shares("post", "", stranger, share.clone()).await.assert_forbidden();
    shares("post", "", member, share.clone()).await.assert_forbidden();
    shares("post", "", owner, share).await.assert_created();
    assert_eq!(titles(Some(stranger)).await, ["Bread", "Soup"]);
    let mine = shares("get", "", stranger, Value::Null).await.json();
    assert_eq!(mine["data"], json!([]), "who else sees it");
    let query = "?email=eq.stranger@example.com";
    shares("delete", query, owner, Value::Null).await.assert_ok();
    assert_eq!(titles(Some(stranger)).await, ["Bread"]);

    let owner_id = shop
        .text("SELECT id::text FROM auth.users WHERE email = 'owner@example.com'")
        .await?;
    let forged = json!({ "title": "Cake", "owner": owner_id });
    ask("post", "", Some(stranger), forged).await.assert_forbidden();

    let seen = async |email: &str| {
        let id = shop
            .text(&format!("SELECT id::text FROM auth.users WHERE email = '{email}'"))
            .await?;
        let sql = json!({ "sql": "SELECT path FROM storage.files", "as": id });
        let answer = app.post("/api/v1/sql").token(&shop.secret).json(sql).await;
        Ok::<_, laravel::Error>(answer.json()["results"][0]["rows"].as_array().map(Vec::len))
    };
    assert_eq!(
        seen("member@example.com").await?,
        Some(1),
        "a photo of a recipe they can see"
    );
    assert_eq!(seen("stranger@example.com").await?, Some(0));

    // Someone who knows the ID of a hidden photo doesn't see it through a recipe of their own...
    let photo = shop.text("SELECT id::text FROM storage.files").await?;
    let trap = json!({ "title": "Trap", "photo": photo });
    ask("post", "", Some(stranger), trap).await.assert_created();
    assert_eq!(seen("stranger@example.com").await?, Some(0));
    ask("delete", "?title=eq.Trap", Some(stranger), Value::Null)
        .await
        .assert_ok();
    assert_eq!(
        seen("owner@example.com").await?,
        Some(1),
        "nor deletes it with that recipe"
    );

    // Without policies, as when a user is deleted, the same holds. The owner's photo goes with the recipe...
    let id = shop
        .text("SELECT id::text FROM auth.users WHERE email = 'stranger@example.com'")
        .await?;
    let trap = json!({ "title": "Trap", "photo": photo });
    ask("post", "", Some(stranger), trap).await.assert_created();
    shop.manage("delete", &format!("/{id}"), Value::Null).await.assert_ok();
    assert_eq!(shop.text("SELECT count(*)::text FROM storage.files").await?, "1");
    let id = shop
        .text("SELECT id::text FROM auth.users WHERE email = 'owner@example.com'")
        .await?;
    shop.manage("delete", &format!("/{id}"), Value::Null).await.assert_ok();
    assert_eq!(shop.text("SELECT count(*)::text FROM storage.files").await?, "0");

    server.remove().await
}
