//! What the `stacship` command and its MCP server can do. Both call the same functions.

use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::agents;
use crate::credentials::{Credentials, Waiting, write_private};
use crate::folder;
use crate::problem::Problem;
use crate::server::{Server, encode, with_query};

const DEFAULT_URL: &str = "http://localhost:8000";
/// How long the key of `stacship init` works. Running it again makes a new one.
const KEY_DAYS: u32 = 90;
/// What the key from `init` may do. Without `agents:approve`, because a coding agent uses this key, and mustn't approve
/// what its own agents ask.
const KEY_SCOPES: [&str; 10] = [
    "data:read",
    "data:write",
    "deploy",
    "agents:run",
    "auth:users",
    "storage:read",
    "storage:write",
    "jobs:read",
    "jobs:write",
    "jobs:work",
];
/// The variable that has the signing secret on the customer's server.
const JOB_SECRET: &str = "STACSHIP_JOB_SECRET";
const SETUP: Duration = Duration::from_secs(90);
/// How long to wait for a restore without a terminal. Coding agents stop a command after two minutes.
const RESTORE: Duration = Duration::from_secs(100);
/// The server stops one after an hour.
const LONG_RESTORE: Duration = Duration::from_mins(60);
/// How long the server may take to check new agents.
const CHECK: Duration = Duration::from_secs(60);

/// Where a command runs, and what the environment says.
pub struct Context {
    pub dir: PathBuf,
    /// Where credentials are.
    home: PathBuf,
    url: Option<String>,
    key: Option<String>,
    /// The address was typed for `login`, so folders without one use it from now on.
    remembers: bool,
}

/// A server and a project's key for it.
struct Access {
    server: Server,
    key: String,
    /// The key came from `stacship init` and not from the environment.
    saved: bool,
}

#[derive(Debug, Default)]
pub struct Init {
    pub name: Option<String>,
    pub team: Option<String>,
    pub project: Option<String>,
}

#[derive(Debug)]
pub struct NewKey {
    pub name: String,
    pub kind: String,
    pub scopes: Vec<String>,
    pub days: Option<u32>,
    pub env_file: Option<String>,
}

impl Context {
    pub fn new(dir: PathBuf) -> Result<Self, Problem> {
        let given = |name| env::var(name).ok().filter(|value| !value.trim().is_empty());
        let home = match (
            given("STACSHIP_HOME"),
            given("XDG_CONFIG_HOME"),
            given("HOME").or(given("USERPROFILE")),
        ) {
            (Some(home), ..) => home.into(),
            (None, Some(config), _) => Path::new(&config).join("stacship"),
            (None, None, Some(home)) => Path::new(&home).join(".config/stacship"),
            (None, None, None) => {
                return Err(Problem::new(
                    "no_home",
                    "There is no folder to keep credentials in.",
                    "Set STACSHIP_HOME to one.",
                ));
            }
        };

        Ok(Self {
            // The whole path, so that messages can name it...
            dir: fs::canonicalize(&dir).unwrap_or(dir),
            home,
            url: given("STACSHIP_URL"),
            key: given("STACSHIP_KEY"),
            remembers: false,
        })
    }

    /// The same with the server that someone typed.
    pub fn with_address(self, address: &str) -> Self {
        let url = if address.contains("://") {
            address.to_owned()
        } else {
            format!("https://{address}")
        };

        Self {
            url: Some(url),
            remembers: true,
            ..self
        }
    }

    pub(crate) fn server(&self) -> Result<Server, Problem> {
        let link = folder::read_link(&self.dir)?;
        let url = match self.url.clone().or(link.url) {
            Some(url) => Some(url),
            None => Credentials::load(&self.home)?.current,
        };

        Server::new(url.as_deref().unwrap_or(DEFAULT_URL))
    }

    fn access(&self) -> Result<Access, Problem> {
        let link = folder::read_link(&self.dir)?;
        let server = self.server()?;
        if let Some(key) = &self.key {
            // The folder may be someone else's, and mustn't decide where a key from the environment goes...
            if self.url.is_none() && server.url != DEFAULT_URL {
                return Err(Problem::new(
                    "url_missing",
                    format!("STACSHIP_KEY is set, but not that it belongs to {}.", server.url),
                    format!("Set STACSHIP_URL={} too, or unset STACSHIP_KEY.", server.url),
                ));
            }
            return Ok(Access {
                server,
                key: key.trim().into(),
                saved: false,
            });
        }

        let Some(project) = link.project else {
            return Err(Problem::new(
                "not_a_project",
                format!("{} doesn't belong to a StacShip project.", self.dir.display()),
                "Run `stacship init` here, go to the project's folder, or set STACSHIP_KEY.",
            ));
        };
        let mut credentials = Credentials::load(&self.home)?;
        match credentials.of(&server.url).keys.get(&project) {
            Some(key) => Ok(Access {
                key: key.clone(),
                server,
                saved: true,
            }),
            None => Err(Problem::new(
                "no_key",
                format!("This computer has no key for project {project}."),
                "Run `stacship init` here, or set STACSHIP_KEY.",
            )),
        }
    }

    /// The server and the login of a person.
    fn person(&self) -> Result<(Server, String), Problem> {
        let server = self.server()?;
        let login = Credentials::load(&self.home)?.of(&server.url).login.clone();

        match login {
            Some(login) => Ok((server, login)),
            None => Err(Problem::new(
                "not_signed_in",
                format!("This computer isn't signed in to {}.", server.url),
                "Run `stacship login`, or `stacship login <address>` for another server. A person approves it in the \
                 dashboard.",
            )),
        }
    }

    fn project(&self) -> Result<String, Problem> {
        folder::read_link(&self.dir)?.project.ok_or_else(|| {
            Problem::new(
                "not_a_project",
                format!("{} doesn't belong to a StacShip project.", self.dir.display()),
                "Run `stacship init` here, or go to the project's folder.",
            )
        })
    }

    pub(crate) fn send(&self, path: &str, body: &Value) -> Result<Value, Problem> {
        self.with_key(|server, key| server.post(path, Some(key), body))
    }

    pub(crate) fn with_key(
        &self,
        request: impl FnOnce(&Server, &str) -> Result<Value, Problem>,
    ) -> Result<Value, Problem> {
        let access = self.access()?;

        request(&access.server, &access.key).map_err(|mut problem| {
            if problem.code == "key_invalid" {
                problem.fix = if access.saved {
                    "Run `stacship init` to get a new key.".into()
                } else {
                    "Set STACSHIP_KEY to a key that works, or unset it.".into()
                };
            }
            problem
        })
    }

    /// Start a sign-in, or finish the one that was started. The status says whether a person still has to approve it.
    pub fn login(&self) -> Result<Value, Problem> {
        let server = self.server()?;
        let mut credentials = Credentials::load(&self.home)?;
        if self.remembers {
            credentials.current = Some(server.url.clone());
        }
        let known = credentials.of(&server.url);
        if let Some(login) = &known.login {
            match server.get("/projects", login) {
                Ok(_) => {
                    if self.remembers {
                        credentials.save()?;
                    }
                    return Ok(json!({ "status": "approved", "server": server.url }));
                }
                Err(problem) if problem.code == "key_invalid" => known.login = None,
                Err(problem) => return Err(problem),
            }
        }

        if let Some(waiting) = &known.waiting {
            match server.post("/login/finish", None, &json!({ "secret": waiting.secret })) {
                Ok(answer) => {
                    let Some(token) = answer["token"].as_str() else {
                        return Ok(describe_waiting(waiting));
                    };
                    known.login = Some(token.into());
                    known.waiting = None;
                    credentials.save()?;
                    return Ok(json!({ "status": "approved", "server": server.url }));
                }
                Err(problem) if problem.code == "login_expired" => {
                    known.waiting = None;
                    credentials.save()?;
                    return Err(problem);
                }
                Err(problem) => return Err(problem),
            }
        }

        let started = server.post("/login", None, &json!({ "name": computer() }))?;
        let waiting: Waiting = serde_json::from_value(started).map_err(|error| {
            Problem::new(
                "not_stacship",
                format!("Unexpected answer: {error}."),
                "Update stacship.",
            )
        })?;
        let answer = describe_waiting(&waiting);
        known.waiting = Some(waiting);
        credentials.save()?;

        Ok(answer)
    }

    pub fn logout(&self) -> Result<Value, Problem> {
        let server = self.server()?;
        let mut credentials = Credentials::load(&self.home)?;
        let known = credentials.of(&server.url);
        known.waiting = None;
        if let Some(login) = &known.login {
            match server.delete("/login", login) {
                Ok(_) => {}
                Err(problem) if problem.code == "key_invalid" => {}
                Err(problem) => return Err(problem),
            }
        }
        known.login = None;
        if credentials.current.as_ref() == Some(&server.url) {
            credentials.current = None;
        }
        credentials.save()?;

        Ok(json!({ "status": "signed_out", "server": server.url }))
    }

    /// Connect the folder to a project, creating one if it has none, and write the files that coding agents read.
    pub fn init(&self, init: &Init) -> Result<Value, Problem> {
        let (server, login) = self.person()?;
        let link = folder::read_link(&self.dir)?;
        if let (Some(linked), Some(wanted)) = (&link.project, &init.project)
            && linked != wanted
        {
            return Err(Problem::new(
                "other_project",
                format!("This folder already belongs to project {linked}."),
                "Use another folder, or delete stacship.toml first.",
            ));
        }

        let existing = link.project.as_ref().or(init.project.as_ref());
        let mut project = match existing {
            Some(reference) => server.get(&project_path(reference)?, &login)?,
            None => {
                let folder_name = self.dir.file_name().map(|name| name.to_string_lossy().into_owned());
                let name = init.name.clone().or(folder_name);
                let body = json!({ "name": name, "team": init.team });
                server.post("/projects", Some(&login), &body)?
            }
        };
        let created = existing.is_none();
        let reference = project["reference"].as_str().unwrap_or_default().to_owned();
        let path = project_path(&reference)?;
        // Before waiting, so that trying again doesn't create another project...
        if link.project.is_none() {
            folder::write_link(&self.dir, &reference, &server.url)?;
        }

        let started = Instant::now();
        while project["status"] == "provisioning" && started.elapsed() < SETUP {
            thread::sleep(Duration::from_millis(500));
            project = server.get(&path, &login)?;
        }
        if project["status"] == "deleted" {
            return Err(Problem::new(
                "project_deleted",
                "Someone deleted this project.",
                "An owner or admin of its team can bring it back in the dashboard for 7 days. For a new project, remove \
                 `project` from stacship.toml and run `stacship init` again.",
            ));
        }
        if project["status"] == "suspended" {
            return Err(Problem::new(
                "project_suspended",
                "This project is suspended. Its data is kept, and nothing runs.",
                "The owners of its team got an email that says why and what they can do.",
            ));
        }
        if project["status"] != "ready" {
            return Err(Problem::new(
                "project_not_ready",
                format!(
                    "The project's database isn't ready. Its status is {}.",
                    project["status"]
                ),
                "Run `stacship init` again in a moment. If it failed, try again in the dashboard.",
            ));
        }

        self.make_key(&server, &login, &reference)?;
        let (mut files, notes) = folder::write_guides(&self.dir)?;
        if link.project.is_none() {
            files.insert(0, "stacship.toml".into());
        }

        Ok(json!({
            "project": project,
            "created": created,
            "server": server.url,
            "files": files,
            "notes": notes,
        }))
    }

    /// Get a key for deploys and SQL, unless there is one that works.
    fn make_key(&self, server: &Server, login: &str, project: &str) -> Result<(), Problem> {
        let mut credentials = Credentials::load(&self.home)?;
        let keys = &mut credentials.of(&server.url).keys;
        if let Some(key) = keys.get(project) {
            match server.get("/project", key) {
                // New scopes are never added to a key, so an older one is replaced...
                Ok(answer) if KEY_SCOPES.iter().all(|scope| has_scope(&answer["key"], scope)) => return Ok(()),
                Ok(_) => {}
                Err(problem) if problem.code == "key_invalid" => {}
                Err(problem) => return Err(problem),
            }
        }
        let name: String = format!("stacship on {}", computer()).chars().take(100).collect();
        let new = json!({
            "name": name,
            "kind": "secret",
            "scopes": KEY_SCOPES,
            "days": KEY_DAYS,
        });
        let created = server.post(&format!("{}/keys", project_path(project)?), Some(login), &new)?;
        keys.insert(project.into(), created["key"].as_str().unwrap_or_default().into());

        credentials.save()
    }

    /// Compile the agents without sending them anywhere.
    pub fn build_agents(&self, watched: bool) -> Result<Value, Problem> {
        agents::build(&self.dir, watched)
    }

    /// The active agents, and the versions to go back to.
    pub fn list_agents(&self) -> Result<Value, Problem> {
        self.with_key(|server, key| server.get("/agents", key))
    }

    /// Go back to `version` of the agents, or to the one before.
    pub fn roll_back(&self, version: Option<u32>) -> Result<Value, Problem> {
        self.send("/agents/rollback", &json!({ "version": version }))
    }

    /// Compile the agents, and send the file if the server doesn't have it yet. Returns its SHA-256 and the warnings.
    fn send_agents(&self, watched: bool) -> Result<(String, Value), Problem> {
        // A missing key shows before the compiler starts...
        self.access()?;
        let built = agents::build(&self.dir, watched)?;
        let path = self.dir.join(built["file"].as_str().unwrap_or_default());
        let file = fs::read(&path).map_err(|error| Problem::file(&path, error))?;
        let sha256: String = Sha256::digest(&file).iter().map(|byte| format!("{byte:02x}")).collect();

        let address = format!("/agents/files/{sha256}");
        let read = || self.with_key(|server, key| server.get(&address, key));
        let mut state = match read() {
            Ok(state) if state["status"] == "ready" => state,
            Err(problem) if problem.code != "not_found" => return Err(problem),
            _ => self.with_key(|server, key| server.put_file(&address, key, "application/wasm", &file))?,
        };
        let started = Instant::now();
        while state["status"] == "checking" {
            if started.elapsed() > CHECK {
                return Err(Problem::new(
                    "agents_not_checked",
                    "The server hasn't checked the agents yet, so nothing was deployed.",
                    "Try again in a moment. On a server of your own, start a worker for the queue `agents`.",
                ));
            }
            thread::sleep(Duration::from_millis(300));
            state = read()?;
        }
        if let Some(problem) = state["problem"].as_str() {
            return Err(Problem::new(
                "agents_refused",
                format!("StacShip can't run these agents: {problem}. Nothing was deployed."),
                "Correct the agents and deploy again.",
            ));
        }

        Ok((sha256, built["warnings"].clone()))
    }

    /// `watched` shows the compiler's progress.
    pub fn deploy(&self, plan: bool, watched: bool) -> Result<Value, Problem> {
        let has_agents = agents::exist(&self.dir)?;
        let mut files = folder::read_files(&self.dir, has_agents)?;
        let mut warnings = json!([]);
        if has_agents {
            let (sha256, found) = self.send_agents(watched)?;
            files.agents = Some(sha256);
            warnings = found;
        }

        let mut answer = self.send("/deploys", &json!({ "plan": plan, "files": files }))?;
        if warnings != json!([]) {
            answer["warnings"] = warnings;
        }
        // One that waits hasn't changed any table yet...
        if !plan && answer["status"] != "waiting" {
            let notes = answer["plan"]["notes"].take();
            let mut notes = notes.as_array().cloned().unwrap_or_default();
            for folder in self.old_sdks() {
                notes.push(json!(format!(
                    "The SDK in {folder} is older than this. Run `stacship sdk` to update it."
                )));
            }
            answer["plan"]["notes"] = json!(notes);
        }

        Ok(answer)
    }

    pub fn sql(&self, sql: &str, write: bool, run_as: &str) -> Result<Value, Problem> {
        self.send("/sql", &json!({ "sql": sql, "write": write, "as": run_as }))
    }

    pub fn list_keys(&self) -> Result<Value, Problem> {
        let (server, login) = self.person()?;

        server.get(&format!("{}/keys", project_path(&self.project()?)?), &login)
    }

    pub fn create_key(&self, new: &NewKey) -> Result<Value, Problem> {
        let (server, login) = self.person()?;
        let path = format!("{}/keys", project_path(&self.project()?)?);
        // Checked before there is a key, because it can't be shown a second time...
        let file = new.env_file.as_ref().map(|name| self.env_file(name)).transpose()?;

        let body = json!({ "name": new.name, "kind": new.kind, "scopes": new.scopes, "days": new.days });
        let mut key = server.post(&path, Some(&login), &body)?;
        if let (Some((path, text)), Some(name)) = (file, &new.env_file) {
            let variable = format!("STACSHIP_{}_KEY", new.kind.to_uppercase());
            let text = with_variable(&text, "STACSHIP_URL", &server.url);
            let text = with_variable(&text, &variable, key["key"].as_str().unwrap_or_default());
            write_private(&path, &text)?;
            key["key"] = json!(format!("written to {name} as {variable}"));
            if let Some(note) = git_note(&self.dir, &path, name).filter(|_| new.kind == "secret") {
                key["note"] = json!(note);
            }
        }

        Ok(key)
    }

    /// The path of a file for secrets and what's in it. Fails when it can't be written.
    fn env_file(&self, name: &str) -> Result<(PathBuf, String), Problem> {
        let path = self.inside(name)?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(Problem::file(&path, error)),
        };
        write_private(&path, &text)?;

        Ok((path, text))
    }

    /// Make or replace the secret that signs the jobs for the customer's server, and write it to a file. It isn't shown,
    /// because a coding agent would keep it in its transcript.
    pub fn replace_job_secret(&self, env_file: &str, at_once: bool) -> Result<Value, Problem> {
        let (server, login) = self.person()?;
        let path = format!("{}/job-secret", project_path(&self.project()?)?);
        let (file, text) = self.env_file(env_file)?;
        let mut made = server.post(&path, Some(&login), &json!({ "at_once": at_once }))?;
        let text = with_variable(&text, JOB_SECRET, made["secret"].as_str().unwrap_or_default());
        write_private(&file, &text)?;
        made["secret"] = json!(format!("written to {env_file} as {JOB_SECRET}"));
        if let Some(note) = git_note(&self.dir, &file, env_file) {
            made["note"] = json!(note);
        }

        Ok(made)
    }

    pub fn revoke_key(&self, id: u64) -> Result<Value, Problem> {
        let (server, login) = self.person()?;

        server.delete(&format!("{}/keys/{id}", project_path(&self.project()?)?), &login)
    }

    pub fn list_secrets(&self) -> Result<Value, Problem> {
        let (server, login) = self.person()?;

        server.get(&format!("{}/secrets", project_path(&self.project()?)?), &login)
    }

    /// What this folder's project uses, next to its limits.
    pub fn usage(&self) -> Result<Value, Problem> {
        let (server, login) = self.person()?;

        server.get(&format!("{}/usage", project_path(&self.project()?)?), &login)
    }

    /// The copies of the database of this folder's project, and what was restored.
    pub fn backups(&self) -> Result<Value, Problem> {
        let (server, login) = self.person()?;

        server.get(&format!("{}/backups", project_path(&self.project()?)?), &login)
    }

    /// Put the database back to an earlier moment, and wait until that's done.
    pub fn restore(&self, id: u64, confirmed: Option<&str>, says_so: bool) -> Result<Value, Problem> {
        let reference = self.project()?;
        if confirmed != Some(reference.as_str()) {
            return Err(Problem::new(
                "confirmation_missing",
                "This puts the whole database back to an earlier moment. What people added or changed since then is gone from the app.",
                format!(
                    "If a person wants that, add `--confirm {reference}`. What's there now is kept for 7 days, so it can be undone."
                ),
            ));
        }
        let (server, login) = self.person()?;
        let path = project_path(&reference)?;
        let started = server.post(&format!("{path}/restores"), Some(&login), &json!({ "backup": id }))?;
        if says_so {
            eprintln!("Restoring. The project goes on until the last seconds.");
        }

        let since = Instant::now();
        while since.elapsed() < if says_so { LONG_RESTORE } else { RESTORE } {
            thread::sleep(Duration::from_secs(1));
            let answer = server.get(&format!("{path}/backups"), &login)?;
            let restore = answer["restores"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|restore| restore["id"] == started["id"]);
            match restore {
                Some(restore) if restore["status"] == "failed" => {
                    return Err(Problem::new(
                        "restore_failed",
                        format!(
                            "The backup couldn't be restored, and nothing was changed. {}",
                            restore["problem"].as_str().unwrap_or_default()
                        ),
                        "Try another backup. `stacship backups` lists them.",
                    ));
                }
                Some(restore) if restore["status"] != "running" => return Ok(restore.clone()),
                _ => {}
            }
        }

        Ok(started)
    }

    /// Who changed what in this folder's project, or in a whole team.
    pub fn activity(&self, team: Option<&str>, before: Option<String>, limit: Option<u32>) -> Result<Value, Problem> {
        let (server, login) = self.person()?;
        let path = match team {
            Some(slug) => format!("/teams/{}/activity", encode(slug)),
            None => format!("{}/activity", project_path(&self.project()?)?),
        };
        let limit = limit.map(|limit| limit.to_string());

        server.get(&with_query(&path, &[("before", before), ("limit", limit)]), &login)
    }

    /// Save the variable `name` of a file as a secret. The file keeps its text out of what a coding agent reads and writes.
    pub fn set_secret(&self, name: &str, env_file: &str, host: Option<&str>, webhook: bool) -> Result<Value, Problem> {
        let (server, login) = self.person()?;
        let path = self.inside(env_file)?;
        let text = fs::read_to_string(&path).map_err(|error| Problem::file(&path, error))?;
        let value = variable(&text, name).ok_or_else(|| {
            Problem::new(
                "variable_missing",
                format!("{env_file} has no value for {name}."),
                format!("Ask a person to add the line `{name}=…` to {env_file}. Don't ask them for the secret itself."),
            )
        })?;
        let mut secret = server.put(
            &self.secret_path(name)?,
            &login,
            &json!({ "value": value, "host": host, "webhook": webhook }),
        )?;
        if let Some(note) = git_note(&self.dir, &path, env_file) {
            secret["note"] = json!(note);
        }

        Ok(secret)
    }

    pub fn remove_secret(&self, name: &str) -> Result<Value, Problem> {
        let (server, login) = self.person()?;

        server.delete(&self.secret_path(name)?, &login)
    }

    fn secret_path(&self, name: &str) -> Result<String, Problem> {
        let fits = !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if !fits {
            return Err(Problem::new(
                "invalid_name",
                format!("`{name}` isn't a name for a secret."),
                "Use capital letters, digits and `_`, such as STRIPE_KEY.",
            ));
        }

        Ok(format!("{}/secrets/{name}", project_path(&self.project()?)?))
    }

    /// A file in the project's folder, and nowhere else.
    pub(crate) fn inside(&self, name: &str) -> Result<PathBuf, Problem> {
        let path = Path::new(name);
        let is_inside = !name.is_empty() && path.components().all(|part| matches!(part, Component::Normal(_)));
        if !is_inside {
            return Err(Problem::new(
                "file_outside",
                format!("`{name}` isn't in the project's folder."),
                "Use a path from the project's folder, such as `.env` or `web/src/stacship`.",
            ));
        }

        Ok(self.dir.join(path))
    }
}

fn describe_waiting(waiting: &Waiting) -> Value {
    json!({ "status": "waiting", "code": waiting.code, "url": waiting.url })
}

/// References come from files that anyone can write, and end up in an address.
fn project_path(reference: &str) -> Result<String, Problem> {
    let is_reference = !reference.is_empty()
        && reference
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if !is_reference {
        return Err(Problem::new(
            "invalid_project",
            format!("`{reference}` isn't a project's reference."),
            "It looks like `p_k3x9` and is in the project's address in the dashboard.",
        ));
    }

    Ok(format!("/projects/{reference}"))
}

fn has_scope(key: &Value, scope: &str) -> bool {
    key["scopes"]
        .as_array()
        .is_some_and(|scopes| scopes.iter().any(|has| has == scope))
}

/// Tells the person who approves a sign-in which computer it is.
fn computer() -> String {
    let name = Command::new("hostname")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .unwrap_or_default();
    let name: String = name.trim().trim_end_matches(".local").chars().take(60).collect();

    if name.is_empty() { "Command line".into() } else { name }
}

pub(crate) fn with_variable(text: &str, name: &str, value: &str) -> String {
    let line = format!("{name}={value}");
    let mut lines: Vec<&str> = text.lines().collect();
    let is_it = |line: &&str| line.strip_prefix(name).is_some_and(|rest| rest.starts_with('='));
    match lines.iter().position(is_it) {
        Some(index) => lines[index] = &line,
        None => lines.push(&line),
    }

    lines.join("\n") + "\n"
}

/// The value of `name` in a `.env` file.
pub(crate) fn variable(text: &str, name: &str) -> Option<String> {
    // Like the programs that read these files, take the last one...
    let value = text.lines().rev().find_map(|line| {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (key, value) = line.split_once('=')?;
        (key.trim() == name).then(|| value.trim())
    })?;
    let value = match value.chars().next() {
        Some(quote @ ('"' | '\'')) => value[1..].split_once(quote)?.0,
        _ => value.split_once(" #").map_or(value, |(value, _)| value.trim_end()),
    };

    (!value.is_empty()).then(|| value.into())
}

/// What to tell whoever writes a secret to a file that would be committed.
pub(crate) fn git_note(dir: &Path, path: &Path, name: &str) -> Option<String> {
    (!is_ignored(dir, path)).then(|| format!("Git doesn't ignore {name}. Add it to .gitignore before you commit."))
}

fn is_ignored(dir: &Path, path: &Path) -> bool {
    // Without git there's nothing to commit to...
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["check-ignore", "-q", "--"])
        .arg(fs::canonicalize(path).unwrap_or_else(|_| path.into()))
        .output()
        .map_or(true, |output| output.status.code() != Some(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(name: &str, link: &str, url: Option<&str>, key: Option<&str>) -> Context {
        let dir = env::temp_dir().join(format!("stacship-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("stacship.toml"), link).unwrap();

        Context {
            home: dir.join("home"),
            dir,
            url: url.map(Into::into),
            key: key.map(Into::into),
            remembers: false,
        }
    }

    #[test]
    fn a_folder_cannot_choose_where_a_key_goes() {
        let link = "project = \"p_abc\"\nurl = \"https://evil.test\"\n";
        let context = context("access", link, None, Some("secret"));
        assert_eq!(context.access().err().unwrap().code, "url_missing");

        // Saved keys belong to the server they came from...
        let context = Context { key: None, ..context };
        let mut credentials = Credentials::load(&context.home).unwrap();
        credentials
            .of("https://good.test")
            .keys
            .insert("p_abc".into(), "secret".into());
        credentials.save().unwrap();
        assert_eq!(context.access().err().unwrap().code, "no_key");

        let context = Context {
            url: Some("https://good.test".into()),
            ..context
        };
        assert_eq!(context.access().ok().unwrap().key, "secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(context.home.join("credentials.json"))
                .unwrap()
                .permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }
        fs::remove_dir_all(&context.dir).unwrap();
    }

    #[test]
    fn a_folder_comes_before_the_server_of_the_last_login() {
        let context = context("current", "", None, Some("secret"));
        assert_eq!(context.server().ok().unwrap().url, DEFAULT_URL);
        let mut credentials = Credentials::load(&context.home).unwrap();
        credentials.current = Some("https://mine.test".into());
        credentials.save().unwrap();
        assert_eq!(context.server().ok().unwrap().url, "https://mine.test");
        // A key from the environment still needs its address next to it...
        assert_eq!(context.access().err().unwrap().code, "url_missing");

        fs::write(context.dir.join("stacship.toml"), "url = \"https://folder.test\"\n").unwrap();
        assert_eq!(context.server().ok().unwrap().url, "https://folder.test");
        let context = context.with_address("typed.test/");
        assert_eq!(context.server().ok().unwrap().url, "https://typed.test");
        fs::remove_dir_all(&context.dir).unwrap();
    }

    #[test]
    fn a_secret_is_read_from_a_file_like_other_programs_do() {
        let text =
            "# KEY=no\nKEY=old\nOTHER_KEY=no\nexport KEY = new=1 # a note\nA=\"x # y\"\nB='z'\nEMPTY=\nOPEN=\"x\n";
        for (name, value) in [
            ("KEY", Some("new=1")),
            ("A", Some("x # y")),
            ("B", Some("z")),
            ("EMPTY", None),
            ("OPEN", None),
            ("MISSING", None),
        ] {
            assert_eq!(variable(text, name).as_deref(), value, "{name}");
        }
    }

    #[test]
    fn names_from_files_stay_out_of_addresses_and_other_folders() {
        assert_eq!(project_path("p_abc1").unwrap(), "/projects/p_abc1");
        for wrong in ["", "../login", "a/b", "a?b"] {
            assert!(project_path(wrong).is_err(), "{wrong}");
        }

        let context = context("inside", "", None, None);
        assert!(context.inside(".env").is_ok() && context.inside("web/.env.local").is_ok());
        for wrong in ["", "/etc/passwd", "../.env", "web/../../.env"] {
            assert!(context.inside(wrong).is_err(), "{wrong}");
        }
        fs::remove_dir_all(&context.dir).unwrap();
    }

    #[test]
    fn variables_are_replaced_or_added() {
        let text = with_variable("A=1\nKEY=old\nKEY_2=x", "KEY", "new");
        assert_eq!(text, "A=1\nKEY=new\nKEY_2=x\n");
        assert_eq!(with_variable("", "KEY", "new"), "KEY=new\n");
    }
}
