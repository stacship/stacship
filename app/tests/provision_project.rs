//! Creating and deleting projects, with real databases on the server in DATABASE_URL.

mod support;

use app::models::{Project, ProjectStatus, Team, User};
use app::services::project_database::Caller;
use app::services::provisioning::{CONNECTION_LIMIT, ProjectRef, ProjectServer};
use app::services::{deleted_projects, projects, teams};
use app::workflows::{DeleteProject, ProvisionProject};
use laravel::db::DatabaseManager;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow;
use support::Server;

async fn team() -> laravel::Result<Team> {
    teams::create(&User::factory().create().await?, "Acme").await
}

/// Save a project whose workflow the test runs itself.
async fn unprovisioned(server: &mut Server, team: &Team) -> laravel::Result<(Project, ProjectRef)> {
    let _workflows = workflow::fake();
    let project = projects::create(team, "Menus").await?;
    let reference = ProjectRef::new(&project.reference)?;
    server.projects.push(reference.clone());

    Ok((project, reference))
}

async fn provisioned(app: &Application, server: &mut Server, team: &Team) -> laravel::Result<(Project, ProjectRef)> {
    let (project, reference) = unprovisioned(server, team).await?;
    app.workflow(ProvisionProject { project_id: project.id })
        .await
        .assert_completed();
    assert_eq!(status(&project).await?, Some(ProjectStatus::Ready));

    Ok((project, reference))
}

async fn status(project: &Project) -> laravel::Result<Option<ProjectStatus>> {
    Ok(project.fresh().await?.map(|project| project.status))
}

fn delete(project: &Project) -> DeleteProject {
    DeleteProject {
        project_id: project.id,
        reference: project.reference.clone(),
    }
}

/// A project server nobody answers at.
async fn unreachable() -> laravel::Result<ProjectServer> {
    let databases = laravel::resolve::<DatabaseManager>().await?;
    let url = "postgres://postgres@127.0.0.1:1/stacship";

    ProjectServer::new(databases.into(), url, url)
}

#[laravel::test]
async fn a_project_gets_a_working_database(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, reference) = provisioned(&app, &mut server, &team().await?).await?;

    let database = server.connections.database(reference, &project.database_password);
    database
        .run_as_owner(async |tx| {
            tx.query("CREATE TABLE menus (id int)").unprepared().await?;
            tx.query("INSERT INTO menus VALUES (1)").insert().await?;
            Ok(())
        })
        .await?;
    for (caller, expected) in [(Caller::Service, 1), (Caller::Anonymous, 0)] {
        let rows = database
            .run(&caller, async |tx| {
                tx.query("SELECT count(*) FROM menus").scalar::<i64>().await
            })
            .await?;
        assert_eq!(rows, Some(expected), "{caller:?}");
    }

    server.remove().await
}

#[laravel::test]
async fn the_password_is_only_readable_with_the_app_key(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let team = team().await?;
    let (project, reference) = unprovisioned(&mut server, &team).await?;
    let run = app.workflow(ProvisionProject { project_id: project.id }).await;
    run.assert_completed();
    let password: &str = &project.database_password;
    assert_eq!(password.len(), 32);

    let stored = laravel::db::query!("SELECT database_password FROM projects WHERE id = {project.id}")
        .scalar::<String>()
        .await?
        .unwrap();
    assert!(!stored.contains(password));
    assert!(!serde_json::to_string(&project)?.contains("password"));
    let saved_run = workflow::find(run.id()).await?.unwrap();
    assert!(!serde_json::to_string(&saved_run)?.contains(password));

    // Postgres was only ever sent a hash, so its logs can't contain the password either...
    let hash = server
        .connection
        .query("SELECT rolpassword FROM pg_authid WHERE rolname = $1")
        .bind(reference.login())
        .scalar::<String>()
        .await?
        .unwrap();
    assert!(hash.starts_with("SCRAM-SHA-256$"));

    let wrong = server.projects_server.login(&reference, "wrong")?;
    let error = wrong.query("SELECT 1").scalar::<i32>().await.unwrap_err();
    assert!(
        format!("{error:#}").contains("password authentication failed"),
        "run scripts/dev-db.sh start: {error:#}"
    );

    server.remove().await
}

#[laravel::test]
async fn a_projects_login_cannot_reach_other_databases(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let team = team().await?;
    let (first, first_reference) = provisioned(&app, &mut server, &team).await?;
    let (_, second_reference) = provisioned(&app, &mut server, &team).await?;

    // Not even another project of the same team...
    for database in [
        second_reference.database(),
        server.control_database.as_str(),
        "postgres",
        "template1",
    ] {
        let connection = server
            .projects_server
            .login_to(&first_reference, &first.database_password, database)?;
        let error = connection.query("SELECT 1").scalar::<i32>().await.unwrap_err();
        assert!(
            format!("{error:#}").contains("permission denied for database"),
            "{database}: {error:#}"
        );
    }

    server.remove().await
}

#[laravel::test]
async fn a_project_cannot_use_up_the_servers_connections(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, reference) = provisioned(&app, &mut server, &team().await?).await?;

    let mut open = Vec::new();
    for _ in 0..CONNECTION_LIMIT {
        let connection = server.projects_server.login(&reference, &project.database_password)?;
        connection.query("SELECT 1").scalar::<i32>().await?;
        open.push(connection);
    }
    let one_more = server.projects_server.login(&reference, &project.database_password)?;
    let error = one_more.query("SELECT 1").scalar::<i32>().await.unwrap_err();
    assert!(format!("{error:#}").contains("too many connections"), "{error:#}");

    server.remove().await
}

#[laravel::test]
async fn a_failed_setup_is_reported_and_can_be_repeated(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, reference) = unprovisioned(&mut server, &team().await?).await?;
    // An earlier attempt got this far...
    server
        .projects_server
        .create_roles(&reference, &project.database_password)
        .await?;

    let working = app.swap(unreachable().await?);
    drop(working);
    let run = app.workflow(ProvisionProject { project_id: project.id }).await;
    for backoff in [10.seconds(), 1.minutes()] {
        run.assert_retrying("create roles");
        assert_eq!(status(&project).await?, Some(ProjectStatus::Provisioning));
        app.travel(backoff);
        run.advance().await;
    }
    run.assert_failed();
    assert_eq!(status(&project).await?, Some(ProjectStatus::Failed));

    let url = laravel::config()
        .section::<app::config::projects::Projects>()
        .control_url
        .clone();
    let databases = laravel::resolve::<DatabaseManager>().await?;
    app.swap(ProjectServer::new(databases.into(), &url, &url)?);
    projects::retry(&project).await?;
    assert_eq!(status(&project).await?, Some(ProjectStatus::Ready));

    server.remove().await
}

#[laravel::test]
async fn a_project_in_use_is_never_set_up_again(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, _) = provisioned(&app, &mut server, &team().await?).await?;

    app.workflow(ProvisionProject { project_id: project.id })
        .await
        .assert_completed()
        .assert_step_not_ran("create roles");

    server.remove().await
}

#[laravel::test]
async fn deleting_a_project_removes_everything_of_it_and_nothing_else(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let team = team().await?;
    let (project, reference) = provisioned(&app, &mut server, &team).await?;
    let (other, other_reference) = provisioned(&app, &mut server, &team).await?;
    // Someone is still connected...
    let connection = server.projects_server.login(&reference, &project.database_password)?;
    connection.query("SELECT 1").scalar::<i32>().await?;

    deleted_projects::delete(&server.projects_server, &project).await?;
    assert_eq!(status(&project).await?, Some(ProjectStatus::Deleted));
    assert!(server.has(&reference).await?);
    deleted_projects::remove(&project).await?;
    assert_eq!(status(&project).await?, None);
    assert!(!server.has(&reference).await?);

    assert_eq!(status(&other).await?, Some(ProjectStatus::Ready));
    server
        .projects_server
        .check(&other_reference, &other.database_password)
        .await?;

    // A worker that stopped before saving its progress does it all again...
    app.workflow(delete(&project)).await.assert_completed();

    server.remove().await
}

#[laravel::test]
async fn a_failed_deletion_keeps_the_project_until_its_database_is_gone(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, reference) = provisioned(&app, &mut server, &team().await?).await?;

    {
        let _workflows = workflow::fake();
        deleted_projects::delete(&server.projects_server, &project).await?;
        deleted_projects::remove(&project).await?;
    }
    app.swap(unreachable().await?);
    let run = app.workflow(delete(&project)).await;
    for backoff in [10.seconds(), 1.minutes()] {
        run.assert_retrying("drop database");
        app.travel(backoff);
        run.advance().await;
    }
    run.assert_failed();
    assert_eq!(status(&project).await?, Some(ProjectStatus::DeletionFailed));
    assert!(server.has(&reference).await?);
    assert!(projects::retry(&project).await.is_err());

    server.remove().await
}

#[laravel::test]
async fn projects_left_without_a_workflow_are_recovered(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let team = team().await?;
    let (ready, _) = provisioned(&app, &mut server, &team).await?;
    let (waiting, _) = unprovisioned(&mut server, &team).await?;

    let workflows = workflow::fake();
    app.command("projects:recover").await.assert_successful();
    workflows.assert_started_times::<ProvisionProject>(1);
    workflows.assert_started_where::<ProvisionProject>(|run| run.project_id == waiting.id);
    assert_eq!(status(&ready).await?, Some(ProjectStatus::Ready));

    server.remove().await
}
