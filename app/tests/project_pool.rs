//! Connections to projects open when needed, close when idle and are shared fairly.

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use app::http::guards::ApiKeys;
use app::models::{ApiKey, KeyKind, Project, ProjectStatus, Scope, User};
use app::services::project_connections::{Limits, ProjectConnections};
use app::services::project_database::{Caller, ProjectDatabase};
use app::services::provisioning::ProjectRef;
use app::services::{api_keys, projects, teams};
use app::workflows::ProvisionProject;
use futures_util::future::{join_all, try_join_all};
use laravel::auth::Authenticate;
use laravel::testing::prelude::*;
use laravel::workflow;
use support::Server;

const LONG: Duration = Duration::from_secs(60);

fn limits(total: usize, per_project: usize) -> Limits {
    Limits {
        total,
        per_project,
        idle: LONG,
        wait: Duration::from_secs(5),
    }
}

/// The server process behind the connection that served the query.
async fn process(database: &ProjectDatabase) -> laravel::Result<i32> {
    let id = database
        .run(&Caller::Anonymous, async |tx| {
            tx.query("SELECT pg_backend_pid()").scalar::<i32>().await
        })
        .await?;

    Ok(id.unwrap())
}

async fn sleep(database: &ProjectDatabase, seconds: f64) -> laravel::Result<()> {
    database
        .run(&Caller::Anonymous, async |tx| {
            tx.query("SELECT pg_sleep($1)::text").bind(seconds).select_one().await?;

            Ok(())
        })
        .await
}

/// Wait for the server to notice that connections closed.
async fn settles_at(server: &Server, expected: i64) -> laravel::Result<()> {
    let started = Instant::now();
    loop {
        let open = server.open_to_projects().await?;
        if open == expected {
            return Ok(());
        }
        assert!(started.elapsed() < Duration::from_secs(5), "{open} are open");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[laravel::test]
async fn a_connection_is_reused_and_closes_when_idle(_app: Application) -> laravel::Result<()> {
    let mut server = Server::with_limits(Limits {
        idle: Duration::from_millis(400),
        ..limits(4, 4)
    })
    .await?;
    let database = server.project().await?;
    settles_at(&server, 0).await?;

    let first = process(&database).await?;
    assert_eq!(process(&database).await?, first);
    assert_eq!(server.open_to_projects().await?, 1);

    settles_at(&server, 0).await?;
    assert_eq!(server.connections.open_count(), 0);

    // The same handle opens it again...
    assert_ne!(process(&database).await?, first);
    settles_at(&server, 0).await?;

    server.remove().await
}

#[laravel::test]
async fn many_projects_stay_within_the_limit(_app: Application) -> laravel::Result<()> {
    let mut server = Server::with_limits(limits(3, 2)).await?;
    let mut databases = Vec::new();
    for _ in 0..5 {
        databases.push(server.project().await?);
    }

    let work = try_join_all((0..60).map(|index| sleep(&databases[index % 5], 0.01)));
    let watch = async {
        let mut most = 0;
        for _ in 0..15 {
            most = most.max(server.open_to_projects().await?);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, laravel::Error>(most)
    };
    let (done, most) = tokio::join!(work, watch);
    done?;
    // Postgres lists a closed connection for a moment longer, so one more can show up...
    let most = most?;
    assert!((1..=4).contains(&most), "{most} were open");
    assert_eq!(server.connections.open_count(), 3);
    settles_at(&server, 3).await?;

    server.remove().await
}

#[laravel::test]
async fn a_busy_project_leaves_room_for_others(_app: Application) -> laravel::Result<()> {
    let mut server = Server::with_limits(Limits {
        wait: Duration::from_millis(500),
        ..limits(3, 2)
    })
    .await?;
    let (busy, quiet) = (server.project().await?, server.project().await?);

    let flood = join_all((0..10).map(|_| sleep(&busy, 1.0)));
    let other = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let started = Instant::now();
        process(&quiet).await?;
        Ok::<_, laravel::Error>(started.elapsed())
    };
    let (flood, waited) = tokio::join!(flood, other);
    assert!(waited? < Duration::from_millis(400));

    let refused: Vec<_> = flood.into_iter().filter_map(Result::err).collect();
    assert_eq!(refused.len(), 8);
    assert!(refused[0].to_string().contains("too many queries"), "{}", refused[0]);

    // Everything given up on was given back...
    process(&busy).await?;
    process(&quiet).await?;

    server.remove().await
}

#[laravel::test]
async fn an_abandoned_request_gives_its_connection_back(_app: Application) -> laravel::Result<()> {
    let mut server = Server::with_limits(limits(1, 1)).await?;
    let database = server.project().await?;

    for _ in 0..3 {
        let abandoned = tokio::time::timeout(Duration::from_millis(50), sleep(&database, 0.3)).await;
        assert!(abandoned.is_err());
    }
    process(&database).await?;
    assert_eq!(server.connections.open_count(), 1);

    server.remove().await
}

#[laravel::test]
async fn settings_made_by_the_customers_sql_reach_nobody_else(_app: Application) -> laravel::Result<()> {
    let mut server = Server::with_limits(limits(1, 1)).await?;
    let database = server.project().await?;

    database
        .run_as_owner(async |tx| {
            tx.query("SET search_path = pg_catalog").unprepared().await?;

            Ok(())
        })
        .await?;
    let path = database
        .run(&Caller::Anonymous, async |tx| {
            tx.query("SHOW search_path").scalar::<String>().await
        })
        .await?;
    assert_eq!(path.as_deref(), Some("\"$user\", public"));

    server.remove().await
}

#[laravel::test]
async fn postgres_stops_a_query_whose_caller_has_gone(_app: Application) -> laravel::Result<()> {
    let mut server = Server::with_limits(limits(1, 1)).await?;
    let database = server.project().await?;

    let abandoned = tokio::time::timeout(
        Duration::from_millis(300),
        database.run_as_owner(async |tx| {
            tx.query("SELECT pg_sleep(30)").unprepared().await?;

            Ok(())
        }),
    )
    .await;
    assert!(abandoned.is_err());
    settles_at(&server, 0).await?;

    server.remove().await
}

/// What the key's project has in its table, read the way the Data API will.
async fn show(key: Authenticated<ApiKey>, connections: Inject<ProjectConnections>) -> laravel::Result<String> {
    let project = Project::find_or_fail(key.project_id).await?;
    let body = connections
        .open(&project)?
        .run(&Caller::Service, async |tx| {
            tx.query("SELECT body || ' in ' || current_database() FROM menus")
                .scalar::<String>()
                .await
        })
        .await?;

    Ok(body.unwrap())
}

fn app_with_a_data_route() -> Application {
    app::testing::configure()
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.middleware(Authenticate::via::<ApiKeys>()).group(|route| {
                    route.get("/proof/menus", show);
                });
            });
        })
        .create()
}

#[laravel::test(app = app_with_a_data_route)]
async fn requests_for_different_projects_never_mix(app: Application) -> laravel::Result<()> {
    // One connection for three projects, so each request takes over from another project's...
    let mut server = Server::with_limits(limits(1, 1)).await?;
    app.swap(server.connections.clone());
    let mut keys = Vec::new();
    for name in ["Soup", "Bread", "Cake"] {
        let owner = User::factory().create().await?;
        let project = {
            let _workflows = workflow::fake();
            let team = teams::create(&owner, name).await?;
            projects::create(&team, name).await?
        };
        // Not before the database is there...
        let error = server.connections.open(&project).map(drop).unwrap_err();
        assert!(error.to_string().contains("isn't ready"), "{error}");

        server.projects.push(ProjectRef::new(&project.reference)?);
        app.workflow(ProvisionProject { project_id: project.id })
            .await
            .assert_completed();
        let project = project.fresh().await?.unwrap();
        server
            .connections
            .open(&project)?
            .run_as_owner(async |tx| {
                tx.query("CREATE TABLE menus (body text)").unprepared().await?;
                tx.query("INSERT INTO menus VALUES ($1)").bind(name).insert().await?;

                Ok(())
            })
            .await?;
        let (_, plain) = api_keys::create(&project, name, KeyKind::Secret, &[Scope::DataRead], None).await?;
        keys.push((plain, format!("{name} in {}", project.reference)));
    }

    let requests = (0..30).map(|index| {
        let (plain, expected) = &keys[index % 3];
        let app = &app;
        async move {
            let response = app.get("/api/proof/menus").token(plain).await;
            response.assert_ok();
            assert_eq!(response.text(), *expected);
        }
    });
    join_all(requests).await;

    server.remove().await
}

#[laravel::test]
async fn a_deleted_project_is_refused_without_waiting(_app: Application) -> laravel::Result<()> {
    let mut server = Server::with_limits(limits(2, 2)).await?;
    let (deleted, kept) = (server.project().await?, server.project().await?);
    process(&deleted).await?;

    // An idle connection doesn't hold up the removal...
    server.projects_server.drop_database(&server.projects[0]).await?;
    let started = Instant::now();
    assert!(process(&deleted).await.is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    process(&kept).await?;

    let owner = User::factory().create().await?;
    let _workflows = workflow::fake();
    let mut project = projects::create(&teams::create(&owner, "Acme").await?, "Menus").await?;
    for status in [
        ProjectStatus::Provisioning,
        ProjectStatus::Failed,
        ProjectStatus::Deleting,
        ProjectStatus::DeletionFailed,
        ProjectStatus::Restoring,
        ProjectStatus::Deleted,
    ] {
        project.status = status;
        assert!(server.connections.open(&project).is_err(), "{status:?}");
    }

    server.remove().await
}

#[laravel::test]
async fn the_app_shares_one_manager(_app: Application) -> laravel::Result<()> {
    let first: Arc<ProjectConnections> = laravel::resolve::<ProjectConnections>().await?.into();
    let second: Arc<ProjectConnections> = laravel::resolve::<ProjectConnections>().await?.into();
    assert!(Arc::ptr_eq(&first, &second));

    Ok(())
}

/// Prints the numbers in `docs/06-findings.md`: `cargo test -p app --test project_pool -- --ignored --nocapture`.
#[laravel::test]
#[ignore = "measures, and makes 50 databases"]
async fn measure_fifty_projects(_app: Application) -> laravel::Result<()> {
    let mut server = Server::with_limits(Limits {
        idle: Duration::from_secs(3),
        ..Limits::default()
    })
    .await?;
    let mut databases = Vec::new();
    for _ in 0..50 {
        databases.push(server.project().await?);
    }
    const REQUESTS: usize = 3000;
    let median = |mut times: Vec<Duration>| {
        times.sort();
        times[times.len() / 2]
    };

    let (mut first, mut taken_over, mut warm) = (Vec::new(), Vec::new(), Vec::new());
    for (index, database) in databases.iter().enumerate() {
        let started = Instant::now();
        process(database).await?;
        let times = if index < 30 { &mut first } else { &mut taken_over };
        times.push(started.elapsed());
    }
    for _ in 0..200 {
        let started = Instant::now();
        process(&databases[49]).await?;
        warm.push(started.elapsed());
    }
    println!("open: {:?}", median(first));
    println!("open, closing another: {:?}", median(taken_over));
    println!("already open: {:?}", median(warm));

    for active in [20, 50] {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let started = Instant::now();
        let work = try_join_all((0..100).map(async |_| {
            let mut slowest = Duration::ZERO;
            loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if index >= REQUESTS {
                    return Ok::<_, laravel::Error>(slowest);
                }
                let asked = Instant::now();
                process(&databases[index % active]).await?;
                slowest = slowest.max(asked.elapsed());
            }
        }));
        let watch = async {
            let mut most = 0;
            for _ in 0..5 {
                most = most.max(server.open_to_projects().await?);
            }
            Ok::<_, laravel::Error>(most)
        };
        let (slowest, most) = tokio::join!(work, watch);
        println!(
            "{active} projects, 100 callers: {:.0} requests/s, slowest {:?}, {} connections",
            REQUESTS as f64 / started.elapsed().as_secs_f64(),
            slowest?.into_iter().max().unwrap(),
            most?,
        );
    }

    tokio::time::sleep(Duration::from_secs(4)).await;
    println!("after going idle: {} connections", server.open_to_projects().await?);

    server.remove().await
}
