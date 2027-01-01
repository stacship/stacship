//! Copies of projects' databases, and bringing them back, with a real S3 server. Start it with
//! `scripts/dev-storage.sh start`. Needs `pg_dump` and `pg_restore` of Postgres 18.

mod support;

use std::process::Command;

use app::models::{
    BackupReason, Membership, Project, ProjectBackup, ProjectRestore, ProjectStatus, RestoreStatus, Role, Team, User,
};
use app::services::bucket_settings::Buckets;
use app::services::provisioning::{ProjectRef, with_database};
use app::services::restores::{self, Restoring};
use app::workflows::{DeleteProject, RestoreProject};
use laravel::db::{self, AssertSqlSafe};
use laravel::http::client::reqwest::Client;
use laravel::mail;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow;
use serde_json::json;
use support::edition;
use support::people::{ADA, Shop};
use support::storage::{read, with_storage};
use support::{Server, login, openapi};

const HARMFUL: &str = include_str!("../../scripts/prove-cloud-customer.sql");

/// Everything that Postgres can tell about a project's database, with every row. Without sessions, codes and changes that
/// weren't handled yet, which a restored one doesn't have.
fn everything(project: &Project) -> String {
    let url = laravel::config()
        .section::<app::config::projects::Projects>()
        .control_url
        .clone();
    let folder = "/opt/homebrew/opt/postgresql@18/bin/";
    let program = if std::path::Path::new(folder).exists() {
        format!("{folder}pg_dump")
    } else {
        "/usr/lib/postgresql/18/bin/pg_dump".into()
    };
    let done = Command::new(program)
        .args([
            "--restrict-key=x",
            "--exclude-table-data=auth.sessions",
            "--exclude-table-data=auth.codes",
        ])
        .args([
            "--exclude-table-data=auth.web_sign_ins",
            "--exclude-table-data=stacship_work.outbox*",
        ])
        .arg(with_database(&url, &project.reference).unwrap())
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));

    String::from_utf8(done.stdout).unwrap()
}

fn assert_same(before: &str, after: &str) {
    if let Some((one, other)) = before.lines().zip(after.lines()).find(|(one, other)| one != other) {
        panic!("`{one}` became `{other}`");
    }
    assert_eq!(before.len(), after.len());
}

/// What a customer's own migrations could contain, with functions that try to become superuser.
async fn add_harmful(server: &Server, shop: &Shop<'_>) -> laravel::Result<()> {
    let reference = &shop.project.reference;
    let sql = HARMFUL
        .replace(":\"authenticated\"", &format!("{reference}_authenticated"))
        .replace(":\"anon\"", &format!("{reference}_anon"))
        .replace(":\"project\"", reference);
    assert!(!sql.contains(":\""));

    server
        .connections
        .open(&shop.project)?
        .run_as_owner(async |tx| tx.query(AssertSqlSafe(sql)).unprepared().await.map(drop))
        .await
}

async fn restore(app: &Application, project: &Project, backup: &ProjectBackup) -> laravel::Result<ProjectRestore> {
    let restore = {
        let _workflows = workflow::fake();
        restores::start(&project.fresh().await?.unwrap(), backup.id, "ann@example.test").await?
    };
    app.workflow(RestoreProject { restore_id: restore.id })
        .await
        .assert_completed();

    Ok(restore.fresh().await?.unwrap())
}

async fn superusers(server: &Server) -> laravel::Result<String> {
    Ok(server
        .connection
        .query("SELECT string_agg(rolname, ',' ORDER BY rolname) FROM pg_roles WHERE rolsuper")
        .scalar::<String>()
        .await?
        .unwrap())
}

#[laravel::test(app = with_storage)]
async fn a_harmful_project_comes_back_with_every_row_and_nobody_gets_more_rights(
    app: Application,
) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let mut shop = Shop::new(&app, &mut server, "Harmful").await?;
    shop.join(&mail, ADA).await;
    // Triggers on tables and files that belong to `[changes]` and `[live]`...
    let files = json!({ "files": {
        "migrations": {}, "policies": {},
        "jobs": { "tidy": { "url": "https://example.com/tidy" } },
        "changes": {
            "note": { "table": "notes", "on": ["insert"], "starts": "tidy" },
            "gone": { "table": "storage.files", "on": ["delete"], "starts": "tidy" },
        },
        "live": { "tables": ["notes", "storage.files"] },
    } });
    shop.ask("post", "/deploys", &shop.secret, None, files)
        .await
        .assert_ok();
    add_harmful(&server, &shop).await?;
    // Someone who signs in with Google refers to their user...
    shop.sql("INSERT INTO auth.identities (user_id, provider, subject) SELECT id, 'google', '7' FROM auth.users")
        .await?;
    shop.sql(
        "INSERT INTO storage.files (id, bucket, path, owner, size, type, version)
         SELECT gen_random_uuid(), 'photos', 'a/' || n, (SELECT id FROM auth.users LIMIT 1), 10, 'image/png',
             gen_random_uuid() FROM generate_series(1, 50) n",
    )
    .await?;
    shop.project = shop.project.fresh().await?.unwrap();
    let (before, rulers) = (everything(&shop.project), superusers(&server).await?);
    assert!(before.contains("stacship_live_") && before.contains("orders_attack"));

    app.command("backups:run").await.assert_successful();
    let backup = shop.project.backups().first().await?.unwrap();
    assert_eq!(backup.why, BackupReason::Daily);
    app.command(&format!("backups:test {}", shop.project.reference))
        .await
        .assert_successful()
        .assert_error_output_contains("with every row");
    assert!(backup.fresh().await?.unwrap().tested_at.is_some());

    // A migration that went wrong...
    shop.sql("DROP TABLE shop.orders CASCADE; DELETE FROM public.strict; UPDATE auth.users SET email = 'x'")
        .await?;
    let broken = everything(&shop.project);
    let done = restore(&app, &shop.project, &backup).await?;
    assert_eq!((done.status, done.problem), (RestoreStatus::Done, None));
    // None of the 50 had any content...
    assert_eq!(done.missing_files, Some(50));
    assert_same(&before, &everything(&shop.project));
    assert_eq!(superusers(&server).await?, rulers);

    // It works as before, also for apps...
    let project = shop.project.fresh().await?.unwrap();
    assert_eq!(project.status, ProjectStatus::Ready);
    let notes = shop.ask("get", "/data/notes", &shop.secret, None, json!(null)).await;
    notes.assert_ok();

    // ...and undoing it brings back what was there.
    let undo = ProjectBackup::find_or_fail(done.before_id.unwrap()).await?;
    assert_eq!(undo.why, BackupReason::BeforeRestore);
    let undone = restore(&app, &shop.project, &undo).await?;
    assert_eq!(undone.status, RestoreStatus::Done);
    assert_same(&broken, &everything(&shop.project));
    let settings = db::query!(
        "SELECT setconfig::text FROM pg_db_role_setting s JOIN pg_database d ON d.oid = s.setdatabase
         WHERE datname = {shop.project.reference}"
    )
    .scalar::<String>()
    .await?;
    assert_eq!(settings.as_deref(), Some("{statement_timeout=7s}"));

    server.remove().await
}

/// Let Postgres count everything until now. It does that when a connection ends, or some seconds later. Its own cleaning
/// changes rows as well.
async fn settle(server: &Server, shop: &Shop<'_>) -> laravel::Result<()> {
    shop.sql("VACUUM ANALYZE").await?;
    server
        .connection
        .query("SELECT count(pg_terminate_backend(pid, 5000)) FROM pg_stat_activity WHERE datname = $1")
        .bind(shop.project.reference.as_str())
        .scalar::<i64>()
        .await
        .map(drop)
}

async fn changed_rows(server: &Server, shop: &Shop<'_>) -> laravel::Result<Option<i64>> {
    server
        .connection
        .query("SELECT tup_inserted + tup_updated + tup_deleted FROM pg_stat_database WHERE datname = $1")
        .bind(shop.project.reference.as_str())
        .scalar::<i64>()
        .await
}

#[laravel::test(app = with_storage)]
async fn a_copy_is_only_made_when_something_changed(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Quiet").await?;
    let count = async || shop.project.backups().count().await;

    settle(&server, &shop).await?;
    // Postgres may clean the tables that all databases share at any moment, which counts as a change here. Then try again...
    let mut quiet = false;
    for _ in 0..10 {
        app.travel(1.day());
        let changes = changed_rows(&server, &shop).await?;
        app.command("backups:run").await.assert_successful();
        let copies = count().await?;
        app.command("backups:run").await.assert_successful();
        app.travel(1.day());
        app.command("backups:run").await.assert_successful();
        if changed_rows(&server, &shop).await? == changes {
            assert_eq!(count().await?, copies);
            quiet = true;
            break;
        }
    }
    assert!(quiet, "Postgres never stopped cleaning");

    let copies = count().await?;
    shop.sql("INSERT INTO posts (body) VALUES ('new')").await?;
    settle(&server, &shop).await?;
    app.command("backups:run").await.assert_successful();
    assert_eq!(count().await?, copies, "it was looked at just now");
    app.travel(2.days());
    app.command("backups:run").await.assert_successful();
    assert_eq!(count().await?, copies + 1);

    server.remove().await
}

/// Upload a file the way an app does.
async fn upload(shop: &Shop<'_>, path: &str, content: &str) {
    let body = json!({ "path": path, "size": content.len(), "type": "image/png" });
    let started = shop.ask("post", "/storage/photos", &shop.secret, None, body).await;
    started.assert_status(201);
    let upload = started.json();
    let mut request = Client::new()
        .put(upload["url"].as_str().unwrap())
        .body(content.to_owned());
    for (name, value) in upload["headers"].as_object().unwrap() {
        request = request.header(name, value.as_str().unwrap());
    }
    assert_eq!(request.send().await.unwrap().status(), 200);
    let path = format!("/uploads/{}", upload["id"].as_str().unwrap());
    shop.ask("post", &path, &shop.secret, None, json!(null))
        .await
        .assert_ok();
}

/// The content of a file, or `None` when it can't be read.
async fn content(shop: &Shop<'_>, path: &str) -> Option<String> {
    let place = format!("/storage/photos/{path}");
    let found = shop.ask("get", &place, &shop.secret, None, json!(null)).await;

    read(found.json()["url"].as_str()?).await.ok()
}

async fn with_photos(project: &Project) -> laravel::Result<Project> {
    let buckets: Buckets = serde_json::from_value(json!({ "photos": {} }))?;
    Project::query()
        .filter(Project::id.eq(project.id))
        .update()
        .buckets(buckets)
        .await?;

    Ok(project.fresh().await?.unwrap())
}

#[laravel::test(app = with_storage)]
async fn files_stay_until_a_restore_cant_be_undone_any_more(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let mut shop = Shop::new(&app, &mut server, "Photos").await?;
    shop.project = with_photos(&shop.project).await?;
    upload(&shop, "kept", "kept").await;
    upload(&shop, "gone", "gone").await;
    app.command("backups:run").await.assert_successful();
    let backup = shop.project.backups().first().await?.unwrap();

    // One is deleted, long enough ago that its content is gone, and one is new...
    shop.ask("delete", "/storage/photos/gone", &shop.secret, None, json!(null))
        .await
        .assert_ok();
    app.travel(3.hours());
    app.command("storage:clean").await.assert_successful();
    upload(&shop, "new", "new").await;

    let done = restore(&app, &shop.project, &backup).await?;
    assert_eq!((done.status, done.missing_files), (RestoreStatus::Done, Some(1)));
    assert_eq!(content(&shop, "kept").await.as_deref(), Some("kept"));
    assert_eq!(content(&shop, "gone").await, None);
    assert_eq!(content(&shop, "new").await, None);

    // The new one waits for someone who changes their mind...
    app.travel(6.days());
    app.command("storage:clean").await.assert_successful();
    let before = ProjectBackup::find_or_fail(done.before_id.unwrap()).await?;
    let undone = restore(&app, &shop.project, &before).await?;
    assert_eq!(undone.missing_files, Some(0));
    assert_eq!(content(&shop, "new").await.as_deref(), Some("new"));
    assert_eq!(content(&shop, "kept").await.as_deref(), Some("kept"));
    app.travel(30.days());
    app.command("storage:clean").await.assert_successful();
    assert_eq!(content(&shop, "new").await.as_deref(), Some("new"));

    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn a_restore_that_fails_changes_nothing(app: Application) -> laravel::Result<()> {
    let (mut server, _mail) = (Server::new().await?, mail::fake());
    let shop = Shop::new(&app, &mut server, "Fails").await?;
    // Postgres checks this again when the rows come back, and then the other table isn't filled yet...
    shop.sql(&format!(
        "SET ROLE {0}_owner;
         CREATE TABLE zones (name text);
         INSERT INTO zones VALUES ('a');
         CREATE FUNCTION is_zone(text) RETURNS boolean LANGUAGE sql AS 'SELECT count(*) > 0 FROM public.zones WHERE name = $1';
         CREATE TABLE areas (zone text CHECK (public.is_zone(zone)));
         INSERT INTO areas VALUES ('a')",
        shop.project.reference
    ))
    .await?;
    app.command("backups:run").await.assert_successful();
    let backup = shop.project.backups().first().await?.unwrap();
    // The weekly test finds that, too...
    app.command("backups:test").await.assert_failed();
    shop.sql("INSERT INTO posts (body) VALUES ('since then')").await?;
    let before = everything(&shop.project);

    let restore = {
        let _workflows = workflow::fake();
        restores::start(&shop.project, backup.id, "ann@example.test").await?
    };
    let run = app.workflow(RestoreProject { restore_id: restore.id }).await;
    app.travel(1.minutes());
    run.advance().await;
    run.assert_completed();
    let failed = restore.fresh().await?.unwrap();
    assert_eq!(failed.status, RestoreStatus::Failed);
    let problem = failed.problem.unwrap();
    assert!(problem.contains("areas"), "{problem}");
    assert!(!problem.contains("postgres://"), "{problem}");
    assert_eq!(shop.project.fresh().await?.unwrap().status, ProjectStatus::Ready);
    assert_same(&before, &everything(&shop.project));
    assert_eq!(databases(&server, &shop.project).await?, 1);

    server.remove().await
}

/// How many databases there are of the project.
async fn databases(server: &Server, project: &Project) -> laravel::Result<i64> {
    Ok(server
        .connection
        .query("SELECT count(*) FROM pg_database WHERE starts_with(datname, $1)")
        .bind(project.reference.as_str())
        .scalar::<i64>()
        .await?
        .unwrap())
}

#[laravel::test(app = with_storage)]
async fn a_restore_goes_on_wherever_the_server_stopped(app: Application) -> laravel::Result<()> {
    let (mut server, _mail) = (Server::new().await?, mail::fake());
    let shop = Shop::new(&app, &mut server, "Stops").await?;
    shop.sql("INSERT INTO posts (body) VALUES ('first')").await?;
    app.command("backups:run").await.assert_successful();
    let backup = shop.project.backups().first().await?.unwrap();
    let before = everything(&shop.project);
    shop.sql("DELETE FROM posts").await?;
    let restore = {
        let workflows = workflow::fake();
        let restore = restores::start(&shop.project, backup.id, "ann@example.test").await?;
        // Only one at a time...
        assert!(
            restores::start(&shop.project, backup.id, "ann@example.test")
                .await
                .is_err()
        );
        app.command("projects:recover").await.assert_successful();
        workflows.assert_started_where::<RestoreProject>(|run| run.restore_id == restore.id);
        restore
    };

    // Each step again, as if the server had stopped just before it could save that it was done...
    let load = async || Restoring::load(&server.projects_server, restore.id).await;
    load().await?.prepare().await?;
    load().await?.prepare().await?;
    assert_eq!(shop.project.fresh().await?.unwrap().status, ProjectStatus::Ready);
    assert!(load().await?.stop().await?);
    assert!(load().await?.stop().await?);

    // Meanwhile it says that it takes a moment, and nobody writes anything that would get lost...
    let busy = shop.ask("get", "/data/posts", &shop.secret, None, json!(null)).await;
    assert_eq!(openapi::error(&busy).0, "project_busy");
    busy.assert_status(503).assert_header("Retry-After", "1");
    let reference = &shop.project.reference;
    assert!(
        server
            .projects_server
            .login(&ProjectRef::new(reference)?, &shop.project.database_password)?
            .query("SELECT 1")
            .scalar::<i32>()
            .await
            .is_err(),
        "{reference}"
    );

    load().await?.keep_what_was_there().await?;
    load().await?.keep_what_was_there().await?;
    assert_eq!(shop.project.backups().count().await?, 2);
    load().await?.compare_files().await?;
    assert!(!load().await?.has_switched().await?);
    load().await?.switch().await?;
    load().await?.switch().await?;
    assert!(load().await?.has_switched().await?);
    load().await?.finish(0).await?;
    load().await?.finish(0).await?;

    assert_eq!(restore.fresh().await?.unwrap().status, RestoreStatus::Done);
    assert_same(&before, &everything(&shop.project));
    assert_eq!(databases(&server, &shop.project).await?, 1);
    shop.ask("get", "/data/posts", &shop.secret, None, json!(null))
        .await
        .assert_ok();

    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn backups_are_only_of_their_own_project(app: Application) -> laravel::Result<()> {
    let (mut server, _mail) = (Server::new().await?, mail::fake());
    let one = Shop::new(&app, &mut server, "One").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    app.command("backups:run").await.assert_successful();
    let (ours, theirs) = (
        one.project.backups().first().await?.unwrap(),
        other.project.backups().first().await?.unwrap(),
    );
    let before = everything(&other.project);

    assert!(
        restores::start(&one.project, theirs.id, "ann@example.test")
            .await
            .is_err()
    );
    // Its content can't be opened as another's either...
    let swapped = ProjectBackup::query()
        .filter(ProjectBackup::id.eq(ours.id))
        .update()
        .object(theirs.object)
        .await;
    assert!(swapped.is_err());
    one.sql("INSERT INTO posts (body) VALUES ('mine')").await?;
    assert_eq!(restore(&app, &one.project, &ours).await?.status, RestoreStatus::Done);
    assert_same(&before, &everything(&other.project));

    // The role that copies can read, but not write...
    let role = server
        .connection
        .query(
            "SELECT rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication FROM pg_roles
             WHERE rolname LIKE '%\\_backup' AND rolbypassrls",
        )
        .scalar::<bool>()
        .await?;
    assert_eq!(role, Some(false));
    // ...and no project's own role becomes it.
    let members = server
        .connection
        .query(
            "SELECT count(*) FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.roleid WHERE r.rolname LIKE '%\\_backup'",
        )
        .scalar::<i64>()
        .await?;
    assert_eq!(members, Some(0));

    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn copies_stay_as_long_as_the_plan_says(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Old").await?;
    app.command("backups:run").await.assert_successful();
    for day in 0..3 {
        shop.sql(&format!("INSERT INTO posts (body) VALUES ('{day}')")).await?;
        settle(&server, &shop).await?;
        app.travel(4.days());
        app.command("backups:run").await.assert_successful();
    }
    // They were taken 12, 8, 4 and 0 days ago. The second shows how it was seven days ago, and without plans it's 30...
    let kept = edition::COPIES_OF_12_DAYS;
    assert_eq!(shop.project.backups().count().await?, kept);
    assert_eq!(stored_backups(&shop.project).await, usize::try_from(kept)?);

    // Without changes, the last one stays forever...
    app.travel(100.days());
    app.command("backups:run").await.assert_successful();
    assert!(shop.project.backups().count().await? >= 1);

    // Removing the project takes them along.
    app.workflow(DeleteProject {
        project_id: shop.project.id,
        reference: shop.project.reference.clone(),
    })
    .await
    .assert_completed();
    assert_eq!(stored_backups(&shop.project).await, 0);

    server.remove().await
}

async fn stored_backups(project: &Project) -> usize {
    let bucket = laravel::storage::disk("s3").unwrap().s3_bucket().await.unwrap();
    bucket
        .client
        .list_objects_v2()
        .bucket(&bucket.bucket)
        .prefix(bucket.key(&format!("backups/{}/", project.reference)).unwrap())
        .send()
        .await
        .unwrap()
        .contents()
        .len()
}

#[laravel::test(app = with_storage)]
async fn only_the_team_sees_backups_and_only_owners_and_admins_restore_them(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = Shop::new(&app, &mut server, "Mine").await?;
    let other = Shop::new(&app, &mut server, "Theirs").await?;
    app.command("backups:run").await.assert_successful();
    let team = Team::find_or_fail(shop.project.team_id).await?;
    let owner = User::find_or_fail(team.memberships().first_or_fail().await?.user_id).await?;
    let (viewer, stranger) = (User::factory().create().await?, User::factory().create().await?);
    create!(Membership {
        team: &team,
        user: &viewer,
        role: Role::Viewer
    })
    .await?;
    let (ours, theirs) = (
        shop.project.backups().first().await?.unwrap(),
        other.project.backups().first().await?.unwrap(),
    );

    // In the dashboard...
    let place = format!("/teams/{}/projects/{}", team.slug, shop.project.reference);
    let (page, restores) = (format!("{place}/backups"), format!("{place}/restores"));
    let shown = app.get(&page).acting_as(&viewer).await;
    shown.assert_ok().assert_inertia().component("Projects/Backups");
    assert!(!shown.text().contains(&ours.object.to_string()) && !shown.text().contains(&*ours.key));
    app.get(&page).acting_as(&stranger).await.assert_not_found();
    let restore = async |id: u64, user: &User| app.post(&restores).json(json!({ "backup": id })).acting_as(user).await;
    let workflows = workflow::fake();
    restore(ours.id, &viewer).await.assert_forbidden();
    restore(ours.id, &stranger).await.assert_not_found();
    restore(theirs.id, &owner).await.assert_invalid(&["backup"]);
    workflows.assert_nothing_started();

    // ...with the command line...
    let api = async |method: &str, path: &str, token: &str| {
        let address = format!("/api/v1/projects/{}/{path}", shop.project.reference);
        let request = match method {
            "get" => app.get(address),
            _ => app.post(address).json(json!({ "backup": ours.id })),
        };
        let answer = request.token(token).await;
        openapi::check(&answer, method, &format!("/projects/{{project}}/{path}"));
        answer
    };
    let (mine, viewers, strangers) = (login(&owner).await?, login(&viewer).await?, login(&stranger).await?);
    let listed = api("get", "backups", &viewers).await;
    listed.assert_ok();
    assert_eq!(listed.json()["backups"][0]["id"], ours.id);
    assert_eq!(listed.json()["backups"].as_array().unwrap().len(), 1);
    assert_eq!(
        openapi::error(&api("post", "restores", &viewers).await).0,
        "permission_denied"
    );
    for (method, path) in [("get", "backups"), ("post", "restores")] {
        api(method, path, &strangers).await.assert_not_found();
        // ...and never with a key.
        api(method, path, &shop.secret).await.assert_unauthorized();
    }
    api("post", "restores", &mine).await.assert_status(202);
    workflows.assert_started_times::<RestoreProject>(1);
    assert_eq!(
        openapi::error(&api("post", "restores", &mine).await).0,
        "restore_running"
    );
    let running = api("get", "backups", &mine).await;
    assert_eq!(running.json()["restores"][0]["status"], "running");
    // A project that is being restored isn't removed under its feet...
    app.command("projects:recover").await.assert_successful();
    drop(mail);

    server.remove().await
}
