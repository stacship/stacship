//! Runs `pg_dump` and `pg_restore`, which come with Postgres. What they read and write goes through pipes, so a copy of a
//! database is never a file on this server.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::config::backups::Backups;

/// Where Ubuntu and Homebrew put the ones we need.
const FOLDERS: [&str; 3] = [
    "/usr/lib/postgresql/18/bin",
    "/opt/homebrew/opt/postgresql@18/bin",
    "/usr/local/opt/postgresql@18/bin",
];
/// For copying or restoring one database.
const LIMIT: Duration = Duration::from_secs(60 * 60);
/// Of what a program complains about.
const MAX_COMPLAINTS: u64 = 64 * 1024;

/// Who a program connects as.
#[derive(Clone)]
pub(super) struct Login {
    pub url: String,
    pub password: String,
}

/// A program that runs. It's stopped when this is dropped.
pub(super) struct Running {
    program: &'static str,
    child: Child,
    complaints: JoinHandle<String>,
}

fn path_of(program: &str) -> PathBuf {
    let folder = laravel::config().section::<Backups>().tools.clone();
    if let Some(folder) = folder.as_deref().filter(|folder| !folder.is_empty()) {
        return Path::new(folder).join(program);
    }

    FOLDERS
        .iter()
        .map(|folder| Path::new(folder).join(program))
        .find(|path| path.exists())
        .unwrap_or_else(|| program.into())
}

pub(super) fn start(program: &'static str, arguments: &[&str], login: Option<&Login>) -> laravel::Result<Running> {
    let path = path_of(program);
    let mut command = Command::new(&path);
    // It mustn't see our own secrets. The password isn't an argument, because everyone on the server can read those...
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("LC_ALL", "C")
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(login) = login {
        command
            .env("PGPASSWORD", &login.password)
            .env("PGCONNECT_TIMEOUT", "10")
            .arg("--no-password")
            .arg(format!("--dbname={}", login.url));
    }
    let mut child = command.spawn().map_err(|error| {
        laravel::Error::msg(format!(
            "`{}` can't be started: {error}. Install Postgres 18's programs, or set `POSTGRES_TOOLS` to their folder",
            path.display()
        ))
    })?;
    let stderr = child.stderr.take();
    let complaints = tokio::spawn(async move {
        let mut text = Vec::new();
        if let Some(mut stderr) = stderr {
            let _ = (&mut stderr).take(MAX_COMPLAINTS).read_to_end(&mut text).await;
            // Or the program would wait for someone to read the rest...
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        }

        String::from_utf8_lossy(&text).into_owned()
    });

    Ok(Running {
        program,
        child,
        complaints,
    })
}

impl Running {
    pub fn output(&mut self) -> laravel::Result<ChildStdout> {
        self.child.stdout.take().ok_or_else(taken)
    }

    pub fn input(&mut self) -> laravel::Result<ChildStdin> {
        self.child.stdin.take().ok_or_else(taken)
    }

    /// Wait until it's done, and fail if it did.
    pub async fn finish(mut self) -> laravel::Result<()> {
        // One that waits for more to read would wait forever...
        drop(self.child.stdin.take());
        let status = timeout(LIMIT, self.child.wait())
            .await
            .map_err(|_| laravel::Error::msg(format!("{} took longer than an hour", self.program)))??;
        let complaints = self.complaints.await.unwrap_or_default();
        if !status.success() {
            return Err(Failed {
                program: self.program,
                complaints,
            }
            .into());
        }

        Ok(())
    }
}

fn taken() -> laravel::Error {
    laravel::Error::msg("someone uses this already")
}

/// What a program said when it failed.
#[derive(Debug, thiserror::Error)]
#[error("{program}: {complaints}")]
pub(super) struct Failed {
    program: &'static str,
    complaints: String,
}

impl Failed {
    /// What Postgres said about it, in one line.
    pub fn reason(&self) -> Option<&str> {
        self.complaints
            .lines()
            .find_map(|line| line.split_once("ERROR:").map(|(_, reason)| reason.trim()))
    }
}

/// Wait for a program that was given what it reads. It may have been done before it had read everything.
pub(super) async fn finish_fed(running: Running, given: laravel::Result<()>) -> laravel::Result<()> {
    let done = running.finish().await;

    match given {
        // Its own reason says more than that it stopped listening...
        Err(error) if !is_broken_pipe(&error) => Err(error),
        _ => done,
    }
}

fn is_broken_pipe(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe)
}
