//! What each project may use. Every limit is read from here.
//!
//! `edition` says what a team may use, and a number in the server's settings comes first.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use laravel::container::singleton;
use laravel::db;
use laravel::time::civil::Date;
use serde::Serialize;
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::time::Instant;

use super::{deleted_projects, suspensions};
use crate::config::limits::Limits as Settings;
use crate::edition::{self, Plan};
use crate::models::Team;

/// How long a project's limits are remembered, so that not every request asks for them.
const FRESH: Duration = Duration::from_secs(10);
const MB: i64 = 1_000_000;

/// What a team's projects may use, each on its own. `None` is without a limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub projects: Option<i64>,
    /// In bytes.
    pub database: Option<i64>,
    /// In bytes.
    pub files: Option<i64>,
    /// In a second, with a key or to a public address.
    pub requests: Option<u32>,
    /// What agents compute in a month, in seconds. Waiting for a model or for anything else isn't computing.
    pub computing: Option<i64>,
    /// Active at the same time.
    pub runs: usize,
    /// Who are connected for live updates.
    pub watchers: usize,
    /// To the project's database, for each process.
    pub connections: usize,
    /// How long queries may take together, in seconds of each second and for each process. After a quiet time, a
    /// project has a minute's worth at once.
    pub database_time: Option<f64>,
    /// What changes may write to Postgres's log in a day, in bytes.
    pub written: Option<i64>,
    /// What the runs, jobs and agents may take in StacShip's own database, in bytes.
    pub kept: Option<i64>,
    /// Requests to other servers in a second, by agents and for jobs. For each process.
    pub outside: Option<u32>,
    /// To the app's users in a day, from StacShip's address.
    pub emails: Option<u32>,
    /// How long an entry of "Activity" stays.
    pub activity_days: i64,
    /// For how many days back a project's database can be restored.
    pub backup_days: i64,
}

impl Limits {
    pub(crate) fn with(self, settings: &Settings) -> Self {
        Self {
            projects: settings.projects.or(self.projects),
            database: settings.database_mb.map(|size| size * MB).or(self.database),
            files: settings.files_mb.map(|size| size * MB).or(self.files),
            requests: settings.requests.or(self.requests),
            computing: settings
                .computing_minutes
                .map(|minutes| minutes * 60)
                .or(self.computing),
            runs: settings.runs.unwrap_or(self.runs),
            watchers: settings.watchers.unwrap_or(self.watchers),
            connections: settings.connections.unwrap_or(self.connections).max(1),
            database_time: settings.database_time.or(self.database_time),
            written: settings.written_mb.map(|size| size * MB).or(self.written),
            kept: settings.kept_mb.map(|size| size * MB).or(self.kept),
            outside: settings.outside_requests.or(self.outside),
            emails: settings.emails.or(self.emails),
            activity_days: settings.activity_days.unwrap_or(self.activity_days),
            backup_days: settings.backup_days.unwrap_or(self.backup_days),
        }
    }
}

/// Why nothing of a project runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    Suspended,
    Deleted,
}

impl Stopped {
    fn new(is_suspended: bool, is_deleted: bool) -> Option<Self> {
        match (is_suspended, is_deleted) {
            (true, _) => Some(Self::Suspended),
            (_, true) => Some(Self::Deleted),
            _ => None,
        }
    }

    /// What every request to the project gets.
    pub fn refuse(self) -> laravel::Error {
        match self {
            Self::Suspended => suspensions::refuse(),
            Self::Deleted => deleted_projects::refuse(),
        }
    }
}

/// What a team has today.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct TeamPlan {
    /// `None` where teams have no plans.
    pub plan: Option<Plan>,
    /// The last day of it, if it ends.
    pub until: Option<Date>,
    #[serde(skip)]
    pub limits: Limits,
    /// Why nothing of the project may run, if that's so.
    #[serde(skip)]
    pub stopped: Option<Stopped>,
}

impl TeamPlan {
    pub(crate) fn new(plan: Option<Plan>, until: Option<Date>, limits: Limits) -> Self {
        Self {
            plan,
            until,
            limits: limits.with(laravel::config().section::<Settings>()),
            stopped: None,
        }
    }

    pub async fn of(team: &Team) -> laravel::Result<Self> {
        Ok(Self {
            stopped: team.suspended_at.is_some().then_some(Stopped::Suspended),
            ..edition::plan_of(team.id).await?
        })
    }

    /// What to say after "Delete something" when a limit is reached. Nothing when there is no larger plan.
    pub fn larger(&self, what: impl FnOnce(&Limits) -> Option<String>) -> String {
        edition::larger(self, what)
    }
}

/// The plans of the projects that this process used just now.
#[derive(Default)]
pub struct Plans(Mutex<HashMap<u64, (TeamPlan, Instant)>>);

#[singleton]
async fn plans() -> laravel::Result<Plans> {
    Ok(Plans::default())
}

impl Plans {
    fn all(&self) -> MutexGuard<'_, HashMap<u64, (TeamPlan, Instant)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The plan, if this process asked for it just now.
    pub(super) fn known(&self, project_id: u64) -> Option<TeamPlan> {
        self.all()
            .get(&project_id)
            .filter(|(_, since)| since.elapsed() < FRESH)
            .map(|(plan, _)| *plan)
    }

    /// Like [`of_project`], for a workflow, which can't wait outside a step.
    pub fn now(&self, project_id: u64) -> laravel::Result<TeamPlan> {
        match self.known(project_id) {
            Some(plan) => Ok(plan),
            // Tests have one thread, which can't wait for itself...
            None if Handle::current().runtime_flavor() != RuntimeFlavor::MultiThread => Ok(edition::without_a_team()),
            None => tokio::task::block_in_place(|| Handle::current().block_on(self.load(project_id))),
        }
    }

    async fn load(&self, project_id: u64) -> laravel::Result<TeamPlan> {
        let row = db::query!(
            "SELECT t.id, t.suspended_at IS NOT NULL AS is_suspended, p.deleted_at IS NOT NULL AS is_deleted
             FROM projects p JOIN teams t ON t.id = p.team_id WHERE p.id = {project_id}"
        )
        .select()
        .await?;
        let plan = match row.first() {
            Some(row) => TeamPlan {
                stopped: Stopped::new(row.try_get("is_suspended")?, row.try_get("is_deleted")?),
                ..edition::plan_of(row.try_get("id")?).await?
            },
            None => edition::without_a_team(),
        };
        let mut known = self.all();
        known.retain(|_, (_, since)| since.elapsed() < FRESH);
        known.insert(project_id, (plan, Instant::now()));

        Ok(plan)
    }
}

/// The plan of a team, which may be gone.
pub(super) async fn of_team(team_id: u64) -> laravel::Result<TeamPlan> {
    Ok(match Team::find(team_id).await? {
        Some(team) => TeamPlan::of(&team).await?,
        None => edition::without_a_team(),
    })
}

/// The plan of a project's team. A change of it counts after ten seconds at most.
pub async fn of_project(project_id: u64) -> laravel::Result<TeamPlan> {
    let plans = laravel::resolve::<Plans>().await?;
    match plans.known(project_id) {
        Some(plan) => Ok(plan),
        None => plans.load(project_id).await,
    }
}

pub async fn limits(project_id: u64) -> laravel::Result<Limits> {
    Ok(of_project(project_id).await?.limits)
}

/// Look at all plans again in this process.
pub(crate) async fn forget() -> laravel::Result<()> {
    laravel::resolve::<Plans>().await?.all().clear();

    Ok(())
}
