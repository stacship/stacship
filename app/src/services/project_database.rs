//! The only way to reach a customer's data: as one of the project's roles, in one transaction.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use laravel::db::{AssertSqlSafe, Connection, DatabaseError, Transaction};
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout};

use super::agents::MAX_VALUE;
use super::audit;
use super::data_api::quote;
use super::database_space::{self, Full, Space};
use super::end_users;
use super::failures::mistake;
use super::metering::Meter;
use super::plans::{self, TeamPlan};
use super::project_connections::{Lease, ProjectConnections};
use super::projects;
use super::provisioning::ProjectRef;
use super::row_changes;
use super::sql::{self, SqlError};
use super::storage_space::in_words;
use super::tokens::{self, Outside, Person, SignedIn};
use super::watchdog::{self, Why};
use crate::errors::{ApiError, ErrorCode};

/// Who a query runs as.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Caller {
    Anonymous,
    /// A signed-in end user, for as long as the session lasts. Every transaction checks that first.
    SignedIn(SignedIn),
    /// Someone who signed in at another service. Every transaction checks that they aren't blocked here.
    Outside(Outside),
    /// One of the app's users by ID, for their agents' runs. Those go on after signing out, so every transaction only
    /// checks that the user is still there and isn't blocked.
    Account(String),
    /// An end user whose claims are already known to be right.
    User(Value),
    /// The project's secret key. Skips row-level security.
    Service,
}

/// Postgres's code when it has no free memory or lock, often because of someone else.
const NO_ROOM: &str = "53200";
/// What a transaction that locked too much costs of the project's share of the time.
const LOCKING_COSTS: Duration = Duration::from_secs(60);
/// How long customers' own SQL may run.
const OWNER_LIMIT: Duration = Duration::from_secs(120);
const OWNER_SETTINGS: &str = "set_config('statement_timeout', '120s', true), set_config('lock_timeout', '5s', true), \
     set_config('client_connection_check_interval', '2s', true)";

/// How long everything else may take. A few slow queries would otherwise block the whole project.
const REQUEST_LIMIT: Duration = Duration::from_secs(20);
const REQUEST_SETTINGS: &str = "set_config('statement_timeout', '10s', true), set_config('lock_timeout', '5s', true), \
     set_config('client_connection_check_interval', '2s', true)";

tokio::task_local! {
    static INSIDE: ();
}

/// One project's database. It only uses a connection while something runs, so it can be kept for as long as needed.
#[derive(Clone)]
pub struct ProjectDatabase {
    project: ProjectRef,
    password: Arc<str>,
    connections: ProjectConnections,
    /// The project's ID, if changes in its database can start something.
    watched: Option<u64>,
    /// The project's ID, if its database has a limit. Only tests have one without.
    limited: Option<u64>,
}

/// Who makes the changes of a transaction, for what they start.
pub(super) struct Maker<'a> {
    pub project_id: u64,
    pub caller: &'a Caller,
    /// The agent's run that makes them.
    pub run: Option<&'a str>,
}

impl ProjectDatabase {
    /// Use [`ProjectConnections::open`] to get one.
    pub(super) fn new(project: ProjectRef, password: Arc<str>, connections: ProjectConnections) -> Self {
        Self {
            project,
            password,
            connections,
            watched: None,
            limited: None,
        }
    }

    /// Keep its size within what the project may use.
    pub(super) fn limited(mut self, project_id: u64) -> Self {
        self.limited = Some(project_id);
        self
    }

    /// Fail when the project's queries took more than their share of the time.
    async fn wait_for_turn(&self) -> laravel::Result<()> {
        let Some(project_id) = self.limited else {
            return Ok(());
        };
        let Some(share) = plans::limits(project_id).await?.database_time else {
            return Ok(());
        };
        let Some(wait) = laravel::resolve::<Meter>().await?.wait_for_database(project_id, share) else {
            return Ok(());
        };

        Err(ApiError::build(
            ErrorCode::RateLimited,
            "This project's queries took more than their share of the database's time, which others need, too.",
            "Wait as long as `Retry-After` says. Find the slow queries, and add an index for what they filter and sort by.",
        )
        .with_header("Retry-After", wait.as_secs_f64().ceil().to_string()))
    }

    /// Count how long the project's own work took.
    async fn count_time(&self, took: Duration) -> laravel::Result<()> {
        if let Some(project_id) = self.limited
            && let Some(share) = plans::limits(project_id).await?.database_time
        {
            let meter = laravel::resolve::<Meter>().await?;
            meter.count_database_time(project_id, share, took);
        }

        Ok(())
    }

    /// Say why Postgres ended the connection, if it did. The work began at `start`.
    async fn explain<T>(&self, done: laravel::Result<T>, start: Instant) -> laravel::Result<T> {
        let (Err(error), Some(project_id)) = (&done, self.limited) else {
            return done;
        };
        if server_code(error) == Some(NO_ROOM) {
            return Err(ApiError::build(
                ErrorCode::ProjectBusy,
                "The database server has no room for this right now. Nothing was changed.",
                "Try again in a moment. If it never works, do it in smaller steps, with fewer tables and locks at once.",
            ));
        }
        if !was_stopped(error) {
            return done;
        }
        let plan = plans::of_project(project_id).await?;
        if let Some(stopped) = projects::why_not_ready(project_id).await? {
            return Err(stopped);
        }
        // The second is for the clocks. An earlier stop had to do with other work...
        let since = Timestamp::from(laravel::now() - (start.elapsed() + Duration::from_secs(1)));
        let mut why = watchdog::why_stopped(project_id, since).await?;
        // When there was no free lock to note it, the watchdog does so as soon as there is one...
        for _ in 0..8 {
            if why.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            why = watchdog::why_stopped(project_id, since).await?;
        }
        let (code, message, fix) = match why {
            Some(Why::Full) => return Err(database_space::too_large(&plan)),
            Some(Why::WroteTooMuch) => return Err(wrote_too_much(&plan)?),
            Some(Why::LockedTooMuch) => {
                // For a moment, nobody could do anything. So it mustn't happen again right away...
                self.count_time(LOCKING_COSTS).await?;
                (
                    ErrorCode::RefusedByDatabase,
                    "This locked too many things at once and was stopped. Nothing was changed.",
                    "Do it in smaller steps. Every table, index and advisory lock that a transaction uses counts.",
                )
            }
            Some(Why::TookTooLong) => (
                ErrorCode::QueryTimeout,
                "This took too long and was stopped. Nothing was changed.",
                "Do it in smaller steps, or make it faster with an index.",
            ),
            Some(Why::ComputedTooMuch) => (
                ErrorCode::ProjectBusy,
                "This was stopped, because it computed for long while others needed the database server. Nothing was changed.",
                "Try again in a moment. Do it in smaller steps, or make it faster with an index.",
            ),
            None => {
                // Postgres restarted, or sent something that is too long to read. Whether it was done isn't sure...
                let ended = ApiError::build(
                    ErrorCode::ServerError,
                    "The connection to the project's database ended before this was done.",
                    "Look whether it was done before you try again. Errors, notices and values can have 32 MB at most.",
                );
                laravel::report(done.map(drop).unwrap_err());
                return Err(ended);
            }
        };

        Err(ApiError::build(code, message, fix))
    }

    /// Fail when the project's changes wrote too much today.
    async fn check_written(&self) -> laravel::Result<()> {
        let Some(project_id) = self.limited else {
            return Ok(());
        };
        let plan = plans::of_project(project_id).await?;
        let Some(limit) = plan.limits.written else {
            return Ok(());
        };
        if laravel::resolve::<Meter>().await?.written(project_id).await? < limit {
            return Ok(());
        }

        Err(wrote_too_much(&plan)?)
    }

    async fn lease(&self) -> laravel::Result<Lease> {
        let at_once = self.at_once().await?;
        self.connections.take(&self.project, &self.password, at_once).await
    }

    async fn lease_for_sql(&self) -> laravel::Result<Lease> {
        let at_once = self.at_once().await?;
        self.connections
            .take_for_sql(&self.project, &self.password, at_once)
            .await
    }

    async fn lease_for_sign_in(&self) -> laravel::Result<Lease> {
        let at_once = self.at_once().await?;
        self.connections
            .take_for_sign_in(&self.project, &self.password, at_once)
            .await
    }

    /// How many connections the project's plan has.
    async fn at_once(&self) -> laravel::Result<Option<usize>> {
        Ok(match self.limited {
            Some(project_id) => Some(plans::limits(project_id).await?.connections),
            None => None,
        })
    }

    async fn space(&self) -> laravel::Result<Option<Space>> {
        match self.limited {
            Some(project_id) => Space::of(project_id).await.map(Some),
            None => Ok(None),
        }
    }

    /// Let changes start what they should.
    pub(super) fn watched(mut self, project_id: u64) -> Self {
        self.watched = Some(project_id);
        self
    }

    fn maker<'a>(&self, caller: &'a Caller, run: Option<&'a str>) -> Option<Maker<'a>> {
        self.watched.map(|project_id| Maker {
            project_id,
            caller,
            run,
        })
    }

    /// Run `work` with `caller`'s permissions. Commits when it succeeds.
    pub async fn run<T, F>(&self, caller: &Caller, work: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        self.run_with(caller, true, self.maker(caller, None), work).await
    }

    /// Like [`run`](Self::run), but Postgres refuses to change anything, also in the project's own functions.
    pub async fn read<T, F>(&self, caller: &Caller, work: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        self.run_with(caller, false, None, work).await
    }

    /// Fail unless `caller` may still use the app.
    pub async fn check(&self, caller: &Caller) -> laravel::Result<()> {
        self.read(caller, async |_| Ok(())).await
    }

    /// Make a change for an agent's run, or return the answer from before when the call `key` of the run already made it.
    /// So a step that runs again changes nothing twice.
    pub async fn change_once<F>(&self, caller: &Caller, run: &str, key: &str, work: F) -> laravel::Result<Value>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<Value>,
    {
        let (mut work, mut prepared) = (Some(work), false);
        loop {
            let maker = self.maker(caller, Some(run));
            let changed = self
                .run_with(caller, true, maker, async |tx| {
                    if let Some(answer) = self.begin_change(tx, caller, run, key).await? {
                        return Ok(answer);
                    }
                    let work = work
                        .take()
                        .ok_or_else(|| laravel::Error::msg("this change was already tried"))?;
                    let answer = work(tx).await?;
                    self.finish_change(tx, run, key, &answer).await?;

                    Ok(answer)
                })
                .await;
            match changed {
                // Only the start of a change says this, so the work is still to be done...
                Err(error) if error.is::<NotPrepared>() && !prepared => {
                    self.prepare_for_agents().await?;
                    prepared = true;
                }
                changed => return changed,
            }
        }
    }

    /// The answer of [`change_once`](Self::change_once), if the call `key` of the run was already made.
    pub async fn change_from_before(&self, caller: &Caller, run: &str, key: &str) -> laravel::Result<Option<Value>> {
        let answer = self
            .read(caller, async |tx| {
                tx.query("SET LOCAL ROLE NONE").unprepared().await?;

                tx.query("SELECT answer FROM stacship.agent_writes WHERE run_id = $1 AND name = $2")
                    .bind(run)
                    .bind(key)
                    .scalar::<String>()
                    .await
                    .map_err(not_prepared)
            })
            .await;

        match answer {
            Ok(answer) => Ok(answer.map(|answer| serde_json::from_str(&answer)).transpose()?),
            Err(error) if error.is::<NotPrepared>() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Begin a change that an agent makes, inside [`run`](Self::run) with the same `caller`. Returns the answer from
    /// before when the call `key` of the run already made it. If not, make it and call
    /// [`finish_change`](Self::finish_change), so the change and its answer are saved together or not at all.
    ///
    /// Fails with [`NotPrepared`] before a project's first change by an agent.
    async fn begin_change(
        &self,
        tx: &mut Transaction<'_>,
        caller: &Caller,
        run: &str,
        key: &str,
    ) -> laravel::Result<Option<Value>> {
        // Only the login role can use the saved answers, so agents and end users can't change them...
        tx.query("SET LOCAL ROLE NONE").unprepared().await?;
        // Another worker with the same call waits here until this one is done...
        let first = tx
            .query("INSERT INTO stacship.agent_writes (run_id, name) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(run)
            .bind(key)
            .insert()
            .await
            .map_err(not_prepared)?
            .rows_affected();
        if first == 0 {
            let answer = tx
                .query("SELECT answer FROM stacship.agent_writes WHERE run_id = $1 AND name = $2")
                .bind(run)
                .bind(key)
                .scalar::<String>()
                .await?
                .ok_or_else(|| laravel::Error::msg("the saved answer is gone"))?;

            return Ok(Some(serde_json::from_str(&answer)?));
        }
        tx.query("DELETE FROM stacship.agent_writes WHERE created_at < now() - interval '31 days'")
            .delete()
            .await?;
        let Identity { role, .. } = Identity::of(&self.project, caller);
        tx.query(AssertSqlSafe(format!("SET LOCAL ROLE {}", quote(&role))))
            .unprepared()
            .await?;

        Ok(None)
    }

    /// Save the answer to a change that [`begin_change`](Self::begin_change) began.
    async fn finish_change(
        &self,
        tx: &mut Transaction<'_>,
        run: &str,
        key: &str,
        answer: &Value,
    ) -> laravel::Result<()> {
        let answer = answer.to_string();
        if answer.len() > MAX_VALUE {
            return Err(mistake(
                "The changed rows are larger than 1 MB, so nothing was changed. Get fewer columns back, or change fewer \
                 rows at once.",
            ));
        }
        // Checks that wait for the end belong to the caller, too...
        tx.query("SET CONSTRAINTS ALL IMMEDIATE").unprepared().await?;
        tx.query("SET LOCAL ROLE NONE").unprepared().await?;
        tx.query("UPDATE stacship.agent_writes SET answer = $3 WHERE run_id = $1 AND name = $2")
            .bind(run)
            .bind(key)
            .bind(answer)
            .update()
            .await?;

        Ok(())
    }

    /// Add the table that agents' changes need, after [`NotPrepared`].
    async fn prepare_for_agents(&self) -> laravel::Result<()> {
        let login = quote(&self.project.login());

        self.run_as_owner(async |tx| {
            // One at a time, also with deploys, which use the same schema...
            tx.query(AssertSqlSafe(format!(
                "SELECT pg_advisory_xact_lock(7823002);
                 CREATE SCHEMA IF NOT EXISTS stacship;
                 CREATE TABLE IF NOT EXISTS stacship.agent_writes (run_id text, name text, answer text,
                     created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (run_id, name));
                 CREATE INDEX IF NOT EXISTS agent_writes_created_at ON stacship.agent_writes (created_at);
                 GRANT USAGE ON SCHEMA stacship TO {login};
                 GRANT SELECT, INSERT, UPDATE, DELETE ON stacship.agent_writes TO {login}"
            )))
            .unprepared()
            .await?;

            Ok(())
        })
        .await
    }

    /// Run SQL of a program, which can't change tables or policies.
    ///
    /// That holds whatever the SQL is. A connection for requests could switch to the owner with `SET ROLE`, and this
    /// one can't. It can switch between `caller` and the service role, so only accept SQL from a secret key.
    pub async fn run_sql<T, F>(&self, caller: &Caller, write: bool, work: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        refuse_nesting()?;
        self.wait_for_turn().await?;
        let settings = self.settings(write).await?;
        let lease = self.lease_for_sql().await?;
        let maker = self.maker(caller, None).filter(|_| write);
        let identity = Identity::of(&self.project, caller);
        let start = Instant::now();
        let done = run_leased(lease, identity, settings, maker, work).await;
        self.count_time(start.elapsed()).await?;
        let (done, changed) = self.explain(done, start).await?;
        self.follow_up(changed).await;

        Ok(done)
    }

    /// For a transaction that may write or not.
    async fn settings(&self, write: bool) -> laravel::Result<Settings> {
        Ok(if write {
            self.check_written().await?;
            Settings {
                sql: REQUEST_SETTINGS.into(),
                space: self.space().await?,
            }
        } else {
            Settings {
                sql: format!("{REQUEST_SETTINGS}, set_config('transaction_read_only', 'on', true)").into(),
                space: None,
            }
        })
    }

    async fn run_with<T, F>(
        &self,
        caller: &Caller,
        write: bool,
        maker: Option<Maker<'_>>,
        work: F,
    ) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        refuse_nesting()?;
        self.wait_for_turn().await?;
        let settings = self.settings(write).await?;
        let lease = self.lease().await?;
        let identity = Identity::of(&self.project, caller);
        let start = Instant::now();
        let done = run_leased(lease, identity, settings, maker, work).await;
        self.count_time(start.elapsed()).await?;
        let (done, changed) = self.explain(done, start).await?;
        self.follow_up(changed).await;

        Ok(done)
    }

    /// Start what the transaction `changed` should start. The change is saved, so it isn't an error any more when this
    /// fails, and the worker does it.
    async fn follow_up(&self, changed: Option<String>) {
        if let (Some(changed), Some(project_id)) = (changed, self.watched)
            && let Err(error) = row_changes::follow_up(self, project_id, &changed).await
        {
            laravel::report(error);
        }
    }

    /// Run our own SQL for the lines that changes left, as the login role. What it does starts nothing.
    pub(super) async fn run_for_changes<T, F>(&self, work: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        refuse_nesting()?;
        let lease = self.lease().await?;
        let login = Identity {
            role: self.project.login(),
            claims: json!({}),
            person: None,
        };

        Ok(run_leased(lease, login, Settings::ours(), None, work).await?.0)
    }

    /// Its size, in bytes.
    pub(super) async fn size(&self) -> laravel::Result<i64> {
        let size = self
            .run_for_changes(async |tx| {
                tx.query("SELECT pg_database_size(current_database())")
                    .scalar::<i64>()
                    .await
            })
            .await?;

        Ok(size.unwrap_or_default())
    }

    /// Give back the space of rows that are gone from these tables, and return the size of the database after it.
    ///
    /// The usual way only gives back what is free at the end of a table. While there is still more than `limit`, tables
    /// that lost many rows are written again without gaps, which keeps everyone else out meanwhile.
    pub(super) async fn clean(&self, tables: &[(String, i64)], limit: Option<i64>) -> laravel::Result<i64> {
        refuse_nesting()?;
        let mut lease = self.lease().await?;
        // Its settings stay as they are here...
        lease.reusable = false;
        let owner = quote(&self.project.owner());
        for setting in [
            format!("SET ROLE {owner}"),
            "SET statement_timeout = '110s'".into(),
            "SET lock_timeout = '2s'".into(),
        ] {
            lease.connection.query(AssertSqlSafe(setting)).unprepared().await?;
        }
        let found;
        let tables = if tables.iter().any(|(name, _)| name == database_space::ALL) {
            found = with_gone_rows(&lease.connection).await?;
            &found
        } else {
            tables
        };
        for (table, _) in tables {
            vacuum(&lease.connection, "VACUUM (ANALYZE)", table).await?;
        }
        for (table, gone) in tables {
            let size = size(&lease.connection).await?;
            if limit.is_none_or(|limit| size < limit) {
                return Ok(size);
            }
            let left = lease
                .connection
                .query("SELECT reltuples::bigint FROM pg_class WHERE oid = to_regclass($1)")
                .bind(table)
                .scalar::<i64>()
                .await?
                .unwrap_or_default();
            // Less than a hundredth isn't worth it...
            if *gone >= left / 100 {
                vacuum(&lease.connection, "VACUUM (FULL)", table).await?;
            }
        }

        size(&lease.connection).await
    }

    /// Run `work` as the role that signs people up and in. It must only run our own SQL, because it reads passwords.
    pub(super) async fn run_for_sign_in<T, F>(&self, work: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        refuse_nesting()?;
        let space = self.space().await?;
        let lease = self.lease_for_sign_in().await?;
        let transaction = lease.connection.transaction(async |tx| {
            // Without a search path, no name in our SQL leads to something of the customer's...
            tx.query(AssertSqlSafe(format!(
                "SELECT set_config('search_path', '', true), {REQUEST_SETTINGS}"
            )))
            .select_one()
            .await?;
            let full = look(space.as_ref(), tx).await?;
            let done = work(tx).await?;
            check(space.as_ref(), tx, full).await?;

            Ok(done)
        });

        timeout(REQUEST_LIMIT, INSIDE.scope((), transaction))
            .await
            .unwrap_or_else(|_| Err(laravel::Error::msg("signing in took too long")))
    }

    /// Delete an end user, and what the customer's tables delete along with them. Returns whether there was one.
    pub(super) async fn delete_user(&self, project_id: u64, id: &str) -> laravel::Result<bool> {
        self.run(&Caller::Service, async |tx| {
            // Only the login role may do this...
            tx.query("SET LOCAL ROLE NONE").unprepared().await?;
            let deleted = tx
                .query("SELECT auth.delete_user($1::uuid)")
                .bind(id)
                .scalar::<bool>()
                .await?;
            // Checks that wait for the end can refuse it, too...
            tx.query("SET CONSTRAINTS ALL IMMEDIATE").unprepared().await?;
            if deleted == Some(true) {
                let summary = format!("Deleted the user {id}");
                audit::on_project_by_person(project_id, "user.deleted", summary).await?;
            }

            Ok(deleted == Some(true))
        })
        .await
    }

    /// Run `work` as the owner of the project's tables, for SQL that customers wrote themselves.
    pub async fn run_as_owner<T, F>(&self, work: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        refuse_nesting()?;
        self.wait_for_turn().await?;
        self.check_written().await?;
        let settings = Settings {
            sql: OWNER_SETTINGS.into(),
            space: self.space().await?,
        };
        let mut lease = self.lease().await?;
        // This SQL is the customer's own and can change settings that outlast the transaction...
        lease.reusable = false;
        let owner = Identity {
            role: self.project.owner(),
            claims: json!({}),
            person: None,
        };
        let maker = self.maker(&Caller::Service, None);
        let start = Instant::now();
        let work = run_as(&lease.connection, owner, settings, maker, work);
        let done = timeout(OWNER_LIMIT, work).await.unwrap_or_else(|_| {
            Err(ApiError::build(
                ErrorCode::QueryTimeout,
                "This took longer than 2 minutes, so it was undone.",
                "Split it into smaller steps.",
            ))
        });
        drop(lease);
        self.count_time(start.elapsed()).await?;
        let (done, changed) = self.explain(done, start).await?;
        self.follow_up(changed).await;

        Ok(done)
    }
}

/// Gives the connection back at the end, before anyone follows up on what `changed`.
async fn run_leased<T, F>(
    lease: Lease,
    identity: Identity,
    settings: Settings,
    maker: Option<Maker<'_>>,
    work: F,
) -> laravel::Result<(T, Option<String>)>
where
    F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
{
    let work = run_as(&lease.connection, identity, settings, maker, work);

    // The project's own triggers can change the settings, so this doesn't depend on them...
    timeout(REQUEST_LIMIT, work).await.unwrap_or_else(|_| {
        Err(ApiError::build(
            ErrorCode::QueryTimeout,
            "This took too long, so it was undone.",
            "Use a filter, fewer rows, or an index.",
        ))
    })
}

/// The project's database has no table for what agents changed yet.
#[derive(Debug, thiserror::Error)]
#[error("the project isn't prepared for agents")]
struct NotPrepared;

pub(super) fn server_code(error: &laravel::Error) -> Option<&str> {
    error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
        .and_then(|server| server.code.as_deref())
}

/// The answer to a change when there were too many today.
fn wrote_too_much(plan: &TeamPlan) -> laravel::Result<laravel::Error> {
    let larger = plan.larger(|more| more.written.map(|size| format!("{} a day", in_words(size))));
    let tomorrow = laravel::now().start_of_day()?.checked_add(24.hours())?;
    let wait = tomorrow.duration_since(&laravel::now()).as_secs().max(1);

    Ok(ApiError::build(
        ErrorCode::RateLimited,
        format!(
            "This project changed more than {} today, so nothing can be added, changed or deleted until midnight UTC.",
            in_words(plan.limits.written.unwrap_or_default())
        ),
        format!(
            "Reading still works. Look for something that changes the same rows again and again, such as a job or a \
             trigger.{larger}"
        ),
    )
    .with_header("Retry-After", wait.to_string()))
}

/// Whether Postgres ended the connection while something ran on it.
fn was_stopped(error: &laravel::Error) -> bool {
    // Sent before the connection ends, unless the network was faster...
    let in_sql = error.downcast_ref::<SqlError>().map(|error| error.state.as_str());
    match server_code(error).or(in_sql) {
        Some(code) => code == sql::STOPPED,
        None => matches!(
            error.downcast_ref(),
            Some(DatabaseError::Io(_) | DatabaseError::Protocol(_))
        ),
    }
}

fn not_prepared(error: laravel::Error) -> laravel::Error {
    // No such table, no such schema, or a schema from a deploy that the login role can't use yet...
    match server_code(&error) {
        Some("42P01" | "3F000" | "42501") => NotPrepared.into(),
        _ => error,
    }
}

/// Run `work` with `caller`'s permissions over `connection`, which must log in as the project's login role.
pub(super) async fn run_on<T, F>(
    connection: &Connection,
    project: &ProjectRef,
    caller: &Caller,
    work: F,
) -> laravel::Result<T>
where
    F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
{
    let done = run_as(connection, Identity::of(project, caller), Settings::ours(), None, work).await?;

    Ok(done.0)
}

/// How a transaction runs.
struct Settings {
    sql: Cow<'static, str>,
    /// Looked at if it may write.
    space: Option<Space>,
}

impl Settings {
    /// For SQL that isn't the customer's.
    fn ours() -> Self {
        Self {
            sql: REQUEST_SETTINGS.into(),
            space: None,
        }
    }
}

async fn look(space: Option<&Space>, tx: &mut Transaction<'_>) -> laravel::Result<Option<Full>> {
    match space {
        Some(space) => space.look(tx).await,
        None => Ok(None),
    }
}

async fn check(space: Option<&Space>, tx: &mut Transaction<'_>, full: Option<Full>) -> laravel::Result<()> {
    match (space, full) {
        (Some(space), Some(full)) => space.check(tx, &full).await,
        _ => Ok(()),
    }
}

async fn size(connection: &Connection) -> laravel::Result<i64> {
    let size = connection
        .query("SELECT pg_database_size(current_database())")
        .scalar::<i64>()
        .await?;

    Ok(size.unwrap_or_default())
}

/// Tables of the current role with many rows that are gone, as Postgres counted them.
async fn with_gone_rows(connection: &Connection) -> laravel::Result<Vec<(String, i64)>> {
    connection
        .query(
            "SELECT pg_catalog.format('%I.%I', s.schemaname, s.relname) AS name, s.n_dead_tup AS gone
             FROM pg_catalog.pg_stat_user_tables s JOIN pg_catalog.pg_class c ON c.oid = s.relid
             WHERE s.n_dead_tup > 1000 AND c.relowner = (SELECT oid FROM pg_catalog.pg_roles WHERE rolname = current_user)
             ORDER BY s.n_dead_tup DESC LIMIT 100",
        )
        .select()
        .await?
        .iter()
        .map(|row| Ok((row.try_get("name")?, row.try_get("gone")?)))
        .collect()
}

/// `table` comes from Postgres, with quotes where it needs them.
async fn vacuum(connection: &Connection, command: &str, table: &str) -> laravel::Result<()> {
    let done = connection
        .query(AssertSqlSafe(format!("{command} {table}")))
        .unprepared()
        .await;

    match done {
        Err(error) if server_code(&error) == Some("42P01") => Ok(()),
        done => done.map(drop),
    }
}

/// What a caller is to Postgres.
struct Identity {
    role: String,
    claims: Value,
    /// Must still be allowed to use the app. Then `claims` get their current role.
    person: Option<Checked>,
}

/// Whom every transaction looks up first.
enum Checked {
    Person(Person),
    /// The user's ID, and the role that may read whether they are blocked.
    Account(String, String),
}

impl Identity {
    fn of(project: &ProjectRef, caller: &Caller) -> Self {
        let (role, claims) = match caller {
            Caller::Anonymous => (project.anon(), json!({ "role": "anon" })),
            Caller::SignedIn(_) | Caller::Outside(_) | Caller::Account(_) => (project.authenticated(), json!({})),
            Caller::User(claims) => (project.authenticated(), claims.clone()),
            Caller::Service => (project.service(), json!({ "role": "service" })),
        };
        let person = match caller {
            Caller::SignedIn(session) => Some(Checked::Person(Person::SignedIn(session.clone()))),
            Caller::Outside(outside) => Some(Checked::Person(Person::Outside(outside.clone()))),
            Caller::Account(id) => Some(Checked::Account(id.clone(), project.service())),
            _ => None,
        };

        Self { role, claims, person }
    }
}

/// Work that waits for a second connection while holding one can block itself, and every other caller with it.
fn refuse_nesting() -> laravel::Result<()> {
    if INSIDE.try_with(|()| ()).is_ok() {
        return Err(laravel::Error::msg("project database access can't be nested"));
    }

    Ok(())
}

/// Also returns the transaction if it leaves something to start, which was noted for `maker`.
async fn run_as<T, F>(
    connection: &Connection,
    identity: Identity,
    settings: Settings,
    maker: Option<Maker<'_>>,
    work: F,
) -> laravel::Result<(T, Option<String>)>
where
    F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
{
    let Identity { role, claims, person } = &identity;
    let Settings { sql, space } = &settings;
    let transaction = connection.transaction(async |tx| {
        let full = look(space.as_ref(), tx).await?;
        let claims = match person {
            Some(Checked::Person(Person::SignedIn(session))) => &claims_of(tx, session).await?,
            Some(Checked::Person(Person::Outside(outside))) => &claims_of_outside(tx, outside).await?,
            Some(Checked::Account(id, reader)) => &claims_of_account(tx, id, reader).await?,
            None => claims,
        };
        // LOCAL settings end with the transaction, so the connection comes back clean...
        tx.query(AssertSqlSafe(format!("SET LOCAL ROLE {}", quote(role))))
            .unprepared()
            .await?;
        tx.query(AssertSqlSafe(format!(
            "SELECT set_config('request.claims', $1, true), {sql}"
        )))
        .bind(claims.to_string())
        .select_one()
        .await?;

        let done = work(tx).await?;
        check(space.as_ref(), tx, full).await?;
        let changed = match &maker {
            Some(maker) => row_changes::note(tx, maker).await?,
            None => None,
        };

        Ok((done, changed))
    });

    INSIDE.scope((), transaction).await
}

/// Only the login role may ask about sessions, so this comes before switching to the caller's role.
async fn claims_of(tx: &mut Transaction<'_>, session: &SignedIn) -> laravel::Result<Value> {
    let user_role = tx
        .query("SELECT auth.session_role($1::uuid, $2::uuid)")
        .bind(session.session_id.as_str())
        .bind(session.user_id.as_str())
        .scalar::<Option<String>>()
        .await?
        .flatten();

    match user_role {
        Some(user_role) => Ok(end_users::claims(&session.user_id, &user_role)),
        None => Err(tokens::signed_out()),
    }
}

/// Doesn't ask for a session. The caller's own role is set after this.
async fn claims_of_account(tx: &mut Transaction<'_>, id: &str, reader: &str) -> laravel::Result<Value> {
    tx.query(AssertSqlSafe(format!("SET LOCAL ROLE {}", quote(reader))))
        .unprepared()
        .await?;
    let user_role = tx
        .query("SELECT role FROM auth.users WHERE id = $1::uuid AND blocked_at IS NULL")
        .bind(id)
        .scalar::<String>()
        .await?
        .ok_or_else(|| {
            ApiError::build(
                ErrorCode::PermissionDenied,
                "The user who started this run is blocked or was deleted.",
                "Nothing can be done for them any more.",
            )
        })?;

    Ok(end_users::claims(id, &user_role))
}

/// `iss` tells policies apart from the app's own users, whose claims don't have it.
async fn claims_of_outside(tx: &mut Transaction<'_>, outside: &Outside) -> laravel::Result<Value> {
    let id = end_users::is_id(&outside.subject).then_some(outside.subject.as_str());
    let user_role = tx
        .query("SELECT auth.outside_role($1::uuid)")
        .bind(id)
        .scalar::<Option<String>>()
        .await?
        .flatten()
        .ok_or_else(tokens::signed_out)?;
    let mut claims = end_users::claims(&outside.subject, &user_role);
    claims["iss"] = json!(outside.issuer);

    Ok(claims)
}
