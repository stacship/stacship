//! Nothing has a limit but what the settings of the server say.

mod support;

use app::mail::TeamInvitation;
use app::models::{Invitation, Role, Team, User};
use app::services::limits::{self, Used};
use app::services::plans::TeamPlan;
use app::services::{projects, teams};
use laravel::db;
use laravel::mail;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow;
use serde_json::{Value, json};
use support::{login, openapi, ready_project};

fn with_limits() -> Application {
    app::testing::configure()
        .with_env("LIMIT_PROJECTS", "3")
        .with_env("LIMIT_FILES_MB", "250")
        .with_env("LIMIT_REQUESTS", "7")
        .create()
}

#[laravel::test]
async fn nothing_has_a_limit(app: Application) -> laravel::Result<()> {
    let _workflows = workflow::fake();
    let (owner, project) = ready_project("Mine").await?;
    let team = Team::find_or_fail(project.team_id).await?;
    for _ in 0..9 {
        projects::create(&team, "More").await?;
    }
    assert_eq!(limits::projects(&team).await?, Used::new(10, None));

    let path = format!("/api/v1/projects/{}/usage", project.reference);
    let answer = app.get(path).token(&login(&owner).await?).await;
    openapi::check(&answer, "get", "/projects/{project}/usage");
    let usage = answer.json();
    assert_eq!((&usage["plan"], &usage["until"]), (&Value::Null, &Value::Null));
    for name in ["database", "files", "computing"] {
        assert_eq!(usage[name]["limit"], Value::Null, "{name}");
        assert_eq!(usage[name]["percent"], Value::Null, "{name}");
    }
    assert_eq!(usage["requests"]["limit_a_second"], Value::Null);
    for page in [
        format!("/teams/{}/usage", team.slug),
        format!("/teams/{}/projects/{}/usage", team.slug, project.reference),
        format!("/teams/{}/projects/{}/files", team.slug, project.reference),
    ] {
        app.get(page).acting_as(&owner).await.assert_ok();
    }

    assert_eq!(TeamPlan::of(&team).await?.plan, None);
    app.get("/").await.assert_redirect_to("/dashboard");
    for page in ["/plans", "/contact", "/terms"] {
        app.get(page).await.assert_not_found();
    }

    Ok(())
}

#[laravel::test(app = with_limits)]
async fn the_servers_settings_decide(_app: Application) -> laravel::Result<()> {
    let _workflows = workflow::fake();
    let owner = User::factory().create().await?;
    let (one, two) = (teams::create(&owner, "One").await?, teams::create(&owner, "Two").await?);
    for team in [&one, &two] {
        for _ in 0..3 {
            projects::create(team, "Shop").await?;
        }
        let error = projects::create(team, "Too many").await.unwrap_err().to_string();
        assert!(
            error.contains("already has 3 projects") && !error.contains("plan"),
            "{error}"
        );
    }
    let limits = TeamPlan::of(&one).await?.limits;
    assert_eq!(
        (limits.files, limits.requests, limits.database),
        (Some(250_000_000), Some(7), None)
    );

    Ok(())
}

fn closed() -> Application {
    app::testing::configure().with_env("SIGN_UPS_A_DAY", "0").create()
}

/// Everyone here was let in by someone, so the link is enough, and no email has to arrive.
#[laravel::test(app = closed)]
async fn an_invited_person_makes_an_account_with_the_link_alone(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let owner = User::factory().create().await?;
    let team = teams::create(&owner, "Acme").await?;
    app.post(format!("/teams/{}/invitations", team.slug))
        .form([("email", "ben@example.com"), ("role", "viewer")])
        .acting_as(&owner)
        .await
        .assert_redirect();
    app.post("/logout").await;
    let url = mail.queued::<TeamInvitation>()[0].mailable().url.clone();
    let start = url.find("://").unwrap() + 3;
    let link = url[start + url[start..].find('/').unwrap()..].to_owned();
    app.get(&link)
        .await
        .assert_inertia()
        .equals("email", "ben@example.com")
        .equals("team", "Acme");

    // Without the link, neither the address nor a changed link helps...
    let form = json!({ "name": "Ben", "email": "ben@example.com", "password": "correct horse" });
    let start = link.split('?').next().unwrap();
    app.post(start).json(form.clone()).await.assert_forbidden();
    app.post(&link)
        .json(form.clone())
        .await
        .assert_redirect_to(format!("/teams/{}/projects", team.slug));
    let ben = User::first_where(User::email.eq("ben@example.com")).await?.unwrap();
    assert!(ben.email_verified_at.is_some());
    assert_eq!(team.role_of(&ben).await?, Some(Role::Viewer));
    assert_eq!(
        Team::query().count().await?,
        1,
        "they came to join a team, not to start one"
    );
    let mut entries = Vec::<String>::new();
    for entry in db::query!("SELECT action FROM activity WHERE actor_email = 'ben@example.com' ORDER BY id")
        .select()
        .await?
    {
        entries.push(entry.try_get("action")?);
    }
    assert_eq!(entries, ["account.created", "member.joined", "account.logged_in"]);

    app.post("/logout").await;
    app.get(&link).await.assert_not_found();
    app.post(&link).json(form).await.assert_not_found();

    Ok(())
}

#[laravel::test(app = closed)]
async fn someone_with_an_account_logs_in_before_they_join(app: Application) -> laravel::Result<()> {
    let _mail = mail::fake();
    let owner = User::factory().create().await?;
    let team = teams::create(&owner, "Acme").await?;
    let ben = User::factory().create().await?;
    teams::invite(&team, &owner, &ben.email, Role::Admin).await?;
    let invitation = Invitation::query().first_or_fail().await?;
    let path = |url: String| url[url.find("/join").or(url.find("/invitations")).unwrap()..].to_owned();
    let link = path(teams::invitation_url(&invitation)?);
    let page = path(teams::page_of_invitation(&invitation)?);

    // The link doesn't choose a new password for an account that is there...
    app.post(&link)
        .json(json!({ "name": "Eve", "password": "correct horse" }))
        .await
        .assert_redirect_to(&page);
    app.get(&link).await.assert_redirect_to(&page);
    app.get(&page).await.assert_redirect_to("/login");
    app.get(&link).acting_as(&ben).await.assert_redirect_to(&page);
    app.post(&page).acting_as(&ben).await.assert_redirect();
    assert_eq!(team.role_of(&ben).await?, Some(Role::Admin));

    // Nor does an old one...
    teams::invite(&team, &owner, "late@example.com", Role::Viewer).await?;
    let invitation = Invitation::query().first_or_fail().await?;
    let link = path(teams::invitation_url(&invitation)?);
    app.travel(8.days());
    app.post("/logout").await;
    app.post(&link)
        .json(json!({ "name": "Late", "password": "correct horse" }))
        .await;
    assert!(
        !User::query()
            .filter(User::email.eq("late@example.com"))
            .exists()
            .await?
    );

    Ok(())
}
