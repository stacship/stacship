//! The people who sign in to a customer's app. They are in the project's own database, in `auth.users`.

use laravel::db::{AssertSqlSafe, DatabaseError, Transaction};
use serde::Serialize;
use serde_json::json;

use super::audit;
use super::auth_settings::AuthSettings;
use super::project_connections::ProjectConnections;
use super::project_database::{Caller, ProjectDatabase};
use super::{data_api, emails, passwords, runs, sessions};
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// The first version of a project's schema that has users.
const SINCE_SCHEMA: i32 = 2;
/// The first one with everything that signing in needs.
const SIGN_IN_SINCE_SCHEMA: i32 = 4;

pub const MAX_LISTED: i64 = 100;
const MAX_ROLE: usize = 50;

/// What an app and its server see of a user. Never their password's hash.
#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct EndUser {
    pub id: String,
    pub email: String,
    pub role: String,
    pub blocked: bool,
    pub has_password: bool,
    /// The names of those that they sign in with, such as `google`.
    pub providers: Vec<String>,
    pub created_at: String,
}

/// Which users to list.
#[derive(Clone, Debug)]
pub struct Page {
    /// Only the one with this address, in small letters.
    pub email: Option<String>,
    /// Only those whose address contains this, or the one with this ID.
    pub search: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            email: None,
            search: None,
            limit: 50,
            offset: 0,
        }
    }
}

/// An [`EndUser`] of the table `auth.users u`, for [`EndUser::parse`].
pub(super) const USER: &str = "json_build_object('id', u.id, 'email', u.email, 'role', u.role, \
    'blocked', u.blocked_at IS NOT NULL, 'has_password', u.password IS NOT NULL, \
    'providers', (SELECT coalesce(json_agg(i.provider ORDER BY i.provider), '[]') FROM auth.identities i WHERE i.user_id = u.id), \
    'created_at', u.created_at)::text";

impl EndUser {
    pub(super) fn parse(json: &str) -> laravel::Result<Self> {
        Ok(serde_json::from_str(json)?)
    }
}

/// The caller that has the permissions of this user, without a session. Only for who may use a secret key.
pub async fn act_as(project: &Project, database: &ProjectDatabase, id: &str) -> laravel::Result<Caller> {
    if !is_id(id) {
        return Err(ApiError::build(
            ErrorCode::InvalidBody,
            "`as` is neither a kind of key nor the ID of a user.",
            "Use `public`, `secret` or an `id` from `auth.users`.",
        ));
    }
    if project.schema_version < SINCE_SCHEMA {
        return Err(too_old());
    }
    let user_role = database
        .read(&Caller::Service, async |tx| {
            tx.query("SELECT role FROM auth.users WHERE id = $1::uuid")
                .bind(id)
                .scalar::<String>()
                .await
        })
        .await?;
    // Users of another service aren't in the table...
    let user_role = user_role.or_else(|| (!AuthSettings::of(project).issuers.is_empty()).then(|| "user".into()));
    let Some(user_role) = user_role else {
        return Err(ApiError::build(
            ErrorCode::NotFound,
            "This project has no user with this ID.",
            "`SELECT id, email FROM auth.users` lists them.",
        ));
    };

    Ok(Caller::User(claims(&id.to_lowercase(), &user_role)))
}

/// Whether it looks like `6f1c9d0e-3b52-4c1a-9a57-2f0f3f5f8b11`. Postgres would fail on anything else.
pub(super) fn is_id(text: &str) -> bool {
    text.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        && text.chars().all(|char| char == '-' || char.is_ascii_hexdigit())
}

/// What policies can read about a user, with `auth.uid()` and `auth.user_role()`.
pub(super) fn claims(id: &str, user_role: &str) -> serde_json::Value {
    json!({ "sub": id, "role": "authenticated", "user_role": user_role })
}

fn too_old() -> laravel::Error {
    ApiError::build(
        ErrorCode::ProjectNotReady,
        "This project was made before StacShip had this kind of sign-in.",
        "Whoever runs the StacShip server upgrades it with the command `projects:upgrade`.",
    )
}

/// The project's database, if people can sign in there.
pub(super) fn open(connections: &ProjectConnections, project: &Project) -> laravel::Result<ProjectDatabase> {
    let database = connections.open(project)?;
    check_version(project)?;

    Ok(database)
}

pub(super) fn check_version(project: &Project) -> laravel::Result<()> {
    if project.schema_version < SIGN_IN_SINCE_SCHEMA {
        return Err(too_old());
    }

    Ok(())
}

pub(super) async fn find_by_email(tx: &mut Transaction<'_>, email: &str) -> laravel::Result<Option<EndUser>> {
    one(
        tx,
        "SELECT {USER} FROM auth.users u WHERE lower(u.email) = $1",
        &[Some(email)],
    )
    .await
}

pub(super) async fn by_id(tx: &mut Transaction<'_>, id: &str) -> laravel::Result<Option<EndUser>> {
    one(tx, "SELECT {USER} FROM auth.users u WHERE u.id = $1::uuid", &[Some(id)]).await
}

pub(super) async fn by_identity(
    tx: &mut Transaction<'_>,
    provider: &str,
    subject: &str,
) -> laravel::Result<Option<EndUser>> {
    one(
        tx,
        "SELECT {USER} FROM auth.users u
         WHERE u.id = (SELECT o.user_id FROM auth.identities o WHERE o.provider = $1 AND o.subject = $2)",
        &[Some(provider), Some(subject)],
    )
    .await
}

/// Run `sql`, whose `{USER}` is what it answers, with texts for its values.
async fn one(tx: &mut Transaction<'_>, sql: &str, values: &[Option<&str>]) -> laravel::Result<Option<EndUser>> {
    let mut query = tx.query(AssertSqlSafe(sql.replace("{USER}", USER)));
    for value in values {
        query = query.bind(value.map(str::to_owned));
    }

    query
        .scalar::<String>()
        .await?
        .map(|user| EndUser::parse(&user))
        .transpose()
}

/// Add a user whose address is known to be theirs. `None` if it has an account.
pub(super) async fn add(
    tx: &mut Transaction<'_>,
    email: &str,
    password: Option<&str>,
    role: Option<&str>,
) -> laravel::Result<Option<EndUser>> {
    one(
        tx,
        "INSERT INTO auth.users AS u (email, password, role) VALUES ($1, $2, coalesce($3, 'user'))
         ON CONFLICT (lower(email)) DO NOTHING RETURNING {USER}",
        &[Some(email), password, role],
    )
    .await
}

/// A page of the project's users, the newest first, and how many there are.
pub async fn list(
    connections: &ProjectConnections,
    project: &Project,
    page: &Page,
) -> laravel::Result<(Vec<EndUser>, i64)> {
    const WANTED: &str = "($1::text IS NULL OR lower(u.email) = $1)
        AND ($2::text IS NULL OR u.id::text = $2 OR position($2 IN lower(u.email)) > 0)";
    let search = page.search.as_ref().map(|text| text.trim().to_ascii_lowercase());
    if search.as_ref().is_some_and(|text| text.contains('\0')) {
        return Ok((Vec::new(), 0));
    }

    open(connections, project)?
        .run_for_sign_in(async |tx| {
            let total = tx
                .query(AssertSqlSafe(format!(
                    "SELECT count(*) FROM auth.users u WHERE {WANTED}"
                )))
                .bind(page.email.clone())
                .bind(search.clone())
                .scalar::<i64>()
                .await?
                .unwrap_or_default();
            let rows = tx
                .query(AssertSqlSafe(format!(
                    "SELECT {USER} AS found FROM auth.users u WHERE {WANTED}
                     ORDER BY u.created_at DESC, u.id LIMIT $3 OFFSET $4"
                )))
                .bind(page.email.clone())
                .bind(search)
                .bind(page.limit)
                .bind(page.offset)
                .select()
                .await?;
            let users = rows
                .iter()
                .map(|row| EndUser::parse(&row.try_get::<String>("found")?))
                .collect::<laravel::Result<_>>()?;

            Ok((users, total))
        })
        .await
}

pub async fn find(connections: &ProjectConnections, project: &Project, id: &str) -> laravel::Result<EndUser> {
    check_id(id)?;
    open(connections, project)?
        .run_for_sign_in(async |tx| by_id(tx, id).await)
        .await?
        .ok_or_else(missing)
}

/// Add a user without asking them. One without a password chooses it with "forgotten password".
pub async fn create(
    connections: &ProjectConnections,
    project: &Project,
    email: &str,
    password: Option<&str>,
    role: Option<&str>,
) -> laravel::Result<EndUser> {
    let database = open(connections, project)?;
    let email = checked_email(email)?;
    if let Some(role) = role {
        check_role(role)?;
    }
    let password = match password {
        Some(password) => {
            passwords::check_length(password)?;
            Some(passwords::hash(password).await?)
        }
        None => None,
    };

    database
        .run_for_sign_in(async |tx| {
            let added = add(tx, &email, password.as_deref(), role).await?;
            if let Some(user) = &added {
                note(project, "user.added", format!("Added the user {}", user.id)).await?;
            }

            Ok(added)
        })
        .await?
        .ok_or_else(|| {
            ApiError::build(
                ErrorCode::AlreadyExists,
                "This project already has a user with this address.",
                "Find them with `GET /api/v1/auth/users?email=`.",
            )
        })
}

/// Change a user's role, or whether they may sign in. Blocking someone signs them out everywhere and stops their agents.
pub async fn update(
    connections: &ProjectConnections,
    project: &Project,
    id: &str,
    role: Option<&str>,
    blocked: Option<bool>,
) -> laravel::Result<EndUser> {
    check_id(id)?;
    if let Some(role) = role {
        check_role(role)?;
    }
    if role.is_none() && blocked.is_none() {
        return Err(ApiError::build(
            ErrorCode::InvalidBody,
            "There is nothing to change.",
            "Send `role`, `blocked` or both.",
        ));
    }

    let user = open(connections, project)?
        .run_for_sign_in(async |tx| {
            if blocked == Some(true) {
                sessions::end_all(tx, id, None).await?;
            }

            let changed = one(
                tx,
                "UPDATE auth.users u SET role = coalesce($2, role), updated_at = now(),
                     blocked_at = CASE $3 WHEN 'true' THEN coalesce(blocked_at, now()) WHEN 'false' THEN NULL ELSE blocked_at END
                 WHERE u.id = $1::uuid RETURNING {USER}",
                &[Some(id), role, blocked.map(|blocked| if blocked { "true" } else { "false" })],
            )
            .await?;
            if changed.is_some() {
                let mut done = Vec::new();
                if let Some(role) = role {
                    done.push(format!("Gave the user {id} the role {role}"));
                }
                if let Some(blocked) = blocked {
                    done.push(format!("{} the user {id}", if blocked { "Blocked" } else { "Unblocked" }));
                }
                note(project, "user.changed", done.join(". ")).await?;
            }

            Ok(changed)
        })
        .await?
        .ok_or_else(missing)?;
    if user.blocked {
        stop_agents(project, id).await;
    }

    Ok(user)
}

/// Just before the change is saved. It has the user's ID and not their address, which is the customer's to keep.
async fn note(project: &Project, action: &'static str, summary: String) -> laravel::Result<()> {
    audit::on_project_by_person(project.id, action, summary).await
}

/// The user is already blocked or gone, so their agents can't do anything more even if this fails.
async fn stop_agents(project: &Project, id: &str) {
    if let Err(error) = runs::cancel_of_user(project.id, id).await {
        laravel::report(error);
    }
}

/// Delete a user for good, with every row that the project's tables delete along with them. Their agents stop.
pub async fn delete(connections: &ProjectConnections, project: &Project, id: &str) -> laravel::Result<()> {
    check_id(id)?;
    let deleted = open(connections, project)?.delete_user(project.id, id).await.map_err(|error| {
        let code = error
            .downcast_ref::<DatabaseError>()
            .and_then(DatabaseError::as_server_error)
            .and_then(|server| server.code.clone());
        if code.as_deref().is_some_and(|code| code == "23503" || code == "23001") {
            ApiError::build(
                ErrorCode::ReferenceConflict,
                "Rows of the project still belong to this user, so nothing was deleted.",
                "Let the column say `REFERENCES auth.users (id) ON DELETE CASCADE`, or `SET NULL` to keep the rows.",
            )
        } else {
            data_api::answer(error)
        }
    })?;

    if !deleted {
        return Err(missing());
    }
    stop_agents(project, id).await;

    Ok(())
}

pub(super) fn checked_email(email: &str) -> laravel::Result<String> {
    emails::normalize(email).ok_or_else(|| {
        ApiError::build(
            ErrorCode::InvalidBody,
            "This isn't an email address.",
            "Ask the person to check it. It looks like `ada@example.com`.",
        )
    })
}

fn check_role(role: &str) -> laravel::Result<()> {
    let fits =
        (1..=MAX_ROLE).contains(&role.len()) && role.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if fits {
        return Ok(());
    }

    Err(ApiError::build(
        ErrorCode::InvalidBody,
        "This isn't a name for a role.",
        "Use up to 50 letters, digits, `_` and `-`, such as `editor`.",
    ))
}

fn check_id(id: &str) -> laravel::Result<()> {
    if is_id(id) { Ok(()) } else { Err(missing()) }
}

fn missing() -> laravel::Error {
    ApiError::build(
        ErrorCode::NotFound,
        "This project has no user with this ID.",
        "`GET /api/v1/auth/users` lists them.",
    )
}
