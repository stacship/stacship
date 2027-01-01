//! Accounts by a link from whoever runs the server, and from where the dashboard can be opened.

mod support;

use app::models::{Role, Team, User};
use laravel::mail::{self, Message};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use support::login;

const ADA: &str = "ada+stacship@example.com";
const PASSWORD: &str = "correct horse";

fn path(url: &str) -> String {
    let start = url.find("://").unwrap() + 3;
    url[start + url[start..].find('/').unwrap()..].to_owned()
}

fn with(settings: &[(&str, &str)]) -> Application {
    settings
        .iter()
        .fold(app::testing::configure(), |app, (name, value)| {
            app.with_env(*name, *value)
        })
        .create()
}

fn closed() -> Application {
    with(&[("SIGN_UPS_A_DAY", "0")])
}

#[laravel::test(app = closed)]
async fn whoever_runs_the_server_makes_the_first_account_with_a_link(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    app.command("accounts:invite Ada+StacShip@Example.com")
        .await
        .assert_successful()
        .assert_error_output_contains("7 days");
    let link = path(&app::services::sign_ups::link_for(ADA)?);
    app.get(&link).await.assert_inertia().equals("email", ADA);
    app.post(&link)
        .form([("name", "Ada"), ("password", "short")])
        .await
        .assert_invalid(&["password"]);
    // Only the address of the link counts...
    let form = [("name", "Ada"), ("password", PASSWORD), ("email", "eve@example.com")];
    app.post(&link).form(form).await.assert_redirect_to("/dashboard");

    let ada = User::query().first_or_fail().await?;
    assert_eq!((ada.email.as_str(), ada.email_verified_at.is_some()), (ADA, true));
    let team = Team::query().first_or_fail().await?;
    assert_eq!(team.role_of(&ada).await?, Some(Role::Owner));
    app.get(format!("/teams/{}/projects/create", team.slug))
        .acting_as(&ada)
        .await
        .assert_ok();
    mail.assert_nothing_sent();

    // It works once...
    app.post("/logout").await;
    app.get(&link).await.assert_redirect_to("/login");
    app.post(&link).form(form).await.assert_redirect_to("/login");
    assert_eq!(User::query().count().await?, 1);
    app.command(&format!("accounts:invite {ADA}")).await.assert_failed();

    Ok(())
}

#[laravel::test(app = closed)]
async fn a_link_cannot_be_changed_or_used_later(app: Application) -> laravel::Result<()> {
    let link = path(&app::services::sign_ups::link_for("ben@example.com")?);
    let form = [("name", "Eve"), ("password", PASSWORD)];
    for wrong in [
        link.replace("ben", "eve"),
        link.split('?').next().unwrap().to_owned(),
        link.replace("expires=1", "expires=2"),
    ] {
        app.get(&wrong).await.assert_forbidden();
        app.post(&wrong).form(form).await.assert_forbidden();
    }
    app.travel(8.days());
    app.post(&link).form(form).await.assert_forbidden();
    assert!(!User::query().exists().await?);

    Ok(())
}

fn only_from_two_networks() -> Application {
    with(&[
        ("DASHBOARD_ACCESS", "203.0.113.7, 2001:db8:1::/48"),
        ("TRUSTED_PROXIES", "127.0.0.1"),
    ])
}

#[laravel::test(app = only_from_two_networks)]
async fn the_dashboard_opens_only_from_the_addresses_in_the_settings(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = login(&user).await?;
    for (from, status) in [
        ("203.0.113.7", 200),
        ("2001:db8:1::5", 200),
        ("127.0.0.1", 200),
        ("203.0.113.8", 403),
        // Someone who claims to be the server is still who the proxy says...
        ("127.0.0.1, 203.0.113.8", 403),
        ("203.0.113.7, 198.51.100.1", 403),
    ] {
        for (page, is_user) in [("/login", false), ("/register", false), ("/account", true)] {
            let mut request = app.get(page).header("X-Forwarded-For", from);
            if is_user {
                request = request.acting_as(&user);
            }
            request.await.assert_status(status);
        }
        app.post("/login")
            .header("X-Forwarded-For", from)
            .form([("email", user.email.as_str()), ("password", "wrong")])
            .await
            .assert_status(if status == 200 { 302 } else { 403 });
        // Apps and the command line come from everywhere...
        app.get("/api/v1/projects")
            .header("X-Forwarded-For", from)
            .token(&token)
            .await
            .assert_ok();
        app.get("/up").header("X-Forwarded-For", from).await.assert_ok();
    }

    Ok(())
}

fn only_through_a_tunnel() -> Application {
    with(&[
        ("DASHBOARD_ACCESS", "local"),
        ("APP_URL", "https://stacship.example.com"),
        ("SIGN_UPS_A_DAY", "0"),
    ])
}

#[laravel::test(app = only_through_a_tunnel)]
async fn a_link_for_a_tunnel_says_how_to_open_it(app: Application) -> laravel::Result<()> {
    app.command("accounts:invite ada@example.com")
        .await
        .assert_successful()
        .assert_output_contains("ssh -N -L 8002:localhost:8002 root@stacship.example.com")
        .assert_output_contains("http://localhost:8002/welcome/");

    Ok(())
}

fn with_a_mistake() -> Application {
    with(&[("DASHBOARD_ACCESS", "203.0.113")])
}

#[laravel::test(app = with_a_mistake)]
async fn a_mistake_in_the_setting_closes_the_dashboard_and_is_told(app: Application) -> laravel::Result<()> {
    app.get("/login").await.assert_forbidden();
    app.command("server:check --only-show")
        .await
        .assert_output_contains("DASHBOARD_ACCESS has “203.0.113”");

    Ok(())
}

#[laravel::test]
async fn emails_can_be_tried_once_they_go_somewhere(app: Application) -> laravel::Result<()> {
    app.command("emails:test ada@example.com").await.assert_failed();

    Ok(())
}

fn with_a_mail_server() -> Application {
    with(&[("MAIL_MAILER", "smtp"), ("SMTP_HOST", "smtp.example.com")])
}

#[laravel::test(app = with_a_mail_server)]
async fn a_test_email_goes_out_at_once(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    app.command("emails:test ada@example.com").await.assert_successful();
    mail.assert_sent_to::<Message>("ada@example.com");

    Ok(())
}
