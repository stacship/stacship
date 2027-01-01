//! `[live]` of `stacship.toml`: the tables that apps can watch.
//!
//! A deploy makes triggers for each of them, which note the keys of the rows that a statement changed. Tables that aren't
//! named here have none and cost nothing. What happens after that is in `row_changes` and `live`.

use laravel::db::{AssertSqlSafe, Transaction};
use serde::{Deserialize, Serialize};

use super::change_settings::{FILES, primary_key};
use super::data_api::quote;
use super::deploys::Plan;
use super::failures::clean;
use super::row_changes;
use super::sql;
use super::work_settings::invalid;
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

const MAX_TABLES: usize = 50;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Live {
    /// Tables of the project, or `storage.files`.
    #[serde(default)]
    pub tables: Vec<String>,
}

impl Live {
    pub fn of(project: &Project) -> Self {
        project.live_settings.as_deref().cloned().unwrap_or_default()
    }

    pub fn has(&self, table: &str) -> bool {
        self.tables.iter().any(|name| name == table)
    }

    fn check(&self) -> laravel::Result<()> {
        if self.tables.len() > MAX_TABLES {
            return Err(invalid(
                format!("`[live]` can have {MAX_TABLES} tables at most."),
                "Name only the tables that apps watch.",
            ));
        }
        for (index, table) in self.tables.iter().enumerate() {
            if table.is_empty() || (table.contains('.') && table != FILES) {
                return Err(invalid(
                    format!("`{}` in `[live]` isn't a table that apps can watch.", clean(table)),
                    "Use the names of tables without a schema, such as `tables = [\"orders\"]`, or `storage.files` for \
                     files.",
                ));
            }
            if self.tables[..index].contains(table) {
                return Err(invalid(
                    format!("`[live]` has the table `{}` twice.", clean(table)),
                    "Name each table once.",
                ));
            }
        }

        Ok(())
    }
}

/// New settings, which take effect like those of `change_settings`.
#[derive(Default)]
pub(super) struct Change {
    project_id: u64,
    wanted: Live,
    /// Whether the project has any now, so that there are triggers.
    had_any: bool,
    differs: bool,
    pub plan: Plan,
}

impl Change {
    /// `wanted` is `None` when the deploy doesn't say.
    pub fn to(project: &Project, wanted: Option<Live>) -> laravel::Result<Self> {
        let now = Live::of(project);
        let wanted = wanted.unwrap_or_else(|| now.clone());
        if wanted.tables.is_empty() && now.tables.is_empty() {
            return Ok(Self::default());
        }
        if project.schema_version < row_changes::SINCE_SCHEMA {
            return Err(ApiError::build(
                ErrorCode::ProjectNotReady,
                "This project was made before apps could watch tables.",
                "Whoever runs the StacShip server upgrades it with the command `projects:upgrade`.",
            ));
        }
        wanted.check()?;

        Ok(Self {
            project_id: project.id,
            had_any: !now.tables.is_empty(),
            differs: now != wanted,
            plan: compare(&now, &wanted),
            wanted,
        })
    }

    /// Whether the triggers have to change even if no table does.
    pub fn differs(&self) -> bool {
        self.differs
    }

    /// Whether anyone may be watching.
    pub fn is_live(&self) -> bool {
        self.had_any
    }

    /// Remove the triggers. While migrations run there are none, because everyone reads everything again after them.
    pub async fn drop_triggers(&self, tx: &mut Transaction<'_>) -> laravel::Result<()> {
        if self.had_any {
            row_changes::drop_triggers(tx, "record_live").await?;
        }

        Ok(())
    }

    /// Make the triggers, now that the tables are as they should be.
    pub async fn add_triggers(&self, tx: &mut Transaction<'_>) -> laravel::Result<()> {
        for table in &self.wanted.tables {
            let key = primary_key(tx, &format!("`[live]` has `{}`", clean(table)), table).await?;
            // The same moment is written differently in each time zone, so keys with one can't be compared as text...
            if key.iter().any(|(_, kind)| kind.ends_with("with time zone")) {
                return Err(invalid(
                    format!(
                        "`{}` can't be watched, because a time is part of its key. Nothing was applied.",
                        clean(table)
                    ),
                    "Use another primary key, such as `id bigint GENERATED ALWAYS AS IDENTITY`, or remove the table from \
                     `[live]`.",
                ));
            }
            let columns = key
                .iter()
                .map(|(column, _)| format!("'{}'", column.replace('\'', "''")))
                .collect::<Vec<_>>()
                .join(", ");
            let (schema, name) = table.split_once('.').unwrap_or(("public", table));
            // Postgres only shows the changed rows to triggers for one kind of event...
            for (event, rows) in [
                ("INSERT", "REFERENCING NEW TABLE AS new_rows"),
                ("UPDATE", "REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows"),
                ("DELETE", "REFERENCING OLD TABLE AS old_rows"),
                ("TRUNCATE", ""),
            ] {
                let made = tx
                    .query(AssertSqlSafe(format!(
                        "CREATE TRIGGER stacship_live_{} AFTER {event} ON {}.{} {rows} FOR EACH STATEMENT
                         EXECUTE FUNCTION stacship_work.record_live({columns})",
                        event.to_lowercase(),
                        quote(schema),
                        quote(name),
                    )))
                    .statement()
                    .await;
                if let Err(error) = made {
                    return Err(match sql::explain(&error) {
                        Some(message) if !sql::is_locked(&error) => invalid(
                            format!("`{}` can't be watched: {message}. Nothing was applied.", clean(table)),
                            "Change the table in a migration, or remove it from `[live]`.",
                        ),
                        _ => error,
                    });
                }
            }
        }

        Ok(())
    }

    pub async fn activate(self) -> laravel::Result<()> {
        if self.differs {
            Project::query()
                .filter(Project::id.eq(self.project_id))
                .update()
                .live_settings(self.wanted)
                .await?;
        }

        Ok(())
    }
}

fn compare(now: &Live, wanted: &Live) -> Plan {
    let mut plan = Plan::default();
    let shown = |table: &str| match table {
        FILES => "files".to_owned(),
        table => format!("table {}", clean(table)),
    };
    for table in wanted.tables.iter().filter(|table| !now.has(table)) {
        plan.changes.push(format!("Lets apps watch {}", shown(table)));
    }
    for table in now.tables.iter().filter(|table| !wanted.has(table)) {
        plan.changes.push(format!("Stops apps from watching {}", shown(table)));
    }
    if !plan.changes.is_empty() {
        plan.files.push("stacship.toml".into());
    }

    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(tables: &[&str]) -> Live {
        Live {
            tables: tables.iter().map(|table| (*table).to_owned()).collect(),
        }
    }

    #[test]
    fn mistakes_in_settings_are_refused() {
        assert!(live(&["orders", "odd name", "storage.files"]).check().is_ok());
        assert!(live(&[]).check().is_ok());
        for wrong in [&["orders", "orders"][..], &["auth.users"], &[""]] {
            assert!(live(wrong).check().is_err(), "{wrong:?}");
        }
        let many: Vec<String> = (0..=MAX_TABLES).map(|number| format!("t{number}")).collect();
        assert!(Live { tables: many }.check().is_err());
    }

    #[test]
    fn a_plan_says_what_apps_can_watch() {
        let (one, two) = (live(&["orders"]), live(&["storage.files", "orders"]));
        assert_eq!(compare(&one, &two).changes, ["Lets apps watch files"]);
        assert_eq!(compare(&two, &Live::default()).changes.len(), 2);
        assert_eq!(
            compare(&one, &Live::default()).changes,
            ["Stops apps from watching table orders"]
        );
        // The order in the file means nothing...
        assert_eq!(compare(&one, &one), Plan::default());
    }
}
