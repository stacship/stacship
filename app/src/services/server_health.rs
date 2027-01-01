//! Whether this server is well, for whoever runs it. `server:check` and `/metrics` use it.
//!
//! [`look`] measures, and [`Look::problems`] says what of that a person has to do something about. Nothing here names a
//! customer's data. A project that attacks is named, because only a person can suspend its team.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use laravel::db::{self, Row};
use laravel::http::client;
use laravel::time::{Timestamp, ToSpan};
use tokio::time::timeout;

use super::dashboard_access::Access;
use super::heartbeats::{self, COPY_TESTED, Process};
use super::{emails, file_storage};
use crate::config::server::Server;
use crate::edition;

/// Postgres has to answer in this time.
const PATIENCE: Duration = Duration::from_secs(10);
const GB: u64 = 1_000_000_000;
/// Ubuntu writes this file when an update only counts after a restart.
const RESTART_SIGN: &str = "/run/reboot-required";
/// The watchdog may stop a clumsy query now and then. This many of one project in an hour aren't an accident.
const MANY_STOPS: i64 = 30;
/// Work of our own that nobody has started for this long.
const WAITING_TOO_LONG: Duration = Duration::from_mins(5);
/// The whole server is copied every night, and a large one takes a while.
const COPY_TOO_OLD: Duration = Duration::from_hours(30);

/// Something that a person has to do something about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Always the same for the same problem, so that nobody is told twice.
    pub name: String,
    pub title: String,
    pub advice: String,
    /// StacShip doesn't work for its users, or loses data if the server breaks now.
    pub is_serious: bool,
}

impl Problem {
    pub(crate) fn new(name: &str, title: impl Into<String>, advice: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            title: title.into(),
            advice: advice.into(),
            is_serious: false,
        }
    }

    fn serious(name: &str, title: impl Into<String>, advice: impl Into<String>) -> Self {
        Self {
            is_serious: true,
            ..Self::new(name, title, advice)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    pub total: u64,
    pub free: u64,
}

impl Room {
    fn percent_free(self) -> u64 {
        self.free.saturating_mul(100).checked_div(self.total).unwrap_or(100)
    }
}

#[derive(Clone, Debug)]
pub struct Queue {
    pub name: String,
    pub waiting: i64,
    /// Seconds since the first of them should have started.
    pub oldest: i64,
}

/// What Postgres says about itself and about StacShip.
#[derive(Clone, Debug, Default)]
pub struct Database {
    pub folder: PathBuf,
    pub connections: i64,
    pub max_connections: i64,
    pub size: i64,
    /// Whether the log is sent to the backup of the whole server.
    pub archives: bool,
    /// The last attempt to send some of it failed.
    pub archive_fails: bool,
    /// Seconds since some of it was sent.
    pub archived: Option<i64>,
    pub queues: Vec<Queue>,
    /// Work of our own that failed for good in the last hour, such as emails.
    pub failed_work: i64,
    pub projects: i64,
    pub jobs_waiting: i64,
    pub jobs_running: i64,
    /// Including those that sleep or wait for a person.
    pub runs: i64,
    /// Projects whose daily copy is missing or two days old.
    pub without_copy: i64,
    /// Stops by the watchdog in the last hour, for all projects.
    pub stops: i64,
    /// The project with most of them: its reference, its team's slug, and how many.
    pub stopped_most: Option<(String, String, i64)>,
}

/// The nightly copy of the whole server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ServerCopy {
    /// The settings don't say where to look for it.
    #[default]
    Unknown,
    Missing,
    /// So long ago.
    Made(Duration),
}

/// The server at one moment. What can't be measured here is `None`, such as the memory on a Mac.
#[derive(Clone, Debug, Default)]
pub struct Look {
    pub beats: Vec<(&'static str, Option<Duration>)>,
    pub late: Vec<Process>,
    pub disk: Option<Room>,
    /// Where Postgres is, if that's another disk.
    pub database_disk: Option<Room>,
    pub memory: Option<Room>,
    /// Or why it didn't answer.
    pub database: Option<Result<Database, String>>,
    pub server_copy: ServerCopy,
    /// Since a project's daily copy was last restored to compare it.
    pub copy_tested: Option<Duration>,
    pub needs_restart: bool,
}

pub async fn look() -> Look {
    let database = match timeout(PATIENCE, Box::pin(ask_database())).await {
        Ok(Ok(database)) => Ok(database),
        Ok(Err(error)) => Err(format!("{error:#}")),
        Err(_) => Err(format!("no answer in {} seconds", PATIENCE.as_secs())),
    };
    let state = laravel::config().section::<Server>().state.clone();
    let disk = room(&state).or_else(|| room(Path::new(".")));
    let ages = Process::ALL.map(|process| (process, process.age()));

    Look {
        beats: ages.iter().map(|(process, age)| (process.name(), *age)).collect(),
        late: ages
            .iter()
            .filter(|(process, age)| process.is_late(*age))
            .map(|(process, _)| *process)
            .collect(),
        disk,
        // The same numbers mean the same disk...
        database_disk: database
            .as_ref()
            .ok()
            .and_then(|database| room(&database.folder))
            .filter(|other| disk.is_none_or(|disk| disk.total != other.total)),
        memory: fs::read_to_string("/proc/meminfo").ok().as_deref().and_then(memory),
        database: Some(database),
        server_copy: laravel::config()
            .section::<Server>()
            .backup_sign
            .as_ref()
            .map_or(ServerCopy::Unknown, |file| {
                heartbeats::age(file).map_or(ServerCopy::Missing, ServerCopy::Made)
            }),
        copy_tested: heartbeats::since(COPY_TESTED).ok(),
        needs_restart: Path::new(RESTART_SIGN).exists(),
    }
}

fn room(folder: &Path) -> Option<Room> {
    let disk = rustix::fs::statvfs(folder).ok()?;

    Some(Room {
        total: disk.f_blocks * disk.f_frsize,
        free: disk.f_bavail * disk.f_frsize,
    })
}

/// Of Linux's own report, such as `MemAvailable:    3557612 kB`.
fn memory(report: &str) -> Option<Room> {
    let of = |name: &str| {
        let line = report.lines().find_map(|line| line.strip_prefix(name))?;
        let kilobytes: u64 = line.split_whitespace().next()?.parse().ok()?;
        Some(kilobytes * 1024)
    };

    Some(Room {
        total: of("MemTotal:")?,
        free: of("MemAvailable:")?,
    })
}

async fn ask_database() -> laravel::Result<Database> {
    let now = Timestamp::from(laravel::now());
    let an_hour_ago = Timestamp::from(laravel::now() - 1.hour());
    let two_days_ago = Timestamp::from(laravel::now() - 48.hours());
    let server = db::query!(
        "SELECT current_setting('data_directory') AS folder,
             (SELECT count(*) FROM pg_stat_activity WHERE backend_type = 'client backend') AS connections,
             current_setting('max_connections')::bigint - current_setting('superuser_reserved_connections')::bigint
                 AS max_connections,
             (SELECT coalesce(sum(pg_database_size(oid)), 0)::bigint FROM pg_database) AS size,
             current_setting('archive_mode') <> 'off' AS archives,
             coalesce(a.last_failed_time > coalesce(a.last_archived_time, '-infinity'), false) AS archive_fails,
             extract(epoch FROM now() - a.last_archived_time)::bigint AS archived
         FROM pg_stat_archiver a"
    )
    .select_one()
    .await?
    .ok_or_else(|| laravel::Error::msg("Postgres sent no row"))?;
    let ours = db::query!(
        "SELECT (SELECT count(*) FROM failed_jobs WHERE failed_at > {an_hour_ago}) AS failed_work,
             (SELECT count(*) FROM projects WHERE deleted_at IS NULL) AS projects,
             (SELECT count(*) FROM project_jobs WHERE status = 'queued') AS jobs_waiting,
             (SELECT count(*) FROM project_jobs WHERE status = 'running') AS jobs_running,
             (SELECT count(*) FROM workflow_runs WHERE finished_at IS NULL) AS runs,
             (SELECT count(*) FROM projects WHERE status = 'ready' AND created_at < {two_days_ago}
                 AND (backup_checked_at IS NULL OR backup_checked_at < {two_days_ago})) AS without_copy,
             (SELECT count(*) FROM database_stops WHERE created_at > {an_hour_ago}) AS stops"
    )
    .select_one()
    .await?
    .ok_or_else(|| laravel::Error::msg("Postgres sent no row"))?;
    let queues = db::query!(
        "SELECT queue, count(*) AS waiting, extract(epoch FROM {now} - min(available_at))::bigint AS oldest
         FROM jobs WHERE reserved_at IS NULL AND available_at <= {now} GROUP BY queue ORDER BY queue"
    )
    .select()
    .await?;
    let stopped_most = db::query!(
        "SELECT p.reference, t.slug, count(*) AS stops FROM database_stops s JOIN projects p ON p.id = s.project_id
             JOIN teams t ON t.id = p.team_id
         WHERE s.created_at > {an_hour_ago} GROUP BY p.reference, t.slug ORDER BY count(*) DESC LIMIT 1"
    )
    .select_one()
    .await?;

    Ok(Database {
        folder: server.try_get::<String>("folder")?.into(),
        connections: server.try_get("connections")?,
        max_connections: server.try_get("max_connections")?,
        size: server.try_get("size")?,
        archives: server.try_get("archives")?,
        archive_fails: server.try_get("archive_fails")?,
        archived: server.try_get("archived")?,
        queues: queues.iter().map(queue).collect::<Result<_, _>>()?,
        failed_work: ours.try_get("failed_work")?,
        projects: ours.try_get("projects")?,
        jobs_waiting: ours.try_get("jobs_waiting")?,
        jobs_running: ours.try_get("jobs_running")?,
        runs: ours.try_get("runs")?,
        without_copy: ours.try_get("without_copy")?,
        stops: ours.try_get("stops")?,
        stopped_most: stopped_most
            .map(|row| -> laravel::Result<_> {
                Ok((row.try_get("reference")?, row.try_get("slug")?, row.try_get("stops")?))
            })
            .transpose()?,
    })
}

fn queue(row: &Row) -> laravel::Result<Queue> {
    Ok(Queue {
        name: row.try_get("queue")?,
        waiting: row.try_get("waiting")?,
        oldest: row.try_get("oldest")?,
    })
}

/// How this server was set up, as far as that can be a problem.
#[derive(Clone, Copy, Debug)]
pub struct Setup {
    /// It has an address with HTTPS, so others count on it, and something that was never set up is a problem too.
    pub is_public: bool,
    pub has_storage: bool,
    /// Its emails reach people, and don't only end up in the log.
    pub sends_emails: bool,
}

impl Setup {
    pub fn now() -> Self {
        let config = laravel::config();

        Self {
            is_public: config.app.url.starts_with("https://"),
            has_storage: file_storage::is_configured(),
            sends_emails: emails::are_sent(),
        }
    }
}

impl Look {
    /// What a person has to do something about, the worst first.
    pub fn problems(&self, setup: Setup) -> Vec<Problem> {
        let mut found = Vec::new();
        match &self.database {
            Some(Err(reason)) => found.push(Problem::serious(
                "database",
                "Postgres doesn't answer",
                format!("Nothing works without it. It says: {reason}. Look with: journalctl -u 'postgresql@*' -n 50"),
            )),
            Some(Ok(database)) => database.problems(setup, &mut found),
            None => {}
        }
        for process in &self.late {
            let name = process.name();
            found.push(Problem::serious(
                &format!("process.{name}"),
                match process {
                    Process::Web => "The web server isn't running",
                    Process::Jobs => "The worker for jobs isn't running",
                    Process::Agents => "The worker for agents isn't running",
                    Process::Scheduler => "The scheduler isn't running",
                },
                format!("Look with: systemctl status 'stacship-{name}*' and journalctl -u 'stacship-{name}*' -n 50"),
            ));
        }
        for (name, what, disk) in [
            ("disk", "The disk", self.disk),
            ("disk.database", "The disk of Postgres", self.database_disk),
        ] {
            // A sixth of a small disk, but never more than 20 GB of a large one...
            if let Some(disk) = disk.filter(|disk| disk.percent_free() < 15 && disk.free < 20 * GB) {
                let title = format!(
                    "{what} is almost full: {} GB of {} GB are free",
                    tenths(disk.free),
                    tenths(disk.total)
                );
                let advice = "Postgres stops when nothing is left. See what grows with: du -xh / --max-depth=3 | sort -h \
                              | tail -20. Or get a larger disk.";
                found.push(if disk.percent_free() < 5 {
                    Problem::serious(name, title, advice)
                } else {
                    Problem::new(name, title, advice)
                });
            }
        }
        if let Some(memory) = self.memory.filter(|memory| memory.percent_free() < 8) {
            found.push(Problem::new(
                "memory",
                format!(
                    "Almost no memory is free: {} GB of {} GB",
                    tenths(memory.free),
                    tenths(memory.total)
                ),
                "When nothing is left, Linux stops a program. See what uses it with: ps aux --sort=-rss | head. If it \
                 stays like this, the server is too small.",
            ));
        }
        self.server_copy_problem(setup, &mut found);
        if setup.is_public && !setup.sends_emails {
            found.push(Problem::new(
                "emails",
                "Emails reach nobody, so this server can't write to you either",
                "They only end up in the log. Set MAIL_MAILER=smtp and the SMTP_ settings, then run: stacship-server \
                 restart, and stacship-server emails:test you@example.com",
            ));
        }
        let days = self.copy_tested.unwrap_or_default().as_secs() / 86_400;
        if setup.has_storage && days > 15 {
            found.push(Problem::new(
                "copies.tested",
                format!("No daily copy could be restored for {days} days"),
                "One is restored and compared every week. See why it failed with: stacship-server backups:test",
            ));
        }
        if self.needs_restart {
            found.push(Problem::new(
                "restart",
                "Ubuntu has an update that only counts after a restart",
                "Restart the server at a quiet time with: reboot. StacShip starts by itself, and is away for about a \
                 minute.",
            ));
        }
        found.sort_by_key(|problem| !problem.is_serious);

        found
    }

    fn server_copy_problem(&self, setup: Setup, found: &mut Vec<Problem>) {
        if !setup.is_public {
            return;
        }
        match self.server_copy {
            ServerCopy::Made(age) if age <= COPY_TOO_OLD => {}
            ServerCopy::Made(_) => found.push(Problem::serious(
                "server_copy",
                "Last night's copy of the whole server is missing",
                "See why with: journalctl -u 'stacship-backup@*' -n 50",
            )),
            // Whoever has a server of their own may save it in another way...
            ServerCopy::Unknown if !edition::NEEDS_SERVER_COPY => {}
            ServerCopy::Unknown | ServerCopy::Missing => found.push(Problem::serious(
                "server_copy",
                "This server has no backup",
                "If its disk breaks, everything is gone. Fill in /etc/stacship/backup.env and run deploy/setup.sh again.",
            )),
        }
    }
}

impl Database {
    fn problems(&self, setup: Setup, found: &mut Vec<Problem>) {
        if self.connections * 100 >= self.max_connections * 85 {
            found.push(Problem::new(
                "connections",
                format!(
                    "Postgres has {} of at most {} connections",
                    self.connections, self.max_connections
                ),
                "With none left, requests fail. Lower PROJECT_MAX_CONNECTIONS, or raise max_connections of Postgres.",
            ));
        }
        if self.archives && self.archive_fails {
            found.push(Problem::serious(
                "archive",
                "Changes aren't saved outside of this server",
                "The storage for the backup refuses them or doesn't answer. If the disk breaks now, they are gone. See \
                 why with: runuser -u postgres -- pgbackrest --stanza=main check",
            ));
        }
        for queue in &self.queues {
            if queue.oldest > WAITING_TOO_LONG.as_secs().cast_signed() {
                found.push(Problem::new(
                    &format!("queue.{}", queue.name),
                    format!(
                        "Work in the queue “{}” waits for {} minutes, {} pieces",
                        queue.name,
                        queue.oldest / 60,
                        queue.waiting
                    ),
                    "The worker has too much to do, or hangs. Look with: journalctl -u 'stacship-*' -n 100",
                ));
            }
        }
        if self.failed_work > 0 {
            found.push(Problem::new(
                "failed_work",
                format!(
                    "{} pieces of StacShip's own work failed in the last hour",
                    self.failed_work
                ),
                "Often it's an email that couldn't be sent. See them with: stacship-server queue:failed. Once it's \
                 solved: stacship-server queue:retry all",
            ));
        }
        if setup.is_public && !setup.has_storage {
            found.push(Problem::new(
                "storage",
                "There is no storage for files and daily copies",
                "Set AWS_BUCKET and the other AWS_ settings. Without them, nobody can upload files or restore a project.",
            ));
        }
        if setup.has_storage && self.without_copy > 0 {
            found.push(Problem::serious(
                "copies",
                format!("{} projects have no daily copy", self.without_copy),
                "The scheduler makes them every hour. See why it failed with: stacship-server backups:run",
            ));
        }
        if let Some((project, team, stops)) = self.stopped_most.as_ref().filter(|(_, _, stops)| *stops >= MANY_STOPS) {
            found.push(Problem::new(
                &format!("stops.{project}"),
                format!("The project {project} was stopped {stops} times in the last hour"),
                format!(
                    "Its SQL uses more than its share again and again. Others are protected. If it looks like an \
                     attack: stacship-server teams:suspend {team} --why \"…\""
                ),
            ));
        }
    }
}

/// The dashboard is closed because its setting has a mistake.
pub fn access_problem() -> Option<Problem> {
    let mistake = Access::now().err()?;

    Some(Problem::serious(
        "dashboard_access",
        "Nobody can open the dashboard",
        mistake,
    ))
}

/// Whether people can reach StacShip under its own address, with a valid certificate.
pub async fn address_problem() -> Option<Problem> {
    let address = laravel::config().app.url.trim_end_matches('/').to_owned();
    let reason = match client::get(format!("{address}/up")).timeout(10.seconds()).await {
        Ok(response) if response.status() == 200 => return None,
        Ok(response) => format!("it answered with {}", response.status()),
        Err(error) => format!("{error:#}"),
    };

    Some(Problem::serious(
        "address",
        format!("{address} can't be reached"),
        format!("{reason}. Look with: systemctl status caddy 'stacship-web*' and journalctl -u caddy -n 50"),
    ))
}

/// In gigabytes, with one digit after the point.
fn tenths(bytes: u64) -> String {
    let tenths = bytes / (GB / 10);

    format!("{}.{}", tenths / 10, tenths % 10)
}
