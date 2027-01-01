//! Who did what, for "Activity".
//!
//! - An entry is saved in the transaction of what it describes, so there is never one without the other. A change in a
//!   project's own database can't share that transaction. Its entry is saved just before the change is, so at worst there
//!   is an entry for something that failed, and never a change without one.
//! - Postgres refuses to change an entry, and to remove one before it's 30 days old. How long it stays depends on the
//!   team's plan on that day, so nothing disappears early when a plan ends.
//! - It has everything that a person does, and what a key does to the project itself. What an app's server does all day
//!   with a key isn't in it: rows, files, users, jobs and runs.
//! - Never put a secret, a key or SQL into a summary.

use laravel::context;
use laravel::db::{self, Row};
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use super::plans;
use crate::models::{ApiKey, User};

/// How long entries of a person's own account stay.
pub const KEPT_DAYS: i64 = 365;
/// Of a page.
pub const PAGE: i64 = 50;
const MAX_SUMMARY: usize = 1000;
/// A key that runs SQL gets one entry for this long, or a server would fill the log.
const SQL_MINUTES: i64 = 10;

const ACTOR: &str = "stacship.actor";
const ADDRESS: &str = "stacship.address";

/// Who makes a request. Without one it's us, such as with a command on the server.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Actor {
    kind: Kind,
    id: u64,
    name: String,
    email: Option<String>,
    via: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Person,
    Key,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Key => "key",
        }
    }
}

/// Remember for the rest of the request where it comes from.
pub fn comes_from(address: String) {
    context::add_hidden(ADDRESS, address);
}

/// Remember for the rest of the request that `user` makes it, with this login of the command line if it isn't a browser.
pub fn acts_as(user: &User, login: Option<String>) {
    remember(Actor {
        kind: Kind::Person,
        id: user.id,
        name: user.name.clone(),
        email: Some(user.email.clone()),
        via: login,
    });
}

/// Remember for the rest of the request that a program with this key makes it.
pub fn acts_with(key: &ApiKey) {
    remember(Actor {
        kind: Kind::Key,
        id: key.id,
        name: key.name.clone(),
        email: None,
        via: Some(key.ending.clone()),
    });
}

fn remember(actor: Actor) {
    context::add_hidden(ACTOR, actor);
}

fn actor() -> Option<Actor> {
    context::get_hidden(ACTOR)
}

/// Whether the request is made by this person.
pub fn is_by(user_id: u64) -> bool {
    actor().is_some_and(|actor| actor.kind == Kind::Person && actor.id == user_id)
}

/// What an entry is about.
#[derive(Clone, Copy)]
enum About {
    Team(u64),
    Project(u64),
    Account(u64),
}

/// Something about a team. `summary` is a sentence that starts with what was done, such as "Renamed the team".
pub async fn on_team(team_id: u64, action: &'static str, summary: impl AsRef<str>) -> laravel::Result<()> {
    save(About::Team(team_id), action, summary.as_ref()).await
}

/// Something about a project, by anyone.
pub async fn on_project(project_id: u64, action: &'static str, summary: impl AsRef<str>) -> laravel::Result<()> {
    save(About::Project(project_id), action, summary.as_ref()).await
}

/// Something that a person does with a project, and that apps do all day with a key. Only the former gets an entry.
pub async fn on_project_by_person(
    project_id: u64,
    action: &'static str,
    summary: impl AsRef<str>,
) -> laravel::Result<()> {
    if actor().is_some_and(|actor| actor.kind == Kind::Person) {
        save(About::Project(project_id), action, summary.as_ref()).await?;
    }

    Ok(())
}

/// Something about a person's own account. Only they see it.
pub async fn on_account(user_id: u64, action: &'static str, summary: impl AsRef<str>) -> laravel::Result<()> {
    save(About::Account(user_id), action, summary.as_ref()).await
}

/// SQL that may change rows. The SQL isn't in the entry, because it can have personal data in it.
pub async fn on_sql(project_id: u64) -> laravel::Result<()> {
    let action = "sql.ran";
    if let Some(actor) = actor().filter(|actor| actor.kind == Kind::Key) {
        let since = Timestamp::from(laravel::now() - SQL_MINUTES.minutes());
        let known = db::query!(
            "SELECT EXISTS (SELECT FROM activity WHERE project_id = {project_id} AND action = {action}
                 AND actor_kind = 'key' AND actor_id = {actor.id} AND created_at > {since})"
        )
        .scalar::<bool>()
        .await?;
        if known == Some(true) {
            return Ok(());
        }
    }

    on_project(project_id, action, "Ran SQL that may write").await
}

/// One line without control characters, so a name can't change what a terminal shows.
fn clean(text: &str) -> String {
    text.chars()
        .map(|letter| if letter.is_control() { ' ' } else { letter })
        .collect()
}

async fn save(about: About, action: &str, summary: &str) -> laravel::Result<()> {
    let actor = actor();
    let (kind, id, name, email, via) = match actor {
        Some(Actor {
            kind,
            id,
            name,
            email,
            via,
        }) => (kind.name(), Some(id), clean(&name), email, via.map(|via| clean(&via))),
        None => ("stacship", None, "StacShip".into(), None, None),
    };
    let ip: Option<String> = context::get_hidden(ADDRESS);
    let summary: String = clean(summary).chars().take(MAX_SUMMARY).collect();
    let now = Timestamp::from(laravel::now());
    let keep = |days: i64| Timestamp::from(laravel::now() + (days * 24).hours());
    let (team_id, user_id, kept_until) = match about {
        About::Team(id) => (Some(id), None, keep(plans::of_team(id).await?.limits.activity_days)),
        About::Account(id) => (None, Some(id), keep(KEPT_DAYS)),
        About::Project(project_id) => {
            let kept_until = keep(plans::limits(project_id).await?.activity_days);
            let saved = db::query!(
                "INSERT INTO activity (team_id, project_id, project, project_name, action, summary,
                     actor_kind, actor_id, actor_name, actor_email, actor_via, ip, created_at, kept_until)
                 SELECT team_id, id, reference, name, {action}, {summary},
                     {kind}, {id}, {name}, {email}, {via}, {ip}, {now}, {kept_until}
                 FROM projects WHERE id = {project_id}"
            )
            .insert()
            .await?;
            if saved.rows_affected() != 1 {
                return Err(laravel::Error::msg("there is no project for this entry"));
            }

            return Ok(());
        }
    };
    db::query!(
        "INSERT INTO activity (team_id, user_id, action, summary,
             actor_kind, actor_id, actor_name, actor_email, actor_via, ip, created_at, kept_until)
         VALUES ({team_id}, {user_id}, {action}, {summary}, {kind}, {id}, {name}, {email}, {via}, {ip}, {now},
             {kept_until})"
    )
    .insert()
    .await?;

    Ok(())
}

/// `ActivityEntry` in resources/js/types.ts
#[derive(Debug, Serialize)]
pub struct Entry {
    pub id: i64,
    pub action: String,
    pub summary: String,
    pub project: Option<ProjectThen>,
    pub actor: Who,
    pub ip: Option<String>,
    pub created_at: Timestamp,
}

/// The project as it was called then.
#[derive(Debug, Serialize)]
pub struct ProjectThen {
    pub reference: String,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct Who {
    /// `person`, `key` or `stacship`
    pub kind: String,
    pub name: String,
    pub email: Option<String>,
    /// The login of a command line, or the last characters of a key.
    pub via: Option<String>,
}

/// Which entries to list, the newest first.
#[derive(Clone, Debug)]
pub struct Filter {
    /// The reference of a project, which may be gone.
    pub project: Option<String>,
    /// Only older ones than this.
    pub before: Option<i64>,
    pub limit: i64,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            project: None,
            before: None,
            limit: PAGE,
        }
    }
}

/// A team's entries, and whether there are older ones.
pub async fn of_team(team_id: u64, filter: &Filter) -> laravel::Result<(Vec<Entry>, bool)> {
    list(Some(team_id), None, filter).await
}

/// What happened to a person's account.
pub async fn of_account(user_id: u64, filter: &Filter) -> laravel::Result<(Vec<Entry>, bool)> {
    list(None, Some(user_id), filter).await
}

async fn list(team_id: Option<u64>, user_id: Option<u64>, filter: &Filter) -> laravel::Result<(Vec<Entry>, bool)> {
    let Filter { project, before, limit } = filter;
    let one_more = limit + 1;
    let rows = db::query!(
        "SELECT * FROM activity WHERE (team_id = {team_id} OR user_id = {user_id})
             AND ({project}::text IS NULL OR project = {project}) AND ({before}::bigint IS NULL OR id < {before})
         ORDER BY id DESC LIMIT {one_more}"
    )
    .select()
    .await?;
    let has_more = i64::try_from(rows.len())? > *limit;
    let entries = rows
        .iter()
        .take(usize::try_from(*limit)?)
        .map(read)
        .collect::<laravel::Result<_>>()?;

    Ok((entries, has_more))
}

fn read(row: &Row) -> laravel::Result<Entry> {
    let project = match (row.try_get("project")?, row.try_get("project_name")?) {
        (Some(reference), Some(name)) => Some(ProjectThen { reference, name }),
        _ => None,
    };

    Ok(Entry {
        id: row.try_get("id")?,
        action: row.try_get("action")?,
        summary: row.try_get("summary")?,
        project,
        actor: Who {
            kind: row.try_get("actor_kind")?,
            name: row.try_get("actor_name")?,
            email: row.try_get("actor_email")?,
            via: row.try_get("actor_via")?,
        },
        ip: row.try_get("ip")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Remove entries that are too old.
pub async fn prune() -> laravel::Result<u64> {
    let now = laravel::now();
    let before = |days: i64| Timestamp::from(now.clone() - (days * 24).hours());
    let (now, a_year_ago) = (Timestamp::from(now.clone()), before(KEPT_DAYS));
    let mut removed = db::query!(
        "DELETE FROM activity WHERE kept_until <= {now} AND team_id IS NULL
             OR kept_until IS NULL AND created_at < {a_year_ago}"
    )
    .delete()
    .await?;
    let teams = db::query!("SELECT DISTINCT team_id FROM activity WHERE kept_until <= {now} AND team_id IS NOT NULL")
        .select()
        .await?;
    for team in teams {
        let team_id: u64 = team.try_get("team_id")?;
        // With a larger plan than on that day, they stay longer...
        let oldest = before(plans::of_team(team_id).await?.limits.activity_days);
        removed += db::query!(
            "DELETE FROM activity WHERE team_id = {team_id} AND kept_until <= {now} AND created_at <= {oldest}"
        )
        .delete()
        .await?;
    }

    Ok(removed)
}
