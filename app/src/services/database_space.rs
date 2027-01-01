//! Keeps the size of a project's database within its limit.
//!
//! Postgres has no limit for a database, so StacShip looks how large it is before a transaction that may write. When it's
//! full, the transaction can still read and delete. If it added or changed rows, it's undone at the end. This doesn't
//! depend on what the SQL looks like, so it holds for the API, agents, deploys, triggers and functions alike.
//!
//! Deleted rows leave their space in the table, and so do those that were undone. So the worker cleans the tables of a
//! full database right after that ([`clean`]).

use std::time::Duration;

use laravel::container::Inject;
use laravel::db::{self, Transaction};
use laravel::time::{Timestamp, ToSpan};
use serde_json::json;

use super::limits::larger_database;
use super::metering::Meter;
use super::plans::{self, TeamPlan};
use super::project_connections::ProjectConnections;
use super::storage_space::in_words;
use crate::errors::{ApiError, ErrorCode};
use crate::models::{Project, ProjectStatus};

/// How long the size is remembered. A full database is looked at every time.
const FRESH: Duration = Duration::from_secs(1);
/// When to clean, so that the transaction is over by then.
const CLEAN_AFTER: i64 = 1;
/// How long one worker has for a project before another tries.
const CLEAN_AGAIN: i64 = 300;
const PROJECTS_AT_ONCE: i64 = 5;

/// Stands for all tables with rows that are gone, when nobody knows which.
pub(super) const ALL: &str = "*";

/// The space of one project's database, for one transaction.
pub(super) struct Space {
    project_id: u64,
    plan: TeamPlan,
    meter: Inject<Meter>,
}

/// What a transaction added or changed before our look at the end, if the database is full.
pub(super) struct Full {
    size: i64,
    written: i64,
}

/// What a transaction did to one table.
struct Touched {
    name: String,
    /// Rows that need more space.
    written: i64,
    /// Rows whose old space can be used again.
    freed: i64,
    /// Whether it's the customer's.
    is_own: bool,
}

impl Space {
    pub async fn of(project_id: u64) -> laravel::Result<Self> {
        Ok(Self {
            project_id,
            plan: plans::of_project(project_id).await?,
            meter: laravel::resolve::<Meter>().await?,
        })
    }

    /// Ask this before switching from a role that may log in, because Postgres tells only those.
    pub async fn look(&self, tx: &mut Transaction<'_>) -> laravel::Result<Option<Full>> {
        let limit = self.plan.limits.database;
        let known = self
            .meter
            .database_size(self.project_id, FRESH)
            .filter(|size| limit.is_none_or(|limit| *size < limit));
        let size = match known {
            Some(size) => size,
            None => {
                let size = tx
                    .query("SELECT pg_catalog.pg_database_size(pg_catalog.current_database())")
                    .scalar::<i64>()
                    .await?
                    .unwrap_or_default();
                self.meter.set_database_size(self.project_id, size);
                size
            }
        };
        if limit.is_none_or(|limit| size < limit) {
            return Ok(None);
        }
        // Postgres can still count what this connection did just before...
        let written = touched(tx).await?.iter().map(|table| table.written).sum();

        Ok(Some(Full { size, written }))
    }

    /// At the end of a transaction in a full database: fail if it added or changed something.
    pub async fn check(&self, tx: &mut Transaction<'_>, full: &Full) -> laravel::Result<()> {
        // What triggers do at the end counts, too...
        tx.query("SET CONSTRAINTS ALL IMMEDIATE").unprepared().await?;
        // The customer's SQL may have put its own operators before those of Postgres...
        tx.query("SELECT pg_catalog.set_config('search_path', 'pg_catalog', true)")
            .select_one()
            .await?;
        let touched = touched(tx).await?;
        let written: i64 = touched.iter().map(|table| table.written).sum();
        let is_refused = written > full.written;
        let mut to_clean = Vec::new();
        for table in touched.into_iter().filter(|table| table.is_own) {
            let rows = table.freed + if is_refused { table.written } else { 0 };
            if rows > 0 {
                to_clean.push(json!({ "name": table.name, "rows": rows }));
            }
        }
        if !to_clean.is_empty() {
            self.clean_soon(&json!(to_clean).to_string()).await?;
        }
        if !is_refused {
            return Ok(());
        }

        Err(self::full(full.size, &self.plan))
    }

    async fn clean_soon(&self, tables: &str) -> laravel::Result<()> {
        let (project_id, at) = (self.project_id, Timestamp::from(laravel::now() + CLEAN_AFTER.seconds()));
        db::query!(
            "INSERT INTO table_cleanups AS t (project_id, name, rows, clean_at)
             SELECT {project_id}, name, rows, {at} FROM json_to_recordset({tables}::text::json) AS j (name text, rows bigint)
             ORDER BY name
             ON CONFLICT (project_id, name) DO UPDATE SET rows = t.rows + excluded.rows, clean_at = excluded.clean_at"
        )
        .insert()
        .await?;

        Ok(())
    }
}

/// The answer to whoever adds or changes something in a full database.
pub(super) fn full(size: i64, plan: &TeamPlan) -> laravel::Error {
    ApiError::build(
        ErrorCode::DatabaseFull,
        format!(
            "The project's database is full: it takes {} of {}. So nothing can be added or changed.",
            in_words(size),
            in_words(plan.limits.database.unwrap_or_default())
        ),
        format!(
            "Reading and deleting still work. Delete rows that aren't needed any more, or remove a table or an index in a \
             migration. StacShip gives the space back within a minute.{}",
            larger_database(plan)
        ),
    )
}

/// The answer to a transaction that the watchdog stopped, whose rows are gone again.
pub(super) fn too_large(plan: &TeamPlan) -> laravel::Error {
    ApiError::build(
        ErrorCode::DatabaseFull,
        format!(
            "This would make the project's database larger than {}, so it was stopped and nothing was changed.",
            in_words(plan.limits.database.unwrap_or_default())
        ),
        format!(
            "Add less, or delete what isn't needed any more first.{}",
            larger_database(plan)
        ),
    )
}

/// What this transaction did so far to tables that count. Not what StacShip itself writes: sessions, and what starts jobs.
async fn touched(tx: &mut Transaction<'_>) -> laravel::Result<Vec<Touched>> {
    tx.query(
        "SELECT pg_catalog.format('%I.%I', schemaname, relname) AS name, n_tup_upd + n_tup_del AS freed,
             schemaname NOT IN ('pg_catalog', 'auth') AS is_own,
             CASE WHEN schemaname = 'auth' OR relname = 'pg_class' THEN n_tup_ins ELSE n_tup_ins + n_tup_upd END AS written
         FROM pg_catalog.pg_stat_xact_all_tables
         WHERE n_tup_ins + n_tup_upd + n_tup_del > 0
             AND (schemaname NOT IN ('pg_catalog', 'pg_toast', 'information_schema', 'auth', 'stacship', 'stacship_work')
                      AND NOT pg_catalog.starts_with(schemaname::text, 'pg_temp_')
                  OR schemaname = 'pg_catalog' AND relname IN ('pg_class', 'pg_largeobject')
                  OR schemaname = 'auth' AND relname = 'users')",
    )
    .select()
    .await?
    .iter()
    .map(|row| {
        Ok(Touched {
            name: row.try_get("name")?,
            written: row.try_get("written")?,
            freed: row.try_get("freed")?,
            is_own: row.try_get("is_own")?,
        })
    })
    .collect()
}

/// Give back the space of rows that were deleted from full databases.
pub async fn clean(connections: Inject<ProjectConnections>, meter: Inject<Meter>) -> laravel::Result<()> {
    let now = laravel::now();
    let (now, again) = (
        Timestamp::from(now.clone()),
        Timestamp::from(now + CLEAN_AGAIN.seconds()),
    );
    let due = db::query!(
        "WITH due AS (
             SELECT DISTINCT project_id FROM table_cleanups WHERE clean_at <= {now} LIMIT {PROJECTS_AT_ONCE}
         ), taken AS (
             UPDATE table_cleanups t SET clean_at = {again} FROM due WHERE t.project_id = due.project_id AND t.clean_at <= {now}
             RETURNING t.project_id, t.name, t.rows
         )
         SELECT project_id, json_agg(json_build_array(name, rows) ORDER BY rows DESC)::text AS tables
         FROM taken GROUP BY project_id"
    )
    .select()
    .await?;
    for row in due {
        let project_id: u64 = row.try_get("project_id")?;
        let tables: Vec<(String, i64)> = serde_json::from_str(&row.try_get::<String>("tables")?)?;
        // One that fails is tried again later, and mustn't keep the others waiting...
        match clean_project(&connections, &meter, project_id, &tables).await {
            Ok(()) => {
                db::query!("DELETE FROM table_cleanups WHERE project_id = {project_id} AND clean_at = {again}")
                    .delete()
                    .await?;
            }
            Err(error) => laravel::report(error),
        }
    }

    Ok(())
}

async fn clean_project(
    connections: &ProjectConnections,
    meter: &Meter,
    project_id: u64,
    tables: &[(String, i64)],
) -> laravel::Result<()> {
    let Some(project) = Project::find(project_id)
        .await?
        .filter(|project| project.status == ProjectStatus::Ready)
    else {
        return Ok(());
    };
    let limit = plans::limits(project_id).await?.database;
    let size = connections.open(&project)?.clean(tables, limit).await?;
    meter.set_database_size(project_id, size);

    Ok(())
}
