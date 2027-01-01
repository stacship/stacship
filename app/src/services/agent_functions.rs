//! What agents can call on the platform: the project's database and files, with the permissions of whoever started the
//! run, other servers, and other agents and jobs.

use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use futures_util::future::BoxFuture;
use laravel::time::{Timestamp, ToSpan};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::agent_files::AgentFiles;
use super::agents::{FunctionCall, Functions};
use super::auth_settings::AuthSettings;
use super::data_api::{self, Filter, NewRows, Select};
use super::failures::mistake;
use super::files::{self, Wanted, Which};
use super::outside_requests::OutsideRequests;
use super::project_connections::ProjectConnections;
use super::project_database::Caller;
use super::project_jobs::{self, NewJob, Source};
use crate::models::{Project, ProjectStatus};

const FUNCTIONS: [&str; 11] = [
    "http.send",
    "db.select",
    "db.insert",
    "db.update",
    "db.delete",
    "storage.list",
    "storage.find",
    "storage.read",
    "storage.write",
    "storage.delete",
    "jobs.start",
];

/// More seconds than any job can wait.
const YEARS: i64 = 100_000_000;

pub struct ProjectFunctions {
    connections: ProjectConnections,
    outside: OutsideRequests,
}

/// What an agent sends to change rows.
#[derive(Deserialize)]
struct Change {
    table: String,
    #[serde(default)]
    filters: Vec<Filter>,
    #[serde(default)]
    row: Value,
    #[serde(default)]
    rows: Value,
    returning: Option<Vec<String>>,
}

/// What an agent sends to use a bucket. Each function takes a part of it.
#[derive(Default, Deserialize)]
#[serde(default)]
struct InBucket {
    bucket: String,
    path: String,
    prefix: String,
    after: String,
    limit: Option<u32>,
    r#type: String,
    /// As base64.
    content: String,
    replace: bool,
}

/// What an agent sends to start another agent or a job.
#[derive(Deserialize)]
struct Start {
    name: String,
    input: Value,
    at: Option<Timestamp>,
    /// In seconds.
    after: Option<u64>,
}

impl ProjectFunctions {
    pub fn new(connections: ProjectConnections) -> Self {
        Self {
            connections,
            outside: OutsideRequests::default(),
        }
    }

    async fn run(&self, call: FunctionCall<'_>) -> laravel::Result<Value> {
        let function = call.function;
        if !FUNCTIONS.contains(&function) {
            return Err(mistake(format!(
                "StacShip has no function `{function}`. Deploy the agents again with the latest `stacship` command"
            )));
        }
        // Each time, so an agent can do nothing more once its project is being deleted...
        let project = Project::find(call.project_id)
            .await?
            .ok_or_else(|| mistake("the project is gone"))?;
        if function == "http.send" {
            if project.status != ProjectStatus::Ready {
                return Err(mistake("the project isn't ready, or is being deleted"));
            }
            let request = parse(call.args, "request")?;
            let key = format!("{} {}", call.run, call.key);

            return Ok(serde_json::to_value(
                self.outside.send(project.id, &key, &request).await?,
            )?);
        }
        if function == "jobs.start" {
            return start_job(call).await;
        }
        if function.starts_with("storage.") {
            return self.use_files(&project, call).await;
        }
        let database = self.connections.open(&project)?;

        if function == "db.select" {
            let select: Select = parse(call.args, "database call")?;
            let rows = database
                .read(call.caller, async |tx| data_api::select(tx, &select).await)
                .await?;

            return Ok(serde_json::to_value(rows)?);
        }

        let change: Change = parse(call.args, "database call")?;
        let (table, returning) = (&change.table, change.returning.as_deref());
        let rows = match function {
            "db.insert" => Some(NewRows::many(change.rows.to_string().as_bytes())?),
            "db.update" => Some(NewRows::one(change.row.to_string().as_bytes())?),
            _ => None,
        };
        // If the agent reads something else the next time and takes another path, this isn't the same change...
        let key = format!("{} {function} {table}", call.key);

        let run = call.run.to_string();
        database
            .change_once(call.caller, &run, &key, async |tx| {
                let changes = match (&rows, function) {
                    (Some(rows), "db.insert") => data_api::insert(tx, table, rows, returning).await?,
                    (Some(row), _) => data_api::update(tx, table, &change.filters, row, returning).await?,
                    (None, _) => data_api::delete(tx, table, &change.filters, returning).await?,
                };

                Ok(serde_json::to_value(changes)?)
            })
            .await
    }

    async fn use_files(&self, project: &Project, call: FunctionCall<'_>) -> laravel::Result<Value> {
        let (run, caller) = (call.run.to_string(), call.caller);
        let wanted: InBucket = parse(call.args, "use of files")?;
        let (bucket, path) = (&*wanted.bucket, &*wanted.path);
        let files = AgentFiles {
            connections: &self.connections,
            project,
            caller,
            run: &run,
            key: &format!("{} {} {bucket}", call.key, call.function),
        };

        match call.function {
            "storage.list" => {
                let which = Which {
                    prefix: wanted.prefix,
                    after: wanted.after,
                    limit: wanted.limit,
                };
                let found = files::list(&self.connections, project, caller, bucket, &which).await?;

                Ok(serde_json::to_value(found)?)
            }
            "storage.find" => Ok(serde_json::to_value(files.find(bucket, path).await?)?),
            "storage.read" => Ok(json!({ "content": BASE64.encode(files.read(bucket, path).await?) })),
            "storage.write" => {
                let content = BASE64
                    .decode(wanted.content)
                    .map_err(|_| mistake("the file's content isn't valid base64"))?;
                let wanted = Wanted {
                    path: wanted.path,
                    size: i64::try_from(content.len())?,
                    r#type: wanted.r#type,
                    replace: wanted.replace,
                };

                Ok(serde_json::to_value(files.write(bucket, &wanted, content).await?)?)
            }
            _ => Ok(files.delete(bucket, path).await?.into()),
        }
    }
}

/// The same step always starts the same job, however often it runs.
async fn start_job(call: FunctionCall<'_>) -> laravel::Result<Value> {
    let run = call.run.to_string();
    let start: Start = parse(call.args, "job to start")?;
    let later = start
        .after
        // Too long a time is refused below, and not here where it would end the process...
        .map(|seconds| i64::try_from(seconds).unwrap_or(i64::MAX).min(YEARS))
        .map(|seconds| Timestamp::from(laravel::now() + seconds.seconds()));
    let (id, _) = project_jobs::enqueue(
        call.project_id,
        &NewJob {
            name: &start.name,
            input: &start.input,
            caller: call.caller,
            source: Source::Run(&run),
            run_at: later.or(start.at),
            priority: 0,
            once: Some(&format!("{run} {} {}", call.key, start.name)),
        },
    )
    .await?;

    Ok(json!({ "id": id, "name": start.name }))
}

fn parse<T: DeserializeOwned>(args: Value, what: &str) -> laravel::Result<T> {
    serde_json::from_value(args).map_err(|error| mistake(format!("this {what} isn't valid: {error}")))
}

impl Functions for ProjectFunctions {
    fn call<'a>(&'a self, call: FunctionCall<'a>) -> BoxFuture<'a, laravel::Result<Value>> {
        Box::pin(async move { self.run(call).await.map_err(data_api::answer) })
    }

    fn check<'a>(&'a self, project_id: u64, caller: &'a Caller) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            if !matches!(caller, Caller::Account(_) | Caller::Outside(_)) {
                return Ok(());
            }
            let project = Project::find(project_id)
                .await?
                .ok_or_else(|| mistake("the project is gone"))?;
            if let Caller::Outside(outside) = caller
                && !AuthSettings::of(&project)
                    .issuers
                    .iter()
                    .any(|issuer| issuer.url == outside.issuer)
            {
                return Err(mistake(
                    "the project no longer accepts users of the service that this run's user signed in at",
                ));
            }

            self.connections.open(&project)?.check(caller).await
        })
    }
}
