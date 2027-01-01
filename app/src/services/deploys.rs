//! Applies a project's `migrations/*.sql` and `policies/*.sql` to its database, and then switches to its new agents.
//!
//! - A migration runs once, in the order of the file names. Applied ones can't change.
//! - The policies that come from files are replaced whenever something changes, so the files always say what's true.
//! - A deploy is one transaction: all of it is applied or none of it. A plan is the same transaction, undone.
//! - The agents and the settings change after that, because new ones may need the new tables. If this fails, deploying
//!   again does it.

use std::collections::BTreeMap;

use laravel::db::{self, AssertSqlSafe, Transaction};
use laravel::model::create;
use laravel::validation::invalid;
use serde::{Deserialize, Deserializer, Serialize};

use super::agent_versions::Change;
use super::audit;
use super::auth_settings::{self, AuthSettings};
use super::bucket_settings::{self, Buckets};
use super::change_settings::{self, Changes};
use super::data_api::quote;
use super::live_feed;
use super::live_settings::{self, Live};
use super::project_connections::ProjectConnections;
use super::project_database::ProjectDatabase;
use super::schedules::{self, Schedules};
use super::sql::{self, SqlError};
use super::webhooks::{self, Webhooks};
use super::work_settings::{self, Jobs};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{Deploy, DeployStatus, Project};

const MAX_FILES: usize = 1000;

/// File names and what's in them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Files {
    #[serde(default)]
    pub migrations: BTreeMap<String, String>,
    #[serde(default)]
    pub policies: BTreeMap<String, String>,
    /// The SHA-256 of the uploaded agents, or null for a project without any. They stay as they are when it's left out.
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub agents: Option<Option<String>>,
    /// `[auth]` of `stacship.toml`, or null for the defaults. It stays as it is when it's left out.
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub auth: Option<Option<AuthSettings>>,
    /// `[buckets]` of `stacship.toml`, or null for none. They stay as they are when it's left out.
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub buckets: Option<Option<Buckets>>,
    /// `[jobs]` of `stacship.toml`, or null for none. They stay as they are when it's left out.
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub jobs: Option<Option<Jobs>>,
    /// `[schedules]` of `stacship.toml`, or null for none. They stay as they are when it's left out.
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub schedules: Option<Option<Schedules>>,
    /// `[webhooks]` of `stacship.toml`, or null for none. They stay as they are when it's left out.
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub webhooks: Option<Option<Webhooks>>,
    /// `[changes]` of `stacship.toml`, or null for none. They stay as they are when it's left out.
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub changes: Option<Option<Changes>>,
    /// `[live]` of `stacship.toml`, or null for none. It stays as it is when it's left out.
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub live: Option<Option<Live>>,
}

/// Tells null from a field that isn't there.
fn given<'de, D: Deserializer<'de>, T: Deserialize<'de>>(field: D) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(field).map(Some)
}

/// What a deploy does.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// The files that run.
    pub files: Vec<String>,
    pub changes: Vec<String>,
    /// What loses data or opens it to everyone. A person has to approve these.
    pub needs_approval: Vec<String>,
    /// Things that are allowed but may be a mistake.
    pub notes: Vec<String>,
}

impl Plan {
    fn add(&mut self, other: &Self) {
        // Two parts of `stacship.toml` can change at once...
        for file in &other.files {
            if !self.files.contains(file) {
                self.files.push(file.clone());
            }
        }
        self.changes.extend_from_slice(&other.changes);
        self.needs_approval.extend_from_slice(&other.needs_approval);
        self.notes.extend_from_slice(&other.notes);
    }
}

#[derive(Debug)]
pub enum Outcome {
    Applied(Plan),
    /// Nothing was changed, because it was only a plan or needs approval first.
    Planned(Plan),
}

/// A file that was applied.
#[derive(Debug, Serialize)]
pub struct AppliedFile {
    pub path: String,
    pub applied_at: String,
}

/// Undoes the transaction of a plan.
#[derive(Debug, thiserror::Error)]
#[error("only a plan")]
struct Undo;

/// Work out what deploying `files` would do, by doing it and undoing it.
pub async fn plan(connections: &ProjectConnections, project: &Project, files: &Files) -> laravel::Result<Plan> {
    match run(connections, project, files, None, "").await? {
        Outcome::Applied(plan) | Outcome::Planned(plan) => Ok(plan),
    }
}

/// Deploy for an API key. What needs approval is saved for a person to decide on.
pub async fn request(
    connections: &ProjectConnections,
    project: &Project,
    key_name: &str,
    files: Files,
) -> laravel::Result<Outcome> {
    let outcome = run(connections, project, &files, Some(&[]), "deploy.applied").await?;

    db::transaction(async |_| {
        // Only the latest files matter...
        project
            .deploys()
            .filter(Deploy::status.eq(DeployStatus::Waiting))
            .delete()
            .await?;
        if let Outcome::Planned(plan) = &outcome {
            create!(Deploy {
                project,
                key_name,
                files: Some(files.clone()),
                plan: plan.clone(),
                status: DeployStatus::Waiting,
            })
            .await?;
            let summary = format!(
                "Asked to deploy, which needs approval: {}",
                plan.needs_approval.join(", ")
            );
            audit::on_project(project.id, "deploy.requested", summary).await?;
        }

        Ok(())
    })
    .await?;

    Ok(outcome)
}

/// Apply a deploy that waited for approval. Fails when it would now do something the person didn't see.
pub async fn approve(
    connections: &ProjectConnections,
    project: &Project,
    deploy: &Deploy,
    approver: &str,
) -> laravel::Result<()> {
    let Some(files) = &*deploy.files else {
        invalid!(deploy => "This was already decided.");
    };
    let approved = Some(&deploy.plan.needs_approval[..]);
    if let Outcome::Planned(plan) = run(connections, project, files, approved, "deploy.approved").await? {
        Deploy::query()
            .filter(Deploy::id.eq(deploy.id) & Deploy::status.eq(DeployStatus::Waiting))
            .update()
            .plan(plan)
            .await?;
        invalid!(deploy => "The project has changed since, so this would now do more. Check it again.");
    }

    decide(deploy, DeployStatus::Approved, approver).await
}

pub async fn reject(deploy: &Deploy, person: &str) -> laravel::Result<()> {
    db::transaction(async |_| {
        decide(deploy, DeployStatus::Rejected, person).await?;
        let summary = format!("Rejected the deploy of the key “{}”", deploy.key_name);

        audit::on_project(deploy.project_id, "deploy.rejected", summary).await
    })
    .await
}

async fn decide(deploy: &Deploy, status: DeployStatus, person: &str) -> laravel::Result<()> {
    let decided = Deploy::query()
        .filter(Deploy::id.eq(deploy.id) & Deploy::status.eq(DeployStatus::Waiting))
        .update()
        .status(status)
        .decided_by(person)
        .files(None::<Files>)
        .await?;
    if decided == 0 {
        invalid!(deploy => "This was already decided. Reload the page.");
    }

    Ok(())
}

/// The files that make up the project's database now.
pub async fn applied_files(database: &ProjectDatabase) -> laravel::Result<Vec<AppliedFile>> {
    let rows = database
        .run_as_owner(async |tx| {
            if !has_history(tx).await? {
                return Ok(Vec::new());
            }
            tx.query("SELECT path, to_json(applied_at) #>> '{}' AS at FROM stacship.files ORDER BY applied_at DESC, path DESC")
                .select()
                .await
        })
        .await?;

    rows.iter()
        .map(|row| {
            Ok(AppliedFile {
                path: row.try_get("path")?,
                applied_at: row.try_get("at")?,
            })
        })
        .collect()
}

/// Without `approved` this is only a plan. With it, the deploy is applied unless it needs an approval that isn't there.
/// Then `action` says in the log that it was.
async fn run(
    connections: &ProjectConnections,
    project: &Project,
    files: &Files,
    approved: Option<&[String]>,
    action: &'static str,
) -> laravel::Result<Outcome> {
    let files = check_names(files)?;
    let agents = match &files.agents {
        Some(wanted) => Change::to_file(project.id, wanted.as_deref()).await?,
        None => Change::default(),
    };
    let auth = match &files.auth {
        Some(wanted) => auth_settings::Change::to(project, wanted.clone().unwrap_or_default()).await?,
        None => auth_settings::Change::default(),
    };
    let buckets = match &files.buckets {
        Some(wanted) => bucket_settings::Change::to(project, wanted.clone().unwrap_or_default()).await?,
        None => bucket_settings::Change::default(),
    };
    // New agents can have the name of a job that's already there...
    let version = match files.agents {
        Some(_) => agents.version(),
        None => project.agent_version_id,
    };
    let jobs = files.jobs.clone().map(Option::unwrap_or_default);
    let jobs = work_settings::Change::to(project, jobs, version).await?;
    let schedules = files.schedules.clone().map(Option::unwrap_or_default);
    let schedules = schedules::Change::to(project, schedules, &jobs.wanted, version).await?;
    let webhooks = files.webhooks.clone().map(Option::unwrap_or_default);
    let webhooks = webhooks::Change::to(project, webhooks, &jobs.wanted, version).await?;
    let changes = files.changes.clone().map(Option::unwrap_or_default);
    let changes = change_settings::Change::to(project, changes, &jobs.wanted, version).await?;
    let live = live_settings::Change::to(project, files.live.clone().map(Option::unwrap_or_default))?;
    let mut plan = None;
    let result = connections
        .open(project)?
        .run_as_owner(async |tx| {
            let mut done = deploy(tx, &files, &changes, &live).await?;
            done.add(&agents.plan);
            done.add(&auth.plan);
            done.add(&buckets.plan);
            done.add(&jobs.plan);
            done.add(&schedules.plan);
            done.add(&webhooks.plan);
            done.add(&changes.plan);
            done.add(&live.plan);
            let allowed =
                approved.is_some_and(|approved| done.needs_approval.iter().all(|item| approved.contains(item)));
            let summary = summary_of(&done, action);
            plan = Some(done);
            if !allowed {
                return Err(Undo.into());
            }
            // The last thing before the changes are saved...
            if let Some(summary) = summary {
                audit::on_project(project.id, action, summary).await?;
            }

            Ok(())
        })
        .await;

    match (result, plan) {
        (Ok(()), Some(plan)) => {
            agents.activate().await?;
            auth.activate().await?;
            buckets.activate().await?;
            jobs.activate().await?;
            schedules.activate().await?;
            webhooks.activate().await?;
            changes.activate().await?;
            // Other tables and policies can change what everyone sees...
            let must_reload = live.is_live() && !plan.files.is_empty();
            live.activate().await?;
            if must_reload {
                live_feed::reload(project.id).await?;
            }
            Ok(Outcome::Applied(plan))
        }
        (Err(error), Some(plan)) if error.is::<Undo>() => Ok(Outcome::Planned(plan)),
        (Err(error), _) if sql::is_locked(&error) => Err(locked()),
        (Err(error), _) => Err(error),
        (Ok(()), None) => Err(laravel::Error::msg("the deploy had no result")),
    }
}

/// What a deploy did, for the log. `None` when nothing was different and nobody decided anything.
fn summary_of(plan: &Plan, action: &str) -> Option<String> {
    let done: Vec<_> = plan.files.iter().chain(&plan.changes).map(String::as_str).collect();
    let done = done.join(", ");

    match action {
        "deploy.approved" if done.is_empty() => Some("Approved a deploy that had nothing left to do".into()),
        "deploy.approved" => Some(format!("Approved and deployed {done}")),
        _ => (!done.is_empty()).then(|| format!("Deployed {done}")),
    }
}

fn locked() -> laravel::Error {
    ApiError::build(
        ErrorCode::TableLocked,
        "Another deploy or query is using these tables. Nothing was applied.",
        "Try again in a moment.",
    )
}

fn failed(problem: String) -> laravel::Error {
    ApiError::build(
        ErrorCode::SqlFailed,
        format!("{problem}. Nothing was applied."),
        "Correct that file and deploy again.",
    )
}

fn check_names(files: &Files) -> laravel::Result<Files> {
    if files.migrations.len() + files.policies.len() > MAX_FILES {
        return Err(ApiError::build(
            ErrorCode::InvalidFiles,
            format!("A deploy can have {MAX_FILES} files at most."),
            "Combine files that weren't applied yet.",
        ));
    }
    for name in files.migrations.keys().chain(files.policies.keys()) {
        if !name.ends_with(".sql") || name.len() > 200 || name.contains(['/', '\\']) || name.contains(char::is_control)
        {
            return Err(ApiError::build(
                ErrorCode::InvalidFiles,
                format!("`{name}` isn't a file name that ends in `.sql`."),
                "Use names without folders, such as `0001_menus.sql`.",
            ));
        }
    }
    // The same file has other line endings when it's checked out on Windows...
    let clean = |files: &BTreeMap<String, String>| {
        files
            .iter()
            .map(|(name, sql)| (name.clone(), sql.replace("\r\n", "\n")))
            .collect()
    };

    Ok(Files {
        migrations: clean(&files.migrations),
        policies: clean(&files.policies),
        agents: files.agents.clone(),
        auth: files.auth.clone(),
        buckets: files.buckets.clone(),
        jobs: files.jobs.clone(),
        schedules: files.schedules.clone(),
        webhooks: files.webhooks.clone(),
        changes: files.changes.clone(),
        live: files.live.clone(),
    })
}

async fn deploy(
    tx: &mut Transaction<'_>,
    files: &Files,
    changes: &change_settings::Change,
    live: &live_settings::Change,
) -> laravel::Result<Plan> {
    prepare(tx).await?;
    let applied = history(tx).await?;
    let pending = pending_migrations(files, &applied)?;
    let policies: BTreeMap<String, &String> = in_folder("policies", &files.policies);
    let policies_changed = applied
        .iter()
        .filter(|(path, _)| path.starts_with("policies/"))
        .map(|(path, sql)| (path.as_str(), sql.as_str()))
        .ne(policies.iter().map(|(path, sql)| (path.as_str(), sql.as_str())));
    // Only when something needs it, because this waits for everyone who uses these tables...
    let sets_changes = !pending.is_empty() || changes.differs();
    let sets_live = !pending.is_empty() || live.differs();
    if sets_changes {
        changes.drop_triggers(tx).await?;
    }
    if sets_live {
        live.drop_triggers(tx).await?;
    }
    let add_triggers = async |tx: &mut Transaction<'_>| {
        if sets_changes {
            changes.add_triggers(tx).await?;
        }
        if sets_live {
            live.add_triggers(tx).await?;
        }

        Ok::<_, laravel::Error>(())
    };
    if pending.is_empty() && !policies_changed {
        add_triggers(tx).await?;

        return Ok(Plan::default());
    }

    let before = snapshot(tx).await?;
    // Policies can depend on columns that a migration removes, so they go first...
    drop_file_policies(tx).await?;
    let mut plan = Plan::default();
    for (path, sql) in &pending {
        run_file(tx, path, sql).await?;
        remember(tx, path, sql).await?;
        plan.files.push(path.clone());
    }
    let manual = policy_ids(tx).await?;
    for (path, sql) in &policies {
        run_file(tx, path, sql).await?;
        remember(tx, path, sql).await?;
        if applied.get(path) != Some(*sql) {
            plan.files.push(path.clone());
        }
    }
    for path in applied.keys() {
        if path.starts_with("policies/") && !policies.contains_key(path) {
            plan.files.push(format!("{path} (removed)"));
            tx.query("DELETE FROM stacship.files WHERE path = $1")
                .bind(path.as_str())
                .delete()
                .await?;
        }
    }
    tx.query(
        "INSERT INTO stacship.policies (relation, name)
         SELECT polrelid, polname FROM pg_policy
         WHERE oid::bigint::text NOT IN (SELECT json_array_elements_text($1::json))",
    )
    .bind(serde_json::to_string(&manual)?)
    .insert()
    .await?;

    refuse_circles(tx).await?;
    add_triggers(tx).await?;

    let after = snapshot(tx).await?;
    compare(&before, &after, &mut plan);

    Ok(plan)
}

async fn has_history(tx: &mut Transaction<'_>) -> laravel::Result<bool> {
    let exists = tx
        .query("SELECT to_regclass('stacship.files') IS NOT NULL")
        .scalar::<bool>()
        .await?;

    Ok(exists == Some(true))
}

/// The history lives in the project's own database, so it's saved in the same transaction as the changes.
async fn prepare(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // One deploy at a time...
    tx.query("SELECT pg_advisory_xact_lock(7823002)::text")
        .select_one()
        .await?;
    if has_history(tx).await? {
        return Ok(());
    }
    tx.query(
        "CREATE SCHEMA IF NOT EXISTS stacship;
         CREATE TABLE stacship.files (path text PRIMARY KEY, sql text NOT NULL, applied_at timestamptz NOT NULL DEFAULT now());
         CREATE TABLE stacship.policies (relation regclass NOT NULL, name name NOT NULL)",
    )
    .unprepared()
    .await?;

    Ok(())
}

async fn history(tx: &mut Transaction<'_>) -> laravel::Result<BTreeMap<String, String>> {
    tx.query("SELECT path, sql FROM stacship.files")
        .select()
        .await?
        .iter()
        .map(|row| Ok((row.try_get("path")?, row.try_get("sql")?)))
        .collect()
}

async fn remember(tx: &mut Transaction<'_>, path: &str, sql: &str) -> laravel::Result<()> {
    tx.query(
        "INSERT INTO stacship.files AS f (path, sql) VALUES ($1, $2)
         ON CONFLICT (path) DO UPDATE SET sql = excluded.sql,
             applied_at = CASE f.sql WHEN excluded.sql THEN f.applied_at ELSE now() END",
    )
    .bind(path)
    .bind(sql)
    .insert()
    .await?;

    Ok(())
}

fn in_folder<'a>(folder: &str, files: &'a BTreeMap<String, String>) -> BTreeMap<String, &'a String> {
    files
        .iter()
        .map(|(name, sql)| (format!("{folder}/{name}"), sql))
        .collect()
}

/// The migrations that haven't run yet, after checking that those that have are still the same.
fn pending_migrations(files: &Files, applied: &BTreeMap<String, String>) -> laravel::Result<BTreeMap<String, String>> {
    let migrations = in_folder("migrations", &files.migrations);
    for (path, sql) in applied.iter().filter(|(path, _)| path.starts_with("migrations/")) {
        return Err(match migrations.get(path) {
            Some(current) if *current == sql => continue,
            Some(_) => ApiError::build(
                ErrorCode::MigrationChanged,
                format!("`{path}` changed after it was applied."),
                "Undo that change, and put it in a new migration.",
            ),
            None => ApiError::build(
                ErrorCode::MigrationMissing,
                format!("`{path}` was applied but is missing from your files."),
                "Get the latest version of the files.",
            ),
        });
    }

    Ok(migrations
        .into_iter()
        .filter(|(path, _)| !applied.contains_key(path))
        .map(|(path, sql)| (path, sql.clone()))
        .collect())
}

async fn run_file(tx: &mut Transaction<'_>, path: &str, sql: &str) -> laravel::Result<()> {
    let owner = current_role(tx).await?;
    let result = sql::run(tx, sql).await;
    if let Err(error) = result {
        return Err(match error.downcast_ref::<SqlError>() {
            Some(problem) if problem.is_locked() => locked(),
            Some(problem) => failed(format!("`{path}`, {problem}")),
            None => error,
        });
    }
    // A file may switch its role or search path. The next one starts fresh, and deferred checks run now...
    tx.query(AssertSqlSafe(format!(
        "SET LOCAL ROLE {}; RESET search_path; SET CONSTRAINTS ALL IMMEDIATE",
        quote(&owner)
    )))
    .unprepared()
    .await
    .map_err(|error| match sql::explain(&error) {
        Some(message) => failed(format!("`{path}`: {message}")),
        None => error,
    })?;

    Ok(())
}

/// Policies that look into each other's tables can be created, but Postgres then refuses every request that needs them.
/// Preparing such requests finds out, without running them.
async fn refuse_circles(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let owner = current_role(tx).await?;
    let user = owner.replace("_owner", "_authenticated");
    tx.query(AssertSqlSafe(format!("SET LOCAL ROLE {}", quote(&user))))
        .unprepared()
        .await?;
    tx.query(
        "DO $$
         DECLARE
             work record;
         BEGIN
             PERFORM set_config('stacship.circle', '', true);
             FOR work IN
                 SELECT what, sql FROM (
                     SELECT DISTINCT polrelid AS id, polrelid::regclass::text AS name FROM pg_catalog.pg_policy
                 ) secured
                 CROSS JOIN LATERAL (
                     SELECT quote_ident(attname) AS name FROM pg_catalog.pg_attribute
                     WHERE attrelid = id AND attnum > 0 AND NOT attisdropped AND attgenerated = '' AND attidentity <> 'a'
                     ORDER BY attnum LIMIT 1
                 ) a_column
                 CROSS JOIN LATERAL (VALUES
                     ('read `' || secured.name || '`', format('SELECT FROM %s', secured.name)),
                     ('add rows to `' || secured.name || '`', format('INSERT INTO %s DEFAULT VALUES', secured.name)),
                     ('change rows of `' || secured.name || '`',
                         format('UPDATE %s SET %s = %2$s', secured.name, a_column.name)),
                     ('delete rows of `' || secured.name || '`', format('DELETE FROM %s', secured.name))
                 ) requests (what, sql)
             LOOP
                 BEGIN
                     EXECUTE 'EXPLAIN ' || work.sql;
                 EXCEPTION
                     WHEN invalid_object_definition THEN
                         PERFORM set_config('stacship.circle', work.what, true);
                         EXIT;
                     WHEN OTHERS THEN
                         NULL;
                 END;
             END LOOP;
         END $$",
    )
    .unprepared()
    .await?;
    let found = tx
        .query("SELECT current_setting('stacship.circle')")
        .scalar::<String>()
        .await?
        .unwrap_or_default();
    tx.query(AssertSqlSafe(format!("SET LOCAL ROLE {}", quote(&owner))))
        .unprepared()
        .await?;
    if found.is_empty() {
        return Ok(());
    }

    Err(ApiError::build(
        ErrorCode::SqlFailed,
        format!(
            "Users couldn't {found}: its policies look into a table whose policies look back, and Postgres refuses such \
             a circle. Nothing was applied."
        ),
        "Let only one of the two look into the other. Check the rest in a trigger, or in a function with \
         `SECURITY DEFINER` that only answers about `auth.uid()`.",
    ))
}

async fn current_role(tx: &mut Transaction<'_>) -> laravel::Result<String> {
    tx.query("SELECT current_user::text")
        .scalar::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("there is no current role"))
}

async fn policy_ids(tx: &mut Transaction<'_>) -> laravel::Result<Vec<i64>> {
    tx.query("SELECT oid::bigint AS id FROM pg_policy")
        .select()
        .await?
        .iter()
        .map(|row| row.try_get("id"))
        .collect()
}

/// Drop the policies that came from files. Those made in a migration or the SQL editor stay.
async fn drop_file_policies(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let drops = tx
        .query(
            "SELECT format('DROP POLICY %I ON %s', p.polname, p.polrelid::regclass) AS sql
             FROM stacship.policies f JOIN pg_policy p ON p.polrelid = f.relation AND p.polname = f.name",
        )
        .select()
        .await?;
    for row in &drops {
        tx.query(AssertSqlSafe(row.try_get::<String>("sql")?))
            .unprepared()
            .await?;
    }
    tx.query("DELETE FROM stacship.policies").delete().await?;

    Ok(())
}

/// A table as it is at some point in the deploy.
#[derive(Debug, Deserialize)]
struct Table {
    name: String,
    public: bool,
    secured: bool,
    policies: u32,
    has_data: bool,
    /// Rows deleted in this transaction.
    deleted: i64,
    /// Changes when the table is emptied or all of its rows are written again.
    file: i64,
    /// Names and types by number, which stays the same when a column is renamed.
    columns: BTreeMap<i32, (String, String)>,
}

/// A view as it is at some point in the deploy.
#[derive(Debug, Deserialize)]
struct View {
    name: String,
    materialized: bool,
    /// Public keys can use it, and it shows them rows that policies hide.
    open: bool,
    definition: String,
    columns: Vec<String>,
}

/// Tables and views by their id, which stays the same when one is renamed.
struct Snapshot {
    tables: BTreeMap<i64, Table>,
    views: BTreeMap<i64, View>,
}

async fn snapshot(tx: &mut Transaction<'_>) -> laravel::Result<Snapshot> {
    Ok(Snapshot {
        tables: tables(tx).await?,
        views: views(tx).await?,
    })
}

/// Views follow policies when they read with the permissions of whoever uses them. Materialized ones never do.
async fn views(tx: &mut Transaction<'_>) -> laravel::Result<BTreeMap<i64, View>> {
    tx.query(
        "SELECT c.oid::bigint AS id, json_build_object(
             'name', CASE n.nspname WHEN 'public' THEN c.relname ELSE n.nspname || '.' || c.relname END,
             'materialized', c.relkind = 'm',
             'definition', pg_get_viewdef(c.oid),
             'columns', (SELECT json_agg(a.attname ORDER BY a.attnum)
                 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped),
             'open', NOT coalesce((SELECT o.option_value::bool FROM pg_options_to_table(c.reloptions) o
                     WHERE o.option_name = 'security_invoker'), false)
                 AND EXISTS (SELECT FROM unnest(ARRAY['anon', 'authenticated']) kind,
                     LATERAL (SELECT regexp_replace(current_user, 'owner$', kind) AS name) role
                     WHERE has_any_column_privilege(role.name, c.oid, 'SELECT, INSERT, UPDATE')
                         OR has_table_privilege(role.name, c.oid, 'DELETE'))
         )::text AS details
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('v', 'm') AND NOT starts_with(n.nspname, 'pg_')
           AND n.nspname NOT IN ('information_schema', 'stacship', 'stacship_work')",
    )
    .select()
    .await?
    .iter()
    .map(|row| {
        let details: String = row.try_get("details")?;

        Ok((row.try_get("id")?, serde_json::from_str(&details)?))
    })
    .collect()
}

async fn tables(tx: &mut Transaction<'_>) -> laravel::Result<BTreeMap<i64, Table>> {
    let rows = tx
        .query(
            "SELECT c.oid::bigint AS id, json_build_object(
                 'name', CASE n.nspname WHEN 'public' THEN c.relname ELSE n.nspname || '.' || c.relname END,
                 'public', n.nspname = 'public',
                 'secured', c.relrowsecurity,
                 'policies', (SELECT count(*) FROM pg_policy p WHERE p.polrelid = c.oid),
                 'has_data', pg_relation_size(c.oid) > 0,
                 'file', c.relfilenode::bigint,
                 'deleted', pg_stat_get_xact_tuples_deleted(c.oid),
                 'columns', coalesce((SELECT json_object_agg(a.attnum, json_build_array(a.attname, format_type(a.atttypid, a.atttypmod)))
                     FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped), '{}')
             )::text AS details,
             -- Rows that were undone still take space, so look for real ones where nothing can hide them...
             CASE WHEN pg_relation_size(c.oid) > 0 AND NOT c.relforcerowsecurity AND has_table_privilege(c.oid, 'SELECT')
                 THEN format('SELECT %s::bigint AS id WHERE NOT EXISTS (SELECT FROM ONLY %s)', c.oid, c.oid::regclass)
             END AS check
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE c.relkind IN ('r', 'p') AND NOT starts_with(n.nspname, 'pg_')
               AND n.nspname NOT IN ('information_schema', 'stacship', 'stacship_work')",
        )
        .select()
        .await?;

    let mut tables = BTreeMap::new();
    let mut checks = Vec::new();
    for row in &rows {
        let details: String = row.try_get("details")?;
        tables.insert(row.try_get("id")?, serde_json::from_str::<Table>(&details)?);
        checks.extend(row.try_get::<Option<String>>("check")?);
    }
    if !checks.is_empty() {
        for row in &tx.query(AssertSqlSafe(checks.join(" UNION ALL "))).select().await? {
            if let Some(table) = tables.get_mut(&row.try_get::<i64>("id")?) {
                table.has_data = false;
            }
        }
    }

    Ok(tables)
}

fn policies(count: u32) -> String {
    match count {
        0 => "no policies".into(),
        1 => "1 policy".into(),
        _ => format!("{count} policies"),
    }
}

fn compare(before: &Snapshot, after: &Snapshot, plan: &mut Plan) {
    compare_tables(&before.tables, &after.tables, plan);
    compare_views(&before.views, &after.views, plan);
}

fn compare_views(before: &BTreeMap<i64, View>, after: &BTreeMap<i64, View>, plan: &mut Plan) {
    for (id, old) in before {
        if !after.contains_key(id) {
            plan.changes.push(format!("Drops view {}", old.name));
        }
    }
    for (id, new) in after {
        let name = &new.name;
        let old = before.get(id);
        match old {
            None => plan
                .changes
                .push(format!("Adds view {name} ({})", new.columns.join(", "))),
            Some(old) => {
                if old.name != *name {
                    plan.changes.push(format!("Renames view {} to {name}", old.name));
                }
                if old.definition != new.definition {
                    plan.changes.push(format!("Changes view {name}"));
                }
            }
        }
        // One that a person approved can show something else now...
        if new.open && old.is_none_or(|old| !old.open || old.definition != new.definition) {
            let kind = if new.materialized { "Materialized view" } else { "View" };
            plan.needs_approval.push(format!(
                "{kind} {name} skips policies, so anyone with a public key can use every row in it"
            ));
        }
    }
}

fn compare_tables(before: &BTreeMap<i64, Table>, after: &BTreeMap<i64, Table>, plan: &mut Plan) {
    for (id, old) in before {
        let name = &old.name;
        let Some(new) = after.get(id) else {
            if old.has_data {
                plan.needs_approval.push(format!("Drops table {name} and its rows"));
            } else {
                plan.changes.push(format!("Drops empty table {name}"));
            }
            continue;
        };
        if new.name != *name {
            plan.changes.push(format!("Renames table {name} to {}", new.name));
        }
        if old.has_data && !new.has_data {
            plan.needs_approval.push(format!("Removes all rows of {name}"));
        } else if old.has_data && new.deleted > old.deleted {
            plan.needs_approval.push(format!("Deletes rows of {name}"));
        } else if old.has_data && new.file != old.file {
            // Could be a harmless new column, or TRUNCATE with new rows after it. They look the same from here...
            plan.needs_approval
                .push(format!("Empties {name} or writes all of its rows again"));
        }
        for (number, (column, data_type)) in &old.columns {
            match new.columns.get(number) {
                None if old.has_data => {
                    plan.needs_approval
                        .push(format!("Drops column {name}.{column} and its values"));
                }
                None => plan.changes.push(format!("Drops column {name}.{column}")),
                Some((renamed, _)) if renamed != column => {
                    plan.changes
                        .push(format!("Renames column {name}.{column} to {renamed}"));
                }
                Some((_, changed)) if changed != data_type => {
                    plan.changes
                        .push(format!("Changes {name}.{column} from {data_type} to {changed}"));
                }
                Some(_) => {}
            }
        }
        for (number, (column, data_type)) in &new.columns {
            if !old.columns.contains_key(number) {
                plan.changes
                    .push(format!("Adds column {}.{column} ({data_type})", new.name));
            }
        }
        if old.policies != new.policies {
            plan.changes.push(format!(
                "Changes {} from {} to {}",
                new.name,
                old.policies,
                policies(new.policies)
            ));
        }
    }
    for (id, new) in after {
        let name = &new.name;
        let old = before.get(id);
        if old.is_none() {
            let columns: Vec<_> = new.columns.values().map(|(column, _)| column.as_str()).collect();
            plan.changes.push(format!(
                "Adds table {name} ({}) with {}",
                columns.join(", "),
                policies(new.policies)
            ));
        }
        if new.public && !new.secured && old.is_none_or(|old| old.secured || !old.public) {
            plan.needs_approval.push(format!(
                "Turns off row-level security for {name}, so anyone with a public key can read and change it"
            ));
        }
        if new.public && new.secured && new.policies == 0 && old.is_none_or(|old| old.policies > 0) {
            plan.notes
                .push(format!("{name} has no policies, so only secret keys can use it"));
        }
    }
}
