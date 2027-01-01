//! What `stacship login` gives a computer, and what it doesn't.

mod support;

use app::models::{DeployStatus, KeyKind, Membership, Project, Role, Scope, Team, User};
use app::services::{api_keys, projects, teams};
use laravel::auth::PersonalAccessToken;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow;
use serde_json::{Value, json};
use support::openapi;

async fn project(owner: &User, name: &str) -> laravel::Result<(Team, Project)> {
    let _workflows = workflow::fake();
    let team = teams::create(owner, name).await?;
    let project = projects::create(&team, name).await?;

    Ok((team, project))
}

async fn start(app: &Application) -> Value {
    let response = app.post("/api/v1/login").json(json!({ "name": "laptop" })).await;
    openapi::check(&response, "post", "/login");
    response.assert_created();

    response.json()
}

async fn finish(app: &Application, login: &Value) -> TestResponse {
    let response = app
        .post("/api/v1/login/finish")
        .json(json!({ "secret": login["secret"] }))
        .await;
    openapi::check(&response, "post", "/login/finish");

    response
}

async fn decide(app: &Application, user: &User, login: &Value, approve: bool) -> TestResponse {
    app.post("/cli")
        .json(json!({ "code": login["code"], "approve": approve }))
        .acting_as(user)
        .await
}

async fn sign_in(app: &Application, user: &User) -> String {
    let login = start(app).await;
    decide(app, user, &login, true).await.assert_redirect();

    finish(app, &login).await.json()["token"].as_str().unwrap().to_owned()
}

#[laravel::test]
async fn a_person_signs_in_the_command_line(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (team, project) = project(&owner, "Shop").await?;
    let login = start(&app).await;
    let code = login["code"].as_str().unwrap();

    assert_eq!(finish(&app, &login).await.json(), json!({ "status": "waiting" }));
    // The secret stays in the terminal, and the code works however it's typed...
    let typed = code.to_lowercase().replace('-', "");
    let page = app.get(format!("/cli?code={typed}")).acting_as(&owner).await;
    page.assert_ok()
        .assert_see(code)
        .assert_see("laptop")
        .assert_dont_see(login["secret"].as_str().unwrap());
    assert!(login["url"].as_str().unwrap().ends_with(&format!("/cli?code={code}")));

    decide(&app, &owner, &login, true).await.assert_redirect();
    let approved = finish(&app, &login).await.json();
    let token = approved["token"].as_str().unwrap();
    assert!(token.starts_with("stacship_login_"));
    // Only once...
    assert_eq!(openapi::error(&finish(&app, &login).await).0, "login_expired");

    let listed = app.get("/api/v1/projects").token(token).await;
    openapi::check(&listed, "get", "/projects");
    let expected = json!({
        "slug": team.slug,
        "name": "Shop",
        "role": "owner",
        "projects": [{ "reference": project.reference, "name": "Shop", "status": "provisioning" }],
    });
    assert_eq!(listed.json(), json!({ "teams": [expected] }));

    let out = app.delete("/api/v1/login").token(token).await;
    openapi::check(&out, "delete", "/login");
    let after = app.get("/api/v1/projects").token(token).await;
    openapi::check(&after, "get", "/projects");
    assert_eq!(openapi::error(&after).0, "key_invalid");

    Ok(())
}

#[laravel::test]
async fn a_sign_in_can_be_denied_and_does_not_wait_forever(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let denied = start(&app).await;
    decide(&app, &owner, &denied, false).await.assert_redirect();
    assert_eq!(openapi::error(&finish(&app, &denied).await).0, "login_expired");

    let late = start(&app).await;
    let approved = start(&app).await;
    decide(&app, &owner, &approved, true).await.assert_redirect();
    app.travel(11.minutes());
    decide(&app, &owner, &late, true).await.assert_invalid(&["code"]);
    for login in [late, approved] {
        assert_eq!(openapi::error(&finish(&app, &login).await).0, "login_expired");
    }
    assert!(PersonalAccessToken::of(&owner).await?.is_empty());

    // Nobody can approve without being logged in themselves...
    let login = start(&app).await;
    app.post("/cli")
        .json(json!({ "code": login["code"], "approve": true }))
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn a_login_ends_when_the_person_or_time_says_so(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let other = User::factory().create().await?;
    let token = sign_in(&app, &owner).await;
    let id = PersonalAccessToken::of(&owner).await?[0].id;

    app.delete(format!("/cli/{id}"))
        .acting_as(&other)
        .await
        .assert_not_found();
    app.get("/api/v1/projects").token(&token).await.assert_ok();
    app.delete(format!("/cli/{id}"))
        .acting_as(&owner)
        .await
        .assert_redirect();
    app.get("/api/v1/projects").token(&token).await.assert_unauthorized();

    let token = sign_in(&app, &owner).await;
    app.travel(91.days());
    app.get("/api/v1/projects").token(&token).await.assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn projects_and_keys_follow_the_persons_role(app: Application) -> laravel::Result<()> {
    let _workflows = workflow::fake();
    let owner = User::factory().create().await?;
    let viewer = User::factory().create().await?;
    let stranger = User::factory().create().await?;
    let (team, project) = project(&owner, "Shop").await?;
    let (_, hidden) = self::project(&stranger, "Hidden").await?;
    create!(Membership {
        team: &team,
        user: &viewer,
        role: Role::Viewer
    })
    .await?;
    let mine = sign_in(&app, &owner).await;
    let views = sign_in(&app, &viewer).await;
    let keys = format!("/api/v1/projects/{}/keys", project.reference);
    let path = "/projects/{project}/keys";
    let new = json!({ "name": "Server", "kind": "secret", "scopes": ["data:read"], "days": 30 });

    let created = app.post(&keys).token(&mine).json(new.clone()).await;
    openapi::check(&created, "post", path);
    created.assert_created();
    let created = created.json();
    let plain = created["key"].as_str().unwrap();
    app.get("/api/v1/project").token(plain).await.assert_ok();

    let listed = app.get(&keys).token(&views).await;
    openapi::check(&listed, "get", path);
    listed.assert_ok().assert_dont_see(plain);

    for body in [
        json!({ "name": "App", "kind": "public", "scopes": ["deploy"] }),
        json!({ "name": "", "kind": "secret", "scopes": ["data:read"] }),
        json!({ "name": "App", "kind": "other", "scopes": ["data:read"] }),
        json!({}),
    ] {
        let refused = app.post(&keys).token(&mine).json(body).await;
        openapi::check(&refused, "post", path);
        assert_eq!(openapi::error(&refused).0, "invalid_body");
    }

    let one = format!("{keys}/{}", created["id"]);
    for refused in [
        app.post(&keys).token(&views).json(new.clone()).await,
        app.delete(&one).token(&views).await,
        app.post("/api/v1/projects")
            .token(&views)
            .json(json!({ "name": "Mine" }))
            .await,
    ] {
        refused.assert_forbidden();
        assert_eq!(openapi::error(&refused).0, "permission_denied");
    }

    // Someone else's project looks like one that doesn't exist...
    let theirs = format!("/api/v1/projects/{}", hidden.reference);
    let one_of_mine_there = format!("{theirs}/keys/{}", created["id"]);
    for missing in [
        app.get(&theirs).token(&mine).await,
        app.get(format!("{theirs}/keys")).token(&mine).await,
        app.post(format!("{theirs}/keys")).token(&mine).json(new).await,
        app.delete(one_of_mine_there).token(&mine).await,
    ] {
        missing.assert_not_found();
    }

    let revoked = app.delete(&one).token(&mine).await;
    openapi::check(&revoked, "delete", "/projects/{project}/keys/{api_key}");
    revoked.assert_ok();
    app.get("/api/v1/project").token(plain).await.assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn a_new_project_needs_a_team_only_when_there_are_more(app: Application) -> laravel::Result<()> {
    let _workflows = workflow::fake();
    let owner = User::factory().create().await?;
    let token = sign_in(&app, &owner).await;
    let create = async |body: Value| {
        let response = app.post("/api/v1/projects").token(&token).json(body).await;
        openapi::check(&response, "post", "/projects");
        response
    };

    let (code, text) = openapi::error(&create(json!({ "name": "Shop" })).await);
    assert!(code == "invalid_body" && text.contains("Create a team"), "{text}");
    let first = teams::create(&owner, "First").await?;
    let made = create(json!({ "name": "Shop" })).await;
    made.assert_created();
    let one = format!("/api/v1/projects/{}", made.json()["reference"].as_str().unwrap());
    let shown = app.get(one).token(&token).await;
    openapi::check(&shown, "get", "/projects/{project}");
    assert_eq!(shown.json(), made.json());

    let second = teams::create(&owner, "Second").await?;
    let (_, text) = openapi::error(&create(json!({ "name": "Blog" })).await);
    assert!(text.contains(&first.slug) && text.contains(&second.slug), "{text}");
    create(json!({ "name": "Blog", "team": second.slug }))
        .await
        .assert_created();
    create(json!({ "name": "Blog", "team": "other" }))
        .await
        .assert_status(400);
    assert_eq!(second.projects().get().await?.len(), 1);

    Ok(())
}

#[laravel::test]
async fn a_login_does_nothing_that_is_left_to_people(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (team, project) = project(&owner, "Shop").await?;
    let token = sign_in(&app, &owner).await;
    let deploy = create!(app::models::Deploy {
        project: &project,
        key_name: "Agent",
        files: Some(app::services::deploys::Files::default()),
        plan: app::services::deploys::Plan::default(),
        status: DeployStatus::Waiting,
    })
    .await?;
    let place = format!("/teams/{}/projects/{}", team.slug, project.reference);

    for refused in [
        app.post(format!("{place}/deploys/{}/approve", deploy.id))
            .token(&token)
            .json(json!({}))
            .await,
        app.post(format!("{place}/sql"))
            .token(&token)
            .json(json!({ "sql": "SELECT 1" }))
            .await,
        app.delete(&place).token(&token).json(json!({})).await,
        app.post("/cli")
            .token(&token)
            .json(json!({ "code": "BCDF-GHJK", "approve": true }))
            .await,
    ] {
        refused.assert_unauthorized();
    }
    app.delete(format!("/api/v1/projects/{}", project.reference))
        .token(&token)
        .await
        .assert_status(405);
    assert_eq!(deploy.fresh().await?.unwrap().status, DeployStatus::Waiting);

    // A coding agent uses this login, so it can't make a key that approves what its own agents ask...
    let keys = format!("/api/v1/projects/{}/keys", project.reference);
    let approver = json!({ "name": "Approver", "kind": "secret", "scopes": ["agents:run", "agents:approve"] });
    let refused = app.post(&keys).token(&token).json(approver).await;
    assert_eq!(openapi::error(&refused).0, "permission_denied");
    assert_eq!(project.api_keys().get().await?.len(), 0);

    // A login isn't a project's key, and a key isn't a login...
    app.get("/api/v1/project").token(&token).await.assert_unauthorized();
    app.get("/api/v1/data/menus").token(&token).await.assert_unauthorized();
    let (_, key) = api_keys::create(&project, "All", KeyKind::Secret, Scope::VARIANTS, None).await?;
    app.get("/api/v1/projects").token(&key).await.assert_unauthorized();
    app.get("/api/v1/projects").await.assert_unauthorized();

    Ok(())
}
