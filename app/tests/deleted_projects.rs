//! A deleted project is kept for seven days.

mod support;

use app::mail::AccountChanged;
use app::models::{Membership, Project, ProjectStatus, Role, Team, User};
use app::services::deleted_projects;
use app::workflows::DeleteProject;
use laravel::mail;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow;
use serde_json::json;
use support::people::Shop;
use support::{Server, openapi};

/// Of `User::factory()`.
const PASSWORD: &str = "password";

async fn owner_of(project: &Project) -> laravel::Result<(Team, User)> {
    let team = Team::find_or_fail(project.team_id).await?;
    let id = team
        .memberships()
        .filter(Membership::role.eq(Role::Owner))
        .value(Membership::user_id)
        .await?;

    Ok((team, User::find_or_fail(id.unwrap()).await?))
}

#[laravel::test]
async fn it_stops_at_once_and_comes_back_as_it_was(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = Shop::new(&app, &mut server, "Oops").await?;
    let (team, owner) = owner_of(&shop.project).await?;
    let viewer = User::factory().create().await?;
    laravel::model::create!(Membership {
        team: &team,
        user: &viewer,
        role: Role::Viewer
    })
    .await?;
    let url = format!("/teams/{}/projects/{}", team.slug, shop.project.reference);
    shop.ask("get", "/data/posts", &shop.secret, None, json!(null))
        .await
        .assert_ok();

    let workflows = workflow::fake();
    app.delete(&url)
        .form([("current_password", PASSWORD)])
        .acting_as(&owner)
        .await
        .assert_redirect_to(format!("/teams/{}/projects", team.slug));
    workflows.assert_nothing_started();
    mail.assert_queued::<AccountChanged>();
    let deleted = shop.project.fresh().await?.unwrap();
    assert_eq!(deleted.status, ProjectStatus::Deleted);
    assert!(deleted.deleted_at.is_some());
    for key in [&shop.secret, &shop.public] {
        let refused = shop.ask("get", "/data/posts", key, None, json!(null)).await;
        assert_eq!(openapi::error(&refused).0, "project_deleted");
        refused.assert_status(410);
    }
    app.get(format!("{url}/tables"))
        .acting_as(&owner)
        .await
        .assert_status(410);
    app.get(&url).acting_as(&owner).await.assert_ok();

    // Not by someone who only looks...
    app.put(format!("{url}/deletion"))
        .acting_as(&viewer)
        .await
        .assert_forbidden();
    app.put(format!("{url}/deletion"))
        .acting_as(&owner)
        .await
        .assert_redirect_to(&url);
    let back = shop.project.fresh().await?.unwrap();
    assert_eq!((back.status, back.deleted_at), (ProjectStatus::Ready, None));
    shop.ask("get", "/data/posts", &shop.secret, None, json!(null))
        .await
        .assert_ok();
    app.put(format!("{url}/deletion"))
        .acting_as(&owner)
        .await
        .assert_invalid(&["project"]);

    server.remove().await
}

#[laravel::test]
async fn it_is_removed_after_seven_days_or_when_someone_says_so(app: Application) -> laravel::Result<()> {
    let (mut server, _mail) = (Server::new().await?, mail::fake());
    let shop = Shop::new(&app, &mut server, "Old").await?;
    let (team, owner) = owner_of(&shop.project).await?;
    let url = format!("/teams/{}/projects/{}/deletion", team.slug, shop.project.reference);
    let workflows = workflow::fake();
    let remove = async |password: &str| {
        app.delete(&url)
            .form([("current_password", password)])
            .acting_as(&owner)
            .await
    };
    // A project in use isn't removed this way...
    remove(PASSWORD).await.assert_invalid(&["project"]);

    deleted_projects::delete(&server.projects_server, &shop.project).await?;
    app.travel(6.days());
    app.command("projects:recover").await.assert_successful();
    workflows.assert_nothing_started();
    app.travel(25.hours());
    app.command("projects:recover").await.assert_successful();
    workflows.assert_started_where::<DeleteProject>(|run| run.project_id == shop.project.id);
    assert_eq!(shop.project.fresh().await?.unwrap().status, ProjectStatus::Deleting);
    app.put(&url).acting_as(&owner).await.assert_invalid(&["project"]);

    // Before its time, with the password...
    Project::query()
        .filter(Project::id.eq(shop.project.id))
        .update()
        .status(ProjectStatus::Deleted)
        .await?;
    remove("wrong").await.assert_invalid(&["current_password"]);
    assert_eq!(shop.project.fresh().await?.unwrap().status, ProjectStatus::Deleted);
    remove(PASSWORD)
        .await
        .assert_redirect_to(format!("/teams/{}/projects", team.slug));
    assert_eq!(shop.project.fresh().await?.unwrap().status, ProjectStatus::Deleting);

    server.remove().await
}
