//! Keys that programs use a project with: who manages them, and what they open.

use app::http::guards::ApiKeys;
use app::http::middleware::require_scope;
use app::models::{ApiKey, KeyKind, Membership, Project, Role, Scope, Team, User};
use app::services::{api_keys, projects, teams};
use laravel::auth::Authenticate;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow;

const BOTH: [Scope; 2] = [Scope::DataRead, Scope::DataWrite];

async fn project(owner: &User) -> laravel::Result<(Team, Project)> {
    let _workflows = workflow::fake();
    let team = teams::create(owner, "Acme").await?;
    let project = projects::create(&team, "Menus").await?;

    Ok((team, project))
}

fn keys_url(team: &Team, project: &Project) -> String {
    format!("/teams/{}/projects/{}/keys", team.slug, project.reference)
}

#[laravel::test]
async fn a_key_is_shown_once_and_only_its_hash_is_stored(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (team, project) = project(&owner).await?;
    let url = keys_url(&team, &project);

    let created = app
        .post(&url)
        .json(json!({ "name": "Agent", "kind": "secret", "scopes": ["data:read"], "days": 30 }))
        .acting_as(&owner)
        .await;
    let mut plain = String::new();
    created.assert_ok().assert_inertia().has_flash("new_key.plain");
    for part in created.text().split('"') {
        if part.starts_with("stacship_secret_") {
            plain = part.trim_end_matches('\\').to_owned();
        }
    }
    assert_eq!(plain.len(), "stacship_secret_".len() + 40);

    // Neither the next page nor the database has it...
    let page = app.get(&url).acting_as(&owner).await;
    page.assert_ok().assert_dont_see(&plain).assert_dont_see("hash");
    page.assert_inertia()
        .equals("keys.0.name", "Agent")
        .equals("keys.0.ending", &plain[plain.len() - 4..]);
    let row = laravel::db::query!("SELECT row_to_json(api_keys)::text FROM api_keys")
        .scalar::<String>()
        .await?
        .unwrap();
    assert!(!row.contains(&plain[..plain.len() - 4]), "{row}");

    app.get("/api/v1/project").token(&plain).await.assert_ok();

    Ok(())
}

#[laravel::test]
async fn only_owners_and_admins_create_and_revoke_keys(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (team, project) = project(&owner).await?;
    let url = keys_url(&team, &project);
    let (admin, viewer) = (User::factory().create().await?, User::factory().create().await?);
    for (user, role) in [(&admin, Role::Admin), (&viewer, Role::Viewer)] {
        create!(Membership {
            team: &team,
            user,
            role
        })
        .await?;
    }
    let outsider = User::factory().create().await?;
    let form = json!({ "name": "App", "kind": "public", "scopes": ["data:read"] });

    let (key, _) = api_keys::create(&project, "Old", KeyKind::Public, &BOTH, None).await?;
    let key_url = format!("{url}/{}", key.id);
    for (user, view, change) in [(&viewer, 200, 403), (&outsider, 404, 404)] {
        app.get(&url).acting_as(user).await.assert_status(view);
        app.post(&url)
            .json(form.clone())
            .acting_as(user)
            .await
            .assert_status(change);
        app.delete(&key_url).acting_as(user).await.assert_status(change);
    }
    assert_eq!(ApiKey::query().count().await?, 1);

    for user in [&owner, &admin] {
        app.post(&url).json(form.clone()).acting_as(user).await.assert_ok();
        let key = project.api_keys().order_by(ApiKey::id.desc()).first_or_fail().await?;
        app.delete(format!("{url}/{}", key.id))
            .acting_as(user)
            .await
            .assert_redirect();
        assert!(key.fresh().await?.is_none());
    }

    Ok(())
}

#[laravel::test]
async fn a_key_needs_a_known_kind_scope_and_lifetime(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (team, project) = project(&owner).await?;
    let valid = json!({ "name": "App", "kind": "public", "scopes": ["data:read"], "days": null });

    for (field, value) in [
        ("name", json!("")),
        ("kind", json!("admin")),
        ("scopes", json!([])),
        ("scopes", json!(["everything"])),
        // Anyone can copy a public key out of an app...
        ("scopes", json!(["deploy"])),
        ("scopes", json!(["agents:run", "agents:approve"])),
        ("days", json!(9999)),
    ] {
        let mut form = valid.clone();
        form[field] = value;
        app.post(keys_url(&team, &project))
            .json(form)
            .acting_as(&owner)
            .await
            .assert_status(422);
    }
    assert_eq!(ApiKey::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn a_key_only_opens_its_own_project(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (team, first) = project(&owner).await?;
    let (other_team, second) = project(&owner).await?;
    let (first_key, first_plain) = api_keys::create(&first, "First", KeyKind::Secret, &BOTH, None).await?;
    let (_, second_plain) = api_keys::create(&second, "Second", KeyKind::Secret, &BOTH, None).await?;

    for (plain, project) in [(&first_plain, &first), (&second_plain, &second)] {
        app.get("/api/v1/project")
            .token(plain)
            .await
            .assert_ok()
            .assert_json_path("reference", &project.reference)
            .assert_json_path("key.scopes", json!(["data:read", "data:write"]));
    }

    // Someone who manages both still can't revoke or see it through the wrong project...
    app.delete(format!("{}/{}", keys_url(&other_team, &second), first_key.id))
        .acting_as(&owner)
        .await
        .assert_not_found();
    assert!(first_key.fresh().await?.is_some());
    let page = app.get(keys_url(&team, &first)).acting_as(&owner).await;
    page.assert_inertia().has_count("keys", 1);

    // A key is not a login for the dashboard...
    app.get(keys_url(&team, &first))
        .token(&first_plain)
        .await
        .assert_redirect_to("/login");

    Ok(())
}

#[laravel::test]
async fn a_key_stops_working_when_it_is_revoked_expires_or_loses_its_project(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (team, project) = project(&owner).await?;
    let (revoked, revoked_plain) = api_keys::create(&project, "One", KeyKind::Secret, &BOTH, None).await?;
    let (_, expiring) = api_keys::create(&project, "Two", KeyKind::Public, &BOTH, Some(30)).await?;
    let (_, lasting) = api_keys::create(&project, "Three", KeyKind::Public, &BOTH, None).await?;
    let status = async |plain: &str| app.get("/api/v1/project").token(plain).await.status().as_u16();

    assert_eq!(status(&revoked_plain).await, 200);
    app.delete(format!("{}/{}", keys_url(&team, &project), revoked.id))
        .acting_as(&owner)
        .await;
    assert_eq!(status(&revoked_plain).await, 401);

    app.travel(29.days());
    assert_eq!(status(&expiring).await, 200);
    app.travel(2.days());
    assert_eq!(status(&expiring).await, 401);
    assert_eq!(status(&lasting).await, 200);

    project.delete().await?;
    assert_eq!(status(&lasting).await, 401);

    Ok(())
}

#[laravel::test]
async fn a_missing_or_wrong_key_is_explained(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (_, project) = project(&owner).await?;
    let (key, plain) = api_keys::create(&project, "One", KeyKind::Secret, &BOTH, None).await?;

    app.get("/api/v1/project")
        .await
        .assert_unauthorized()
        .assert_header("www-authenticate", "Bearer")
        .assert_see("Send a project API key");
    // The hash isn't a key, so a copy of the database doesn't open anything...
    let other = if plain.ends_with('x') { 'y' } else { 'x' };
    let almost = format!("{}{other}", &plain[..plain.len() - 1]);
    for wrong in ["nonsense", "stacship_secret_", &key.hash, &almost] {
        app.get("/api/v1/project")
            .token(wrong)
            .await
            .assert_unauthorized()
            .assert_header("www-authenticate", "Bearer error=\"invalid_token\"")
            .assert_see("Create a new one");
    }

    Ok(())
}

fn app_with_scoped_routes() -> Application {
    app::testing::configure()
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.middleware(Authenticate::via::<ApiKeys>()).group(|route| {
                    route
                        .get("/proof/read", async || "read")
                        .middleware(require_scope(Scope::DataRead));
                    route
                        .get("/proof/write", async || "written")
                        .middleware(require_scope(Scope::DataWrite));
                });
            });
        })
        .create()
}

#[laravel::test(app = app_with_scoped_routes)]
async fn a_key_does_only_what_its_scopes_allow(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (_, project) = project(&owner).await?;
    // Being secret doesn't add scopes...
    let (_, reader) = api_keys::create(&project, "Reader", KeyKind::Secret, &[Scope::DataRead], None).await?;
    let (_, both) = api_keys::create(&project, "Both", KeyKind::Public, &BOTH, None).await?;

    app.get("/api/proof/read").token(&reader).await.assert_ok();
    app.get("/api/proof/write")
        .token(&reader)
        .await
        .assert_forbidden()
        .assert_see("data:write");
    app.get("/api/proof/write").token(&both).await.assert_ok();

    Ok(())
}

#[laravel::test]
async fn the_last_use_is_saved_at_most_once_a_minute(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let (_, project) = project(&owner).await?;
    let (key, plain) = api_keys::create(&project, "One", KeyKind::Public, &BOTH, None).await?;
    assert!(key.last_used_at.is_none());
    let mut seen = Vec::new();

    for wait in [0, 30, 40] {
        app.travel(wait.seconds());
        app.get("/api/v1/project").token(&plain).await.assert_ok();
        seen.push(key.fresh().await?.unwrap().last_used_at.unwrap());
    }
    assert_eq!(seen[0], seen[1]);
    assert!(seen[2] > seen[1]);

    Ok(())
}
