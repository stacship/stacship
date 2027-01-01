//! What changed in tables that apps watch, on its way from the server where it happened to every server that has people
//! watching. A line is read within a moment and removed after a minute.

use std::collections::BTreeMap;

use laravel::db;
use laravel::time::{Timestamp, ToSpan};
use serde::Deserialize;
use serde_json::value::RawValue;

/// Keys in one line. With more, reading the table again is faster.
pub const MAX_KEYS: usize = 1_000;
/// How long lines stay. A server that wasn't able to read for that long has to read everything again.
const KEPT_SECONDS: i64 = 60;

/// Which rows of a table changed. A key is the JSON list of its columns' values, as Postgres writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Keys {
    /// In the order in which they changed, each once.
    Some(Vec<String>),
    All,
}

impl Keys {
    pub fn add(&mut self, other: Self) {
        let Self::Some(keys) = self else { return };
        match other {
            Self::Some(more) => {
                let mut known: std::collections::HashSet<_> = keys.iter().cloned().collect();
                keys.extend(more.into_iter().filter(|key| known.insert(key.clone())));
                if keys.len() > MAX_KEYS {
                    *self = Self::All;
                }
            }
            Self::All => *self = Self::All,
        }
    }
}

/// What a trigger wrote.
#[derive(Deserialize)]
struct Line {
    table: String,
    keys: Option<Vec<Box<RawValue>>>,
}

/// Tell everyone about these lines of a transaction.
pub(super) async fn add(project_id: u64, lines: &[String]) -> laravel::Result<()> {
    // A transaction often changes the same table many times...
    let mut tables: BTreeMap<String, Keys> = BTreeMap::new();
    for line in lines {
        let Line { table, keys } = serde_json::from_str(line)?;
        let keys = keys.map_or(Keys::All, |keys| {
            Keys::Some(keys.iter().map(|key| key.get().to_owned()).collect())
        });
        tables.entry(table).or_insert(Keys::Some(Vec::new())).add(keys);
    }
    let now = Timestamp::from(laravel::now());
    for (table, keys) in tables {
        let keys = match keys {
            Keys::Some(keys) => Some(format!("[{}]", keys.join(","))),
            Keys::All => None,
        };
        db::query!(
            "INSERT INTO live_changes (project_id, table_name, keys, created_at) VALUES ({project_id}, {table}, {keys}, {now})"
        )
        .insert()
        .await?;
    }

    Ok(())
}

/// Let everyone who watches this project read everything again.
pub(super) async fn reload(project_id: u64) -> laravel::Result<()> {
    let now = Timestamp::from(laravel::now());
    db::query!("INSERT INTO live_changes (project_id, created_at) VALUES ({project_id}, {now})")
        .insert()
        .await?;

    Ok(())
}

/// Remove lines that everyone has read. Runs every ten seconds.
pub async fn clean() -> laravel::Result<()> {
    let old = Timestamp::from(laravel::now() - KEPT_SECONDS.seconds());
    db::query!("DELETE FROM live_changes WHERE created_at < {old}")
        .delete()
        .await?;

    Ok(())
}

/// A line for whoever watches this project.
#[derive(Debug)]
pub struct Change {
    pub project_id: u64,
    /// `None` when any table may have changed.
    pub table: Option<String>,
    pub keys: Keys,
}

/// How far a server has read.
#[derive(Debug)]
pub struct Place {
    /// `None` before the first look.
    after: Option<i64>,
    /// Lines before that which weren't there when we looked. Numbers are given out before a line is saved, so a smaller
    /// one can still appear. Also how many more times to look for it.
    missing: BTreeMap<i64, u32>,
}

/// How often to look for a line that may never come, because whoever took the number failed. Ten seconds.
const LOOKS: u32 = 40;
/// More than that means that numbers were skipped, and not that so many are being saved.
const MAX_MISSING: i64 = 200;
/// How long before the first look a change may have happened that someone who just joined has to hear about.
const JOINING_SECONDS: i64 = 5;
const LINES: i64 = 1_000;

impl Place {
    pub fn start() -> Self {
        Self {
            after: None,
            missing: BTreeMap::new(),
        }
    }

    /// The lines that nobody here has read yet, and whether there are more.
    pub async fn read(&mut self) -> laravel::Result<(Vec<Change>, bool)> {
        let after = match self.after {
            Some(after) => after,
            None => {
                let recent = Timestamp::from(laravel::now() - JOINING_SECONDS.seconds());
                db::query!("SELECT coalesce(max(id), 0) FROM live_changes WHERE created_at < {recent}")
                    .scalar::<i64>()
                    .await?
                    .unwrap_or_default()
            }
        };
        let missing = self.missing.keys().map(i64::to_string).collect::<Vec<_>>().join(",");
        let rows = db::query!(
            "SELECT id, project_id, table_name, keys FROM live_changes
             WHERE id > {after} OR id = ANY (string_to_array({missing}, ',')::bigint[]) ORDER BY id LIMIT {LINES}"
        )
        .select()
        .await?;

        self.missing.retain(|_, looks| {
            *looks -= 1;
            *looks > 0
        });
        let (mut last, mut changes) = (after, Vec::with_capacity(rows.len()));
        for row in &rows {
            let id: i64 = row.try_get("id")?;
            if id > last {
                let first = (last + 1).max(id - MAX_MISSING);
                self.missing.extend((first..id).map(|number| (number, LOOKS)));
                last = id;
            } else {
                self.missing.remove(&id);
            }
            changes.push(Change {
                project_id: row.try_get("project_id")?,
                table: row.try_get("table_name")?,
                keys: match row.try_get::<Option<String>>("keys")? {
                    Some(keys) => Keys::Some(
                        serde_json::from_str::<Vec<Box<RawValue>>>(&keys)?
                            .iter()
                            .map(|key| key.get().to_owned())
                            .collect(),
                    ),
                    None => Keys::All,
                },
            });
        }
        self.after = Some(last);

        Ok((changes, rows.len() == usize::try_from(LINES)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(keys: &[&str]) -> Keys {
        Keys::Some(keys.iter().map(|key| (*key).to_owned()).collect())
    }

    #[test]
    fn keys_add_up_until_there_are_too_many() {
        let mut all = keys(&["[1]", "[2]"]);
        all.add(keys(&["[2]", "[3]"]));
        assert_eq!(all, keys(&["[1]", "[2]", "[3]"]));

        let many = Keys::Some((0..=MAX_KEYS).map(|number| format!("[{number}]")).collect());
        let mut all = keys(&[]);
        all.add(many);
        assert_eq!(all, Keys::All);
        all.add(keys(&["[1]"]));
        assert_eq!(all, Keys::All);
    }
}
