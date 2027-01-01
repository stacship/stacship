//! New accounts, and how many there can be.

use app::models::{Invitation, Role, Team, User};
use app::services::teams;
use laravel::db;
use laravel::mail;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

/// Requests come through a proxy, so that a test can choose the visitor's address.
fn with_visitors() -> Application {
    app::testing::configure()
        .with_env("TRUSTED_PROXIES", "127.0.0.1")
        .create()
}

fn with_room_for_three() -> Application {
    app::testing::configure()
        .with_env("SIGN_UPS_A_DAY", "3")
        .with_env("TRUSTED_PROXIES", "127.0.0.1")
        .create()
}

async fn sign_up(app: &Application, from: &str, email: &str) -> TestResponse {
    app.post("/register")
        .header("X-Forwarded-For", from)
        .json(json!({ "name": "Ada", "email": email, "password": "correct horse" }))
        .await
}

#[laravel::test(app = with_visitors)]
async fn one_network_gets_only_some_accounts(app: Application) -> laravel::Result<()> {
    let _mail = mail::fake();
    // Whoever has an IPv6 address has the whole network behind it...
    for number in 1..=5 {
        let (from, email) = (format!("2001:db8:1:1::{number}"), format!("{number}@example.com"));
        sign_up(&app, &from, &email).await.assert_redirect_to("/dashboard");
        app.post("/logout").await;
    }
    sign_up(&app, "2001:db8:1:1:ffff::1", "six@example.com")
        .await
        .assert_invalid(&["robot_check"])
        .assert_see("Try again in 12 minutes.");
    sign_up(&app, "2001:db8:1:2::1", "six@example.com")
        .await
        .assert_redirect_to("/dashboard");

    Ok(())
}

#[laravel::test(app = with_room_for_three)]
async fn a_day_has_only_so_much_room(app: Application) -> laravel::Result<()> {
    let _mail = mail::fake();
    for number in 1..=3 {
        let (from, email) = (format!("192.0.2.{number}"), format!("{number}@example.com"));
        sign_up(&app, &from, &email).await.assert_redirect_to("/dashboard");
        app.post("/logout").await;
    }
    app.get("/register").await.assert_inertia().equals("is_full", true);
    sign_up(&app, "192.0.2.4", "ada@example.com")
        .await
        .assert_invalid(&["email"]);
    assert!(!User::query().filter(User::email.eq("ada@example.com")).exists().await?);

    app.travel(25.hours());
    app.get("/register").await.assert_inertia().equals("is_full", false);
    sign_up(&app, "192.0.2.4", "ada@example.com")
        .await
        .assert_redirect_to("/dashboard");

    Ok(())
}

#[laravel::test(app = with_room_for_three)]
async fn colleagues_always_find_room_but_not_those_of_a_new_team(app: Application) -> laravel::Result<()> {
    let _mail = mail::fake();
    let owner = User::factory().create().await?;
    let (old, new) = (teams::create(&owner, "Old").await?, teams::create(&owner, "New").await?);
    let old_id = old.id;
    db::query!("UPDATE teams SET created_at = created_at - interval '8 days' WHERE id = {old_id}")
        .update()
        .await?;
    User::factory().count(3).create().await?;
    let invite = async |team: &Team, email: &str| {
        create!(Invitation {
            team,
            email,
            role: Role::Viewer,
            expires_at: laravel::now() + 7.days()
        })
        .await
    };
    invite(&old, "colleague@example.com").await?;
    invite(&new, "robot@example.com").await?;
    sign_up(&app, "192.0.2.1", "robot@example.com")
        .await
        .assert_invalid(&["email"]);
    sign_up(&app, "192.0.2.2", "colleague@example.com")
        .await
        .assert_redirect_to("/dashboard");

    Ok(())
}
