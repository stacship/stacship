//! Tries out what jobs and live updates depend on: the outbox, crashes, live updates and the queue of jobs.
//! `scripts/prove-changes.sh` runs it.

mod changes;
mod jobs;
mod live;
mod load;

use std::process::ExitCode;

use app::config::projects::Projects;
use app::models::{Project, ProjectStatus, User};
use app::services::project_connections::ProjectConnections;
use app::services::project_database::{Caller, ProjectDatabase};
use app::services::provisioning::{ProjectRef, ProjectServer, SCHEMA_VERSION, with_database};
use app::services::teams;
use laravel::config::database::ConnectionConfig;
use laravel::console::Console;
use laravel::db::{self, AssertSqlSafe, DatabaseManager};
use laravel::model::create;
use laravel::prelude::*;
use serde_json::{Value, json};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

pub fn user(id: &str) -> Caller {
    Caller::User(json!({ "sub": id, "role": "authenticated" }))
}

pub async fn open(project_id: u64) -> laravel::Result<ProjectDatabase> {
    let connections = laravel::resolve::<ProjectConnections>().await?;

    connections.open(&Project::find_or_fail(project_id).await?)
}

/// Create a project with the outbox, and the tables that the proof needs in the control database.
#[laravel::console::command("proof:setup")]
async fn set_up(console: &mut Console) -> laravel::Result<()> {
    db::query!(
        "CREATE TABLE proof_notes (id bigserial PRIMARY KEY, project_id bigint, xid text, caller text, created_at timestamptz DEFAULT now());
         CREATE TABLE proof_jobs (id bigserial PRIMARY KEY, project_id bigint NOT NULL, name text NOT NULL, input text,
             source uuid UNIQUE, caller text, status text NOT NULL DEFAULT 'queued', priority int NOT NULL DEFAULT 0,
             attempts int NOT NULL DEFAULT 0, run_at timestamptz NOT NULL DEFAULT now(), lease_until timestamptz,
             created_at timestamptz NOT NULL DEFAULT clock_timestamp(), started_at timestamptz, finished_at timestamptz);
         CREATE INDEX proof_jobs_due ON proof_jobs (project_id, priority DESC, run_at) WHERE status = 'queued';
         CREATE INDEX proof_jobs_running ON proof_jobs (project_id) WHERE status = 'running';
         CREATE TABLE proof_attempts (id bigserial PRIMARY KEY, job_id bigint, started_at timestamptz, finished_at timestamptz);
         CREATE TABLE proof_feed (id bigserial PRIMARY KEY, project_id bigint, source text, keys text, created_at timestamptz DEFAULT now())"
    )
    .unprepared()
    .await?;

    let team = teams::create(&User::factory().create().await?, "Proof").await?;
    let reference = format!("p_changes_{}", std::process::id());
    let project = create!(Project {
        team: &team,
        name: "Changes",
        reference: reference.clone(),
        status: ProjectStatus::Ready,
        database_password: "proof",
        schema_version: SCHEMA_VERSION,
    })
    .await?;
    let server = laravel::resolve::<ProjectServer>().await?;
    let name = ProjectRef::new(&reference)?;
    server.create_roles(&name, "proof").await?;
    server.create_database(&name).await?;
    server.change_schema(&name, 0, SCHEMA_VERSION).await?;

    let url = laravel::config().section::<Projects>().control_url.clone();
    let databases = laravel::resolve::<DatabaseManager>().await?;
    let inside = databases.connect(ConnectionConfig::new(with_database(&url, &reference)?).max_connections(1))?;
    let outbox = include_str!("outbox.sql").replace("PROJECT", &reference);
    inside.query(AssertSqlSafe(outbox)).unprepared().await?;
    inside
        .query(AssertSqlSafe(format!(
            "GRANT EXECUTE ON FUNCTION proof_work.record(), proof_work.record_all() TO \"{reference}_owner\""
        )))
        .unprepared()
        .await?;
    inside.close().await;

    open(project.id)
        .await?
        .run_as_owner(async |tx| {
            tx.query(
                "CREATE TABLE plain (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), owner text, body text);
                 CREATE TABLE photos (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), owner text, body text);
                 CREATE TABLE messages (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), owner text, body text);
                 CREATE POLICY own ON plain USING (owner = auth.user_id()) WITH CHECK (owner = auth.user_id());
                 CREATE POLICY own ON photos USING (owner = auth.user_id()) WITH CHECK (owner = auth.user_id());
                 CREATE POLICY own ON messages USING (owner = auth.user_id()) WITH CHECK (owner = auth.user_id());
                 CREATE TRIGGER tag AFTER INSERT ON photos FOR EACH ROW EXECUTE FUNCTION proof_work.record('tag-photo', 'id');
                 CREATE TRIGGER live_insert AFTER INSERT ON messages REFERENCING NEW TABLE AS changed
                     FOR EACH STATEMENT EXECUTE FUNCTION proof_work.record_all('id');
                 CREATE TRIGGER live_update AFTER UPDATE ON messages REFERENCING NEW TABLE AS changed
                     FOR EACH STATEMENT EXECUTE FUNCTION proof_work.record_all('id');
                 CREATE TRIGGER live_delete AFTER DELETE ON messages REFERENCING OLD TABLE AS changed
                     FOR EACH STATEMENT EXECUTE FUNCTION proof_work.record_all('id');",
            )
            .unprepared()
            .await?;

            Ok(())
        })
        .await?;
    console.line(reference);

    Ok(())
}

/// Remove what `proof:setup` made outside the control database.
#[laravel::console::command("proof:remove")]
async fn remove() -> laravel::Result<()> {
    let server = laravel::resolve::<ProjectServer>().await?;
    for project in Project::query().get().await? {
        let name = ProjectRef::new(&project.reference)?;
        server.drop_database(&name).await?;
        server.drop_roles(&name).await?;
    }

    Ok(())
}

/// Save a message as `user`, as the Data API would.
async fn send(Params(from): Params<String>, request: Request) -> laravel::Result<String> {
    let body: Value = request.json()?;
    let text = body["body"].as_str().unwrap_or_default().to_owned();
    let database = open(1).await?;
    changes::change(&database, 1, &user(&from), async |tx| {
        tx.query("INSERT INTO messages (owner, body) VALUES ($1, $2)")
            .bind(from.as_str())
            .bind(text.as_str())
            .insert()
            .await?;

        Ok(())
    })
    .await?;

    Ok("saved".into())
}

/// An ordinary request that has nothing to do with live updates.
async fn read(Params(from): Params<String>) -> laravel::Result<String> {
    let count = open(1)
        .await?
        .read(&user(&from), async |tx| {
            tx.query("SELECT count(*) FROM plain WHERE id = '00000000-0000-0000-0000-000000000000'")
                .scalar::<i64>()
                .await
        })
        .await?;

    Ok(count.unwrap_or_default().to_string())
}

/// The customer's server, which jobs are sent to. It takes as many milliseconds as the job says.
async fn work(Params(time): Params<u64>) -> &'static str {
    tokio::time::sleep(std::time::Duration::from_millis(time)).await;

    "done"
}

fn main() -> ExitCode {
    app::configure()
        .with_commands(|commands, _| {
            commands.add::<set_up>();
            commands.add::<remove>();
            commands.add::<changes::Write>();
            commands.add::<changes::recover>();
            commands.add::<changes::cost>();
            commands.add::<load::Watch>();
            commands.add::<jobs::Deliver>();
        })
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/proof/messages/{from}", send);
                route.get("/proof/plain/{from}", read);
                route.get("/proof/live/{who}", live::watch);
                route.post("/proof/work/{time}", work);
            });
        })
        .run()
}
