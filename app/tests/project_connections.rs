//! A project's database can be opened while the app runs, from everywhere the app does work.

mod support;

use std::sync::Mutex;

use app::services::data_api::{self, Select};
use app::services::project_database::{Caller, ProjectDatabase};
use laravel::container::Inject;
use laravel::queue::{Queueable, job};
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::Server;

/// The project's `notes` as user `b`, who owns one of the three.
async fn notes(database: &ProjectDatabase) -> laravel::Result<Vec<Value>> {
    let request = Select {
        table: "notes".into(),
        columns: vec!["body".into()],
        ..Select::default()
    };
    let caller = Caller::User(json!({ "sub": "b" }));

    database
        .run(&caller, async |tx| data_api::select(tx, &request).await)
        .await
        .map(support::rows)
}

async fn show(database: Inject<ProjectDatabase>) -> laravel::Result<String> {
    Ok(json!(notes(&database).await?).to_string())
}

fn app_with_notes_route() -> Application {
    app::testing::configure()
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/proof/notes", show);
            });
        })
        .create()
}

#[laravel::test(app = app_with_notes_route)]
async fn a_request_reaches_the_project(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let database = server.project().await?;
    app.swap(database);

    for _ in 0..3 {
        app.get("/proof/notes")
            .await
            .assert_ok()
            .assert_see("other")
            .assert_dont_see("first");
    }

    server.remove().await
}

#[derive(Default)]
struct Seen(Mutex<Vec<Value>>);

#[derive(Queueable)]
struct ReadNotes;

#[job]
impl ReadNotes {
    async fn handle(self, database: Inject<ProjectDatabase>, seen: Inject<Seen>) -> laravel::Result<()> {
        *seen.0.lock().unwrap() = notes(&database).await?;

        Ok(())
    }
}

#[laravel::test]
async fn a_queued_job_reaches_the_project(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let database = server.project().await?;
    app.swap(database);
    let seen = app.swap(Seen::default());

    ReadNotes.dispatch().await?;
    assert_eq!(*seen.0.lock().unwrap(), [json!({ "body": "other" })]);

    server.remove().await
}
