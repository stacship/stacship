//! The users of a customer's app, and what they do with its keys.

use app::mail::AccountEmail;
use app::models::{self, KeyKind, Membership, Project, Role, Scope, User};
use app::services::api_keys;
use app::services::provisioning::with_database;
use laravel::config::database::ConnectionConfig;
use laravel::db::{AssertSqlSafe, Connection, DatabaseManager};
use laravel::mail::MailFake;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

use super::{Server, openapi};

pub const ADA: &str = "ada@example.com";
pub const PASSWORD: &str = "correct horse 7 ";

/// A customer's app, seen from outside.
pub struct Shop<'a> {
    pub app: &'a Application,
    pub project: Project,
    pub public: String,
    pub secret: String,
    /// The superuser, to look and to move time.
    pub database: Connection,
}

impl<'a> Shop<'a> {
    pub async fn new(app: &'a Application, server: &mut Server, name: &str) -> laravel::Result<Self> {
        let owner = User::factory().create().await?;
        let (_, project) = server.dashboard_project(app, &owner, name).await?;
        server
            .connections
            .open(&project)?
            .run_as_owner(async |tx| {
                tx.query(
                    "CREATE TABLE notes (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text,
                         owner uuid DEFAULT auth.uid() REFERENCES auth.users (id) ON DELETE CASCADE);
                     CREATE POLICY own ON notes USING (owner = auth.uid()) WITH CHECK (owner = auth.uid());
                     -- For people who aren't in `auth.users`...
                     CREATE TABLE posts (body text, owner text DEFAULT auth.user_id(), role text DEFAULT auth.user_role());
                     CREATE POLICY own ON posts USING (owner = auth.user_id()) WITH CHECK (owner = auth.user_id());
                     CREATE TABLE receipts (owner uuid REFERENCES auth.users (id));",
                )
                .unprepared()
                .await
                .map(drop)
            })
            .await?;
        let url = laravel::config()
            .section::<app::config::projects::Projects>()
            .control_url
            .clone();
        let scopes = [
            Scope::DataRead,
            Scope::DataWrite,
            Scope::StorageRead,
            Scope::StorageWrite,
            Scope::RunAgents,
        ];
        let all = [&scopes[..], &[Scope::Deploy, Scope::ManageUsers]].concat();

        Ok(Self {
            app,
            public: api_keys::create(&project, "App", KeyKind::Public, &scopes, None)
                .await?
                .1,
            secret: api_keys::create(&project, "Server", KeyKind::Secret, &all, None)
                .await?
                .1,
            database: laravel::resolve::<DatabaseManager>()
                .await?
                .connect(ConnectionConfig::new(with_database(&url, &project.reference)?).max_connections(1))?,
            project,
        })
    }

    pub async fn sql(&self, sql: &str) -> laravel::Result<()> {
        self.database
            .query(AssertSqlSafe(sql.to_owned()))
            .unprepared()
            .await
            .map(drop)
    }

    pub async fn text(&self, sql: &str) -> laravel::Result<String> {
        Ok(self
            .database
            .query(AssertSqlSafe(sql.to_owned()))
            .scalar::<Option<String>>()
            .await?
            .flatten()
            .unwrap_or_default())
    }

    /// Ask as `token`'s user, or as nobody, and compare the answer with the document.
    pub async fn ask(&self, method: &str, path: &str, key: &str, token: Option<&str>, body: Value) -> TestResponse {
        let address = format!("/api/v1{path}");
        let request = match method {
            "get" => self.app.get(&address),
            "post" => self.app.post(&address),
            "patch" => self.app.patch(&address),
            _ => self.app.delete(&address),
        };
        let request = request.header("apikey", key);
        let request = match token {
            Some(token) => request.token(token),
            None => request,
        };
        let response = if body.is_null() {
            request.await
        } else {
            request.json(body).await
        };
        let path = path.split('?').next().unwrap();
        let documented = match path.strip_prefix("/auth/users/") {
            Some(_) => "/auth/users/{user}",
            None if path.starts_with("/auth/user/providers/") => "/auth/user/providers/{provider}",
            None if path.starts_with("/data/") => "/data/{table}",
            None if path.starts_with("/uploads/") => "/uploads/{upload}",
            None if path.starts_with("/agents/") => "/agents/{agent}/runs",
            None if path.starts_with("/runs/") => match path.split('/').nth(3) {
                Some(action) => &format!("/runs/{{run}}/{action}"),
                None => "/runs/{run}",
            },
            None if path.starts_with("/storage/") => match path.matches('/').count() {
                2 => "/storage/{bucket}",
                _ => "/storage/{bucket}/{path}",
            },
            None => path,
        };
        openapi::check(&response, method, documented);
        response
    }

    pub async fn post(&self, path: &str, body: Value) -> TestResponse {
        self.ask("post", &format!("/auth/{path}"), &self.public, None, body)
            .await
    }

    pub async fn sign_in(&self, email: &str, password: &str) -> TestResponse {
        self.post("sign-in", json!({ "email": email, "password": password }))
            .await
    }

    pub async fn refresh(&self, token: &str) -> TestResponse {
        self.post("refresh", json!({ "refresh_token": token })).await
    }

    /// Sign up the way an app does. Returns the session.
    pub async fn join(&self, mail: &MailFake, email: &str) -> Value {
        self.post("sign-up", json!({ "email": email })).await.assert_status(202);
        let code = code_for(mail, email);
        let verified = self
            .post("verify", json!({ "email": email, "code": code, "password": PASSWORD }))
            .await;
        verified.assert_ok().assert_header("cache-control", "no-store");
        verified.json()
    }

    pub async fn user(&self, session: &Value) -> TestResponse {
        let token = session["access_token"].as_str().unwrap();
        self.ask("get", "/auth/user", &self.public, Some(token), Value::Null)
            .await
    }

    pub async fn act(&self, method: &str, path: &str, session: &Value, body: Value) -> TestResponse {
        let token = session["access_token"].as_str().unwrap();
        self.ask(method, &format!("/auth/user{path}"), &self.public, Some(token), body)
            .await
    }

    pub async fn manage(&self, method: &str, path: &str, body: Value) -> TestResponse {
        self.ask(method, &format!("/auth/users{path}"), &self.secret, None, body)
            .await
    }
}

/// The team of a project: someone who may change it, someone who may only look, and someone who isn't in it.
pub struct Team {
    pub admin: User,
    pub viewer: User,
    pub outsider: User,
    /// The project's pages in the dashboard.
    pub url: String,
}

impl Team {
    pub async fn of(project: &Project) -> laravel::Result<Self> {
        let team = models::Team::find_or_fail(project.team_id).await?;
        let mut members = Vec::new();
        for role in [Role::Admin, Role::Viewer] {
            let user = User::factory().create().await?;
            create!(Membership {
                team: &team,
                user: &user,
                role
            })
            .await?;
            members.push(user);
        }

        Ok(Self {
            viewer: members.pop().unwrap(),
            admin: members.pop().unwrap(),
            outsider: User::factory().create().await?,
            url: format!("/teams/{}/projects/{}", team.slug, project.reference),
        })
    }
}

/// The titles of the emails to `email`, with the code of each.
pub fn emails_to(mail: &MailFake, email: &str) -> Vec<(String, Option<String>)> {
    mail.sent::<AccountEmail>()
        .iter()
        .filter(|sent| sent.has_to(email))
        .map(|sent| (sent.subject().to_owned(), sent.mailable().code.clone()))
        .collect()
}

pub fn code_for(mail: &MailFake, email: &str) -> String {
    emails_to(mail, email)
        .pop()
        .unwrap()
        .1
        .expect("the last email has a code")
}

pub fn text<'a>(session: &'a Value, field: &str) -> &'a str {
    session[field].as_str().unwrap()
}

#[track_caller]
pub fn refused(response: &TestResponse, status: u16, code: &str) {
    response.assert_status(status);
    assert_eq!(openapi::error(response).0, code);
}
