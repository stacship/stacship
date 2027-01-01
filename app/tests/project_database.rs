//! Each test provisions real databases on the server in DATABASE_URL and removes them afterward.

mod support;

use app::services::data_api::{self, Direction, Filter, NewRows, Operator, RequestError, Select};
use app::services::project_database::{Caller, ProjectDatabase};
use laravel::db::AssertSqlSafe;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::Server;

fn user(id: &str) -> Caller {
    Caller::User(json!({ "sub": id }))
}

async fn bodies(database: &ProjectDatabase, caller: &Caller) -> laravel::Result<Vec<Value>> {
    let request = Select {
        table: "notes".into(),
        order: vec![("id".into(), Direction::Asc)],
        ..Select::default()
    };
    let rows: Vec<Value> = support::rows(
        database
            .read(caller, async |tx| data_api::select(tx, &request).await)
            .await?,
    );

    Ok(rows.into_iter().map(|row| row["body"].clone()).collect())
}

#[laravel::test]
async fn each_caller_sees_only_their_rows(_app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let database = server.project().await?;

    // One pooled connection serves all of these, so a leaked role or claim would show up...
    assert_eq!(bodies(&database, &user("a")).await?, ["first", "second"]);
    assert_eq!(bodies(&database, &Caller::Anonymous).await?, [""; 0]);
    assert_eq!(bodies(&database, &Caller::Service).await?, ["first", "second", "other"]);
    assert_eq!(bodies(&database, &user("b")).await?, ["other"]);
    assert_eq!(bodies(&database, &Caller::Anonymous).await?, [""; 0]);

    // Also after a transaction that failed...
    let failed = database
        .run(&Caller::Service, async |_| Err::<(), _>(laravel::Error::msg("stop")))
        .await;
    assert!(failed.is_err());
    assert_eq!(bodies(&database, &Caller::Anonymous).await?, [""; 0]);

    let forged = json!({ "user_id": "b", "body": "forged" });
    let insert = database
        .run(&user("a"), async |tx| {
            data_api::insert(tx, "notes", &NewRows::many(forged.to_string().as_bytes())?, None).await
        })
        .await;
    assert!(insert.unwrap_err().to_string().contains("row-level security"));

    server.remove().await
}

#[laravel::test]
async fn new_tables_are_closed_until_a_policy_opens_them(_app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let database = server.project().await?;

    let secured: Option<bool> = database
        .run_as_owner(async |tx| {
            tx.query("SELECT relrowsecurity FROM pg_class WHERE relname = 'no_policy'")
                .scalar()
                .await
        })
        .await?;
    assert_eq!(secured, Some(true));

    server.remove().await
}

#[laravel::test]
async fn one_project_cannot_reach_another(_app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    server.project().await?;
    server.project().await?;
    let (first, second) = (&server.projects[0], &server.projects[1]);

    let trespass = server.login(first, second)?.query("SELECT 1").scalar::<i32>().await;
    let error = format!("{:#}", trespass.unwrap_err());
    assert!(error.contains("permission denied for database"), "{error}");

    let borrowed_role = server
        .login(first, first)?
        .query(AssertSqlSafe(format!("SET ROLE {}", second.service())))
        .unprepared()
        .await;
    let error = format!("{:#}", borrowed_role.map(drop).unwrap_err());
    assert!(error.contains("permission denied to set role"), "{error}");

    server.remove().await
}

#[laravel::test]
async fn names_known_only_at_run_time_are_checked_and_values_are_bound(_app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let database = server.project().await?;

    let request = Select {
        table: "notes".into(),
        columns: vec!["body".into(), "odd \"name".into()],
        filters: vec![
            Filter("stars".into(), Operator::Gte, json!(3)),
            Filter("user_id".into(), Operator::Eq, json!("a")),
        ],
        ..Select::default()
    };
    let rows = database
        .run(&Caller::Service, async |tx| data_api::select(tx, &request).await)
        .await?;
    assert_eq!(support::rows(rows), [json!({ "body": "second", "odd \"name": null })]);

    let hostile = json!({ "user_id": "c", "body": "'); DROP TABLE notes; --" });
    let added = database
        .run(&Caller::Service, async |tx| {
            data_api::insert(tx, "notes", &NewRows::many(hostile.to_string().as_bytes())?, Some(&[])).await
        })
        .await?;
    let added: Vec<Value> = serde_json::from_str(added.data.unwrap().get())?;
    assert_eq!(added[0]["body"], hostile["body"]);

    for table in ["notes; DROP TABLE notes", "pg_authid", "missing"] {
        let request = Select {
            table: table.into(),
            ..Select::default()
        };
        let error = database
            .run(&Caller::Service, async |tx| data_api::select(tx, &request).await)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("There is no table"), "{error}");
    }
    let request = Select {
        table: "notes".into(),
        columns: vec!["body\" FROM notes --".into()],
        ..Select::default()
    };
    let error = database
        .run(&Caller::Service, async |tx| data_api::select(tx, &request).await)
        .await
        .unwrap_err();
    let fix = error.downcast_ref::<RequestError>().unwrap().fix();
    assert!(fix.starts_with("Use one of its columns: id, user_id"), "{fix}");

    server.remove().await
}

#[laravel::test]
async fn nested_access_is_refused(_app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let database = server.project().await?;

    let nested = database
        .run(&Caller::Anonymous, async |_| {
            database.run(&Caller::Service, async |_| Ok(())).await
        })
        .await;
    assert!(nested.unwrap_err().to_string().contains("can't be nested"));

    server.remove().await
}

#[laravel::test]
async fn a_project_cannot_open_stacships_own_databases(_app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    server.project().await?;

    for database in [server.control_database.as_str(), "postgres", "template1"] {
        let connection = server.login_to(&server.projects[0], database)?;
        let error = connection.query("SELECT 1").scalar::<i32>().await.unwrap_err();
        assert!(
            format!("{error:#}").contains("permission denied for database"),
            "{database}: {error:#}"
        );
    }

    server.remove().await
}
