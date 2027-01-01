//! What the watchdog stops, and what it leaves alone. Should it fail, no attack here writes more than about 500 MB. The
//! largest ones are in `scripts/attack-test.sh`.

mod support;

use std::cell::Cell;
use std::time::{Duration, Instant};

use app::errors::ApiError;
use app::services::metering::Meter;
use app::services::project_connections::ProjectConnections;
use app::services::project_database::{Caller, ProjectDatabase};
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;
use support::Server;
use support::people::Shop;

/// An empty database takes almost 9 MB.
fn with_small_limits() -> Application {
    app::testing::configure()
        .with_env("LIMIT_DATABASE_MB", "40")
        .with_env("LIMIT_WRITTEN_MB", "200")
        .with_env("LIMIT_DATABASE_TIME", "1000")
        .with_env("PROJECT_LONG_STATEMENTS", "1")
        .create()
}

fn with_little_log() -> Application {
    app::testing::configure()
        .with_env("LIMIT_WRITTEN_MB", "100")
        .with_env("LIMIT_DATABASE_TIME", "1000")
        .create()
}

fn with_little_time() -> Application {
    app::testing::configure()
        .with_env("LIMIT_DATABASE_TIME", "0.02")
        .create()
}

fn code(error: &laravel::Error) -> String {
    match error.downcast_ref::<ApiError>() {
        Some(error) => format!("{:?}", error.code),
        None => format!("{error:?}"),
    }
}

/// How many seconds the answer says to wait.
fn wait(answer: &TestResponse) -> u64 {
    answer.headers()["retry-after"].to_str().unwrap().parse().unwrap()
}

/// Run this SQL as the table's owner, while the watchdog looks. Returns why it ended, and how long it took.
async fn attack(app: &Application, database: &ProjectDatabase, sql: &'static str) -> (String, Duration) {
    let (start, is_over) = (Instant::now(), Cell::new(false));
    let work = async {
        let done = database
            .run_as_owner(async |tx| tx.query(sql).unprepared().await.map(drop))
            .await;
        is_over.set(true);
        (done.err().as_ref().map_or_else(|| "done".into(), code), start.elapsed())
    };
    // Each look goes on to its end, as in a worker. The test's own transaction may break otherwise...
    let watched = async {
        while !is_over.get() {
            app.tick("databases:watch").await.unwrap();
        }
    };

    tokio::join!(work, watched).0
}

#[laravel::test(app = with_small_limits)]
async fn a_database_never_grows_far_beyond_its_limit(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Grows").await?;
    let database = server.connections.open(&shop.project)?;
    let size = async || -> laravel::Result<i64> {
        Ok(shop
            .text("SELECT pg_database_size(current_database())::text")
            .await?
            .parse()?)
    };
    app.tick("databases:watch").await?;

    for sql in [
        "CREATE TABLE copy AS SELECT n, repeat(md5(n::text), 30) FROM generate_series(1, 500000) n",
        "CREATE UNLOGGED TABLE copy AS SELECT n, repeat(md5(n::text), 30) FROM generate_series(1, 500000) n",
        "CREATE TEMP TABLE copy AS SELECT n, repeat(md5(n::text), 30) FROM generate_series(1, 500000) n",
        "INSERT INTO posts (body) SELECT repeat(md5(n::text), 30) FROM generate_series(1, 500000) n",
        // Whoever wants to go on in spite of it can't notice...
        "DO $$ BEGIN FOR i IN 1..2 LOOP BEGIN INSERT INTO posts (body) SELECT repeat(md5(n::text), 30) FROM generate_series(1, 500000) n;
            EXCEPTION WHEN OTHERS OR query_canceled THEN NULL; END; END LOOP; END $$",
    ] {
        let (why, took) = attack(&app, &database, sql).await;
        assert_eq!(why, "DatabaseFull", "{sql}");
        assert!(took < Duration::from_secs(10), "{took:?} {sql}");
    }

    // Another connection that ends soon after has nothing to do with it...
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let (why, _) = attack(&app, &database, "SELECT pg_terminate_backend(pg_backend_pid())").await;
    assert_ne!(why, "DatabaseFull");

    // The space of what was stopped comes back by itself, and then there is room again...
    app.travel(5.seconds());
    app.tick("databases:clean").await?;
    assert!(size().await? < 15_000_000, "{}", size().await?);
    assert_eq!(shop.text("SELECT count(*)::text FROM posts").await?, "0");
    database
        .run(&Caller::Service, async |tx| {
            tx.query("INSERT INTO posts (body) VALUES ('small')")
                .unprepared()
                .await
                .map(drop)
        })
        .await?;

    server.remove().await
}

#[laravel::test(app = with_little_log)]
async fn a_project_that_changes_the_same_rows_all_day_is_stopped(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Writes").await?;
    let database = server.connections.open(&shop.project)?;
    let written = async || {
        db::query!("SELECT coalesce(sum(written), 0)::bigint FROM project_days WHERE project_id = {shop.project.id}")
            .scalar::<i64>()
            .await
            .map(Option::unwrap_or_default)
    };
    shop.sql("INSERT INTO posts (body) SELECT repeat(md5(n::text), 300) FROM generate_series(1, 100) n")
        .await?;
    app.tick("databases:watch").await?;

    // One statement that never ends, and hardly grows...
    let (why, took) = attack(
        &app,
        &database,
        "CREATE TABLE again (body text);
         DO $$ BEGIN FOR i IN 1..150 LOOP
             INSERT INTO again SELECT repeat(md5(n::text), 30) FROM generate_series(1, 5000) n; TRUNCATE again;
         END LOOP; END $$",
    )
    .await;
    assert_eq!(why, "RateLimited", "after {took:?}");
    app.tick("databases:watch").await?;
    app.tick("usage:save").await?;
    assert!(
        (20_000_000..800_000_000).contains(&written().await?),
        "{}",
        written().await?
    );

    // Once it's too much, nothing can be changed until the next day, and everything can be read...
    let today = laravel::time::today();
    db::query!(
        "INSERT INTO project_days (project_id, day, written) VALUES ({shop.project.id}, {today}, 100000001)
         ON CONFLICT (project_id, day) DO UPDATE SET written = excluded.written"
    )
    .insert()
    .await?;
    app.swap(Meter::default());
    let change = database
        .run(&Caller::Service, async |tx| {
            tx.query("DELETE FROM posts").unprepared().await.map(drop)
        })
        .await
        .unwrap_err();
    assert_eq!(code(&change), "RateLimited");
    let answer = shop
        .ask("delete", "/data/posts?body=eq.a", &shop.secret, None, json!({}))
        .await;
    answer.assert_status(429);
    assert!((1..=86_400).contains(&wait(&answer)));
    let rows = database
        .read(&Caller::Service, async |tx| {
            tx.query("SELECT count(*) FROM posts").scalar::<i64>().await
        })
        .await?;
    assert_eq!(rows, Some(100));
    app.travel(24.hours());
    app.swap(Meter::default());
    database
        .run(&Caller::Service, async |tx| {
            tx.query("DELETE FROM posts").unprepared().await.map(drop)
        })
        .await?;

    server.remove().await
}

#[laravel::test(app = with_small_limits)]
async fn only_one_can_compute_for_long(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let greedy = Shop::new(&app, &mut server, "Greedy").await?;
    let quiet = Shop::new(&app, &mut server, "Quiet").await?;
    let compute = async |shop: &Shop<'_>, rows: u32| {
        let sql = format!("SELECT count(md5(n::text)) FROM generate_series(1, {rows}) n");
        server
            .connections
            .open(&shop.project)?
            .read(&Caller::Service, async |tx| {
                tx.query(laravel::db::AssertSqlSafe(sql)).select_one().await.map(drop)
            })
            .await
    };
    app.tick("databases:watch").await?;
    let watching = async {
        loop {
            app.tick("databases:watch").await.unwrap();
        }
    };

    // The one that computed the most before has to stop, and the other one can end...
    let both = async {
        tokio::join!(compute(&greedy, 40_000_000), compute(&greedy, 40_000_000), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            compute(&quiet, 6_000_000).await
        })
    };
    let (first, second, other) = tokio::select! {
        done = both => done,
        () = watching => unreachable!(),
    };
    for stopped in [first, second] {
        assert_eq!(code(&stopped.unwrap_err()), "ProjectBusy");
    }
    other?;

    server.remove().await
}

#[laravel::test(app = with_little_time)]
async fn slow_queries_use_up_a_share_of_the_time(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let slow = Shop::new(&app, &mut server, "Slow").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let sleep = async |shop: &Shop<'_>| {
        server
            .connections
            .open(&shop.project)?
            .read(&Caller::Service, async |tx| {
                tx.query("SELECT pg_sleep(1)").select_one().await.map(drop)
            })
            .await
    };
    // A minute's worth is 1.2 seconds...
    let mut refused = None;
    for _ in 0..3 {
        refused = refused.or(sleep(&slow).await.err());
    }
    let refused = refused.expect("three seconds are too long");
    assert_eq!(code(&refused), "RateLimited");
    let answer = slow.ask("get", "/data/posts", &slow.secret, None, json!({})).await;
    answer.assert_status(429);
    assert!((10..120).contains(&wait(&answer)));
    sleep(&other).await?;

    server.remove().await
}

#[laravel::test(app = with_small_limits)]
async fn nobody_takes_all_locks_of_the_server(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Locks").await?;
    let database = server.connections.open(&shop.project)?;
    app.tick("databases:watch").await?;

    let few = "SELECT count(pg_advisory_xact_lock(n)) FROM generate_series(1, 500) n; SELECT pg_sleep(1)";
    assert_eq!(attack(&app, &database, few).await.0, "done");
    // Less than there are, so that other tests don't notice...
    let many = "SELECT count(pg_advisory_lock(n)) FROM generate_series(1, 2000) n; SELECT pg_sleep(8)";
    let (why, took) = attack(&app, &database, many).await;
    assert_eq!(why, "RefusedByDatabase");
    assert!(took < Duration::from_secs(4), "{took:?}");

    server.remove().await
}

#[laravel::test]
async fn sql_cannot_fill_what_all_projects_share(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shared").await?;
    let closed = async |database: ProjectDatabase| -> laravel::Result<()> {
        for sql in [
            "SET temp_file_limit = -1",
            "SET log_min_messages = debug",
            "SET log_min_error_statement = error",
            "SELECT pg_logical_emit_message(false, 'x', 'y')",
        ] {
            let refused = database
                .run_as_owner(async |tx| tx.query(sql).unprepared().await.map(drop))
                .await;
            assert!(refused.unwrap_err().to_string().contains("permission denied"), "{sql}");
        }
        let limit = database
            .run(&Caller::Service, async |tx| {
                tx.query("SELECT current_setting('temp_file_limit')")
                    .scalar::<String>()
                    .await
            })
            .await?;
        assert_eq!(limit.as_deref(), Some("1GB"));
        Ok(())
    };
    closed(server.connections.open(&shop.project)?).await?;

    // Projects from before get the same...
    let name = &shop.project.reference;
    for role in ["login", "sql", "auth"].map(|kind| format!("{name}_{kind}")) {
        shop.sql(&format!("ALTER ROLE {role} RESET ALL")).await?;
    }
    shop.sql("GRANT EXECUTE ON FUNCTION pg_logical_emit_message(boolean, text, text, boolean) TO PUBLIC")
        .await?;
    app::services::projects::set_schema_version(shop.project.id, 6).await?;
    app.command("projects:upgrade").await.assert_successful();
    let connections = laravel::resolve::<ProjectConnections>().await?;
    closed(connections.open(&shop.project)?).await?;

    server.remove().await
}
