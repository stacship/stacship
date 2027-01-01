//! Who may do what. The roles are described on `Role`.

use app::mail::TeamInvitation;
use app::models::{Invitation, Membership, Project, ProjectStatus, Role, Team, User};
use app::services::{projects, teams};
use app::workflows::{DeleteProject, ProvisionProject};
use laravel::mail;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow;

/// Of `User::factory()`.
const PASSWORD: &str = "password";

struct People {
    team: Team,
    project: Project,
    owner: User,
    admin: User,
    viewer: User,
    /// Owns a different team.
    outsider: User,
}

async fn people() -> laravel::Result<People> {
    let owner = User::factory().create().await?;
    let team = teams::create(&owner, "Acme").await?;
    let (admin, viewer) = (User::factory().create().await?, User::factory().create().await?);
    join(&team, &admin, Role::Admin).await?;
    join(&team, &viewer, Role::Viewer).await?;
    let outsider = User::factory().create().await?;
    teams::create(&outsider, "Elsewhere").await?;
    let project = {
        let _workflows = workflow::fake();
        projects::create(&team, "Menus").await?
    };

    Ok(People {
        team,
        project,
        owner,
        admin,
        viewer,
        outsider,
    })
}

async fn join(team: &Team, user: &User, role: Role) -> laravel::Result<Membership> {
    create!(Membership { team, user, role }).await
}

async fn membership(team: &Team, user: &User) -> laravel::Result<Membership> {
    team.memberships()
        .filter(Membership::user_id.eq(user.id))
        .first_or_fail()
        .await
}

async fn member_url(team: &Team, user: &User) -> laravel::Result<String> {
    Ok(format!(
        "/teams/{}/members/{}",
        team.slug,
        membership(team, user).await?.id
    ))
}

/// The invitation link without its host, as the invited person's browser requests it.
fn path(url: &str) -> String {
    let start = url.find("://").unwrap() + 3;
    url[start + url[start..].find('/').unwrap()..].to_owned()
}

#[laravel::test]
async fn every_member_sees_the_team_and_nobody_else_does(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let team = format!("/teams/{}", people.team.slug);
    let pages = [
        format!("{team}/projects"),
        format!("{team}/projects/{}", people.project.reference),
        format!("{team}/members"),
        format!("{team}/settings"),
    ];

    for page in pages {
        for user in [&people.owner, &people.admin, &people.viewer] {
            app.get(&page).acting_as(user).await.assert_ok();
        }
        app.get(&page).acting_as(&people.outsider).await.assert_not_found();
    }

    Ok(())
}

#[laravel::test]
async fn only_owners_and_admins_manage_projects(app: Application) -> laravel::Result<()> {
    let workflows = workflow::fake();
    let people = people().await?;
    let projects = format!("/teams/{}/projects", people.team.slug);
    let project = format!("{projects}/{}", people.project.reference);
    let delete = async |url: &str, user, password: &str| {
        app.delete(url)
            .form([("current_password", password)])
            .acting_as(user)
            .await
    };

    for (user, status) in [(&people.viewer, 403), (&people.outsider, 404)] {
        app.get(format!("{projects}/create"))
            .acting_as(user)
            .await
            .assert_status(status);
        app.post(&projects)
            .form([("name", "No")])
            .acting_as(user)
            .await
            .assert_status(status);
        app.put(&project)
            .form([("name", "No")])
            .acting_as(user)
            .await
            .assert_status(status);
        app.post(format!("{project}/provision"))
            .acting_as(user)
            .await
            .assert_status(status);
        delete(&project, user, PASSWORD).await.assert_status(status);
    }
    assert_eq!(Project::query().pluck(Project::name).await?, ["Menus"]);
    workflows.assert_nothing_started();

    for user in [&people.owner, &people.admin] {
        app.post(&projects).form([("name", "Orders")]).acting_as(user).await;
        let created = Project::first_where(Project::name.eq("Orders")).await?.unwrap();
        let url = format!("{projects}/{}", created.reference);
        app.put(&url)
            .form([("name", "Bills")])
            .acting_as(user)
            .await
            .assert_redirect();
        assert_eq!(created.fresh().await?.unwrap().name, "Bills");
        workflows.assert_started_where::<ProvisionProject>(|run| run.project_id == created.id);

        // Neither a second attempt nor a deletion may start while the first is running...
        app.post(format!("{url}/provision"))
            .acting_as(user)
            .await
            .assert_invalid(&["project"]);
        delete(&url, user, PASSWORD).await.assert_invalid(&["project"]);
        projects::change_status(created.id, &[ProjectStatus::Provisioning], ProjectStatus::Failed).await?;
        app.post(format!("{url}/provision"))
            .acting_as(user)
            .await
            .assert_redirect();
        assert_eq!(created.fresh().await?.unwrap().status, ProjectStatus::Provisioning);

        projects::change_status(created.id, &[ProjectStatus::Provisioning], ProjectStatus::Ready).await?;
        // Someone at an unlocked computer can't delete it...
        delete(&url, user, "wrong").await.assert_invalid(&["current_password"]);
        delete(&url, user, PASSWORD).await.assert_redirect_to(&projects);
        assert_eq!(created.fresh().await?.unwrap().status, ProjectStatus::Deleted);
        let removed = app
            .delete(format!("{url}/deletion"))
            .form([("current_password", PASSWORD)])
            .acting_as(user)
            .await;
        removed.assert_redirect_to(&projects);
        assert_eq!(created.fresh().await?.unwrap().status, ProjectStatus::Deleting);
        workflows.assert_started_where::<DeleteProject>(|run| run.project_id == created.id);
        created.delete().await?;
    }

    Ok(())
}

#[laravel::test]
async fn a_project_is_only_found_under_its_own_team(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let theirs = Team::query().filter(Team::name.eq("Elsewhere")).first_or_fail().await?;
    let url = format!("/teams/{}/projects/{}", theirs.slug, people.project.reference);

    app.get(&url).acting_as(&people.outsider).await.assert_not_found();
    let delete = async |user| {
        app.delete(&url)
            .form([("current_password", PASSWORD)])
            .acting_as(user)
            .await
    };
    delete(&people.outsider).await.assert_not_found();
    // Someone in both teams doesn't get around it either...
    join(&theirs, &people.owner, Role::Owner).await?;
    delete(&people.owner).await.assert_not_found();
    assert!(people.project.fresh().await?.is_some());

    Ok(())
}

#[laravel::test]
async fn only_owners_and_admins_rename_and_only_owners_delete_a_team(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let url = format!("/teams/{}", people.team.slug);

    app.put(&url)
        .form([("name", "No")])
        .acting_as(&people.viewer)
        .await
        .assert_forbidden();
    app.put(&url)
        .form([("name", "New")])
        .acting_as(&people.admin)
        .await
        .assert_redirect();
    assert_eq!(people.team.fresh().await?.unwrap().name, "New");

    for (user, status) in [(&people.viewer, 403), (&people.admin, 403), (&people.outsider, 404)] {
        app.delete(&url).acting_as(user).await.assert_status(status);
    }
    app.delete(&url)
        .acting_as(&people.owner)
        .await
        .assert_invalid(&["team"]);
    people.project.delete().await?;
    app.delete(&url)
        .acting_as(&people.owner)
        .await
        .assert_redirect_to("/dashboard");
    assert!(people.team.fresh().await?.is_none());

    Ok(())
}

#[laravel::test]
async fn admins_cannot_touch_owners_or_make_one(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let (owner, admin, viewer) = (
        member_url(&people.team, &people.owner).await?,
        member_url(&people.team, &people.admin).await?,
        member_url(&people.team, &people.viewer).await?,
    );

    // A viewer can't promote themself, and an admin can't make or change an owner...
    for (user, target, role) in [
        (&people.viewer, &viewer, "admin"),
        (&people.admin, &admin, "owner"),
        (&people.admin, &viewer, "owner"),
        (&people.admin, &owner, "viewer"),
    ] {
        app.put(target)
            .form([("role", role)])
            .acting_as(user)
            .await
            .assert_forbidden();
    }
    app.delete(&owner).acting_as(&people.admin).await.assert_forbidden();
    app.delete(&admin).acting_as(&people.viewer).await.assert_forbidden();
    app.delete(&viewer).acting_as(&people.outsider).await.assert_not_found();

    app.put(&viewer)
        .form([("role", "admin")])
        .acting_as(&people.admin)
        .await
        .assert_redirect();
    assert_eq!(people.team.role_of(&people.viewer).await?, Some(Role::Admin));
    app.put(&admin)
        .form([("role", "owner")])
        .acting_as(&people.owner)
        .await
        .assert_redirect();
    assert_eq!(people.team.role_of(&people.admin).await?, Some(Role::Owner));

    Ok(())
}

#[laravel::test]
async fn a_team_always_keeps_an_owner(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let owner = membership(&people.team, &people.owner).await?;
    let url = format!("/teams/{}/members/{}", people.team.slug, owner.id);

    app.put(&url)
        .form([("role", "viewer")])
        .acting_as(&people.owner)
        .await
        .assert_invalid(&["role"]);
    app.delete(&url)
        .acting_as(&people.owner)
        .await
        .assert_invalid(&["member"]);
    assert_eq!(people.team.role_of(&people.owner).await?, Some(Role::Owner));

    let second = membership(&people.team, &people.admin).await?;
    teams::change_role(&second, Role::Owner).await?;
    app.delete(&url)
        .acting_as(&people.owner)
        .await
        .assert_redirect_to("/dashboard");
    assert_eq!(people.team.role_of(&people.owner).await?, None);

    Ok(())
}

#[laravel::test]
async fn an_invited_person_signs_up_and_joins_once(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let mail = mail::fake();
    app.post(format!("/teams/{}/invitations", people.team.slug))
        .form([("email", "New@Example.com"), ("role", "viewer")])
        .acting_as(&people.admin)
        .await
        .assert_redirect();
    mail.assert_queued_to::<TeamInvitation>("new@example.com");
    let link = path(&mail.queued::<TeamInvitation>()[0].mailable().url);

    app.get(&link).await.assert_redirect_to("/login");
    app.post("/register")
        .form([
            ("name", "New"),
            ("email", "new@example.com"),
            ("password", "correct horse"),
        ])
        .await;
    let user = User::first_where(User::email.eq("new@example.com")).await?.unwrap();
    assert!(
        !Membership::query()
            .filter(Membership::user_id.eq(user.id))
            .exists()
            .await?
    );

    app.get(&link).acting_as(&user).await.assert_ok();
    app.post(&link).acting_as(&user).await.assert_redirect();
    assert_eq!(people.team.role_of(&user).await?, Some(Role::Viewer));
    app.post(&link).acting_as(&user).await.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn an_invitation_needs_its_link_its_email_and_to_be_in_time(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let _mail = mail::fake();
    let guest = create!(User::factory() { email: "guest@example.com" }).await?;
    teams::invite(&people.team, &people.owner, "guest@example.com", Role::Admin).await?;
    let invitation = Invitation::query().first_or_fail().await?;
    let link = path(&teams::invitation_url(&invitation)?);

    // Signing up with the invited address isn't enough without the emailed link...
    app.post(format!("/invitations/{}", invitation.id))
        .acting_as(&guest)
        .await
        .assert_forbidden();
    app.post(&link)
        .acting_as(&people.outsider)
        .await
        .assert_invalid(&["invitation"]);
    app.travel(8.days());
    app.post(&link).acting_as(&guest).await.assert_invalid(&["invitation"]);
    assert_eq!(people.team.role_of(&guest).await?, None);
    assert_eq!(people.team.role_of(&people.outsider).await?, None);

    Ok(())
}

#[laravel::test]
async fn invitations_follow_the_inviters_role(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let _mail = mail::fake();
    let url = format!("/teams/{}/invitations", people.team.slug);

    for (user, role, status) in [
        (&people.viewer, "viewer", 403),
        (&people.admin, "owner", 403),
        (&people.outsider, "viewer", 404),
    ] {
        app.post(&url)
            .form([("email", "x@example.com"), ("role", role)])
            .acting_as(user)
            .await
            .assert_status(status);
    }
    app.post(&url)
        .form([("email", people.viewer.email.as_str()), ("role", "viewer")])
        .acting_as(&people.owner)
        .await
        .assert_invalid(&["email"]);
    assert_eq!(Invitation::query().count().await?, 0);

    // Only people who may send an invitation get its link...
    teams::invite(&people.team, &people.owner, "boss@example.com", Role::Owner).await?;
    teams::invite(&people.team, &people.owner, "guest@example.com", Role::Viewer).await?;
    let members = format!("/teams/{}/members", people.team.slug);
    let page = app.get(&members).acting_as(&people.viewer).await;
    page.assert_inertia().has_count("invitations", 0);
    let page = app.get(&members).acting_as(&people.admin).await;
    page.assert_inertia()
        .equals("invitations.0.url", serde_json::Value::Null)
        .satisfies("invitations.1.url", |url: String| url.contains("signature="));

    Ok(())
}
