//! Provisions real projects on the server in DATABASE_URL.

// Each test binary uses a different part of this...
#![allow(dead_code)]

pub mod edition;
pub mod openapi;
pub mod people;
pub mod shop;
pub mod storage;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use app::config::projects::Projects;
use app::models::{Project, ProjectStatus, Team, User};
use app::services::data_api::Rows;
use app::services::project_connections::{Limits, ProjectConnections};
use app::services::project_database::ProjectDatabase;
use app::services::provisioning::{ProjectRef, ProjectServer, SCHEMA_VERSION, with_database};
use app::services::{projects, teams};
use app::workflows::ProvisionProject;
use laravel::auth::PersonalAccessToken;
use laravel::config::database::ConnectionConfig;
use laravel::db::{Connection, DatabaseManager};
use laravel::testing::prelude::*;
use laravel::workflow;
use serde_json::Value;

pub fn rows(rows: Rows) -> Vec<Value> {
    serde_json::from_str(rows.data.get()).unwrap()
}

/// A project whose database is only said to exist, and its owner.
pub async fn ready_project(name: &str) -> laravel::Result<(User, Project)> {
    let _workflows = workflow::fake();
    let owner = User::factory().create().await?;
    let team = teams::create(&owner, name).await?;
    let project = projects::create(&team, name).await?;
    projects::change_status(project.id, &[ProjectStatus::Provisioning], ProjectStatus::Ready).await?;

    Ok((owner, project.fresh().await?.unwrap()))
}

/// What `stacship login` gives this person's computer.
pub async fn login(user: &User) -> laravel::Result<String> {
    Ok(PersonalAccessToken::create(user, "laptop")
        .await?
        .plain_text()
        .to_owned())
}

static NEXT: AtomicU32 = AtomicU32::new(0);

pub struct Server {
    /// The superuser.
    pub connection: Connection,
    pub projects_server: Arc<ProjectServer>,
    pub connections: ProjectConnections,
    pub projects: Vec<ProjectRef>,
    pub control_database: String,
}

impl Server {
    pub async fn new() -> laravel::Result<Self> {
        Self::with_limits(Limits::default()).await
    }

    pub async fn with_limits(limits: Limits) -> laravel::Result<Self> {
        let databases: Arc<DatabaseManager> = Arc::from(laravel::resolve::<DatabaseManager>().await?);
        let url = laravel::config().section::<Projects>().control_url.clone();
        let control_database = url
            .rsplit('/')
            .next()
            .and_then(|name| name.split('?').next())
            .unwrap()
            .to_owned();
        let connection =
            databases.connect(ConnectionConfig::new(with_database(&url, "postgres")?).max_connections(1))?;

        let projects_server = Arc::new(ProjectServer::new(databases, &url, &url)?);

        Ok(Self {
            connection,
            connections: ProjectConnections::new(Arc::clone(&projects_server), limits),
            projects_server,
            projects: Vec::new(),
            control_database,
        })
    }

    /// Provision a project with a `notes` table that users may only see their own rows of.
    pub async fn project(&mut self) -> laravel::Result<ProjectDatabase> {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let project = ProjectRef::new(&format!("p_test_{}_{number}", std::process::id()))?;
        self.projects.push(project.clone());
        // Twice, because a retried provisioning must succeed...
        for _ in 0..2 {
            self.projects_server.create_roles(&project, PASSWORD).await?;
            self.projects_server.create_database(&project).await?;
            self.projects_server.change_schema(&project, 0, SCHEMA_VERSION).await?;
        }
        let database = self.connections.database(project.clone(), PASSWORD);
        database
            .run_as_owner(async |tx| {
                tx.query(
                    "CREATE TABLE notes (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
                         user_id text NOT NULL, \"odd \"\"name\" text, body text NOT NULL, stars int DEFAULT 0);
                     CREATE POLICY own ON notes TO PUBLIC USING (user_id = auth.user_id())
                         WITH CHECK (user_id = auth.user_id());
                     CREATE TABLE no_policy (id int);
                     INSERT INTO notes (user_id, body, stars) VALUES ('a', 'first', 1), ('a', 'second', 5), ('b', 'other', 3)",
                )
                .unprepared()
                .await?;
                Ok(())
            })
            .await?;

        Ok(database)
    }

    /// Provision a project in the control database, the way the dashboard does.
    pub async fn dashboard_project(
        &mut self,
        app: &Application,
        owner: &User,
        name: &str,
    ) -> laravel::Result<(Team, Project)> {
        let (team, project) = {
            let _workflows = workflow::fake();
            let team = teams::create(owner, name).await?;
            let project = projects::create(&team, name).await?;
            (team, project)
        };
        self.projects.push(ProjectRef::new(&project.reference)?);
        app.workflow(ProvisionProject { project_id: project.id })
            .await
            .assert_completed();

        Ok((team, project.fresh().await?.unwrap()))
    }

    /// Log in with `login`'s role, to `target`'s database, over a single pooled connection.
    pub fn login(&self, login: &ProjectRef, target: &ProjectRef) -> laravel::Result<Connection> {
        self.login_to(login, target.database())
    }

    pub fn login_to(&self, login: &ProjectRef, database: &str) -> laravel::Result<Connection> {
        self.projects_server.login_to(login, PASSWORD, database)
    }

    /// Whether the server still has anything of the project: its database or one of its roles.
    pub async fn has(&self, project: &ProjectRef) -> laravel::Result<bool> {
        let found = self
            .connection
            .query(
                "SELECT EXISTS (SELECT FROM pg_database WHERE datname = $1)
                     OR EXISTS (SELECT FROM pg_roles WHERE starts_with(rolname, $1))",
            )
            .bind(project.database())
            .scalar::<bool>()
            .await?;

        Ok(found.unwrap())
    }

    /// How many connections the server has open to the projects' databases.
    pub async fn open_to_projects(&self) -> laravel::Result<i64> {
        let mut open = 0;
        for project in &self.projects {
            open += self
                .connection
                .query("SELECT count(*) FROM pg_stat_activity WHERE datname = $1")
                .bind(project.database())
                .scalar::<i64>()
                .await?
                .unwrap();
        }

        Ok(open)
    }

    pub async fn remove(self) -> laravel::Result<()> {
        storage::empty().await;
        for project in &self.projects {
            self.projects_server.drop_all_beside(project).await?;
            self.projects_server.drop_database(project).await?;
            self.projects_server.drop_roles(project).await?;
        }
        Ok(())
    }
}

const PASSWORD: &str = "it's secret";
