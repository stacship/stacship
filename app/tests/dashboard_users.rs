//! What a team does about the users of its app in the dashboard, and how a server reads the sign-in settings.

mod support;

use app::models::{Project, User};
use app::services::auth_settings::AuthSettings;
use laravel::mail;
use laravel::testing::TestRequest;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::Server;
use support::people::{ADA, PASSWORD, Shop, Team, refused, text};

const BEN: &str = "ben@example.com";

#[laravel::test]
async fn a_team_manages_the_users_of_its_app(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let team = Team::of(&shop.project).await?;
    let users = format!("{}/users", team.url);
    let session = shop.join(&mail, ADA).await;
    let ada = text(&session["user"], "id").to_owned();

    // Whoever isn't in the team doesn't learn that the project exists, and viewers only look...
    app.get(&users).await.assert_redirect_to("/login");
    app.get(&users).acting_as(&team.outsider).await.assert_not_found();
    let page = app.get(&users).acting_as(&team.viewer).await;
    page.assert_ok()
        .assert_inertia()
        .component("Projects/Users")
        .has_count("users", 1)
        .equals("users.0.email", ADA)
        .equals("users.0.has_password", true)
        .equals("total", 1);
    assert!(!page.text().contains("argon2"), "a password's hash is in the page");
    for (user, status) in [(&team.viewer, 403), (&team.outsider, 404)] {
        let one = format!("{users}/{ada}");
        let new = app.post(&users).json(json!({ "email": BEN })).acting_as(user).await;
        new.assert_status(status);
        let changed = app.put(&one).json(json!({ "blocked": true })).acting_as(user).await;
        changed.assert_status(status);
        app.delete(&one).acting_as(user).await.assert_status(status);
    }
    shop.user(&session).await.assert_ok();

    // Someone added here has no password until they choose one...
    let add = async |email: &str, role: &str| {
        let form = json!({ "email": email, "role": role });
        app.post(&users)
            .header("referer", &users)
            .form(form)
            .acting_as(&team.admin)
            .await
    };
    add("Ben@Example.com", "editor")
        .await
        .assert_redirect_to(&users)
        .assert_redirect_back_without_errors();
    for wrong in [(BEN, ""), ("nobody", ""), ("cy@example.com", "a b")] {
        add(wrong.0, wrong.1).await.assert_redirect_back_with_errors(&["user"]);
    }
    let shown = async |query: &str| {
        let page = app.get(format!("{users}?{query}")).acting_as(&team.admin).await;
        let page = page.assert_ok().assert_inertia();
        page.prop("users")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|user| text(user, "email").to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(shown("").await, [BEN, ADA]);
    assert_eq!(shown("search=BEN").await, [BEN]);
    assert_eq!(shown(&format!("search={ada}")).await, [ADA]);
    for nobody in ["search=%25", "search=_", "search=%27%20OR%201=1", "page=2"] {
        assert!(shown(nobody).await.is_empty(), "{nobody}");
    }
    assert_eq!(shown("page=0").await, [BEN, ADA]);

    // A role counts from the next request on, and blocking ends the session...
    let change = async |form: Value| {
        app.put(format!("{users}/{ada}"))
            .header("referer", &users)
            .form(form)
            .acting_as(&team.admin)
            .await
    };
    change(json!({ "role": "chef" }))
        .await
        .assert_redirect_back_without_errors();
    assert_eq!(shop.user(&session).await.json()["role"], "chef");
    change(json!({ "role": "no spaces" }))
        .await
        .assert_redirect_back_with_errors(&["user"]);
    change(json!({ "blocked": true }))
        .await
        .assert_redirect_back_without_errors();
    refused(&shop.user(&session).await, 401, "token_invalid");
    change(json!({ "blocked": false }))
        .await
        .assert_redirect_back_without_errors();
    shop.sign_in(ADA, PASSWORD).await.assert_ok();

    // What the project's own tables keep, stays...
    shop.sql(&format!("INSERT INTO receipts VALUES ('{ada}')")).await?;
    let delete = async || {
        app.delete(format!("{users}/{ada}"))
            .header("referer", &users)
            .acting_as(&team.admin)
            .await
    };
    delete().await.assert_redirect_back_with_errors(&["user"]);
    shop.sql("DELETE FROM receipts").await?;
    delete().await.assert_redirect_back_without_errors();
    assert_eq!(shown("").await, [BEN]);
    app.get(format!("{users}/nonsense"))
        .acting_as(&team.admin)
        .await
        .assert_status(405);

    server.remove().await
}

#[laravel::test]
async fn a_team_cannot_reach_the_users_of_another_project(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let team = Team::of(&other.project).await?;
    let session = shop.join(&mail, ADA).await;
    let ada = text(&session["user"], "id");

    let users = format!("{}/users", team.url);
    let page = app.get(format!("{users}?search={ada}")).acting_as(&team.admin).await;
    page.assert_ok()
        .assert_inertia()
        .has_count("users", 0)
        .equals("total", 0);
    // With an ID that they know from elsewhere...
    let one = format!("{users}/{ada}");
    let send = |request: TestRequest| request.header("referer", &users).acting_as(&team.admin);
    for form in [json!({ "blocked": true }), json!({ "role": "chef" })] {
        send(app.put(&one).form(form))
            .await
            .assert_redirect_back_with_errors(&["user"]);
    }
    send(app.delete(&one)).await.assert_redirect_back_with_errors(&["user"]);
    // ...or with this project's reference below their own team...
    let foreign = users.replace(&other.project.reference, &shop.project.reference);
    app.get(&foreign).acting_as(&team.admin).await.assert_not_found();
    let foreign = format!("{foreign}/sign-in");
    app.get(&foreign).acting_as(&team.admin).await.assert_not_found();
    app.post(format!("{foreign}/key"))
        .acting_as(&team.admin)
        .await
        .assert_not_found();

    let user = shop.user(&session).await;
    assert_eq!(
        (&user.json()["role"], user.json()["blocked"].as_bool()),
        (&json!("user"), Some(false))
    );

    server.remove().await
}

#[laravel::test]
async fn the_sign_in_settings_say_what_is_missing(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let settings: AuthSettings = serde_json::from_value(json!({
        "name": "Corner Shop",
        "sender": "Shop <hello@shop.test>",
        "sign_up": false,
        "redirect_urls": ["https://shop.test/welcome"],
        "google": ["1234.apps.googleusercontent.com"],
    }))?;
    Project::query()
        .filter(Project::id.eq(shop.project.id))
        .update()
        .auth_settings(settings)
        .await?;

    let answer = shop.ask("get", "/auth/settings", &shop.secret, None, Value::Null).await;
    answer.assert_ok();
    let answer = answer.json();
    assert_eq!(
        (&answer["name"], &answer["sign_up"], &answer["sender"]),
        (&json!("Corner Shop"), &json!(false), &Value::Null),
        "the sender isn't used without a key"
    );
    let google = &answer["providers"][0];
    assert!(text(google, "callback_url").ends_with("/api/v1/auth/callback/google"));
    let notes = answer["notes"].to_string();
    assert!(
        notes.contains("GOOGLE_CLIENT_SECRET") && notes.contains("Emails reach nobody"),
        "{notes}"
    );
    // Another project has its own, and a public key has none...
    let theirs = shop
        .ask("get", "/auth/settings", &other.secret, None, Value::Null)
        .await;
    assert_eq!(
        (&theirs.json()["name"], theirs.json()["notes"].as_array().map(Vec::len)),
        (&json!("Other"), Some(1))
    );
    // Tests write emails to the log, as a new server does.
    assert!(
        theirs.json()["notes"][0]
            .as_str()
            .unwrap()
            .starts_with("Emails reach nobody")
    );
    let public = shop.ask("get", "/auth/settings", &shop.public, None, Value::Null).await;
    refused(&public, 403, "scope_missing");

    let team = Team::of(&shop.project).await?;
    let url = format!("{}/users/sign-in", team.url);
    let page = app.get(&url).acting_as(&team.viewer).await;
    page.assert_ok()
        .assert_inertia()
        .component("Projects/SignIn")
        .equals("settings", answer);

    // The next key waits its turn, unless someone else may know the old one...
    let session = other.join(&mail, ADA).await;
    let team = Team::of(&other.project).await?;
    let url = format!("{}/users/sign-in", team.url);
    let replace = async |user: &User, at_once: bool| {
        app.post(format!("{url}/key"))
            .header("referer", &url)
            .form(json!({ "at_once": at_once }))
            .acting_as(user)
            .await
    };
    replace(&team.viewer, true).await.assert_forbidden();
    replace(&team.admin, false).await.assert_redirect_to(&url);
    other.user(&session).await.assert_ok();
    replace(&team.admin, true).await.assert_redirect_to(&url);
    refused(&other.user(&session).await, 401, "token_invalid");
    let refreshed = other.refresh(text(&session, "refresh_token")).await;
    refreshed.assert_ok();
    other.user(&refreshed.json()).await.assert_ok();

    server.remove().await
}
