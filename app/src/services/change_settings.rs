//! `[changes]` of `stacship.toml`: starts an agent or one of `[jobs]` when a row or file is added, changed or deleted.
//!
//! A deploy makes a trigger for each of them, which calls a function of ours (`changes_schema` in `provisioning`). What
//! happens after that is in `row_changes`.

use std::collections::BTreeMap;

use laravel::db::{AssertSqlSafe, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use stacship_runtime::protocol::AgentInfo;

use super::data_api::quote;
use super::deploys::Plan;
use super::failures::clean;
use super::work_settings::{Jobs, invalid, is_name};
use super::{row_changes, sql};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{AgentVersion, Project};

const MAX_CHANGES: usize = 50;
/// So that the trigger's name fits into Postgres's 63 bytes.
const MAX_NAME: usize = 50;
const MAX_WHEN: usize = 1_000;
pub(super) const FILES: &str = "storage.files";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Changes(BTreeMap<String, Settings>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// One of the project's tables, or `storage.files`.
    pub table: String,
    pub on: Vec<Event>,
    /// A condition in SQL, with `NEW` and `OLD` for the row after and before the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// An agent, or one of `[jobs]`.
    pub starts: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Insert,
    Update,
    Delete,
}

impl Event {
    fn name(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Insert => "added",
            Self::Update => "changed",
            Self::Delete => "deleted",
        }
    }
}

impl Settings {
    fn check(&self, name: &str) -> laravel::Result<()> {
        if self.table.is_empty() || (self.table.contains('.') && self.table != FILES) {
            return Err(invalid(
                format!("`table` of change `{name}` isn't one that can start something."),
                "Use the name of a table without a schema, such as `photos`, or `storage.files` for files.",
            ));
        }
        let mut events = self.on.clone();
        events.sort_unstable();
        events.dedup();
        if events.is_empty() || events.len() != self.on.len() {
            return Err(invalid(
                format!("`on` of change `{name}` needs each event once."),
                "Use one or more of `insert`, `update` and `delete`, such as `on = [\"insert\"]`.",
            ));
        }
        if self
            .when
            .as_ref()
            .is_some_and(|when| when.trim().is_empty() || when.len() > MAX_WHEN || when.contains('\0'))
        {
            return Err(invalid(
                format!("`when` of change `{name}` is empty or longer than {MAX_WHEN} characters."),
                "Use a condition in SQL, such as `when = \"NEW.status = 'ready'\"`, or leave it out.",
            ));
        }

        Ok(())
    }

    /// Such as `a row of photos is added or changed, if NEW.ready`.
    fn cause(&self) -> String {
        let what = match self.table.as_str() {
            FILES => "a file".into(),
            table => format!("a row of {}", clean(table)),
        };
        let done = self
            .on
            .iter()
            .map(|event| event.done())
            .collect::<Vec<_>>()
            .join(" or ");
        let when = self
            .when
            .as_ref()
            .map_or_else(String::new, |when| format!(", if {}", clean(when)));

        format!("{what} is {done}{when}")
    }

    /// The table's name for SQL.
    fn parts(&self) -> (&str, &str) {
        self.table.split_once('.').unwrap_or(("public", &self.table))
    }
}

impl Changes {
    pub fn of(project: &Project) -> Self {
        project
            .change_settings
            .as_ref()
            .map(|settings| (**settings).clone())
            .unwrap_or_default()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the deployed change `name` starts `starts` for what `input` says. The project's own SQL can use our trigger
    /// function with any name, so the name alone proves nothing.
    pub(super) fn allow(&self, name: &str, starts: &str, input: &Value) -> bool {
        self.0.get(name).is_some_and(|change| {
            change.starts == starts
                && input["table"] == *change.table
                && change.on.iter().any(|event| input["event"] == event.name())
        })
    }
}

/// What a person has to approve: that a change starts an agent that skips policies, whoever makes the change.
pub(super) fn approvals(
    (now, agents_now): (&Changes, &[AgentInfo]),
    (wanted, agents_wanted): (&Changes, &[AgentInfo]),
) -> Vec<String> {
    let skips =
        |agents: &[AgentInfo], name: &str| agents.iter().any(|agent| agent.name == name && agent.skips_policies);

    wanted
        .0
        .iter()
        .filter(|(name, change)| {
            let was_approved = now.0.get(*name) == Some(change) && skips(agents_now, &change.starts);
            skips(agents_wanted, &change.starts) && !was_approved
        })
        .map(|(name, change)| {
            format!(
                "Agent {} skips policies, and change {name} starts it for whoever makes the change: when {}",
                change.starts,
                change.cause()
            )
        })
        .collect()
}

/// New settings, which take effect after the project's tables did. The triggers belong to the tables, so they are made
/// in the same transaction.
#[derive(Default)]
pub(super) struct Change {
    project_id: u64,
    wanted: Changes,
    /// Whether the project has any now, so that there may be triggers.
    had_any: bool,
    differs: bool,
    pub plan: Plan,
}

impl Change {
    /// `wanted` is `None` when the deploy doesn't say. `jobs` and `agents` are those that the project has afterwards.
    pub async fn to(
        project: &Project,
        wanted: Option<Changes>,
        jobs: &Jobs,
        agents: Option<u64>,
    ) -> laravel::Result<Self> {
        let now = Changes::of(project);
        let wanted = wanted.unwrap_or_else(|| now.clone());
        if wanted.is_empty() && now.is_empty() {
            return Ok(Self::default());
        }
        if project.schema_version < row_changes::SINCE_SCHEMA {
            return Err(ApiError::build(
                ErrorCode::ProjectNotReady,
                "This project was made before changes could start something.",
                "Whoever runs the StacShip server upgrades it with the command `projects:upgrade`.",
            ));
        }
        if wanted.0.len() > MAX_CHANGES {
            return Err(invalid(
                format!("A project can have {MAX_CHANGES} changes that start something at most."),
                "Let one of them take several events. What it starts gets the event's name.",
            ));
        }
        let (agents_now, agents) = (agents_of(project.agent_version_id).await?, agents_of(agents).await?);
        for (name, change) in &wanted.0 {
            if !is_name(name) || name.len() > MAX_NAME {
                return Err(invalid(
                    format!("`{}` isn't a name for a change.", name.escape_debug()),
                    "Use up to 50 lower case letters, digits, `-` and `_`, such as `[changes.tag-photos]`.",
                ));
            }
            change.check(name)?;
            if jobs.get(&change.starts).is_none() && !agents.iter().any(|agent| agent.name == change.starts) {
                return Err(invalid(
                    format!(
                        "Change `{name}` starts `{}`, which doesn't exist.",
                        clean(&change.starts)
                    ),
                    "Set `starts` to the name of an agent or of one of `[jobs]`, or remove the change from stacship.toml.",
                ));
            }
        }
        let mut plan = compare(&now, &wanted);
        plan.needs_approval = approvals((&now, &agents_now), (&wanted, &agents));

        Ok(Self {
            project_id: project.id,
            had_any: !now.is_empty(),
            differs: now != wanted,
            wanted,
            plan,
        })
    }

    /// Whether the triggers have to change even if no table does.
    pub fn differs(&self) -> bool {
        self.differs
    }

    /// Remove the triggers. While migrations run there are none, so filling a new column starts nothing, and columns that
    /// a condition uses can change.
    pub async fn drop_triggers(&self, tx: &mut Transaction<'_>) -> laravel::Result<()> {
        if !self.had_any {
            return Ok(());
        }
        row_changes::drop_triggers(tx, "record").await
    }

    /// Make the triggers, now that the tables are as they should be.
    pub async fn add_triggers(&self, tx: &mut Transaction<'_>) -> laravel::Result<()> {
        for (name, change) in &self.wanted.0 {
            let (schema, table) = change.parts();
            let key = key_of(tx, name, change).await?;
            let events = change
                .on
                .iter()
                .map(|event| event.name())
                .collect::<Vec<_>>()
                .join(" OR ");
            // On lines of its own, so that a comment in it can't hide what follows...
            let when = change
                .when
                .as_ref()
                .map_or_else(String::new, |when| format!("WHEN (\n{when}\n) "));
            let arguments = [name, &change.starts]
                .into_iter()
                .chain(&key)
                .map(|text| format!("'{}'", text.replace('\'', "''")))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "CREATE TRIGGER {} AFTER {events} ON {}.{} FOR EACH ROW {when}EXECUTE FUNCTION stacship_work.record({arguments})",
                quote(&format!("stacship_{name}")),
                quote(schema),
                quote(table),
            );
            // Prepared, because Postgres then only takes one statement...
            if let Err(error) = tx.query(AssertSqlSafe(sql)).statement().await {
                return Err(match sql::explain(&error) {
                    _ if sql::is_locked(&error) => error,
                    Some(message) => invalid(
                        format!("Change `{name}` can't be set up: {message}. Nothing was applied."),
                        "Check `table` and `when`. `NEW` is the row after an insert or update, and `OLD` the one before an \
                         update or delete. Use two changes when a condition only fits one of the events.",
                    ),
                    None => error,
                });
            }
        }

        Ok(())
    }

    pub async fn activate(self) -> laravel::Result<()> {
        if self.differs {
            Project::query()
                .filter(Project::id.eq(self.project_id))
                .update()
                .change_settings(self.wanted)
                .await?;
        }

        Ok(())
    }
}

pub(super) async fn agents_of(version: Option<u64>) -> laravel::Result<Vec<AgentInfo>> {
    let version = match version {
        Some(version) => AgentVersion::find(version).await?,
        None => None,
    };

    Ok(version.map(|version| version.agents.to_vec()).unwrap_or_default())
}

/// The columns that tell which row it was. For files those that agents use to find them.
async fn key_of(tx: &mut Transaction<'_>, name: &str, change: &Settings) -> laravel::Result<Vec<String>> {
    if change.table == FILES {
        return Ok(vec!["bucket".into(), "path".into()]);
    }
    let subject = format!("Change `{name}` is for `{}`", clean(&change.table));
    let key = primary_key(tx, &subject, &change.table).await?;

    Ok(key.into_iter().map(|(column, _)| column).collect())
}

/// The columns of a table's primary key and their types. `subject` says who wants the table, such as "Change `a` is for
/// `photos`".
pub(super) async fn primary_key(
    tx: &mut Transaction<'_>,
    subject: &str,
    table: &str,
) -> laravel::Result<Vec<(String, String)>> {
    let (schema, name) = table.split_once('.').unwrap_or(("public", table));
    let row = tx
        .query(
            "SELECT c.relkind::text AS kind, (SELECT json_agg(json_build_array(a.attname, a.atttypid::regtype::text)
                     ORDER BY k.place)::text
                 FROM pg_index i CROSS JOIN unnest(i.indkey) WITH ORDINALITY AS k (number, place)
                 JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.number
                 WHERE i.indrelid = c.oid AND i.indisprimary) AS key
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = $1 AND c.relname = $2",
        )
        .bind(schema)
        .bind(name)
        .select()
        .await?;
    let Some(row) = row
        .first()
        .filter(|row| row.try_get::<String>("kind").is_ok_and(|kind| kind == "r"))
    else {
        return Err(invalid(
            format!("{subject}, which isn't a table of this project. Nothing was applied."),
            "Create the table in a migration, or correct its name. Views and partitioned tables can't be used here.",
        ));
    };
    let key = row.try_get::<Option<String>>("key")?.ok_or_else(|| {
        invalid(
            format!("{subject}, which has no primary key. Nothing was applied."),
            "Add one in a migration, such as `id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY`. It tells which row \
             changed.",
        )
    })?;

    Ok(serde_json::from_str(&key)?)
}

fn compare(now: &Changes, wanted: &Changes) -> Plan {
    let mut plan = Plan::default();
    for (name, change) in &wanted.0 {
        let does = format!("starts {} when {}", change.starts, change.cause());
        match now.0.get(name) {
            None => plan.changes.push(format!("Adds change {name}, which {does}")),
            Some(old) if old != change => plan.changes.push(format!("Change {name} now {does}")),
            Some(_) => {}
        }
    }
    for name in now.0.keys().filter(|name| !wanted.0.contains_key(*name)) {
        plan.changes.push(format!("Removes change {name}"));
    }
    if !plan.changes.is_empty() {
        plan.files.push("stacship.toml".into());
    }

    plan
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn changes(settings: Value) -> Changes {
        serde_json::from_value(settings).unwrap()
    }

    fn agent(skips_policies: bool) -> [AgentInfo; 1] {
        [AgentInfo {
            name: "tag".into(),
            description: String::new(),
            public: false,
            signed_in: false,
            skips_policies,
            input: Value::Null,
        }]
    }

    #[test]
    fn mistakes_in_settings_are_refused() {
        let check = |settings: Value| {
            serde_json::from_value::<Settings>(settings).is_ok_and(|change| change.check("a").is_ok())
        };
        for right in [
            json!({ "table": "photos", "on": ["insert"], "starts": "tag" }),
            json!({ "table": "storage.files", "on": ["insert", "update", "delete"], "starts": "tag" }),
            json!({ "table": "odd name", "on": ["update"], "when": "NEW.a <> OLD.a", "starts": "tag" }),
        ] {
            assert!(check(right.clone()), "{right}");
        }
        for wrong in [
            json!({ "table": "photos", "starts": "tag" }),
            json!({ "table": "photos", "on": [], "starts": "tag" }),
            json!({ "table": "photos", "on": ["insert", "insert"], "starts": "tag" }),
            json!({ "table": "photos", "on": ["truncate"], "starts": "tag" }),
            json!({ "table": "auth.users", "on": ["insert"], "starts": "tag" }),
            json!({ "table": "", "on": ["insert"], "starts": "tag" }),
            json!({ "table": "photos", "on": ["insert"], "when": " ", "starts": "tag" }),
            json!({ "table": "photos", "on": ["insert"], "when": "x".repeat(1_001), "starts": "tag" }),
            json!({ "table": "photos", "on": ["insert"] }),
        ] {
            assert!(!check(wrong.clone()), "{wrong}");
        }
    }

    #[test]
    fn only_what_was_deployed_is_allowed() {
        let all = changes(json!({ "a": { "table": "photos", "on": ["insert"], "starts": "tag" } }));
        let input = |table: &str, event: &str| json!({ "change": "a", "table": table, "event": event });
        assert!(all.allow("a", "tag", &input("photos", "insert")));
        assert!(!all.allow("b", "tag", &input("photos", "insert")));
        assert!(!all.allow("a", "other", &input("photos", "insert")));
        assert!(!all.allow("a", "tag", &input("notes", "insert")));
        assert!(!all.allow("a", "tag", &input("photos", "delete")));
        assert!(!all.allow("a", "tag", &Value::Null));
    }

    #[test]
    fn an_agent_that_skips_policies_is_approved_once() {
        let one = changes(json!({ "a": { "table": "photos", "on": ["insert"], "starts": "tag" } }));
        let more = changes(json!({ "a": { "table": "photos", "on": ["insert", "update"], "starts": "tag" } }));
        let none = Changes::default();
        let count = |now: (&Changes, &[AgentInfo]), wanted: (&Changes, &[AgentInfo])| approvals(now, wanted).len();

        assert_eq!(count((&none, &agent(true)), (&one, &agent(true))), 1);
        assert_eq!(count((&one, &agent(true)), (&one, &agent(true))), 0);
        // The code of the agent changed, or that it's started more often...
        assert_eq!(count((&one, &agent(false)), (&one, &agent(true))), 1);
        assert_eq!(count((&one, &agent(true)), (&more, &agent(true))), 1);
        assert_eq!(count((&none, &agent(false)), (&one, &agent(false))), 0);
        assert_eq!(count((&one, &agent(true)), (&none, &agent(true))), 0);
    }

    #[test]
    fn a_plan_says_what_starts_when() {
        let all = changes(json!({
            "a": { "table": "photos", "on": ["insert", "update"], "when": "NEW.ready", "starts": "tag" },
            "b": { "table": "storage.files", "on": ["delete"], "starts": "log" },
        }));
        assert_eq!(
            compare(&Changes::default(), &all).changes,
            [
                "Adds change a, which starts tag when a row of photos is added or changed, if NEW.ready",
                "Adds change b, which starts log when a file is deleted",
            ]
        );
        assert_eq!(compare(&all, &all), Plan::default());
        assert_eq!(
            compare(&all, &Changes::default()).changes,
            ["Removes change a", "Removes change b"]
        );
    }
}
