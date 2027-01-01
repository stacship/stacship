//! Rows as they change, for people who each may see other ones.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use laravel::db;
use laravel::http::Json;
use laravel::http::sse::{Event, EventStream};
use laravel::prelude::*;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::{open, user};

const PACE: Duration = Duration::from_millis(250);
/// Connections to the project that live updates use at most, of the four it has.
const AT_ONCE: usize = 2;
const SELECT: &str = "SELECT id::text, to_jsonb(m)::text AS row FROM messages m";

/// A row that was changed, or nothing if this person can't see it.
type Update = (Arc<str>, Option<Arc<str>>);

#[derive(Default)]
struct Hub {
    is_reading: bool,
    /// By person, because everyone with the same rights gets the same answer.
    watchers: BTreeMap<String, Vec<mpsc::UnboundedSender<Update>>>,
}

static HUB: LazyLock<Mutex<Hub>> = LazyLock::new(Mutex::default);

fn hub() -> std::sync::MutexGuard<'static, Hub> {
    HUB.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads what changed, once for everyone who watches, and ends when nobody does.
async fn read_changes() -> laravel::Result<()> {
    let newest = db::query!("SELECT coalesce(max(id), 0) FROM proof_feed")
        .scalar::<i64>()
        .await?;
    let mut after = newest.unwrap_or_default();
    let database = open(1).await?;
    loop {
        tokio::time::sleep(PACE).await;
        let people: Vec<String> = {
            let mut hub = hub();
            hub.watchers.retain(|_, watchers| {
                watchers.retain(|watcher| !watcher.is_closed());
                !watchers.is_empty()
            });
            if hub.watchers.is_empty() {
                hub.is_reading = false;
                return Ok(());
            }
            hub.watchers.keys().cloned().collect()
        };
        let rows = db::query!("SELECT id, keys FROM proof_feed WHERE id > {after} ORDER BY id LIMIT 500")
            .select()
            .await?;
        let mut keys = HashSet::new();
        for row in &rows {
            after = row.try_get("id")?;
            let changed: Vec<String> = serde_json::from_str(&row.try_get::<String>("keys")?)?;
            keys.extend(changed);
        }
        if keys.is_empty() {
            continue;
        }
        let list = keys.iter().map(String::as_str).collect::<Vec<_>>().join(",");
        let (database, list, keys) = (&database, &list, &keys);
        futures_util::stream::iter(people)
            .for_each_concurrent(AT_ONCE, async |person| {
                let seen = database
                    .read(&user(&person), async |tx| {
                        tx.query(db::AssertSqlSafe(format!(
                            "{SELECT} WHERE id = ANY (string_to_array($1, ',')::uuid[])"
                        )))
                        .bind(list.as_str())
                        .select()
                        .await
                    })
                    .await;
                let Ok(seen) = seen else { return };
                let mut seen: BTreeMap<String, Arc<str>> = seen
                    .iter()
                    .filter_map(|row| Some((row.try_get("id").ok()?, row.try_get::<String>("row").ok()?.into())))
                    .collect();
                let updates: Vec<Update> = keys
                    .iter()
                    .map(|key| (Arc::from(key.as_str()), seen.remove(key)))
                    .collect();
                if let Some(watchers) = hub().watchers.get(&person) {
                    for watcher in watchers {
                        for update in &updates {
                            let _ = watcher.send(update.clone());
                        }
                    }
                }
            })
            .await;
    }
}

pub async fn watch(Params(who): Params<String>) -> laravel::Result<EventStream> {
    let (sender, mut updates) = mpsc::unbounded_channel();
    let must_read = {
        let mut hub = hub();
        hub.watchers.entry(who.clone()).or_default().push(sender);
        !std::mem::replace(&mut hub.is_reading, true)
    };
    if must_read {
        laravel::task::spawn(async {
            if let Err(error) = read_changes().await {
                eprintln!("{error:#}");
            }
        });
    }
    // After joining, so that no change falls between the two...
    let rows = open(1)
        .await?
        .read(&user(&who), async |tx| {
            tx.query(db::AssertSqlSafe(format!("{SELECT} LIMIT 1000")))
                .select()
                .await
        })
        .await?;

    Ok(EventStream::channel(async move |events| {
        let mut known = HashSet::new();
        let mut all = Vec::new();
        for row in &rows {
            known.insert(Arc::<str>::from(row.try_get::<String>("id")?));
            all.push(serde_json::from_str::<Value>(&row.try_get::<String>("row")?)?);
        }
        drop(rows);
        events.send(Event::new("rows", Json(all))).await?;
        while let Some((key, row)) = updates.recv().await {
            match row {
                Some(row) => {
                    known.insert(key);
                    events.send(Event::new("row", row.to_string())).await?;
                }
                None if known.remove(&key) => events.send(Event::new("gone", key.to_string())).await?,
                // Someone else's. This person mustn't even learn that it exists...
                None => {}
            }
        }

        Ok(())
    })
    .without_end_event())
}
