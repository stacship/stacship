//! Signs of life: an empty file for each of StacShip's processes, touched while it works.
//!
//! They are files, because then nothing is written to the database while nobody uses StacShip, and someone notices a
//! dead process also when the database is gone.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use laravel::foundation::Host;

use crate::config::server::Server;

/// How often each process gives a sign.
pub const EVERY_SECONDS: i64 = 15;
/// Touched when `backups:test` could restore a copy.
pub const COPY_TESTED: &str = "copy-tested";

/// The processes that a server needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Process {
    Web,
    /// The worker of the queue `default`, which also delivers jobs and watches the databases.
    Jobs,
    /// The worker for agents.
    Agents,
    Scheduler,
}

impl Process {
    pub const ALL: [Self; 4] = [Self::Web, Self::Jobs, Self::Agents, Self::Scheduler];

    fn of(host: &Host) -> Option<Self> {
        match host {
            Host::Server => Some(Self::Web),
            Host::Worker { queues, .. } if queues.iter().any(|queue| queue == "default") => Some(Self::Jobs),
            Host::Worker { queues, .. } if queues.iter().any(|queue| queue == "agents") => Some(Self::Agents),
            _ => None,
        }
    }

    pub fn is(self, host: &Host) -> bool {
        Self::of(host) == Some(self)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Jobs => "jobs",
            Self::Agents => "agents",
            Self::Scheduler => "scheduler",
        }
    }

    /// After that long without a sign, it isn't running. The scheduler only gives one each minute.
    pub fn is_late(self, age: Option<Duration>) -> bool {
        let most = match self {
            Self::Scheduler => Duration::from_mins(5),
            _ => Duration::from_mins(2),
        };

        age.is_none_or(|age| age > most)
    }

    /// Say that this process works.
    pub fn beat(self) -> io::Result<()> {
        touch(self.name())
    }

    /// How long ago the last sign was.
    pub fn age(self) -> Option<Duration> {
        age(&folder().join(self.name()))
    }
}

fn folder() -> PathBuf {
    laravel::config().section::<Server>().state.clone()
}

pub fn touch(name: &str) -> io::Result<()> {
    fs::create_dir_all(folder())?;

    fs::write(folder().join(name), "")
}

/// How long ago something happened. The first question starts the clock, or something that never happened would never be
/// late.
pub fn since(name: &str) -> io::Result<Duration> {
    if let Some(age) = age(&folder().join(name)) {
        return Ok(age);
    }

    touch(name).map(|()| Duration::ZERO)
}

/// How long ago the file was touched, if there is one.
pub fn age(file: &Path) -> Option<Duration> {
    let touched = fs::metadata(file).and_then(|file| file.modified()).ok()?;

    // The clock may have been set back...
    Some(SystemTime::now().duration_since(touched).unwrap_or_default())
}
