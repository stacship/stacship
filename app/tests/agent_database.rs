//! Agents use a project's database through the Data API. Run `scripts/build-example-agent.sh` first.

mod support;

use std::sync::Arc;

use app::models::{Project, User};
use app::services::agent_functions::ProjectFunctions;
use app::services::agents::{Agents, FunctionCall, Functions};
use app::services::data_api::{self, Filter, Operator, Select};
use app::services::project_database::{Caller, ProjectDatabase};
use app::services::secrets;
use app::services::secrets::Use;
use app::workflows::{Decision, RunAgent, approval_token};
use laravel::ai::{self, Reply};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow::RunId;
use serde_json::{Value, json};
use support::Server;

const WASM: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../examples/proof-agent/target/wasm32-unknown-unknown/release/proof_agent.wasm"
);

/// A project with the example agents, and with the functions that customers' agents get.
async fn install(app: &Application, server: &mut Server, sql: &'static str) -> laravel::Result<(u64, ProjectDatabase)> {
    let owner = User::factory().create().await?;
    let (_, project) = server.dashboard_project(app, &owner, "Shop").await?;
    let agents = Agents::new(Arc::new(ProjectFunctions::new(server.connections.clone())))?;
    let wasm = std::fs::read(WASM).expect("run scripts/build-example-agent.sh first");
    agents.add(project.id, 1, &wasm)?;
    app.swap(agents);
    let database = server.connections.open(&project)?;
    database
        .run_as_owner(async |tx| {
            tx.query(sql).unprepared().await?;
            Ok(())
        })
        .await?;

    Ok((project.id, database))
}

fn agent(project_id: u64, caller: Caller, name: &str, input: Value) -> RunAgent {
    RunAgent {
        project_id,
        version_id: 1,
        agent: name.into(),
        caller,
        skips_policies: false,
        input,
    }
}

const NOTES: &str = "CREATE TABLE notes (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
        user_id text, body text NOT NULL, stars int DEFAULT 0);
    CREATE POLICY own ON notes TO PUBLIC USING (user_id = auth.user_id()) WITH CHECK (user_id = auth.user_id());
    INSERT INTO notes (user_id, body, stars) VALUES ('a', 'first', 1), ('a', 'second', 5), ('b', 'other', 3)";

#[laravel::test]
async fn an_agent_reaches_only_what_its_caller_may_reach(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, _) = install(&app, &mut server, NOTES).await?;
    let run = |caller| agent(project, caller, "proof", json!({ "mode": "database" }));

    // The agent starts with note 1, which belongs to `a`...
    app.workflow(run(Caller::User(json!({ "sub": "a" }))))
        .await
        .assert_completed_with(json!([
            { "body": "first" },
            2,
            [{ "body": "new 1", "stars": 4 }],
            [{ "body": "new 1" }, { "body": "new 2" }],
            2,
            2,
            null
        ]));

    app.workflow(run(Caller::User(json!({ "sub": "b" }))))
        .await
        .assert_failed_with("this run may not read it");

    server.remove().await
}

/// Like a worker that stopped right after the change. `scripts/crash-test.sh write` really stops one.
#[laravel::test]
async fn a_change_that_comes_again_gets_the_first_answer(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, database) = install(&app, &mut server, NOTES).await?;
    let functions = ProjectFunctions::new(server.connections.clone());
    let run: RunId = "01942000-0000-7000-8000-000000000001".parse()?;
    let caller = Caller::User(json!({ "sub": "a" }));
    let call = async |key: &str, function: &str, args: Value| {
        let call = FunctionCall {
            project_id: project,
            caller: &caller,
            run,
            key: key.into(),
            function,
            args,
        };
        functions.call(call).await
    };
    let insert = |body: &str| {
        let row = json!({ "user_id": "a", "body": body });
        json!({ "table": "notes", "rows": row, "returning": ["id", "body"] })
    };

    let first = call("save call 1", "db.insert", insert("new")).await?;
    assert_eq!(first["data"], json!([{ "id": 4, "body": "new" }]));
    assert_eq!(call("save call 1", "db.insert", insert("new")).await?, first);
    // Another call is another change, and so is one that didn't work...
    assert_eq!(
        call("save call 2", "db.insert", insert("new")).await?["data"][0]["id"],
        5
    );
    let foreign = json!({ "table": "notes", "rows": { "user_id": "b", "body": "x" } });
    for _ in 0..2 {
        let refused = call("save call 3", "db.insert", foreign.clone()).await.unwrap_err();
        assert!(refused.to_string().contains("row-level security"), "{refused}");
    }

    // Two workers with the same call at once make one change...
    let (one, two) = tokio::join!(
        call("save call 4", "db.insert", insert("both")),
        call("save call 4", "db.insert", insert("both"))
    );
    assert_eq!(one?, two?);
    let both = Select {
        table: "notes".into(),
        filters: vec![Filter("body".into(), Operator::Eq, json!("both"))],
        ..Select::default()
    };
    let rows = database
        .run(&Caller::Service, async |tx| data_api::select(tx, &both).await)
        .await?;
    assert_eq!(support::rows(rows).len(), 1);

    // Nobody but StacShip can see or change what was saved...
    for caller in [Caller::Anonymous, caller.clone(), Caller::Service] {
        let peek = database
            .run(&caller, async |tx| {
                tx.query("SELECT * FROM stacship.agent_writes").select().await
            })
            .await;
        assert!(peek.unwrap_err().to_string().contains("permission denied"));
    }

    server.remove().await
}

#[laravel::test]
async fn only_problems_that_pass_are_tried_again(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (project, database) = install(&app, &mut server, "SELECT 1").await?;
    let input = json!({ "mode": "database" });

    // There is no table `notes`, so trying again can't help...
    app.workflow(agent(project, Caller::Service, "proof", input.clone()))
        .await
        .assert_failed_with("There is no table `notes`");

    database
        .run_as_owner(async |tx| {
            tx.query(NOTES).unprepared().await?;
            Ok(())
        })
        .await?;
    // Someone else is changing the table for longer than a query waits...
    let owner = async {
        database
            .run_as_owner(async |tx| {
                tx.query("LOCK TABLE notes").unprepared().await?;
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                Ok(())
            })
            .await
    };
    let (run, locked) = tokio::join!(app.workflow(agent(project, Caller::Service, "proof", input)), owner);
    locked?;
    run.assert_retrying("load");
    app.travel(10.seconds());
    run.advance().await.assert_step_ran("load");

    server.remove().await
}

/// The example in the documentation of the `stacship` crate, from start to finish.
#[laravel::test]
async fn a_menu_is_improved_and_saved_after_a_person_approves(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let menus = "CREATE TABLE menus (id int PRIMARY KEY, title text, description text);
        INSERT INTO menus VALUES (1, 'Lunch', 'food'), (2, 'Dinner', 'food')";
    let (project, database) = install(&app, &mut server, menus).await?;
    let shop = Project::find_or_fail(project).await?;
    secrets::set(&shop, "ANTHROPIC_API_KEY", "model-key-for-tests", Use::Name).await?;
    let edit = json!({ "title": "Lunch", "description": "Fresh every day." });
    let _fake = ai::fake()
        .script::<ai::AnonymousAgent<String>>([Reply::text(edit.to_string())])
        .prevent_stray_prompts();
    let menus = async || {
        let all = Select {
            table: "menus".into(),
            ..Select::default()
        };
        let rows = database
            .run(&Caller::Service, async |tx| data_api::select(tx, &all).await)
            .await?;
        laravel::Result::<Value>::Ok(json!(support::rows(rows)))
    };

    let run = app
        .workflow(agent(project, Caller::Service, "menu_editor", json!({ "menu_id": 1 })))
        .await;
    assert_eq!(menus().await?[0]["description"], "food");
    let token = approval_token(run.id(), "publish");

    run.resume(&token, Decision::Approved).await.assert_completed_with(edit);
    assert_eq!(
        menus().await?,
        json!([
            { "id": 1, "title": "Lunch", "description": "Fresh every day." },
            { "id": 2, "title": "Dinner", "description": "food" }
        ])
    );

    server.remove().await
}
