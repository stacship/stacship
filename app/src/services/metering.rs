//! Counts what projects use: requests, emails, computing, and the size of their databases.
//!
//! Everything is counted in memory, because saving it with every request would cost more than most requests do. Each
//! process saves its numbers every few seconds ([`save`]) and when it stops. One that is killed loses those of the last
//! seconds.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use laravel::container::{Inject, singleton};
use laravel::db;
use laravel::time::today;
use serde::Serialize;
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::time::Instant;

use super::limits;
use super::plans::{self, Plans};
use crate::errors::{ApiError, ErrorCode};

/// How many instructions count as a millisecond of computing. A processor of 2026 needs about that long for them, and
/// unlike time they are the same when the server is busy.
const FUEL_IN_A_MILLISECOND: u64 = 3_000_000;
/// How long the computing time that other processes saved is remembered.
const FRESH: Duration = Duration::from_secs(10);
/// After a quiet time, a project's queries may take as long as in this many seconds at once.
const DATABASE_TIME_AT_ONCE: f64 = 60.0;

/// What this process has counted.
#[derive(Default)]
pub struct Meter(Mutex<State>);

#[derive(Default)]
struct State {
    unsaved: HashMap<u64, Counted>,
    paces: HashMap<(u64, Sender), Pace>,
    databases: HashMap<u64, Measured>,
    computed: HashMap<u64, Measured>,
    /// Saved bytes of Postgres's log of today.
    written: HashMap<u64, Measured>,
    /// Saved bytes in StacShip's own database.
    kept: HashMap<u64, Measured>,
    /// Seconds that a project's queries may still take right now.
    database_time: HashMap<u64, Pace>,
    /// Requests to other servers.
    outside: HashMap<u64, Pace>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Counted {
    requests: i64,
    refused: i64,
    emails: i64,
    fuel: u64,
    written: i64,
    kept: i64,
    database: Option<i64>,
}

/// Something that a project may use right now. It comes back evenly, up to `most`.
#[derive(Clone, Copy)]
struct Pace {
    left: f64,
    since: Instant,
}

impl Pace {
    fn new(most: f64, now: Instant) -> Self {
        Self { left: most, since: now }
    }

    fn come_back(&mut self, a_second: f64, most: f64, now: Instant) {
        let passed = now.saturating_duration_since(self.since).as_secs_f64();
        *self = Self::new((self.left + passed * a_second).min(most), now);
    }
}

/// Bytes of a database, or saved milliseconds of computing in this month.
#[derive(Clone, Copy)]
struct Measured {
    value: i64,
    since: Instant,
}

/// What [`save`] sends for one project.
#[derive(Serialize)]
struct Row {
    project_id: u64,
    requests: i64,
    refused: i64,
    emails: i64,
    computing: i64,
    written: i64,
    kept: i64,
    database: Option<i64>,
}

#[singleton]
async fn meter() -> laravel::Result<Meter> {
    Ok(Meter::default())
}

impl Meter {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Count a request. When there are more than `limit` in a second, returns how long to wait.
    pub fn count_request(&self, project_id: u64, sender: Sender, limit: Option<u32>) -> Result<(), Duration> {
        self.count_request_at(project_id, sender, limit, Instant::now())
    }

    fn count_request_at(
        &self,
        project_id: u64,
        sender: Sender,
        limit: Option<u32>,
        now: Instant,
    ) -> Result<(), Duration> {
        let mut state = self.state();
        if let Some(limit) = limit
            && let Err(wait) = take_one(&mut state.paces, (project_id, sender), limit, now)
        {
            state.unsaved.entry(project_id).or_default().refused += 1;
            return Err(wait);
        }
        state.unsaved.entry(project_id).or_default().requests += 1;

        Ok(())
    }

    /// Count a request to another server. When there are more than `limit` in a second, returns how long to wait.
    pub(super) fn count_outside(&self, project_id: u64, limit: Option<u32>) -> Result<(), Duration> {
        match limit {
            Some(limit) => take_one(&mut self.state().outside, project_id, limit, Instant::now()),
            None => Ok(()),
        }
    }

    /// How long a project has to wait until its queries may go on, when they may take `share` seconds in each second.
    pub(super) fn wait_for_database(&self, project_id: u64, share: f64) -> Option<Duration> {
        let mut state = self.state();
        let pace = state.database_time.get_mut(&project_id)?;
        pace.come_back(share, share * DATABASE_TIME_AT_ONCE, Instant::now());

        (pace.left < 0.0).then(|| Duration::from_secs_f64(-pace.left / share.max(0.001)))
    }

    /// Count how long a query took. Nobody knows that before, so what is left can be less than nothing.
    pub(super) fn count_database_time(&self, project_id: u64, share: f64, took: Duration) {
        let (now, most) = (Instant::now(), share * DATABASE_TIME_AT_ONCE);
        let mut state = self.state();
        let pace = state.database_time.entry(project_id).or_insert(Pace::new(most, now));
        pace.come_back(share, most, now);
        pace.left -= took.as_secs_f64();
    }

    /// Count what a project's changes wrote to Postgres's log.
    pub(super) fn count_written(&self, project_id: u64, bytes: i64) {
        self.state().unsaved.entry(project_id).or_default().written += bytes;
    }

    /// What a project's changes wrote to Postgres's log today, in bytes.
    pub(super) async fn written(&self, project_id: u64) -> laravel::Result<i64> {
        let known = || {
            let state = self.state();
            let saved = state
                .written
                .get(&project_id)
                .filter(|measured| measured.since.elapsed() < FRESH)?;

            Some(saved.value + state.unsaved.get(&project_id).map_or(0, |counted| counted.written))
        };
        if let Some(written) = known() {
            return Ok(written);
        }
        let value = limits::written_today(project_id).await?;
        let since = Instant::now();
        self.state().written.insert(project_id, Measured { value, since });

        Ok(known().unwrap_or(value))
    }

    /// Count what a project saves in StacShip's own database.
    pub(super) fn count_kept(&self, project_id: u64, bytes: i64) {
        self.state().unsaved.entry(project_id).or_default().kept += bytes;
    }

    /// What a project has in StacShip's own database, in bytes. See [`kept_space`](super::kept_space).
    pub(super) async fn kept(&self, project_id: u64) -> laravel::Result<i64> {
        let known = || {
            let state = self.state();
            let saved = state
                .kept
                .get(&project_id)
                .filter(|measured| measured.since.elapsed() < FRESH)?;

            Some(saved.value + state.unsaved.get(&project_id).map_or(0, |counted| counted.kept))
        };
        if let Some(kept) = known() {
            return Ok(kept);
        }
        let value = limits::kept(project_id).await?;
        let since = Instant::now();
        self.state().kept.insert(project_id, Measured { value, since });

        Ok(known().unwrap_or(value))
    }

    /// What a project has there, which was just measured.
    pub(super) fn set_kept(&self, project_id: u64, value: i64) {
        let since = Instant::now();
        self.state().kept.insert(project_id, Measured { value, since });
    }

    /// Count what an agent computed.
    pub fn count_fuel(&self, project_id: u64, fuel: u64) {
        self.state().unsaved.entry(project_id).or_default().fuel += fuel;
    }

    /// The size of a project's database, unless nobody has looked for `longest`.
    pub(super) fn database_size(&self, project_id: u64, longest: Duration) -> Option<i64> {
        self.state()
            .databases
            .get(&project_id)
            .filter(|measured| measured.since.elapsed() < longest)
            .map(|measured| measured.value)
    }

    pub(super) fn set_database_size(&self, project_id: u64, size: i64) {
        let mut state = self.state();
        let since = Instant::now();
        state.databases.insert(project_id, Measured { value: size, since });
        state.unsaved.entry(project_id).or_default().database = Some(size);
    }

    /// What the project's agents computed in this month, in milliseconds, if this process knows it.
    fn computed(&self, project_id: u64) -> Option<i64> {
        let state = self.state();
        let saved = state
            .computed
            .get(&project_id)
            .filter(|measured| measured.since.elapsed() < FRESH)?;
        let unsaved = state.unsaved.get(&project_id).map_or(0, |counted| counted.fuel);

        Some(saved.value + milliseconds(unsaved))
    }

    async fn load_computed(&self, project_id: u64) -> laravel::Result<i64> {
        let value = limits::computed_this_month(project_id).await?;
        let since = Instant::now();
        self.state().computed.insert(project_id, Measured { value, since });

        Ok(self.computed(project_id).unwrap_or(value))
    }

    /// Whether the project has computing time left in this month.
    pub async fn may_compute(&self, project_id: u64) -> laravel::Result<bool> {
        let Some(limit) = plans::limits(project_id).await?.computing else {
            return Ok(true);
        };
        let computed = match self.computed(project_id) {
            Some(computed) => computed,
            None => self.load_computed(project_id).await?,
        };

        Ok(computed < limit * 1000)
    }

    /// Like [`may_compute`](Self::may_compute), for a workflow, which can't wait outside a step. What a step finds out is
    /// saved, and this has to be true now.
    pub fn may_compute_now(&self, plans: &Plans, project_id: u64) -> laravel::Result<bool> {
        if let (Some(plan), Some(computed)) = (plans.known(project_id), self.computed(project_id)) {
            return Ok(plan.limits.computing.is_none_or(|limit| computed < limit * 1000));
        }
        // Tests have one thread, which can't wait for itself...
        if Handle::current().runtime_flavor() != RuntimeFlavor::MultiThread {
            return Ok(true);
        }

        tokio::task::block_in_place(|| Handle::current().block_on(self.may_compute(project_id)))
    }

    /// Take everything that isn't saved. What is less than a millisecond stays.
    fn take(&self) -> HashMap<u64, Counted> {
        let mut state = self.state();
        let taken = std::mem::take(&mut state.unsaved);
        for (project_id, counted) in &taken {
            let rest = counted.fuel % FUEL_IN_A_MILLISECOND;
            if rest > 0 {
                state.unsaved.entry(*project_id).or_default().fuel = rest;
            }
            if let Some(saved) = state.computed.get_mut(project_id) {
                saved.value += milliseconds(counted.fuel);
            }
            if let Some(saved) = state.written.get_mut(project_id) {
                saved.value += counted.written;
            }
            if let Some(saved) = state.kept.get_mut(project_id) {
                saved.value += counted.kept;
            }
        }
        // A project that was quiet for a second has all its requests again...
        state
            .paces
            .retain(|_, pace| pace.since.elapsed() < Duration::from_secs(1));
        state
            .outside
            .retain(|_, pace| pace.since.elapsed() < Duration::from_secs(1));
        state
            .database_time
            .retain(|_, pace| pace.since.elapsed().as_secs_f64() < 10.0 * DATABASE_TIME_AT_ONCE);
        state.computed.retain(|_, measured| measured.since.elapsed() < FRESH);
        state.written.retain(|_, measured| measured.since.elapsed() < FRESH);
        state.kept.retain(|_, measured| measured.since.elapsed() < FRESH);
        state
            .databases
            .retain(|_, measured| measured.since.elapsed() < Duration::from_mins(1));

        taken
            .into_iter()
            .map(|(id, counted)| {
                let fuel = counted.fuel - counted.fuel % FUEL_IN_A_MILLISECOND;
                (id, Counted { fuel, ..counted })
            })
            .filter(|(_, counted)| *counted != Counted::default())
            .collect()
    }

    fn put_back(&self, taken: HashMap<u64, Counted>) {
        let mut state = self.state();
        for (project_id, counted) in taken {
            if let Some(saved) = state.computed.get_mut(&project_id) {
                saved.value -= milliseconds(counted.fuel);
            }
            if let Some(saved) = state.written.get_mut(&project_id) {
                saved.value -= counted.written;
            }
            if let Some(saved) = state.kept.get_mut(&project_id) {
                saved.value -= counted.kept;
            }
            let now = state.unsaved.entry(project_id).or_default();
            now.requests += counted.requests;
            now.refused += counted.refused;
            now.emails += counted.emails;
            now.fuel += counted.fuel;
            now.written += counted.written;
            now.kept += counted.kept;
            now.database = now.database.or(counted.database);
        }
    }
}

/// Take one of `limit` in a second, or say how long to wait for the next.
fn take_one<K: Eq + Hash>(paces: &mut HashMap<K, Pace>, key: K, limit: u32, now: Instant) -> Result<(), Duration> {
    let limit = f64::from(limit);
    let pace = paces.entry(key).or_insert(Pace::new(limit, now));
    pace.come_back(limit, limit, now);
    if pace.left < 1.0 {
        return Err(Duration::from_secs_f64((1.0 - pace.left) / limit.max(1.0)));
    }
    pace.left -= 1.0;

    Ok(())
}

fn milliseconds(fuel: u64) -> i64 {
    i64::try_from(fuel / FUEL_IN_A_MILLISECOND).unwrap_or(i64::MAX)
}

/// Who sends a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sender {
    /// Has one of the project's keys.
    Key,
    /// Anyone at a public address: a file or a webhook. They have as many of their own, so that a stranger can't use up
    /// those of the app.
    Stranger,
}

/// Count a request to a project. Fails when there are too many in a second.
pub async fn count_request(project_id: u64, sender: Sender) -> laravel::Result<()> {
    let plan = plans::of_project(project_id).await?;
    if let Some(stopped) = plan.stopped {
        return Err(stopped.refuse());
    }
    let limit = plan.limits.requests;
    let Err(wait) = laravel::resolve::<Meter>()
        .await?
        .count_request(project_id, sender, limit)
    else {
        return Ok(());
    };
    let larger = plan.larger(|more| more.requests.map(|requests| format!("{requests} a second")));

    Err(ApiError::build(
        ErrorCode::RateLimited,
        format!(
            "This project can take {} requests a second, and there were more.",
            limit.unwrap_or_default()
        ),
        format!(
            "Wait as long as `Retry-After` says. Ask for several rows at once, or watch them with `/api/v1/live` instead \
             of asking again and again.{larger}"
        ),
    )
    .with_header("Retry-After", wait.as_secs_f64().ceil().to_string()))
}

/// Count a request to another server, by an agent or for a job. Returns how long to wait when there are too many.
pub(super) async fn count_outside(project_id: u64) -> laravel::Result<Option<Duration>> {
    let limit = plans::limits(project_id).await?.outside;

    Ok(laravel::resolve::<Meter>()
        .await?
        .count_outside(project_id, limit)
        .err())
}

/// Count an email to a user of a project's app.
pub(super) async fn count_email(project_id: u64) -> laravel::Result<()> {
    let meter = laravel::resolve::<Meter>().await?;
    meter.state().unsaved.entry(project_id).or_default().emails += 1;

    Ok(())
}

/// Add what was counted to the day's totals, and tell teams that are near a limit.
pub async fn save(meter: Inject<Meter>) -> laravel::Result<()> {
    let taken = meter.take();
    if taken.is_empty() {
        return Ok(());
    }
    if let Err(error) = add(&taken).await {
        meter.put_back(taken);
        return Err(error);
    }

    limits::warn(taken.keys().copied().collect::<HashSet<_>>()).await
}

async fn add(taken: &HashMap<u64, Counted>) -> laravel::Result<()> {
    let rows: Vec<_> = taken
        .iter()
        .map(|(project_id, counted)| Row {
            project_id: *project_id,
            requests: counted.requests,
            refused: counted.refused,
            emails: counted.emails,
            computing: milliseconds(counted.fuel),
            written: counted.written,
            kept: counted.kept,
            database: counted.database,
        })
        .collect();
    let (rows, day) = (serde_json::to_string(&rows)?, today());
    // Projects that were deleted meanwhile aren't there any more. All processes go in the same order...
    db::query!(
        "WITH c AS (
             SELECT c.* FROM json_to_recordset({rows}::text::json) AS c
                 (project_id bigint, requests bigint, refused bigint, emails bigint, computing bigint, written bigint,
                  kept bigint, database bigint)
             JOIN projects p ON p.id = c.project_id
         ), kept AS (
             INSERT INTO kept_totals AS k (project_id, bytes)
             SELECT project_id, kept FROM c WHERE kept <> 0 ORDER BY project_id
             ON CONFLICT (project_id) DO UPDATE SET bytes = k.bytes + excluded.bytes
         )
         INSERT INTO project_days AS d
             (project_id, day, requests, refused_requests, emails, computing, written, database_size,
              files_size)
         SELECT c.project_id, {day}, c.requests, c.refused, c.emails, c.computing, c.written, c.database, s.bytes
         FROM c LEFT JOIN storage_totals s ON s.project_id = c.project_id
         ORDER BY c.project_id
         ON CONFLICT (project_id, day) DO UPDATE SET requests = d.requests + excluded.requests,
             refused_requests = d.refused_requests + excluded.refused_requests, emails = d.emails + excluded.emails,
             computing = d.computing + excluded.computing, written = d.written + excluded.written,
             database_size = coalesce(excluded.database_size, d.database_size),
             files_size = coalesce(excluded.files_size, d.files_size)"
    )
    .insert()
    .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_come_back_evenly() {
        let (meter, start) = (Meter::default(), Instant::now());
        let send = |project, limit, after| {
            meter.count_request_at(project, Sender::Key, limit, start + Duration::from_millis(after))
        };
        let sent = |count: usize, after| (0..count).filter(|_| send(1, Some(50), after).is_ok()).count();
        assert_eq!(sent(49, 0), 49);
        assert_eq!(sent(1, 0), 1);
        assert_eq!(sent(10, 0), 0);
        assert!(send(1, Some(50), 0).unwrap_err() <= Duration::from_millis(20));
        assert!(send(2, Some(50), 0).is_ok(), "each project has its own");
        let stranger = meter.count_request_at(1, Sender::Stranger, Some(50), start);
        assert!(stranger.is_ok(), "and so do those without a key");

        assert_eq!(sent(50, 101), 5);
        assert_eq!(sent(500, 60_000), 50, "never more than those of one second at once");
        assert!((0..500).all(|_| send(3, None, 0).is_ok()));
    }

    #[test]
    fn nothing_is_lost_between_two_saves() {
        let meter = Meter::default();
        meter.count_fuel(1, 2 * FUEL_IN_A_MILLISECOND + 5);
        let taken = meter.take();
        assert_eq!(taken[&1].fuel, 2 * FUEL_IN_A_MILLISECOND);
        assert!(meter.take().is_empty(), "a part of a millisecond waits for the rest");

        meter.count_fuel(1, FUEL_IN_A_MILLISECOND);
        meter.put_back(taken);
        assert_eq!(meter.take()[&1].fuel, 3 * FUEL_IN_A_MILLISECOND);
        assert_eq!(meter.take().len(), 0);
    }
}
