//! Opens connections to projects' databases when they're needed and closes them when they aren't.
//!
//! Every connection costs the Postgres server memory, and it only allows so many. They are therefore counted
//! across all projects: one that has room to spare lends it to the others.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use laravel::config::Section;
use laravel::container::{Inject, singleton};
use laravel::db::Connection;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, sleep_until, timeout_at};

use super::project_database::ProjectDatabase;
use super::projects;
use super::provisioning::{ProjectRef, ProjectServer};
use super::row_changes;
use crate::config::projects::Projects;
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// A connection is replaced after this long, however busy, because Postgres sessions slowly gather memory.
const MAX_AGE: Duration = Duration::from_mins(30);

/// How long a request waits for one of its project's own connections before it closes another project's to
/// open one more. Opening takes 4 to 10 ms on the same machine and longer over a network.
const PATIENCE: Duration = Duration::from_millis(25);

/// Limits for one process. The web server and both queue workers each have their own.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Connections to all projects together.
    pub total: usize,
    /// Connections to one project. The web server and the worker for agents must fit in
    /// [`CONNECTION_LIMIT`](super::provisioning::CONNECTION_LIMIT). The worker for emails uses one at a time.
    pub per_project: usize,
    /// How long an unused connection stays open.
    pub idle: Duration,
    /// How long a request waits for its turn.
    pub wait: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            total: 20,
            per_project: 4,
            idle: Duration::from_secs(60),
            wait: Duration::from_secs(5),
        }
    }
}

/// The open connections to all projects.
#[derive(Clone)]
pub struct ProjectConnections(Arc<Shared>);

struct Shared {
    server: Arc<ProjectServer>,
    limits: Limits,
    /// One permit for each connection in use.
    turns: Arc<Semaphore>,
    state: Mutex<State>,
}

/// Which of the project's roles a connection logs in as. Those for SQL are never idle.
#[derive(Clone, Copy, PartialEq)]
enum Login {
    Requests,
    Sql,
    SignIn,
}

#[derive(Default)]
struct State {
    /// Connections that exist, whether idle or in use. Never more than `Limits::total`.
    open: usize,
    /// The one unused for longest comes first.
    idle: VecDeque<Idle>,
    /// The projects that have connections in use, or requests waiting for one.
    projects: HashMap<ProjectRef, Weak<Active>>,
    /// Whether a task is waiting to close idle connections. There is none while nothing is idle.
    closing: bool,
}

struct Active {
    /// How many turns there are together.
    at_once: usize,
    turns: Arc<Semaphore>,
    /// Only changed while the state is locked.
    in_use: AtomicUsize,
    /// Wakes a request waiting for a connection of this project to come back.
    returned: Notify,
}

struct Idle {
    project: ProjectRef,
    login: Login,
    connection: Connection,
    opened: Instant,
    since: Instant,
}

#[singleton]
async fn project_connections(
    config: Section<Projects>,
    server: Inject<ProjectServer>,
) -> laravel::Result<ProjectConnections> {
    Ok(ProjectConnections::new(
        server.into(),
        Limits {
            total: config.max_connections,
            ..Limits::default()
        },
    ))
}

impl ProjectConnections {
    pub fn new(server: Arc<ProjectServer>, limits: Limits) -> Self {
        Self(Arc::new(Shared {
            server,
            limits,
            turns: Arc::new(Semaphore::new(limits.total)),
            state: Mutex::default(),
        }))
    }

    /// The project's database. This doesn't connect yet, and holding on to it keeps nothing open.
    pub fn open(&self, project: &Project) -> laravel::Result<ProjectDatabase> {
        projects::check_ready(project)?;
        let database = self
            .database(ProjectRef::new(&project.reference)?, &project.database_password)
            .limited(project.id);
        // Older ones have nothing that notices changes...
        if project.schema_version < row_changes::SINCE_SCHEMA {
            return Ok(database);
        }

        Ok(database.watched(project.id))
    }

    /// The database of a project that's known to be ready.
    pub fn database(&self, project: ProjectRef, password: &str) -> ProjectDatabase {
        ProjectDatabase::new(project, password.into(), self.clone())
    }

    /// Get a connection to the project, waiting for one if there are too many.
    pub(super) async fn take(
        &self,
        project: &ProjectRef,
        password: &str,
        at_once: Option<usize>,
    ) -> laravel::Result<Lease> {
        self.take_as(Login::Requests, project, password, at_once).await
    }

    /// Get a new connection that can only act as the project's service role. It closes after use.
    pub(super) async fn take_for_sql(
        &self,
        project: &ProjectRef,
        password: &str,
        at_once: Option<usize>,
    ) -> laravel::Result<Lease> {
        let mut lease = self.take_as(Login::Sql, project, password, at_once).await?;
        lease.reusable = false;

        Ok(lease)
    }

    /// Get a connection that can read password hashes, and none of the customer's tables.
    pub(super) async fn take_for_sign_in(
        &self,
        project: &ProjectRef,
        password: &str,
        at_once: Option<usize>,
    ) -> laravel::Result<Lease> {
        self.take_as(Login::SignIn, project, password, at_once).await
    }

    /// `at_once` is how many connections the project may have, if that's less than usual.
    async fn take_as(
        &self,
        login: Login,
        project: &ProjectRef,
        password: &str,
        at_once: Option<usize>,
    ) -> laravel::Result<Lease> {
        let shared = &self.0;
        let deadline = Instant::now() + shared.limits.wait;
        // The project's own turn comes first, so a busy project's queue doesn't take turns from the others...
        let at_once = at_once.map_or(shared.limits.per_project, |own| own.min(shared.limits.per_project));
        let active = shared.active(project, at_once);
        let Ok(Ok(own)) = timeout_at(deadline, Arc::clone(&active.turns).acquire_owned()).await else {
            return Err(busy(project, "This project is running too many queries at once."));
        };
        let Ok(Ok(turn)) = timeout_at(deadline, Arc::clone(&shared.turns).acquire_owned()).await else {
            return Err(busy(project, "The database server is busy."));
        };

        let patient_until = deadline.min(Instant::now() + PATIENCE);
        let (connection, opened, replaced) = loop {
            {
                let mut state = shared.state();
                let last_used = state
                    .idle
                    .iter()
                    .rposition(|idle| idle.login == login && idle.project == *project);
                let full = state.open >= shared.limits.total;
                let own_in_use = active.in_use.load(Ordering::Relaxed) > 0;
                let found = if let Some(idle) = last_used.and_then(|index| state.idle.remove(index)) {
                    Some((idle.connection, idle.opened, None))
                } else if login != Login::Sql && full && own_in_use && Instant::now() < patient_until {
                    None
                } else {
                    let connection = match login {
                        Login::Requests => shared.server.login(project, password)?,
                        Login::Sql => shared.server.login_for_sql(project, password)?,
                        Login::SignIn => shared.server.login_for_auth(project, password)?,
                    };
                    // Having a turn means fewer than `total` are in use, so when all are open, one is idle...
                    let replaced = if full { state.idle.pop_front() } else { None };
                    state.open += usize::from(!full);
                    Some((connection, Instant::now(), replaced))
                };
                if let Some(found) = found {
                    active.in_use.fetch_add(1, Ordering::Relaxed);
                    break found;
                }
            }
            let _ = timeout_at(patient_until, active.returned.notified()).await;
        };
        let lease = Lease {
            connection,
            login,
            opened,
            project: project.clone(),
            active,
            shared: Arc::clone(shared),
            reusable: true,
            _turns: (own, turn),
        };
        if let Some(replaced) = replaced {
            // Closed before the new one opens, so the server never sees more than the limit...
            let _ = timeout_at(deadline, replaced.connection.close()).await;
        }

        Ok(lease)
    }

    /// How many connections are open, whether idle or in use.
    pub fn open_count(&self) -> usize {
        self.0.state().open
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn active(&self, project: &ProjectRef, at_once: usize) -> Arc<Active> {
        let mut state = self.state();
        let known = state.projects.get(project).and_then(Weak::upgrade);
        // With another plan it starts anew. Those that are still running end as they would...
        if let Some(active) = known.filter(|active| active.at_once == at_once) {
            return active;
        }
        let active = Arc::new(Active {
            at_once,
            turns: Arc::new(Semaphore::new(at_once)),
            in_use: AtomicUsize::new(0),
            returned: Notify::new(),
        });
        state.projects.insert(project.clone(), Arc::downgrade(&active));

        active
    }

    /// Close connections as they reach the idle limit, until none are idle.
    async fn close_idle(self: Arc<Self>) {
        loop {
            let next = {
                let mut state = self.state();
                let now = Instant::now();
                // Dropping a connection closes it...
                while state
                    .idle
                    .front()
                    .is_some_and(|idle| idle.since + self.limits.idle <= now)
                {
                    state.idle.pop_front();
                    state.open -= 1;
                }
                state.projects.retain(|_, active| active.strong_count() > 0);
                let Some(oldest) = state.idle.front() else {
                    state.closing = false;
                    return;
                };
                oldest.since + self.limits.idle
            };
            sleep_until(next).await;
        }
    }
}

/// A connection in use. Dropping it makes it available again.
pub(super) struct Lease {
    pub connection: Connection,
    /// Set to `false` when the connection may be left in a state that others shouldn't get.
    pub reusable: bool,
    login: Login,
    opened: Instant,
    project: ProjectRef,
    active: Arc<Active>,
    shared: Arc<Shared>,
    /// Released after `drop` has run, when whoever is next can find the connection.
    _turns: (OwnedSemaphorePermit, OwnedSemaphorePermit),
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        self.active.in_use.fetch_sub(1, Ordering::Relaxed);
        if !self.reusable || self.opened.elapsed() >= MAX_AGE {
            state.open -= 1;
            return;
        }
        state.idle.push_back(Idle {
            project: self.project.clone(),
            login: self.login,
            connection: self.connection.clone(),
            opened: self.opened,
            since: Instant::now(),
        });
        self.active.returned.notify_one();
        if !state.closing
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            state.closing = true;
            runtime.spawn(Arc::clone(&self.shared).close_idle());
        }
    }
}

fn busy(project: &ProjectRef, reason: &'static str) -> laravel::Error {
    tracing::warn!(project = project.database(), reason, "no project connection in time");

    ApiError::build(
        ErrorCode::ProjectBusy,
        reason,
        "Try again in a moment, with fewer requests at once.",
    )
}
