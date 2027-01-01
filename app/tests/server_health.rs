//! What whoever runs the server learns about it: `server:check`, its emails, the outside service and `/metrics`.

mod support;

use std::path::PathBuf;
use std::time::Duration;

use app::config::server::Server;
use app::edition;
use app::mail::ServerProblems;
use app::models::User;
use app::services::heartbeats::Process;
use app::services::server_alerts;
use app::services::server_health::{self, Database, Look, Queue, Room, ServerCopy, Setup};
use laravel::auth::TwoFactorCredentials;
use laravel::http::client;
use laravel::mail;
use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use support::edition::COMPLETE;

const GB: u64 = 1_000_000_000;
const OPERATOR: &str = "operator@example.com";

/// An application with its own signs of life, which [`Folder`] removes.
fn with(settings: &[(&str, &str)]) -> Application {
    let folder = std::env::temp_dir().join(format!("stacship-{}", laravel::str::random(12)));
    let sign = folder.join("web");
    let mut app = app::testing::configure()
        .with_env("SERVER_STATE", folder.to_str().unwrap())
        // As if the server were copied each time the web server gives a sign...
        .with_env("SERVER_BACKUP_SIGN", sign.to_str().unwrap());
    for (name, value) in settings {
        app = app.with_env(*name, *value);
    }

    app.create()
}

/// One that others count on.
fn public_server() -> Application {
    let settings = [
        ("APP_URL", "https://stacship.example"),
        ("SERVER_EMAIL", OPERATOR),
        ("SERVER_PING_URL", "https://outside.example/ping"),
        ("AWS_BUCKET", "files"),
        ("CONTACT_EMAIL", "us@example.com"),
        ("MAIL_MAILER", "smtp"),
        ("SMTP_HOST", "smtp.example.com"),
    ];
    with(&[&settings, COMPLETE].concat())
}

fn server_without_email() -> Application {
    with(&[
        ("APP_URL", "https://stacship.example"),
        ("SERVER_PING_URL", "https://outside.example/ping"),
    ])
}

fn with_metrics() -> Application {
    with(&[("METRICS_TOKEN", "a-long-token")])
}

fn without_metrics() -> Application {
    with(&[("METRICS_TOKEN", "")])
}

/// Where the signs of life of this test are.
struct Folder(PathBuf);

impl Folder {
    fn of_test() -> Self {
        Self(laravel::config().section::<Server>().state.clone())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn well() -> (Look, Setup) {
    let look = Look {
        disk: Some(Room {
            total: 40 * GB,
            free: 30 * GB,
        }),
        memory: Some(Room {
            total: 4 * GB,
            free: 2 * GB,
        }),
        database: Some(Ok(Database {
            connections: 20,
            max_connections: 200,
            archives: true,
            queues: vec![Queue {
                name: "default".into(),
                waiting: 3,
                oldest: 2,
            }],
            ..Database::default()
        })),
        server_copy: ServerCopy::Made(Duration::from_hours(20)),
        copy_tested: Some(Duration::from_hours(100)),
        ..Look::default()
    };
    let setup = Setup {
        is_public: true,
        has_storage: true,
        sends_emails: true,
    };

    (look, setup)
}

fn names(look: &Look, setup: Setup) -> Vec<(String, bool)> {
    look.problems(setup)
        .into_iter()
        .map(|problem| (problem.name, problem.is_serious))
        .collect()
}

#[test]
fn a_server_that_is_well_has_no_problems() {
    let (look, setup) = well();
    assert_eq!(names(&look, setup), []);
}

#[test]
fn each_number_that_is_too_high_is_a_problem() {
    let with = |change: &dyn Fn(&mut Look, &mut Database, &mut Setup)| {
        let (mut look, mut setup) = well();
        let mut database = look.database.take().unwrap().unwrap();
        change(&mut look, &mut database, &mut setup);
        look.database = Some(Ok(database));
        names(&look, setup)
    };
    let disk = |total: u64, free: u64| with(&|look, _, _| look.disk = Some(Room { total, free }));
    assert_eq!(disk(40 * GB, 5 * GB), [("disk".into(), false)]);
    assert_eq!(disk(40 * GB, GB), [("disk".into(), true)]);
    // A tenth of a large disk is a lot...
    assert_eq!(disk(1_000 * GB, 100 * GB), []);

    let one = |change: &dyn Fn(&mut Look, &mut Database, &mut Setup), name: &str, is_serious: bool| {
        assert_eq!(with(change), [(name.to_owned(), is_serious)]);
    };
    one(
        &|look, _, _| look.memory.as_mut().unwrap().free = GB / 10,
        "memory",
        false,
    );
    one(&|look, _, _| look.late = vec![Process::Agents], "process.agents", true);
    one(&|look, _, _| look.needs_restart = true, "restart", false);
    one(
        &|look, _, _| look.server_copy = ServerCopy::Missing,
        "server_copy",
        true,
    );
    one(
        &|look, _, _| look.server_copy = ServerCopy::Made(Duration::from_hours(31)),
        "server_copy",
        true,
    );
    one(
        &|look, _, _| look.copy_tested = Some(Duration::from_hours(17 * 24)),
        "copies.tested",
        false,
    );
    one(&|_, database, _| database.connections = 170, "connections", false);
    one(&|_, database, _| database.archive_fails = true, "archive", true);
    one(
        &|_, database, _| database.queues[0].oldest = 400,
        "queue.default",
        false,
    );
    one(&|_, database, _| database.failed_work = 1, "failed_work", false);
    one(&|_, database, _| database.without_copy = 1, "copies", true);
    one(
        &|_, database, _| database.stopped_most = Some(("p_x".into(), "acme".into(), 30)),
        "stops.p_x",
        false,
    );
    one(&|_, _, setup| setup.has_storage = false, "storage", false);
    one(&|_, _, setup| setup.sends_emails = false, "emails", false);
    let unknown = with(&|look, _, _| look.server_copy = ServerCopy::Unknown);
    assert_eq!(unknown.len(), usize::from(edition::NEEDS_SERVER_COPY));
}

#[test]
fn processes_without_a_sign_of_life_are_not_running() {
    let is_late = |process: Process, seconds| process.is_late(Some(Duration::from_secs(seconds)));
    assert!(Process::Web.is_late(None) && is_late(Process::Web, 121) && !is_late(Process::Web, 119));
    assert!(is_late(Process::Scheduler, 301) && !is_late(Process::Scheduler, 119));
}

/// What `server:check` does, but this computer's own disk and memory don't count.
async fn check() -> laravel::Result<()> {
    let look = Look {
        disk: None,
        database_disk: None,
        memory: None,
        needs_restart: false,
        ..server_health::look().await
    };
    let problems = server_alerts::problems(&look).await;
    server_alerts::tell(&problems).await?;
    server_alerts::call_outside(&problems).await?;

    Ok(())
}

#[laravel::test(app = public_server)]
async fn whoever_runs_the_server_is_told_once(app: Application) -> laravel::Result<()> {
    let folder = Folder::of_test();
    let mail = mail::fake();
    let http = client::fake();
    let pings = || {
        http.sent()
            .iter()
            .filter(|sent| sent.url() == "https://outside.example/ping")
            .count()
    };
    let beat = || {
        for process in [Process::Web, Process::Jobs, Process::Scheduler] {
            process.beat().unwrap();
        }
    };
    beat();
    Process::Agents.beat()?;
    check().await?;
    assert_eq!(pings(), 1);

    // One process is gone. A restart takes less than two minutes, so that's no news...
    std::fs::remove_file(folder.0.join("agents"))?;
    check().await?;
    mail.assert_nothing_sent();
    assert_eq!(pings(), 1);
    app.travel(3.minutes());
    for _ in 0..3 {
        check().await?;
    }
    mail.assert_sent_times::<ServerProblems>(1);
    mail.assert_sent_where::<ServerProblems>(|sent| {
        sent.has_to(OPERATOR)
            && sent.subject() == "stacship.example: The worker for agents isn't running"
            && sent
                .text()
                .is_some_and(|text| text.contains("systemctl status 'stacship-agents*'"))
    });

    // Only the outside service can say that nobody could be told, so it isn't called then...
    Process::Agents.beat()?;
    check().await?;
    assert_eq!(pings(), 2);
    mail.assert_sent_times::<ServerProblems>(1);
    app.travel(15.minutes());
    check().await?;
    mail.assert_sent_times::<ServerProblems>(2);
    mail.assert_sent_where::<ServerProblems>(|sent| {
        sent.subject() == "stacship.example: solved: The worker for agents isn't running"
    });

    Ok(())
}

#[laravel::test(app = server_without_email)]
async fn an_unreachable_address_is_a_problem_and_silence_too(app: Application) -> laravel::Result<()> {
    let _folder = Folder::of_test();
    let http = client::fake().with("https://stacship.example/up", client::failed_connection());
    let output = app.command("server:check --only-show").await;
    output.assert_successful();
    output.assert_error_output_contains("https://stacship.example can't be reached");
    app.command("server:check").await.assert_successful();
    app.travel(3.minutes());
    // Without an address for emails, the command fails and doesn't call the outside service...
    app.command("server:check").await.assert_failed();
    assert!(
        http.sent()
            .iter()
            .all(|sent| !sent.url().to_string().contains("outside"))
    );

    Ok(())
}

#[laravel::test(app = with_metrics)]
async fn only_a_token_opens_the_numbers(app: Application) -> laravel::Result<()> {
    let _folder = Folder::of_test();
    app.get("/metrics").await.assert_unauthorized();
    app.get("/metrics").token("another-token").await.assert_unauthorized();
    Process::Web.beat()?;
    let page = app.get("/metrics").token("a-long-token").await;
    page.assert_ok();
    assert!(
        page.header("content-type")
            .unwrap()
            .starts_with("text/plain; version=0.0.4")
    );
    let text = page.text();
    for line in [
        "stacship_process_up{process=\"web\"} 1",
        "stacship_process_up{process=\"agents\"} 0",
        "stacship_database_up 1",
        "stacship_projects 0",
        "stacship_jobs{status=\"queued\"} 0",
    ] {
        assert!(text.lines().any(|found| found == line), "{line}\n{text}");
    }
    // Every number is explained, as Prometheus wants it...
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let name = line.split(['{', ' ']).next().unwrap();
        assert!(text.contains(&format!("# TYPE {name} gauge\n")), "{line}");
        assert!(line.rsplit(' ').next().unwrap().parse::<f64>().is_ok(), "{line}");
    }

    Ok(())
}

#[laravel::test(app = without_metrics)]
async fn without_a_token_there_is_no_such_page(app: Application) -> laravel::Result<()> {
    app.get("/metrics").token("").await.assert_not_found();
    app.get("/metrics").await.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn the_queries_find_what_waits_and_what_failed(app: Application) -> laravel::Result<()> {
    let hours_ago = |hours: i64| laravel::time::Timestamp::from(laravel::now() - hours.hours());
    let (old, recent) = (hours_ago(2), hours_ago(0));
    laravel::db::query!(
        "INSERT INTO jobs (queue, payload, attempts, available_at, created_at) VALUES ('default', '', 0, {old}, {old})"
    )
    .insert()
    .await?;
    for (id, at) in [("1", old), ("2", recent)] {
        laravel::db::query!(
            "INSERT INTO failed_jobs (job_id, connection, queue, payload, error, failed_at)
             VALUES ({id}, 'database', 'default', '', 'no', {at})"
        )
        .insert()
        .await?;
    }
    let look = server_health::look().await;
    let database = look.database.unwrap().unwrap();
    assert_eq!(database.failed_work, 1);
    assert_eq!((database.queues[0].waiting, database.queues[0].oldest / 60), (1, 120));
    assert!(database.max_connections > 0 && database.connections > 0 && database.size > 0);
    assert!(look.disk.unwrap().free > 0);
    drop(app);

    Ok(())
}

#[laravel::test]
async fn someone_who_lost_the_second_factor_gets_back_in(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut ada = User::factory().create().await?;
    let command = format!("accounts:reset-second-factor {}", ada.email);
    app.command(&command).await.assert_successful();
    assert!(mail.queued::<app::mail::AccountChanged>().is_empty());

    update!(ada {
        two_factor: TwoFactorCredentials::generate()?
    })
    .await?;
    app.command(&command).await.assert_successful();
    assert!(User::find_or_fail(ada.id).await?.two_factor.is_none());
    mail.assert_queued_to::<app::mail::AccountChanged>(&ada);
    let about = laravel::db::query!("SELECT action FROM activity ORDER BY id DESC LIMIT 1")
        .select_one()
        .await?;
    assert_eq!(
        about.unwrap().try_get::<String>("action")?,
        "account.second_factor_reset"
    );
    app.command("accounts:reset-second-factor nobody@example.com")
        .await
        .assert_failed();

    Ok(())
}
