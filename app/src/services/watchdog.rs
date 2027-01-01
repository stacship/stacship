//! Stops what a project does to everyone else on the same Postgres server, which has no such limits itself.
//!
//! Several times a second, one worker looks at what runs. It only reads Postgres's own statistics, never a customer's
//! database. It ends the connection of a transaction that
//!
//! - still adds data although its database is over the limit. [`database_space`](super::database_space) can only look
//!   before and after a transaction, and a fast one writes gigabytes in between;
//! - writes more to Postgres's log than its project may in a day, because all of it goes into the backups;
//! - holds a large part of the server's locks. Without a free one, nobody can even connect;
//! - goes on for longer than any of ours may, because its SQL turned off the time limit;
//! - computes for more than a second while too many others do, too. That hits the project that computed most.
//!
//! Whoever waits for the answer learns why ([`ProjectDatabase`](super::project_database::ProjectDatabase)).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use laravel::container::{Inject, singleton};
use laravel::db::{self, Connection, Row};
use laravel::time::{Timestamp, ToSpan};
use tokio::sync::Mutex;
use tokio::time::Instant;

use super::metering::Meter;
use super::plans;
use super::project_database::server_code;
use super::provisioning::ProjectServer;
use crate::config::projects::Projects;
use crate::edition;

/// How long until the next look while something runs, and while nothing does.
const PACE: Duration = Duration::from_millis(100);
const QUIET_PACE: Duration = Duration::from_millis(200);
/// One turn ends after this, so that a worker that should stop doesn't have to wait.
const TURN: Duration = Duration::from_secs(1);
/// How much a transaction may add to a full database until it's stopped. One that only deletes adds a little, too.
const MAY_GROW: i64 = 1_000_000;
/// A statement that takes longer isn't short any more, in seconds.
const LONG: f64 = 1.0;
/// Our own limits end every transaction before this, in seconds. Those of roles that never act as the owner are shorter.
const LONGEST: f64 = 130.0;
const LONGEST_WITHOUT_OWNER: f64 = 30.0;
/// We keep what was stopped for this long, to see who does it again and again.
const KEEP_DAYS: i64 = 30;
/// How soon a project's earlier computing counts half as much.
const HALF_LIFE: f64 = 60.0;

/// Every connection to a project, and everyone else who writes. Our own cleaning isn't a customer's doing: no SQL of
/// theirs is sent as it is, and `VACUUM` can't be part of anything else.
///
/// It only uses functions. Views and tables that belong to the whole server need a lock, and there is none when somebody
/// took them all.
const LOOK: &str = "SELECT a.pid, extract(epoch FROM a.backend_start)::float8 AS started, a.datid::bigint AS database,
         a.backend_xid::text AS xid, pg_get_userbyid(a.usesysid)::text AS login, coalesce(a.query LIKE 'VACUUM (%', false) AS is_ours,
         a.state IS NOT DISTINCT FROM 'active' AS is_active,
         a.state IS NOT DISTINCT FROM 'active' AND a.wait_event_type IS DISTINCT FROM 'Lock' AND a.wait_event_type IS DISTINCT FROM 'Client'
             AND a.wait_event_type IS DISTINCT FROM 'Timeout' AS computes,
         coalesce(extract(epoch FROM clock_timestamp() - a.query_start), 0)::float8 AS running,
         coalesce(extract(epoch FROM clock_timestamp() - a.xact_start), 0)::float8 AS open,
         w.wal_bytes::bigint AS written, coalesce(l.count, 0) AS locks, pg_wal_lsn_diff(pg_current_wal_insert_lsn(), '0/0')::bigint AS log
     FROM pg_stat_get_activity(NULL) a LEFT JOIN LATERAL pg_stat_get_backend_wal(a.pid) w ON true
         LEFT JOIN (SELECT pid, count(*) FROM pg_lock_status() GROUP BY pid) l ON l.pid = a.pid
     WHERE a.datid IS NOT NULL AND a.usesysid IS NOT NULL AND a.pid <> pg_backend_pid()";

const NAMES: &str = "SELECT oid::bigint AS database, datname::text AS name FROM pg_database";

/// So that Postgres remembers the names of a project's roles, and `LOOK` and `STOP` don't have to look them up.
const REMEMBER_ROLES: &str = "SELECT count(pg_get_userbyid(oid)) FROM pg_roles WHERE starts_with(rolname, $1)";

const SIZES: &str = "SELECT oid AS database, pg_database_size(oid::oid) AS size
     FROM unnest(string_to_array($1, ',')::bigint[]) AS oid";

/// A fifth of what fits in Postgres's table of locks.
const MOST_LOCKS: &str = "SELECT current_setting('max_locks_per_transaction')::bigint
     * (current_setting('max_connections')::bigint + current_setting('max_prepared_transactions')::bigint) / 5";

const STOP: &str = "SELECT pg_terminate_backend(pid) FROM pg_stat_get_activity($1)
     WHERE extract(epoch FROM backend_start)::float8 = $2 AND state <> 'idle'";
/// Locks that we hold only to have some to give back when there are no others. Ending a connection needs a few, to look up
/// whose it is.
const TAKE_RESERVE: &str = "SELECT count(pg_advisory_lock(pg_backend_pid(), n)) FROM generate_series(1, 200) n";
const GIVE_RESERVE: &str = "SELECT count(pg_advisory_unlock(pg_backend_pid(), n)) FROM generate_series(1, 200) n";
/// Postgres's code when nothing is free in its table of locks.
const NO_LOCKS: &str = "53200";

/// What one connection did when we looked.
#[derive(Debug)]
struct Seen {
    pid: i32,
    started: f64,
    database: String,
    /// The transaction, if it has written something.
    xid: Option<String>,
    login: String,
    is_ours: bool,
    is_active: bool,
    computes: bool,
    running: f64,
    open: f64,
    written: Option<i64>,
    locks: i64,
    log: i64,
}

impl Seen {
    fn read(row: &Row, names: &HashMap<i64, String>) -> laravel::Result<Self> {
        Ok(Self {
            pid: row.try_get("pid")?,
            started: row.try_get("started")?,
            database: names.get(&row.try_get("database")?).cloned().unwrap_or_default(),
            xid: row.try_get("xid")?,
            login: row.try_get("login")?,
            is_ours: row.try_get("is_ours")?,
            is_active: row.try_get("is_active")?,
            computes: row.try_get("computes")?,
            running: row.try_get("running")?,
            open: row.try_get("open")?,
            written: row.try_get("written")?,
            locks: row.try_get("locks")?,
            log: row.try_get("log")?,
        })
    }

    fn id(&self) -> (i32, u64) {
        (self.pid, self.started.to_bits())
    }

    /// A transaction that is open but does nothing doesn't write, and mustn't make the share of others smaller.
    fn is_writing(&self) -> bool {
        self.is_active && self.xid.is_some()
    }

    /// Whether the project's own SQL runs here, and nothing that we do as another role.
    fn is_theirs(&self) -> bool {
        !self.is_ours && self.login.starts_with(&self.database)
    }

    fn longest(&self) -> f64 {
        if self.login.ends_with("_login") {
            LONGEST
        } else {
            LONGEST_WITHOUT_OWNER
        }
    }
}

/// What we remember of a connection from one look to the next.
#[derive(Default)]
struct Known {
    project_id: u64,
    /// What Postgres said it wrote. It only says so after a statement, and forgets it when the connection ends...
    written: i64,
    /// ...so until then, this is its share of what everyone wrote.
    guessed: i64,
    /// The transaction, and how large the database was when we first saw it.
    writes: Option<(String, i64)>,
}

/// What a project may do, and what it did just now.
struct Limited {
    id: u64,
    /// Decays, in seconds.
    computed: f64,
}

/// Why something was stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    Full,
    WroteTooMuch,
    LockedTooMuch,
    TookTooLong,
    ComputedTooMuch,
}

impl Why {
    const ALL: [Self; 5] = [
        Self::Full,
        Self::WroteTooMuch,
        Self::LockedTooMuch,
        Self::TookTooLong,
        Self::ComputedTooMuch,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::WroteTooMuch => "wrote_too_much",
            Self::LockedTooMuch => "locked_too_much",
            Self::TookTooLong => "took_too_long",
            Self::ComputedTooMuch => "computed_too_much",
        }
    }
}

#[derive(Default)]
struct State {
    connection: Option<Connection>,
    /// How many locks one connection may hold.
    most_locks: i64,
    /// Whether this worker is the one that watches.
    is_mine: bool,
    has_reserve: bool,
    connections: HashMap<(i32, u64), Known>,
    /// When we stopped them. Postgres can need a while, such as when the disk is busy.
    stopped: HashMap<(i32, u64), Instant>,
    /// Reasons that couldn't be saved yet, because no lock was free.
    unsaved: Vec<Note>,
    /// Those of all databases.
    names: HashMap<i64, String>,
    projects: HashMap<String, Limited>,
    /// Names that look like a project's and aren't one of ours.
    strangers: HashSet<String>,
    /// How far Postgres's log was at the last look, and when that was.
    last: Option<(i64, Instant)>,
}

/// Why a transaction of a project was stopped, for whoever waits for its answer.
#[derive(Clone, Copy)]
struct Note {
    project_id: u64,
    why: Why,
    at: Timestamp,
}

impl Note {
    async fn save(self) -> laravel::Result<()> {
        let (project_id, reason, at) = (self.project_id, self.why.as_str(), self.at);
        db::query!("INSERT INTO database_stops (project_id, why, created_at) VALUES ({project_id}, {reason}, {at})")
            .insert()
            .await
            .map(drop)
    }
}

#[derive(Default)]
pub struct Watchdog(Mutex<State>);

#[singleton]
async fn watchdog() -> laravel::Result<Watchdog> {
    Ok(Watchdog::default())
}

/// Look at what runs, for a second.
pub async fn watch(
    watchdog: Inject<Watchdog>,
    server: Inject<ProjectServer>,
    meter: Inject<Meter>,
) -> laravel::Result<()> {
    let start = Instant::now();
    let mut state = watchdog.0.lock().await;
    // The lock belongs to the connection, which may be another one by now. Getting it twice does no harm...
    state.is_mine = false;
    while start.elapsed() < TURN {
        for note in std::mem::take(&mut state.unsaved) {
            // Nobody waits for older ones, and a project that is gone can't have any...
            if note.save().await.is_err() && note.at > Timestamp::from(laravel::now() - 1.minute()) {
                state.unsaved.push(note);
            }
        }
        let is_busy = match state.look(&server, &meter).await {
            Ok(is_busy) => is_busy,
            Err(error) if server_code(&error) == Some(NO_LOCKS) => {
                tracing::warn!("Postgres has no free locks");
                if let Some(connection) = &state.connection
                    && state.has_reserve
                {
                    connection.query(GIVE_RESERVE).select().await?;
                    state.has_reserve = false;
                    // Before someone else takes them...
                    continue;
                }
                true
            }
            Err(error) => {
                // With a new connection, and not again right away...
                state.connection = None;
                tokio::time::sleep(TURN).await;
                return Err(error);
            }
        };
        tokio::time::sleep(if is_busy { PACE } else { QUIET_PACE }).await;
    }

    Ok(())
}

impl State {
    /// Look once. Returns whether anything runs in a project's database.
    async fn look(&mut self, server: &ProjectServer, meter: &Meter) -> laravel::Result<bool> {
        let Some(connection) = self.connection(server).await? else {
            return Ok(false);
        };
        let rows = connection.query(LOOK).select().await?;
        self.find_names(&connection, &rows).await?;
        let seen = rows
            .iter()
            .map(|row| Seen::read(row, &self.names))
            .collect::<laravel::Result<Vec<_>>>()?;
        let known = self.find_projects(&seen).await;
        // Before anything that needs a lock itself...
        for seen in seen
            .iter()
            .filter(|seen| seen.is_theirs() && seen.locks > self.most_locks)
        {
            if let Some(project) = self.projects.get(&seen.database)
                && is_first(&mut self.stopped, seen)
            {
                stop(&connection, seen, Why::LockedTooMuch, project.id, &mut self.unsaved).await?;
            }
        }
        known?;

        let writing: HashSet<&str> = seen
            .iter()
            .filter(|seen| seen.xid.is_some() && self.projects.contains_key(&seen.database))
            .map(|seen| seen.database.as_str())
            .collect();
        let mut sizes = HashMap::new();
        if !writing.is_empty() {
            let ids = self
                .names
                .iter()
                .filter(|(_, name)| writing.contains(name.as_str()))
                .map(|(id, _)| id.to_string())
                .collect::<Vec<_>>()
                .join(",");
            for row in connection.query(SIZES).bind(ids).select().await? {
                if let (Some(name), Some(size)) = (
                    self.names.get(&row.try_get("database")?),
                    row.try_get::<Option<i64>>("size")?,
                ) {
                    sizes.insert(name.clone(), size);
                }
            }
        }

        self.count(&seen, &sizes, meter);
        for (seen, why) in self.excess(&seen, &sizes, meter).await? {
            if is_first(&mut self.stopped, seen) {
                let project_id = self.projects[&seen.database].id;
                stop(&connection, seen, why, project_id, &mut self.unsaved).await?;
            }
        }

        let is_busy = seen
            .iter()
            .any(|seen| (seen.computes || seen.xid.is_some()) && self.projects.contains_key(&seen.database));
        if !is_busy && !self.has_reserve {
            connection.query(TAKE_RESERVE).select().await?;
            self.has_reserve = true;
        }

        Ok(is_busy)
    }

    /// Our connection to Postgres, unless another worker already watches.
    async fn connection(&mut self, server: &ProjectServer) -> laravel::Result<Option<Connection>> {
        let connection = match &self.connection {
            Some(connection) => connection.clone(),
            None => {
                self.has_reserve = false;
                self.connections.clear();
                self.names.clear();
                self.last = None;
                server.statistics()?
            }
        };
        if !self.is_mine {
            // Several StacShip servers can share one Postgres server, as tests do...
            let name = db::query!("SELECT current_database()::text").scalar::<String>().await?;
            self.is_mine = connection
                .query("SELECT pg_try_advisory_lock(7823030, hashtext($1))")
                .bind(name)
                .scalar::<bool>()
                .await?
                .unwrap_or(false);
        }
        if self.connection.is_none() {
            self.most_locks = connection.query(MOST_LOCKS).scalar::<i64>().await?.unwrap_or(i64::MAX);
        }
        self.connection = Some(connection.clone());

        Ok(self.is_mine.then_some(connection))
    }

    async fn find_names(&mut self, connection: &Connection, rows: &[Row]) -> laravel::Result<()> {
        let ids = rows
            .iter()
            .map(|row| row.try_get::<i64>("database"))
            .collect::<laravel::Result<HashSet<_>>>()?;
        let new: Vec<i64> = ids.into_iter().filter(|id| !self.names.contains_key(id)).collect();
        if new.is_empty() {
            return Ok(());
        }
        self.names = connection
            .query(NAMES)
            .select()
            .await?
            .iter()
            .map(|row| Ok((row.try_get("database")?, row.try_get("name")?)))
            .collect::<laravel::Result<_>>()?;
        for name in new.iter().filter_map(|id| self.names.get(id)) {
            connection.query(REMEMBER_ROLES).bind(name.as_str()).select().await?;
        }

        Ok(())
    }

    /// Learn whose databases these are.
    async fn find_projects(&mut self, seen: &[Seen]) -> laravel::Result<()> {
        let new: HashSet<&str> = seen
            .iter()
            .map(|seen| seen.database.as_str())
            .filter(|name| !self.projects.contains_key(*name) && !self.strangers.contains(*name))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let names = new.iter().copied().collect::<Vec<_>>().join(",");
        let rows =
            db::query!("SELECT id, reference FROM projects WHERE reference = ANY (string_to_array({names}, ','))")
                .select()
                .await?;
        self.strangers.extend(new.into_iter().map(str::to_owned));
        for row in rows {
            let (id, name): (u64, String) = (row.try_get("id")?, row.try_get("reference")?);
            self.strangers.remove(&name);
            self.projects.insert(name, Limited { id, computed: 0.0 });
        }

        Ok(())
    }

    /// Count what was written and computed since the last look.
    fn count(&mut self, seen: &[Seen], sizes: &HashMap<String, i64>, meter: &Meter) {
        let now = Instant::now();
        let log = seen.first().map(|seen| seen.log);
        let (grown, passed) = match (self.last, log) {
            (Some((before, since)), Some(log)) => (log - before, now.duration_since(since).as_secs_f64()),
            _ => (0, 0.0),
        };
        self.last = log.map(|log| (log, now));

        let writers = i64::try_from(seen.iter().filter(|seen| seen.is_writing()).count()).unwrap_or(i64::MAX);
        for project in self.projects.values_mut() {
            project.computed *= 0.5_f64.powf(passed / HALF_LIFE);
        }
        let mut still_there = HashSet::new();
        for seen in seen {
            let Some(project) = self.projects.get_mut(&seen.database) else {
                continue;
            };
            if seen.computes {
                project.computed += passed;
            }
            still_there.insert(seen.id());
            let known = self.connections.entry(seen.id()).or_insert_with(|| Known {
                project_id: project.id,
                ..Known::default()
            });
            let written = seen.written.unwrap_or_default();
            if written > known.written {
                meter.count_written(project.id, written - known.written);
                (known.written, known.guessed) = (written, 0);
            }
            if seen.is_writing() {
                known.guessed += grown / writers;
            }
            known.writes = seen.xid.as_ref().map(|xid| match known.writes.take() {
                Some((known, size)) if known == *xid => (known, size),
                _ => (xid.clone(), sizes.get(&seen.database).copied().unwrap_or_default()),
            });
        }
        self.connections.retain(|id, known| {
            let is_there = still_there.contains(id);
            if !is_there && known.guessed > 0 {
                meter.count_written(known.project_id, known.guessed);
            }
            is_there
        });
        if self.strangers.len() + self.projects.len() > 10_000 {
            self.strangers.clear();
            self.projects.clear();
        }
    }

    /// What has to stop.
    async fn excess<'a>(
        &self,
        seen: &'a [Seen],
        sizes: &HashMap<String, i64>,
        meter: &Meter,
    ) -> laravel::Result<Vec<(&'a Seen, Why)>> {
        let mut excess = Vec::new();
        let mut long: HashMap<&str, Vec<&Seen>> = HashMap::new();
        for seen in seen.iter().filter(|seen| seen.is_theirs()) {
            let Some(project) = self.projects.get(&seen.database) else {
                continue;
            };
            if seen.open > seen.longest() {
                excess.push((seen, Why::TookTooLong));
                continue;
            }
            if let Some(known) = self.connections.get(&seen.id())
                && let Some((_, before)) = &known.writes
            {
                let limits = plans::limits(project.id).await?;
                let size = sizes.get(&seen.database).copied().unwrap_or_default();
                if limits.database.is_some_and(|limit| size > limit) && size > before + MAY_GROW {
                    excess.push((seen, Why::Full));
                    continue;
                }
                if let Some(limit) = limits.written
                    && meter.written(project.id).await? + known.guessed > limit
                    && known.guessed > MAY_GROW
                {
                    excess.push((seen, Why::WroteTooMuch));
                    continue;
                }
            }
            if seen.computes && seen.running > LONG {
                long.entry(&seen.database).or_default().push(seen);
            }
        }

        let ours = laravel::config().section::<Projects>().long_statements;
        if let Some(at_once) = ours.or(edition::LONG_AT_ONCE) {
            let mut count: usize = long.values().map(Vec::len).sum();
            while count > at_once {
                let computed = |name: &str| self.projects.get(name).map_or(0.0, |project| project.computed);
                let Some((_, theirs)) = long
                    .iter_mut()
                    .filter(|(_, theirs)| !theirs.is_empty())
                    .max_by(|(a, _), (b, _)| computed(a).total_cmp(&computed(b)))
                else {
                    break;
                };
                theirs.sort_by(|a, b| a.running.total_cmp(&b.running));
                excess.extend(theirs.pop().map(|seen| (seen, Why::ComputedTooMuch)));
                count -= 1;
            }
        }

        Ok(excess)
    }
}

/// Whether we didn't stop this connection a moment ago.
fn is_first(stopped: &mut HashMap<(i32, u64), Instant>, seen: &Seen) -> bool {
    stopped.retain(|_, when| when.elapsed() < TURN);

    let is_first = !stopped.contains_key(&seen.id());
    if is_first {
        stopped.insert(seen.id(), Instant::now());
    }

    is_first
}

async fn stop(
    connection: &Connection,
    seen: &Seen,
    why: Why,
    project_id: u64,
    unsaved: &mut Vec<Note>,
) -> laravel::Result<()> {
    // First, because whoever waits for the answer asks for it right away. When no lock is free, this fails...
    let note = Note {
        project_id,
        why,
        at: Timestamp::from(laravel::now()),
    };
    let noted = note.save().await;
    connection
        .query(STOP)
        .bind(seen.pid)
        .bind(seen.started)
        .select()
        .await?;
    tracing::warn!(
        project = seen.database,
        reason = why.as_str(),
        open = seen.open,
        "stopped a transaction"
    );
    if noted.is_err() {
        // Postgres may need a moment to free what this one had...
        note.save().await.inspect_err(|_| unsaved.push(note))?;
    }

    let old = Timestamp::from(laravel::now() - (24 * KEEP_DAYS).hours());
    db::query!("DELETE FROM database_stops WHERE project_id = {project_id} AND created_at < {old}")
        .delete()
        .await?;
    if why == Why::Full {
        // What it added to tables is gone, but still takes space...
        let at = Timestamp::from(laravel::now() + 1.second());
        let all = super::database_space::ALL;
        db::query!(
            "INSERT INTO table_cleanups (project_id, name, rows, clean_at) VALUES ({project_id}, {all}, 0, {at})
             ON CONFLICT (project_id, name) DO UPDATE SET clean_at = excluded.clean_at"
        )
        .insert()
        .await?;
    }

    Ok(())
}

/// Why the last transaction of the project that was stopped since then had to end.
pub(super) async fn why_stopped(project_id: u64, since: Timestamp) -> laravel::Result<Option<Why>> {
    let why = db::query!(
        "SELECT why FROM database_stops WHERE project_id = {project_id} AND created_at > {since} ORDER BY id DESC LIMIT 1"
    )
    .scalar::<String>()
    .await?;

    Ok(why.and_then(|why| Why::ALL.into_iter().find(|known| known.as_str() == why)))
}
