//! People's own accounts: confirming their address, the second factor, changing and deleting them.

mod support;

use app::mail::{AccountChanged, ConfirmNewAddress};
use app::models::{Invitation, Membership, Project, Role, Team, User};
use app::services::{projects, teams};
use laravel::auth::{MustVerifyEmail, PersonalAccessToken, TwoFactorCredentials, VerificationEmail};
use laravel::mail;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow;
use serde_json::{Value, json};
use support::{login, openapi};

/// Of `User::factory()`.
const PASSWORD: &str = "password";
const NEW_PASSWORD: &str = "correct horse";
const SECOND_FACTOR: &str = "/account/second-factor";

/// The address without its host, as a browser requests it.
fn path(url: &str) -> String {
    let start = url.find("://").unwrap() + 3;
    url[start + url[start..].find('/').unwrap()..].to_owned()
}

async fn log_in(app: &Application, email: &str, password: &str) -> TestResponse {
    app.post("/login")
        .form([("email", email), ("password", password)])
        .await
}

fn with_own_source() -> Application {
    app::testing::configure()
        .with_env("SOURCE_URL", "https://git.example.com/our-stacship")
        .create()
}

/// The AGPL asks to offer the source to whoever uses StacShip over a network, also of a changed version.
#[laravel::test]
async fn people_can_find_the_source(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    app.get("/account")
        .acting_as(&user)
        .await
        .assert_inertia()
        .equals("source", "https://github.com/stacship/stacship");

    Ok(())
}

#[laravel::test(app = with_own_source)]
async fn a_changed_stacship_shows_its_own_source(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    app.get("/account")
        .acting_as(&user)
        .await
        .assert_inertia()
        .equals("source", "https://git.example.com/our-stacship");

    Ok(())
}

#[laravel::test]
async fn nobody_makes_a_project_before_confirming_their_address(app: Application) -> laravel::Result<()> {
    let _workflows = workflow::fake();
    let mail = mail::fake();
    let form = json!({ "name": "Ada", "email": "ada@example.com", "password": NEW_PASSWORD });
    app.post("/register").json(form).await.assert_redirect_to("/dashboard");
    let ada = User::first_where(User::email.eq("ada@example.com")).await?.unwrap();
    let team = Team::query().first_or_fail().await?;
    let token = login(&ada).await?;

    let projects = format!("/teams/{}/projects", team.slug);
    app.get(&projects)
        .acting_as(&ada)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("user.confirmed", false);
    let in_browser = async |user: &User| {
        let form = json!({ "name": "Shop" });
        app.post(&projects).json(form).acting_as(user).await
    };
    let in_terminal = async || {
        let response = app
            .post("/api/v1/projects")
            .json(json!({ "name": "Shop" }))
            .token(&token)
            .await;
        openapi::check(&response, "post", "/projects");
        response
    };
    in_browser(&ada).await.assert_forbidden();
    app.get(format!("{projects}/create"))
        .acting_as(&ada)
        .await
        .assert_redirect_to("/verify-email");
    assert_eq!(openapi::error(&in_terminal().await).0, "email_not_confirmed");
    // Our emails can't be used to write to strangers either...
    app.post(format!("/teams/{}/invitations", team.slug))
        .json(json!({ "email": "stranger@example.com", "role": "viewer" }))
        .acting_as(&ada)
        .await
        .assert_forbidden();
    // And whoever signed up with someone else's address can't lock them out...
    app.post(SECOND_FACTOR)
        .json(json!({ "current_password": NEW_PASSWORD }))
        .acting_as(&ada)
        .await
        .assert_forbidden();
    assert_eq!(Project::query().count().await? + Invitation::query().count().await?, 0);

    app.get("/verify-email")
        .acting_as(&ada)
        .await
        .assert_inertia()
        .component("Auth/VerifyEmail")
        .equals("email", "ada@example.com");
    app.post("/verify-email").acting_as(&ada).await.assert_redirect();
    let links = mail.queued::<VerificationEmail>();
    assert_eq!(links.len(), 2);
    let link = path(&links[0].mailable().url);
    // Only for whoever it's for, and only as it was sent...
    let other = User::factory().unverified().create().await?;
    for (address, user) in [(link.clone(), &other), (format!("{link}0"), &ada)] {
        app.get(&address)
            .acting_as(user)
            .await
            .assert_redirect_to("/verify-email");
        assert!(!user.fresh().await?.unwrap().has_verified_email());
    }
    app.get(&link).acting_as(&ada).await.assert_redirect_to("/dashboard");
    let ada = ada.fresh().await?.unwrap();
    assert!(ada.has_verified_email());

    in_browser(&ada).await.assert_redirect();
    in_terminal().await.assert_created();

    Ok(())
}

#[laravel::test]
async fn a_second_factor_is_asked_after_the_password(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = User::factory().create().await?;

    // It starts with the password, and only counts after a right code...
    let start = async |password: &str| {
        app.post(SECOND_FACTOR)
            .json(json!({ "current_password": password }))
            .acting_as(&user)
            .await
    };
    start("wrong").await.assert_invalid(&["current_password"]);
    let started = start(PASSWORD).await;
    started.assert_redirect_to(SECOND_FACTOR);
    let page = app
        .get(SECOND_FACTOR)
        .acting_as(&user)
        .with_cookies_from(&started)
        .await;
    let page = page.assert_inertia();
    assert!(page.prop("setup.qr_code").unwrap().as_str().unwrap().contains("<svg"));
    log_in(&app, &user.email, PASSWORD)
        .await
        .assert_redirect_to("/dashboard");
    let confirm = async |code: &str| {
        app.put(SECOND_FACTOR)
            .json(json!({ "code": code }))
            .acting_as(&user)
            .with_cookies_from(&started)
            .await
    };
    confirm("000000").await.assert_invalid(&["code"]);
    let confirmed = confirm(&started.two_factor_code()).await;
    let user = user.fresh().await?.unwrap();
    let codes: Vec<String> = user
        .two_factor
        .as_ref()
        .unwrap()
        .recovery_codes()
        .iter()
        .map(ToString::to_string)
        .collect();
    confirmed
        .assert_ok()
        .assert_inertia()
        .component("Account/SecondFactor")
        .equals("codes_left", codes.len());
    assert!(confirmed.text().contains(&codes[0]));
    // Shown once...
    let later = app
        .get(SECOND_FACTOR)
        .acting_as(&user)
        .with_cookies_from(&confirmed)
        .await;
    assert!(!later.assert_ok().text().contains(&codes[0]));

    // The password alone isn't enough any more, and a recovery code works once...
    let asked = log_in(&app, &user.email, PASSWORD).await;
    asked.assert_redirect_to("/two-factor-challenge").assert_guest();
    let answer = async |asked: &TestResponse, code: &str| {
        app.post("/two-factor-challenge")
            .json(json!({ "code": code }))
            .with_cookies_from(asked)
            .await
    };
    app.get("/two-factor-challenge")
        .with_cookies_from(&asked)
        .await
        .assert_inertia()
        .component("Auth/TwoFactorChallenge");
    answer(&asked, "123").await.assert_invalid(&["code"]).assert_guest();
    answer(&asked, &codes[0]).await.assert_authenticated_as(&user);
    let asked = log_in(&app, &user.email, PASSWORD).await;
    answer(&asked, &codes[0]).await.assert_invalid(&["code"]);
    // Nobody gets there without the password...
    app.get("/two-factor-challenge").await.assert_redirect_to("/login");

    let user = user.fresh().await?.unwrap();
    let change = async |method: &str, password: &str| {
        let request = match method {
            "patch" => app.patch(SECOND_FACTOR),
            _ => app.delete(SECOND_FACTOR),
        };
        let user = User::find_or_fail(user.id).await.unwrap();
        request
            .json(json!({ "current_password": password }))
            .acting_as(&user)
            .await
    };
    change("patch", "wrong").await.assert_invalid(&["current_password"]);
    assert!(!change("patch", PASSWORD).await.assert_ok().text().contains(&codes[1]));
    let asked = log_in(&app, &user.email, PASSWORD).await;
    answer(&asked, &codes[1]).await.assert_invalid(&["code"]);

    change("delete", "wrong").await.assert_invalid(&["current_password"]);
    change("delete", PASSWORD).await.assert_redirect_to(SECOND_FACTOR);
    log_in(&app, &user.email, PASSWORD).await.assert_authenticated_as(&user);
    let notes = mail.queued::<AccountChanged>();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].has_to(&user.email) && notes[0].mailable().title.contains("turned off"));

    Ok(())
}

#[laravel::test]
async fn a_reset_password_does_not_get_around_the_second_factor(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let credentials = TwoFactorCredentials::generate()?;
    let user = create!(User::factory() { two_factor: &credentials }).await?;
    app.post("/forgot-password")
        .form([("email", user.email.as_str())])
        .await;
    let token = mail.queued::<laravel::auth::ResetPasswordEmail>()[0]
        .mailable()
        .token
        .clone();
    app.post("/reset-password")
        .form([
            ("token", token.as_str()),
            ("email", user.email.as_str()),
            ("password", NEW_PASSWORD),
        ])
        .await
        .assert_redirect_to("/login");

    log_in(&app, &user.email, NEW_PASSWORD)
        .await
        .assert_redirect_to("/two-factor-challenge")
        .assert_guest();

    Ok(())
}

#[laravel::test]
async fn an_address_changes_when_its_link_is_opened(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create!(User::factory() { email: "old@example.com" }).await?;
    let taken = create!(User::factory() { email: "taken@example.com" }).await?;
    let ask = async |email: &str, password: &str| {
        app.put("/account/email")
            .json(json!({ "email": email, "current_password": password }))
            .acting_as(&user)
            .await
    };

    ask("new@example.com", "wrong")
        .await
        .assert_invalid(&["current_password"]);
    ask("taken@example.com", PASSWORD).await.assert_invalid(&["email"]);
    ask("New@Example.com", PASSWORD).await.assert_redirect();
    ask("other@example.com", PASSWORD).await.assert_redirect();
    let address = async || Ok::<_, laravel::Error>(user.fresh().await?.unwrap().email);
    assert_eq!(address().await?, "old@example.com");
    let links: Vec<_> = mail
        .queued::<ConfirmNewAddress>()
        .iter()
        .map(|sent| path(&sent.mailable().url))
        .collect();
    assert_eq!(links.len(), 2);

    // Someone else who gets hold of the link can't use it, and nobody can write their own...
    app.get(&links[0])
        .acting_as(&taken)
        .await
        .assert_redirect_to("/account");
    app.get(links[0].replace("new%40", "evil%40"))
        .acting_as(&user)
        .await
        .assert_forbidden();
    assert_eq!(address().await?, "old@example.com");
    assert_eq!(taken.fresh().await?.unwrap().email, "taken@example.com");

    app.get(&links[0]).acting_as(&user).await.assert_redirect_to("/account");
    assert_eq!(address().await?, "new@example.com");
    // The old address hears of it, and the other link was for the old address...
    let notes = mail.queued::<AccountChanged>();
    assert!(notes[0].has_to("old@example.com"));
    let user = user.fresh().await?.unwrap();
    app.get(&links[1]).acting_as(&user).await.assert_redirect_to("/account");
    assert_eq!(user.fresh().await?.unwrap().email, "new@example.com");

    app.put("/account/email")
        .json(json!({ "email": "late@example.com", "current_password": PASSWORD }))
        .acting_as(&user)
        .await;
    let link = path(&mail.queued::<ConfirmNewAddress>()[2].mailable().url);
    app.travel(61.minutes());
    app.get(&link).acting_as(&user).await.assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn a_new_password_logs_everyone_else_out(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = User::factory().create().await?;
    login(&user).await?;
    let (here, there) = (
        log_in(&app, &user.email, PASSWORD).await,
        log_in(&app, &user.email, PASSWORD).await,
    );
    let change = async |current: &str, new: &str| {
        app.put("/account/password")
            .json(json!({ "current_password": current, "password": new }))
            .with_cookies_from(&here)
            .await
    };

    change("wrong", NEW_PASSWORD)
        .await
        .assert_invalid(&["current_password"]);
    change(PASSWORD, "short").await.assert_invalid(&["password"]);
    let changed = change(PASSWORD, NEW_PASSWORD).await;
    changed.assert_redirect();
    app.get("/account").with_cookies_from(&changed).await.assert_ok();
    app.get("/account")
        .with_cookies_from(&there)
        .await
        .assert_redirect_to("/login");
    assert!(PersonalAccessToken::of(&user).await?.is_empty());
    log_in(&app, &user.email, PASSWORD).await.assert_invalid(&["email"]);
    assert!(mail.queued::<AccountChanged>()[0].has_to(&user.email));

    Ok(())
}

#[laravel::test]
async fn an_account_is_deleted_once_nothing_needs_it(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let friend = User::factory().create().await?;
    let own = teams::create(&user, "Own").await?;
    let shared = teams::create(&user, "Shared").await?;
    let guest = teams::create(&friend, "Guest").await?;
    let join = async |team: &Team, user: &User, role: Role| create!(Membership { team, user, role }).await;
    let friends = join(&shared, &friend, Role::Admin).await?;
    join(&guest, &user, Role::Viewer).await?;
    let project = {
        let _workflows = workflow::fake();
        projects::create(&own, "Shop").await?
    };
    let token = login(&user).await?;
    let delete = async |password: &str| {
        app.delete("/account")
            .json(json!({ "current_password": password }))
            .acting_as(&user)
            .await
    };

    delete("wrong").await.assert_invalid(&["current_password"]);
    // A team with a project or with others needs an owner...
    delete(PASSWORD).await.assert_invalid(&["account"]);
    project.delete().await?;
    delete(PASSWORD).await.assert_invalid(&["account"]);
    assert_eq!(Team::query().count().await?, 3);
    teams::change_role(&friends, Role::Owner).await?;
    let deleted = delete(PASSWORD).await;
    deleted.assert_redirect_to("/").assert_guest();

    assert!(user.fresh().await?.is_none());
    let mut left = Team::query().pluck(Team::name).await?;
    left.sort();
    assert_eq!(left, ["Guest", "Shared"]);
    assert_eq!(Membership::query().count().await?, 2);
    let answer = app.get("/api/v1/projects").token(&token).await;
    assert_eq!(openapi::error(&answer).0, "key_invalid");

    Ok(())
}

#[laravel::test]
async fn a_person_sees_only_their_own_account(app: Application) -> laravel::Result<()> {
    let (user, other) = (User::factory().create().await?, User::factory().create().await?);
    for (user, name) in [(&user, "Ada"), (&other, "Ben")] {
        app.put("/account")
            .json(json!({ "name": name }))
            .acting_as(user)
            .await
            .assert_redirect();
    }

    app.get("/account").await.assert_redirect_to("/login");
    let user = user.fresh().await?.unwrap();
    assert_eq!(user.name, "Ada");
    let page = app.get("/account").acting_as(&user).await;
    let page = page.assert_inertia();
    page.component("Account/Show").has_count("activity", 1);
    let summary = page.prop("activity.0.summary").and_then(Value::as_str).unwrap();
    assert!(summary.contains("Ada"), "{summary}");

    Ok(())
}
