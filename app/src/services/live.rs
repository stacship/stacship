//! Rows, files, runs and jobs as they change, for people who each may see other ones.
//!
//! 1. Someone joins, and then gets the rows that match now. In this order, so that no change falls between the two.
//! 2. A change arrives through `live_feed`, which one task reads for everyone who is connected to this server.
//! 3. The changed rows are looked up again as each person, so policies decide every time. People with the same rights and
//!    the same query share the answer.
//! 4. Each of them gets the rows that they may see, and `gone` for those that they had received and don't match any more.
//!
//! Nothing here runs while nobody watches. The people of one project use two of its connections at most.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::{StreamExt, stream};
use laravel::container::singleton;
use laravel::db::Transaction;
use laravel::time::Timestamp;
use serde::Deserialize;
use serde_json::json;
use serde_json::value::RawValue;
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{Instant, sleep, timeout, timeout_at};

use super::bucket_settings::Buckets;
use super::change_settings::FILES;
use super::data_api::{self, Select, Watched, WatchedRow};
use super::data_query::DataQuery;
use super::files::{self, MAX_FILES};
use super::live_feed::{Keys, Place};
use super::project_connections::ProjectConnections;
use super::project_database::{Caller, ProjectDatabase};
use super::{live_settings, plans, project_jobs, runs};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{ApiKey, Project, Scope};

/// The `Cache-Control` of a stream. A server in between that compresses it costs memory for everyone who watches, and some
/// clients, such as Bun, then only get the first event together with the second.
pub const STREAMED: &str = "no-cache, no-transform";

const MAX_QUERIES: usize = 10;
/// Runs, and also jobs.
const MAX_FOLLOWED: usize = 50;
const USUAL_FILES: u32 = 100;
/// Rows of one query that someone has received. After that, they start again with a new list.
const MAX_KNOWN: usize = 10_000;
/// Connections to a project that this uses at most. Never more than half of what it has.
const AT_ONCE: usize = 2;
/// How long someone waits for the first rows while many others join.
const LONGEST_WAIT: Duration = Duration::from_secs(20);
/// What may wait for someone with a slow connection. If there is more, they have to connect again.
const MAX_MESSAGES: usize = 64;
const MAX_WAITING: usize = 2_000_000;
/// A pause after which lines of the feed may be gone.
const TOO_LONG: Duration = Duration::from_secs(30);

/// For one server.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How often to look for changes.
    pub pace: Duration,
    /// How often to check that keys still exist and users are still signed in.
    pub check: Duration,
    /// When a connection ends, so that everything is checked again.
    pub longest: Duration,
    pub total: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            pace: Duration::from_millis(250),
            check: Duration::from_secs(10),
            longest: Duration::from_mins(5),
            total: 2_000,
        }
    }
}

/// What someone wants to watch.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wanted {
    /// Names, and queries such as `orders?status=eq.open`.
    rows: BTreeMap<String, String>,
    /// Names, and buckets such as `photos?prefix=trips/`.
    files: BTreeMap<String, String>,
    runs: Vec<String>,
    jobs: Vec<String>,
}

impl Wanted {
    /// What a key needs for this.
    pub fn scopes(&self) -> Vec<Scope> {
        [
            (!self.rows.is_empty(), Scope::DataRead),
            (!self.files.is_empty(), Scope::StorageRead),
            (!self.runs.is_empty(), Scope::RunAgents),
            (!self.jobs.is_empty(), Scope::ReadJobs),
        ]
        .into_iter()
        .filter_map(|(needed, scope)| needed.then_some(scope))
        .collect()
    }

    fn check(&self, caller: &Caller) -> laravel::Result<()> {
        let queries = self.rows.len() + self.files.len();
        if queries + self.runs.len() + self.jobs.len() == 0 {
            return Err(ApiError::build(
                ErrorCode::InvalidBody,
                "There is nothing to watch.",
                "Name at least one of `rows`, `files`, `runs` and `jobs`, such as `{\"rows\": {\"open\": \
                 \"orders?status=eq.open\"}}`.",
            ));
        }
        if queries > MAX_QUERIES || self.runs.len() > MAX_FOLLOWED || self.jobs.len() > MAX_FOLLOWED {
            return Err(ApiError::build(
                ErrorCode::InvalidBody,
                format!(
                    "One connection can watch {MAX_QUERIES} queries of `rows` and `files`, {MAX_FOLLOWED} runs and \
                     {MAX_FOLLOWED} jobs at most."
                ),
                "Watch less, or combine queries with filters such as `status=in.(open,paid)`.",
            ));
        }
        if let Some(name) = self.files.keys().find(|name| self.rows.contains_key(*name)) {
            return Err(ApiError::build(
                ErrorCode::InvalidBody,
                format!("`rows` and `files` both have the name `{name}`."),
                "Use different names, because events only say the name.",
            ));
        }
        if !self.jobs.is_empty() && *caller != Caller::Service {
            return Err(ApiError::build(
                ErrorCode::PermissionDenied,
                "Jobs can't be watched for a signed-in user.",
                "Send only a secret key, without the user's token. Users can watch their own runs with `runs`.",
            ));
        }

        Ok(())
    }

    /// The queries with their names, `files` after `rows`.
    fn questions(&self, project: &Project) -> laravel::Result<Vec<(String, Arc<Question>)>> {
        let live = live_settings::Live::of(project);
        let allowed = |table: &str| {
            if live.has(table) {
                return Ok(());
            }

            Err(ApiError::build(
                ErrorCode::InvalidQuery,
                format!("`{table}` can't be watched."),
                format!(
                    "Add it to `tables` of `[live]` in `stacship.toml`, such as `tables = [\"{table}\"]`, and run \
                     `stacship deploy`."
                ),
            ))
        };
        let mut questions = Vec::new();
        for (name, text) in &self.rows {
            let (table, query) = text.split_once('?').unwrap_or((text, ""));
            if table == FILES {
                return Err(wrong_query(
                    name,
                    "is about files",
                    "Put it in `files`, such as `photos?prefix=trips/`.",
                ));
            }
            allowed(table)?;
            let query = DataQuery::parse(query).map_err(|error| data_api::answer(error.into()))?;
            if query.offset.is_some() || query.count.is_some() {
                return Err(wrong_query(
                    name,
                    "has `offset` or `count`, which can't be watched",
                    "Leave them out. `limit` is for the first list, and changes to all rows that match arrive after it.",
                ));
            }
            questions.push((
                name.clone(),
                Question::Rows {
                    text: text.clone(),
                    select: query.into_select(table.into()),
                },
            ));
        }
        for (name, text) in &self.files {
            let (bucket, query) = text.split_once('?').unwrap_or((text, ""));
            allowed(FILES)?;
            if Buckets::of(project).get(bucket).is_none() {
                return Err(files::missing(project, bucket));
            }
            let (mut prefix, mut limit) = (String::new(), USUAL_FILES);
            for (setting, value) in form_urlencoded::parse(query.as_bytes()) {
                match (&*setting, value.parse()) {
                    ("prefix", _) if !value.contains('\0') => prefix = value.into(),
                    ("limit", Ok(number)) if (1..=MAX_FILES).contains(&number) => limit = number,
                    _ => {
                        return Err(wrong_query(
                            name,
                            "has something that files don't know",
                            "Use a bucket with `prefix`, and `limit` from 1 to 1000, such as `photos?prefix=trips/`.",
                        ));
                    }
                }
            }
            questions.push((
                name.clone(),
                Question::Files {
                    text: text.clone(),
                    bucket: bucket.into(),
                    prefix,
                    limit,
                },
            ));
        }

        Ok(questions
            .into_iter()
            .map(|(name, question)| (name, Arc::new(question)))
            .collect())
    }
}

fn wrong_query(name: &str, problem: &str, fix: &'static str) -> laravel::Error {
    ApiError::build(ErrorCode::InvalidQuery, format!("Query `{name}` {problem}."), fix)
}

#[derive(Debug)]
enum Question {
    Rows {
        /// As it was sent, to find others who ask the same.
        text: String,
        select: Select,
    },
    Files {
        text: String,
        bucket: String,
        prefix: String,
        limit: u32,
    },
}

impl Question {
    fn table(&self) -> &str {
        match self {
            Self::Rows { select, .. } => &select.table,
            Self::Files { .. } => FILES,
        }
    }

    /// Whoever shares this gets the same answers as `caller`.
    fn shared_by(&self, caller: &Caller) -> laravel::Result<String> {
        let (kind, text) = match self {
            Self::Rows { text, .. } => ("rows", text),
            Self::Files { text, .. } => ("files", text),
        };

        Ok(serde_json::to_string(&(caller, kind, text))?)
    }

    async fn ask(&self, tx: &mut Transaction<'_>, changed: Option<&[String]>) -> laravel::Result<Watched> {
        match self {
            Self::Rows { select, .. } => data_api::watch(tx, select, changed).await,
            Self::Files {
                bucket, prefix, limit, ..
            } => data_api::watch_files(tx, bucket, prefix, *limit, changed).await,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Kind {
    Run,
    Job,
}

/// Runs and jobs by their IDs, with what was last said about each.
type Followed = BTreeMap<(Kind, String), String>;

/// Everyone who watches something at this server.
#[derive(Clone)]
pub struct Live(Arc<Shared>);

struct Shared {
    limits: Limits,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next: u64,
    /// Whether a task looks for changes. There is none while nobody watches.
    is_reading: bool,
    people: HashMap<u64, Person>,
    projects: HashMap<u64, Audience>,
}

/// Someone who is connected.
struct Person {
    project_id: u64,
    key_id: u64,
    caller: Caller,
    /// The user's role when they joined. With another one, they may see other rows.
    role: Option<String>,
    sender: mpsc::Sender<(usize, Message)>,
    /// Bytes that wait for them.
    waiting: Arc<AtomicUsize>,
    groups: Vec<String>,
    followed: Followed,
}

/// The people who watch one project.
struct Audience {
    database: ProjectDatabase,
    count: usize,
    groups: HashMap<String, Group>,
    turns: Arc<Semaphore>,
    /// What changed since the last look, by table.
    changed: HashMap<String, Keys>,
    /// Whether everything has to be read again.
    must_reload: bool,
    must_check: bool,
    /// Only one task at a time looks, so that an older answer never comes after a newer one.
    is_looking: bool,
}

/// People with the same rights and the same query.
struct Group {
    caller: Caller,
    question: Arc<Question>,
    /// Who, and the number of the query among theirs.
    people: Vec<(u64, usize)>,
}

#[derive(Clone)]
enum Message {
    /// Everything that matches now.
    Rows(Arc<Watched>),
    /// The keys that changed, with the rows of those that match.
    Changes(Arc<Changes>),
    Followed(Kind, Arc<str>),
}

struct Changes {
    key: Vec<String>,
    rows: Vec<(String, Option<String>)>,
}

/// What an app gets.
#[derive(Debug, PartialEq)]
pub struct Event {
    /// `rows`, `row`, `gone`, `run` or `job`.
    pub name: &'static str,
    /// JSON.
    pub data: String,
}

#[singleton]
async fn live() -> laravel::Result<Live> {
    Ok(Live::new(Limits::default()))
}

impl Live {
    pub fn new(limits: Limits) -> Self {
        Self(Arc::new(Shared {
            limits,
            state: Mutex::default(),
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many people are connected.
    pub fn count(&self) -> usize {
        self.state().people.len()
    }

    /// Whether anything runs for them.
    pub fn is_reading(&self) -> bool {
        self.state().is_reading
    }

    /// Start to watch. What `wanted` needs of the key's scopes was checked before.
    pub async fn watch(
        &self,
        connections: &ProjectConnections,
        project: &Project,
        key: &ApiKey,
        caller: &Caller,
        wanted: Wanted,
    ) -> laravel::Result<Stream> {
        wanted.check(caller)?;
        let questions = wanted.questions(project)?;
        let database = connections.open(project)?;
        let is_user = matches!(caller, Caller::SignedIn(_) | Caller::Outside(_));
        if is_user && questions.is_empty() {
            // The token alone doesn't say whether they signed out or were blocked...
            database.check(caller).await?;
        }
        let followed = follow(project, caller, &wanted).await?;

        let allowed = plans::limits(project.id).await?;
        let (mut stream, turns) = self.join(&database, key, caller, &questions, &followed, &allowed)?;
        for ((kind, _), text) in followed {
            stream.ready.push_back(kind.event(&text));
        }
        if questions.is_empty() {
            return Ok(stream);
        }

        let Ok(Ok(_turn)) = timeout(LONGEST_WAIT, turns.acquire()).await else {
            return Err(ApiError::build(
                ErrorCode::ProjectBusy,
                "Too many people start to watch this project at once.",
                "Connect again in a moment.",
            ));
        };
        let (role, answers) = database
            .read(caller, async |tx| {
                let role = if is_user {
                    tx.query("SELECT auth.user_role()")
                        .scalar::<Option<String>>()
                        .await?
                        .flatten()
                } else {
                    None
                };
                let mut answers = Vec::with_capacity(questions.len());
                for (_, question) in &questions {
                    answers.push(question.ask(tx, None).await?);
                }

                Ok((role, answers))
            })
            .await
            .map_err(data_api::answer)?;
        if let Some(person) = self.state().people.get_mut(&stream.id) {
            person.role = role;
        }
        for (query, answer) in answers.iter().enumerate() {
            stream.add_rows(query, answer);
        }

        Ok(stream)
    }

    fn join(
        &self,
        database: &ProjectDatabase,
        key: &ApiKey,
        caller: &Caller,
        questions: &[(String, Arc<Question>)],
        followed: &Followed,
        allowed: &plans::Limits,
    ) -> laravel::Result<(Stream, Arc<Semaphore>)> {
        let limits = self.0.limits;
        let (sender, receiver) = mpsc::channel(MAX_MESSAGES);
        let waiting = Arc::new(AtomicUsize::new(0));
        let mut groups = Vec::with_capacity(questions.len());
        for (_, question) in questions {
            groups.push(question.shared_by(caller)?);
        }

        let mut state = self.state();
        if state.people.len() >= limits.total {
            return Err(ApiError::build(
                ErrorCode::ProjectBusy,
                "This server has no room for more live connections.",
                "Connect again in a moment.",
            ));
        }
        if state
            .projects
            .get(&key.project_id)
            .is_some_and(|audience| audience.count >= allowed.watchers)
        {
            return Err(ApiError::build(
                ErrorCode::RateLimited,
                format!("This project already has {} live connections.", allowed.watchers),
                "Use one connection for everything that an app shows, and close it when the app doesn't show it any more.",
            )
            .with_header("Retry-After", "10"));
        }
        let id = state.next;
        state.next += 1;
        let audience = state.projects.entry(key.project_id).or_insert_with(|| Audience {
            database: database.clone(),
            count: 0,
            groups: HashMap::new(),
            turns: Arc::new(Semaphore::new((allowed.connections / 2).clamp(1, AT_ONCE))),
            changed: HashMap::new(),
            must_reload: false,
            must_check: false,
            is_looking: false,
        });
        audience.count += 1;
        audience.database = database.clone();
        let turns = Arc::clone(&audience.turns);
        for (query, (group, (_, question))) in groups.iter().zip(questions).enumerate() {
            audience
                .groups
                .entry(group.clone())
                .or_insert_with(|| Group {
                    caller: caller.clone(),
                    question: Arc::clone(question),
                    people: Vec::new(),
                })
                .people
                .push((id, query));
        }
        state.people.insert(
            id,
            Person {
                project_id: key.project_id,
                key_id: key.id,
                caller: caller.clone(),
                role: None,
                sender,
                waiting: Arc::clone(&waiting),
                groups,
                followed: followed.clone(),
            },
        );
        let must_read = !std::mem::replace(&mut state.is_reading, true);
        drop(state);
        if must_read {
            laravel::task::spawn(Reading(self.clone()).read());
        }

        let hasher = RandomState::new();
        // Not everyone at the same moment, if they came at the same moment...
        let earlier = limits.longest.mul_f64(f64::from(hasher.hash_one(id) as u8) / 2_560.0);

        Ok((
            Stream {
                live: self.clone(),
                id,
                receiver,
                waiting,
                converted: 0,
                names: questions.iter().map(|(name, _)| name.clone()).collect(),
                known: vec![HashSet::new(); questions.len()],
                hasher,
                ready: VecDeque::new(),
                until: Instant::now() + limits.longest - earlier,
            },
            turns,
        ))
    }

    /// Look once for what changed. Returns whether there is more.
    async fn turn(&self, place: &mut Place, is_late: bool) -> laravel::Result<bool> {
        let (watches_rows, followed) = {
            let state = self.state();
            let followed: HashSet<(Kind, String)> = state
                .people
                .values()
                .flat_map(|person| person.followed.keys().cloned())
                .collect();

            (
                state.projects.values().any(|audience| !audience.groups.is_empty()),
                followed,
            )
        };
        let mut has_more = false;
        if watches_rows {
            let changes;
            (changes, has_more) = place.read().await?;
            let mut state = self.state();
            for change in changes {
                let Some(audience) = state.projects.get_mut(&change.project_id) else {
                    continue;
                };
                match change.table {
                    Some(table) => audience
                        .changed
                        .entry(table)
                        .or_insert(Keys::Some(Vec::new()))
                        .add(change.keys),
                    None => audience.must_reload = true,
                }
            }
            if is_late {
                state
                    .projects
                    .values_mut()
                    .for_each(|audience| audience.must_reload = true);
            }
        } else {
            // Whoever joins next starts from there...
            *place = Place::start();
        }
        self.start_looking();
        self.tell_followers(&followed).await?;

        Ok(has_more)
    }

    fn start_looking(&self) {
        let mut state = self.state();
        for (project_id, audience) in &mut state.projects {
            let must_look = audience.must_reload || audience.must_check || !audience.changed.is_empty();
            if must_look && !audience.is_looking {
                audience.is_looking = true;
                let looking = Looking {
                    live: self.clone(),
                    project_id: *project_id,
                };
                laravel::task::spawn(looking.look());
            }
        }
    }

    async fn tell_followers(&self, followed: &HashSet<(Kind, String)>) -> laravel::Result<()> {
        let ids = |wanted: Kind| -> Vec<&str> {
            followed
                .iter()
                .filter(|(kind, _)| *kind == wanted)
                .map(|(_, id)| id.as_str())
                .collect()
        };
        let (watched_runs, watched_jobs) = (ids(Kind::Run), ids(Kind::Job));
        let mut now: HashMap<(Kind, String), Arc<str>> = HashMap::new();
        if !watched_runs.is_empty() {
            for run in runs::find_all(&watched_runs).await? {
                now.insert((Kind::Run, run.id.clone()), run.summary().to_string().into());
            }
        }
        if !watched_jobs.is_empty() {
            for (_, id, job) in project_jobs::find_all(&watched_jobs).await? {
                now.insert((Kind::Job, id), job.to_string().into());
            }
        }
        if now.is_empty() {
            return Ok(());
        }

        let mut state = self.state();
        let mut slow = Vec::new();
        for (id, person) in &mut state.people {
            let mut news = Vec::new();
            for (what, said) in &mut person.followed {
                if let Some(text) = now.get(what)
                    && **text != **said
                {
                    *said = text.to_string();
                    news.push((what.0, Arc::clone(text)));
                }
            }
            if !news
                .into_iter()
                .all(|(kind, text)| person.send(0, text.len(), Message::Followed(kind, text)))
            {
                slow.push(*id);
            }
        }
        for id in slow {
            state.remove(id);
        }

        Ok(())
    }

    /// End the connections whose key was revoked or has expired, and let the projects check their users.
    async fn check(&self) -> laravel::Result<()> {
        let keys: HashSet<u64> = self.state().people.values().map(|person| person.key_id).collect();
        if keys.is_empty() {
            return Ok(());
        }
        let ids = keys.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
        let now = Timestamp::from(laravel::now());
        let good: HashSet<u64> = laravel::db::query!(
            "SELECT k.id FROM api_keys k JOIN projects p ON p.id = k.project_id
             WHERE k.id = ANY (string_to_array({ids}, ',')::bigint[]) AND p.status = 'ready'
                 AND (k.expires_at IS NULL OR k.expires_at > {now})"
        )
        .select()
        .await?
        .iter()
        .map(|row| row.try_get("id"))
        .collect::<Result<_, _>>()?;

        let mut state = self.state();
        let ended: Vec<u64> = state
            .people
            .iter()
            .filter(|(_, person)| !good.contains(&person.key_id))
            .map(|(id, _)| *id)
            .collect();
        for id in ended {
            state.remove(id);
        }
        let with_users: HashSet<u64> = state
            .people
            .values()
            .filter(|person| person.session().is_some())
            .map(|person| person.project_id)
            .collect();
        for project_id in with_users {
            if let Some(audience) = state.projects.get_mut(&project_id) {
                audience.must_check = true;
            }
        }

        Ok(())
    }
}

impl Person {
    /// What `Looking::check` asks about them.
    fn session(&self) -> Option<(Option<&str>, Option<&str>)> {
        match &self.caller {
            Caller::SignedIn(signed_in) => Some((Some(&signed_in.session_id), Some(&signed_in.user_id))),
            Caller::Outside(outside) => Some((
                None,
                super::end_users::is_id(&outside.subject).then_some(outside.subject.as_str()),
            )),
            _ => None,
        }
    }

    /// Whether there was room for it.
    fn send(&self, query: usize, size: usize, message: Message) -> bool {
        let waiting = self.waiting.load(Ordering::Relaxed);
        if waiting > 0 && waiting + size > MAX_WAITING {
            return false;
        }
        self.waiting.fetch_add(size, Ordering::Relaxed);

        self.sender.try_send((query, message)).is_ok()
    }
}

impl State {
    /// End someone's connection. They connect again if they still want to watch, and then learn why if they can't.
    fn remove(&mut self, id: u64) {
        let Some(person) = self.people.remove(&id) else {
            return;
        };
        let Some(audience) = self.projects.get_mut(&person.project_id) else {
            return;
        };
        audience.count -= 1;
        for name in &person.groups {
            if let Some(group) = audience.groups.get_mut(name) {
                group.people.retain(|(other, _)| *other != id);
                if group.people.is_empty() {
                    audience.groups.remove(name);
                }
            }
        }
        // A task that still looks does this at its end...
        if audience.count == 0 && !audience.is_looking {
            self.projects.remove(&person.project_id);
        }
    }

    fn remove_project(&mut self, project_id: u64) {
        let people: Vec<u64> = self
            .people
            .iter()
            .filter(|(_, person)| person.project_id == project_id)
            .map(|(id, _)| *id)
            .collect();
        for id in people {
            self.remove(id);
        }
    }
}

/// The task that looks for changes. If it stops for a reason that nobody thought of, everyone has to connect again.
struct Reading(Live);

impl Reading {
    async fn read(self) {
        let live = &self.0;
        let Limits { pace, check, .. } = live.0.limits;
        let (mut place, mut last, mut checked) = (Place::start(), Instant::now(), Instant::now());
        let mut is_late = false;
        loop {
            let has_more = match live.turn(&mut place, is_late || last.elapsed() > TOO_LONG).await {
                Ok(has_more) => {
                    (is_late, last) = (false, Instant::now());
                    has_more
                }
                Err(error) => {
                    // Once for each time that this starts to fail...
                    if !std::mem::replace(&mut is_late, true) {
                        laravel::report(error);
                    }
                    false
                }
            };
            if checked.elapsed() >= check {
                checked = Instant::now();
                if let Err(error) = live.check().await {
                    laravel::report(error);
                }
            }
            if !has_more {
                sleep(pace).await;
            }
            let mut state = live.state();
            if state.people.is_empty() {
                state.is_reading = false;
                return;
            }
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        let mut state = self.0.state();
        // When it ended by itself, another one may be running already...
        if std::thread::panicking() {
            state.is_reading = false;
            let projects: Vec<u64> = state.projects.keys().copied().collect();
            projects.into_iter().for_each(|project| state.remove_project(project));
        }
    }
}

/// The task that looks up what changed in one project, for everyone who watches it.
struct Looking {
    live: Live,
    project_id: u64,
}

/// What to do in one round.
struct Round {
    database: ProjectDatabase,
    turns: Arc<Semaphore>,
    must_check: bool,
    asks: Vec<Ask>,
}

struct Ask {
    group: String,
    caller: Caller,
    question: Arc<Question>,
    /// Without keys, everything is read again.
    keys: Option<Arc<Vec<String>>>,
}

impl Looking {
    async fn look(self) {
        while let Some(round) = self.next_round() {
            if round.must_check
                && let Err(error) = self.check(&round).await
            {
                report(error);
            }
            let (database, turns) = (&round.database, &round.turns);
            stream::iter(round.asks)
                .for_each_concurrent(AT_ONCE, async |ask| {
                    let _turn = turns.acquire().await;
                    let keys = ask.keys.as_deref();
                    let answer = database
                        .read(&ask.caller, async |tx| {
                            ask.question.ask(tx, keys.map(Vec::as_slice)).await
                        })
                        .await;
                    self.tell(&ask.group, keys, answer);
                })
                .await;
        }
    }

    fn next_round(&self) -> Option<Round> {
        let mut state = self.live.state();
        let audience = state.projects.get_mut(&self.project_id)?;
        let must_reload = std::mem::take(&mut audience.must_reload);
        let must_check = std::mem::take(&mut audience.must_check);
        let changed: HashMap<String, Option<Arc<Vec<String>>>> = std::mem::take(&mut audience.changed)
            .into_iter()
            .map(|(table, keys)| match keys {
                Keys::Some(keys) => (table, Some(Arc::new(keys))),
                Keys::All => (table, None),
            })
            .collect();
        if audience.count == 0 || !(must_reload || must_check || !changed.is_empty()) {
            audience.is_looking = false;
            if audience.count == 0 {
                state.projects.remove(&self.project_id);
            }
            return None;
        }

        let asks = audience
            .groups
            .iter()
            .filter_map(|(name, group)| {
                let keys = if must_reload {
                    None
                } else {
                    changed.get(group.question.table())?.clone()
                };

                Some(Ask {
                    group: name.clone(),
                    caller: group.caller.clone(),
                    question: Arc::clone(&group.question),
                    keys,
                })
            })
            .collect();

        Some(Round {
            database: audience.database.clone(),
            turns: Arc::clone(&audience.turns),
            must_check,
            asks,
        })
    }

    /// End the connections of users who signed out, are blocked, were deleted or have another role now.
    async fn check(&self, round: &Round) -> laravel::Result<()> {
        let sessions: Vec<_> = self
            .live
            .state()
            .people
            .iter()
            .filter(|(_, person)| person.project_id == self.project_id)
            .filter_map(|(id, person)| {
                let (session, user) = person.session()?;

                Some(json!({ "id": id, "session": session, "who": user }))
            })
            .collect();
        let sessions = serde_json::to_string(&sessions)?;
        let _turn = round.turns.acquire().await;
        let rows = round
            .database
            .run_for_changes(async |tx| {
                tx.query(
                    "SELECT id, CASE WHEN session IS NULL THEN auth.outside_role(who)
                         ELSE auth.session_role(session, who) END AS role
                     FROM json_to_recordset($1::text::json) AS p (id bigint, session uuid, who uuid)",
                )
                .bind(sessions)
                .select()
                .await
            })
            .await?;

        let mut state = self.live.state();
        for row in &rows {
            let id: u64 = row.try_get("id")?;
            let role: Option<String> = row.try_get("role")?;
            let is_same = state
                .people
                .get_mut(&id)
                .is_none_or(|person| match (&person.role, &role) {
                    (_, None) => false,
                    (None, Some(_)) => {
                        person.role = role;
                        true
                    }
                    (Some(before), Some(now)) => before == now,
                });
            if !is_same {
                state.remove(id);
            }
        }

        Ok(())
    }

    /// Hand the answer to everyone in the group. Those who are too slow, or for whom it failed, have to connect again.
    fn tell(&self, group: &str, keys: Option<&Vec<String>>, answer: laravel::Result<Watched>) {
        let message = answer.map(|answer| {
            let size = answer
                .rows
                .iter()
                .map(|row| row.key.len() + row.json.len())
                .sum::<usize>();
            let message = match keys {
                None => Message::Rows(Arc::new(answer)),
                Some(keys) => Message::Changes(Arc::new(Changes::of(keys, answer))),
            };

            (size, message)
        });
        let mut state = self.live.state();
        let Some(people) = state
            .projects
            .get(&self.project_id)
            .and_then(|audience| audience.groups.get(group))
            .map(|group| group.people.clone())
        else {
            return;
        };
        let ended: Vec<u64> = match &message {
            Ok((size, message)) => people
                .into_iter()
                .filter(|(id, query)| {
                    !state
                        .people
                        .get(id)
                        .is_some_and(|person| person.send(*query, *size, message.clone()))
                })
                .map(|(id, _)| id)
                .collect(),
            Err(_) => people.into_iter().map(|(id, _)| id).collect(),
        };
        for id in ended {
            state.remove(id);
        }
        drop(state);
        if let Err(error) = message {
            report(error);
        }
    }
}

impl Drop for Looking {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut state = self.live.state();
            if let Some(audience) = state.projects.get_mut(&self.project_id) {
                audience.is_looking = false;
            }
            state.remove_project(self.project_id);
        }
    }
}

/// Tell us about our own mistakes. Customers learn about theirs when their app connects again.
fn report(error: laravel::Error) {
    let error = data_api::answer(error);
    if !error.is::<ApiError>() {
        laravel::report(error);
    }
}

impl Changes {
    fn of(keys: &[String], answer: Watched) -> Self {
        let mut found: HashMap<String, String> = answer
            .rows
            .into_iter()
            .map(|WatchedRow { key, json }| (key, json))
            .collect();

        Self {
            key: answer.key,
            rows: keys.iter().map(|key| (key.clone(), found.remove(key))).collect(),
        }
    }
}

impl Kind {
    fn event(self, text: &str) -> Event {
        Event {
            name: match self {
                Self::Run => "run",
                Self::Job => "job",
            },
            data: text.into(),
        }
    }
}

/// The runs and jobs that `caller` wants to follow, as they are now. Fails if they may not see one of them.
async fn follow(project: &Project, caller: &Caller, wanted: &Wanted) -> laravel::Result<Followed> {
    let mut followed = Followed::new();
    for id in &wanted.runs {
        let run = runs::find_for(project.id, caller, id).await?;
        followed.insert((Kind::Run, run.id.clone()), run.summary().to_string());
    }
    if wanted.jobs.is_empty() {
        return Ok(followed);
    }
    // The list is one text on its way to Postgres, so a comma would make two of one...
    let is_id = |id: &str| id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    let ids: Vec<&str> = wanted.jobs.iter().map(String::as_str).filter(|id| is_id(id)).collect();
    for (_, id, job) in project_jobs::find_all(&ids)
        .await?
        .into_iter()
        .filter(|(owner, ..)| *owner == project.id)
    {
        followed.insert((Kind::Job, id), job.to_string());
    }
    if wanted
        .jobs
        .iter()
        .any(|id| !followed.contains_key(&(Kind::Job, id.clone())))
    {
        return Err(project_jobs::missing());
    }

    Ok(followed)
}

/// One connection. Dropping it ends it.
pub struct Stream {
    live: Live,
    id: u64,
    receiver: mpsc::Receiver<(usize, Message)>,
    waiting: Arc<AtomicUsize>,
    /// The size of the message whose events are in `ready`.
    converted: usize,
    names: Vec<String>,
    /// The rows of each query that the app has, as hashes of their keys.
    known: Vec<HashSet<u64>>,
    hasher: RandomState,
    ready: VecDeque<Event>,
    until: Instant,
}

impl Stream {
    /// Wait for the next event. `None` when the app has to connect again.
    pub async fn next(&mut self) -> Option<Event> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Some(event);
            }
            self.waiting
                .fetch_sub(std::mem::take(&mut self.converted), Ordering::Relaxed);
            if self.known.iter().any(|known| known.len() > MAX_KNOWN) {
                return None;
            }
            let (query, message) = timeout_at(self.until, self.receiver.recv()).await.ok()??;
            self.converted = match message {
                Message::Rows(answer) => {
                    self.add_rows(query, &answer);
                    answer.rows.iter().map(|row| row.key.len() + row.json.len()).sum()
                }
                Message::Changes(changes) => self.add_changes(query, &changes),
                Message::Followed(kind, text) => {
                    self.ready.push_back(kind.event(&text));
                    text.len()
                }
            };
        }
    }

    fn add_rows(&mut self, query: usize, answer: &Watched) {
        self.known[query] = answer.rows.iter().map(|row| self.hasher.hash_one(&row.key)).collect();
        let rows: Vec<&str> = answer.rows.iter().map(|row| row.json.as_str()).collect();
        self.ready.push_back(Event {
            name: "rows",
            data: format!(
                r#"{{"query":{},"key":{},"rows":[{}],"has_more":{}}}"#,
                json!(self.names[query]),
                json!(answer.key),
                rows.join(","),
                answer.has_more
            ),
        });
    }

    /// Returns the size of the changes, as [`Looking::tell`] counted it.
    fn add_changes(&mut self, query: usize, changes: &Changes) -> usize {
        let (name, mut size) = (json!(self.names[query]), 0);
        for (key, row) in &changes.rows {
            let hash = self.hasher.hash_one(key);
            match row {
                Some(row) => {
                    size += key.len() + row.len();
                    self.known[query].insert(hash);
                    self.ready.push_back(Event {
                        name: "row",
                        data: format!(r#"{{"query":{name},"row":{row}}}"#),
                    });
                }
                None if self.known[query].remove(&hash) => self.ready.push_back(Event {
                    name: "gone",
                    data: format!(r#"{{"query":{name},"key":{}}}"#, named(&changes.key, key)),
                }),
                // Someone else's, or one that doesn't match. They mustn't even learn that it exists...
                None => {}
            }
        }

        size
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.live.state().remove(self.id);
    }
}

/// `{"id":42}` for the key `[42]`.
fn named(columns: &[String], key: &str) -> String {
    let values: Vec<Box<RawValue>> = serde_json::from_str(key).unwrap_or_default();
    let fields: Vec<String> = columns
        .iter()
        .zip(&values)
        .map(|(column, value)| format!("{}:{}", json!(column), value.get()))
        .collect();

    format!("{{{}}}", fields.join(","))
}
