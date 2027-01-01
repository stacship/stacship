//! Files of a customer's users, with a real S3 server. Start it with `scripts/dev-storage.sh start`.

mod support;

use std::collections::BTreeSet;

use app::mail::LimitReached;
use app::models::{Deploy, DeployStatus, KeyKind, Project, Scope, StoredFile, User};
use app::services::bucket_settings::Buckets;
use app::services::project_connections::ProjectConnections;
use app::services::project_database::Caller;
use app::services::{api_keys, deploys, file_cleaning, file_storage, storage_space};
use app::workflows::DeleteProject;
use laravel::db::{self, AssertSqlSafe};
use laravel::http::client::reqwest::{Client, Response};
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::people::{ADA, Shop, Team, refused, text};
use support::storage::{read, stored, used, with_storage};
use support::{Server, openapi};

const BEN: &str = "ben@example.com";
const POLICIES: &str = "
    CREATE POLICY own_photos ON storage.files USING (bucket = 'photos' AND owner = auth.uid())
        WITH CHECK (bucket = 'photos' AND owner = auth.uid());
    CREATE POLICY read_shared ON storage.files FOR SELECT USING (bucket = 'shared');
    CREATE POLICY drop_off ON storage.files FOR INSERT WITH CHECK (bucket = 'inbox')";

/// A shop with buckets and policies for them.
async fn shop<'a>(app: &'a Application, server: &mut Server, name: &str) -> laravel::Result<Shop<'a>> {
    let mut shop = Shop::new(app, server, name).await?;
    let buckets: Buckets = serde_json::from_value(json!({
        "photos": { "max_size": "1 MB", "types": ["image/*"] },
        "shared": {},
        "inbox": {},
        "films": { "max_size": "5 GB" },
        "logos": { "public": true },
    }))?;
    Project::query()
        .filter(Project::id.eq(shop.project.id))
        .update()
        .buckets(buckets)
        .await?;
    shop.project = shop.project.fresh().await?.unwrap();
    server
        .connections
        .open(&shop.project)?
        .run_as_owner(async |tx| tx.query(POLICIES).unprepared().await.map(drop))
        .await?;

    Ok(shop)
}

/// Someone who asks for files: with a token, or only with a key.
struct Someone<'a> {
    shop: &'a Shop<'a>,
    key: &'a str,
    token: Option<&'a str>,
}

impl<'a> Someone<'a> {
    fn signed_in(shop: &'a Shop<'a>, session: &'a Value) -> Self {
        Self {
            shop,
            key: &shop.public,
            token: Some(text(session, "access_token")),
        }
    }

    fn with(shop: &'a Shop<'a>, key: &'a str) -> Self {
        Self { shop, key, token: None }
    }

    async fn ask(&self, method: &str, path: &str, body: Value) -> TestResponse {
        self.shop.ask(method, path, self.key, self.token, body).await
    }

    async fn start(&self, bucket: &str, path: &str, size: usize, more: Value) -> TestResponse {
        let mut body = json!({ "path": path, "size": size, "type": "image/png" });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().cloned().unwrap_or_default());
        self.ask("post", &format!("/storage/{bucket}"), body).await
    }

    async fn finish(&self, upload: &Value) -> TestResponse {
        self.ask("post", &format!("/uploads/{}", text(upload, "id")), Value::Null)
            .await
    }

    /// All three steps, the way an app does them.
    async fn upload(&self, bucket: &str, path: &str, content: &str, more: Value) -> Value {
        let started = self.start(bucket, path, content.len(), more).await;
        started.assert_status(201);
        let upload = started.json();
        assert_eq!(send(&upload, content).await.status(), 200);
        let file = self.finish(&upload).await;
        file.assert_ok();
        file.json()
    }

    async fn get(&self, place: &str) -> TestResponse {
        self.ask("get", &format!("/storage/{place}"), Value::Null).await
    }

    async fn delete(&self, place: &str) -> TestResponse {
        self.ask("delete", &format!("/storage/{place}"), Value::Null).await
    }

    async fn paths(&self, query: &str) -> Vec<String> {
        let files = self.get(query).await;
        files.assert_ok();
        files.json()["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| text(file, "path").to_owned())
            .collect()
    }
}

/// Send a file straight to the storage.
async fn send(upload: &Value, content: &str) -> Response {
    let mut request = Client::new().put(text(upload, "url")).body(content.to_owned());
    for (name, value) in upload["headers"].as_object().unwrap() {
        request = request.header(name, value.as_str().unwrap());
    }

    request.send().await.unwrap()
}

async fn connections() -> laravel::Result<ProjectConnections> {
    Ok((*laravel::resolve::<ProjectConnections>().await?).clone())
}

#[laravel::test(app = with_storage)]
async fn users_have_their_own_files(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Files").await?;
    let (ada, ben) = (shop.join(&mail, ADA).await, shop.join(&mail, BEN).await);
    let (ada, ben) = (Someone::signed_in(&shop, &ada), Someone::signed_in(&shop, &ben));
    let (nobody, server_key) = (Someone::with(&shop, &shop.public), Someone::with(&shop, &shop.secret));

    let upload = ada.start("photos", "trips/Größe 1.png", 5, json!({})).await.json();
    // Nothing is there until it's reported, and nobody else can do that...
    refused(&ada.finish(&upload).await, 409, "upload_incomplete");
    assert_ne!(send(&upload, "longer than that").await.status(), 200);
    assert_eq!(send(&upload, "first").await.status(), 200);
    refused(&ada.get("photos/trips/Gr%C3%B6%C3%9Fe%201.png").await, 404, "not_found");
    for other in [&ben, &nobody, &server_key] {
        refused(&other.finish(&upload).await, 404, "not_found");
    }
    let file = ada.finish(&upload).await;
    file.assert_ok();
    // Reporting it twice is fine...
    assert_eq!(ada.finish(&upload).await.json()["id"], file.json()["id"]);
    let file = file.json();
    assert_eq!(file["path"], "trips/Größe 1.png");
    assert_eq!((file["size"].as_i64(), text(&file, "type")), (Some(5), "image/png"));
    let me = ada.ask("get", "/auth/user", Value::Null).await.json();
    assert_eq!(file["owner"], me["id"]);
    assert_eq!(read(text(&file, "url")).await, Ok("first".into()));
    // The address for the upload can't change the file any more...
    assert_eq!(send(&upload, "other").await.status(), 200);
    assert_eq!(read(text(&file, "url")).await, Ok("first".into()));

    let place = "photos/trips/Gr%C3%B6%C3%9Fe%201.png";
    let found = ada.get(place).await;
    assert_eq!(found.json()["id"], file["id"]);
    assert_eq!(read(text(&found.json(), "url")).await, Ok("first".into()));
    server_key.get(place).await.assert_ok();
    for other in [&ben, &nobody] {
        refused(&other.get(place).await, 404, "not_found");
        refused(&other.delete(place).await, 404, "not_found");
    }
    // Someone else can't take the path, whether or not they say that they replace it...
    for more in [json!({}), json!({ "replace": true })] {
        let refusal = ben.start("photos", "trips/Größe 1.png", 5, more).await;
        refused(&refusal, 409, "already_exists");
    }
    refused(
        &nobody.start("photos", "a.png", 5, json!({})).await,
        403,
        "permission_denied",
    );
    refused(
        &ada.start("shared", "a.png", 5, json!({})).await,
        403,
        "permission_denied",
    );

    server_key.upload("shared", "menu.png", "menu", json!({})).await;
    ada.get("shared/menu.png").await.assert_ok();
    refused(&ada.delete("shared/menu.png").await, 403, "permission_denied");
    let replace = json!({ "replace": true });
    refused(
        &ada.start("shared", "menu.png", 5, replace).await,
        403,
        "permission_denied",
    );
    // Whoever may add a file but not read it can do just that...
    nobody.upload("inbox", "letter.png", "hello", json!({})).await;
    refused(&nobody.get("inbox/letter.png").await, 404, "not_found");

    ben.upload("photos", "ben.png", "ben", json!({})).await;
    for path in ["a.png", "trips/a.png", "trips/b.png", "tripsx.png"] {
        ada.upload("photos", path, "x", json!({})).await;
    }
    assert_eq!(
        ada.paths("photos").await,
        ["a.png", "trips/Größe 1.png", "trips/a.png", "trips/b.png", "tripsx.png"]
    );
    assert_eq!(
        ada.paths("photos?prefix=trips/&limit=2").await,
        ["trips/Größe 1.png", "trips/a.png"]
    );
    let page = ada.get("photos?prefix=trips/&limit=2").await.json();
    let next = format!("photos?prefix=trips/&after={}", text(&page, "next"));
    assert_eq!(ada.paths(&next).await, ["trips/b.png"]);
    assert_eq!(read(text(&page["files"][1], "url")).await, Ok("x".into()));
    assert_eq!(ben.paths("photos").await, ["ben.png"]);
    assert!(nobody.paths("photos").await.is_empty());
    assert_eq!(server_key.paths("photos").await.len(), 6);
    refused(&ada.get("photos?limit=0").await, 400, "invalid_query");
    refused(&ada.get("photos?limi=5").await, 400, "invalid_query");
    refused(&ada.get("fotos").await, 404, "bucket_not_found");

    let deleted = ada.delete(place).await;
    deleted.assert_ok();
    assert_eq!(deleted.json()["deleted"], file["id"]);
    refused(&ada.get(place).await, 404, "not_found");
    assert_eq!(read(text(&file, "url")).await, Err(404));
    let ids: BTreeSet<_> = stored(&shop.project).await;
    assert!(!ids.contains(&format!("files/{}", text(&upload, "id"))));
    used(&shop.project).await;

    // Signing out works at once, also here...
    ada.ask("post", "/auth/sign-out", json!({})).await;
    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn what_a_bucket_does_not_take_is_refused(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Refused").await?;
    let key = Someone::with(&shop, &shop.secret);

    refused(
        &key.start("photos", "a.png", 1_000_001, json!({})).await,
        400,
        "file_too_large",
    );
    refused(
        &key.start("photos", "a.png", 5, json!({ "type": "text/html" })).await,
        400,
        "file_type_refused",
    );
    refused(
        &key.start("fotos", "a.png", 5, json!({})).await,
        404,
        "bucket_not_found",
    );
    for path in ["../a.png", "/a.png", "a//b", "a/../../b", "", "a\u{0}"] {
        refused(&key.start("photos", path, 5, json!({})).await, 400, "invalid_body");
    }
    for more in [
        json!({ "size": -1 }),
        json!({ "size": 1.5 }),
        json!({ "type": "png" }),
        json!({ "type": "image/png\r\nx: y" }),
        json!({ "owner": "me" }),
    ] {
        refused(&key.start("photos", "a.png", 5, more).await, 400, "invalid_body");
    }
    refused(&key.finish(&json!({ "id": "x" })).await, 404, "not_found");
    assert_eq!(used(&shop.project).await, 0);

    // Existing keys don't get the new scopes...
    let (_, old) = api_keys::create(
        &shop.project,
        "Old",
        KeyKind::Secret,
        &[Scope::DataRead, Scope::DataWrite],
        None,
    )
    .await?;
    let old = Someone::with(&shop, &old);
    refused(&old.get("photos").await, 403, "scope_missing");
    refused(&old.start("photos", "a.png", 5, json!({})).await, 403, "scope_missing");

    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn uploads_cannot_take_more_space_than_there_is(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Space").await?;
    let key = Someone::with(&shop, &shop.secret);
    let project = &shop.project;

    // Ten at once, and only four of them fit...
    let paths: Vec<_> = (0..10).map(|number| format!("{number}.png")).collect();
    let answers = futures_util::future::join_all(
        paths
            .iter()
            .map(|path| key.start("films", path, 240_000_000, json!({}))),
    )
    .await;
    let (fit, full): (Vec<_>, Vec<_>) = answers.iter().partition(|answer| answer.status() == 201);
    assert_eq!((fit.len(), full.len()), (4, 6));
    for answer in full {
        refused(answer, 409, "storage_full");
    }
    assert_eq!(used(project).await, 960_000_000);

    // Nobody finishes them...
    let connections = connections().await?;
    assert_eq!(file_cleaning::clean(&connections).await?, 0);
    app.travel(2.hours());
    refused(&key.finish(&fit[0].json()).await, 404, "not_found");
    assert_eq!(file_cleaning::clean(&connections).await?, 4);
    assert_eq!(used(project).await, 0);
    app.travel_back();

    // Uploads that never end are no reason to write, but files are...
    let owner = User::query().order_by(User::id).first().await?.unwrap();
    let id = project.id;
    let fill = async |bytes: i64| {
        db::query!("UPDATE stored_files SET size = {bytes} WHERE project_id = {id} AND path = 'big.png'")
            .update()
            .await
            .unwrap();
        db::query!(
            "UPDATE storage_totals SET bytes = (SELECT sum(size) FROM stored_files WHERE project_id = {id})
             WHERE project_id = {id}"
        )
        .update()
        .await
        .unwrap();
    };
    key.upload("films", "big.png", "big", json!({})).await;
    assert!(mail.queued::<LimitReached>().is_empty());
    fill(799_999_990).await;
    for path in ["a.png", "b.png", "c.png", "d.png"] {
        key.upload("films", path, "1234", json!({})).await;
    }
    let sent = mail.queued::<LimitReached>();
    assert_eq!(sent.len(), 1, "once, not with every file");
    assert!(sent[0].has_to(&owner.email));
    let space = storage_space::of(project).await?;
    assert_eq!((space.limit.as_deref(), space.almost_full), (Some("1 GB"), true));

    // It went down, so the next time is worth another email...
    fill(100).await;
    key.delete("films/a.png").await.assert_ok();
    fill(900_000_000).await;
    key.upload("films", "e.png", "1234", json!({})).await;
    assert_eq!(mail.queued::<LimitReached>().len(), 2);

    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn replacing_a_file_does_not_disturb_who_is_reading_it(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Replaced").await?;
    let key = Someone::with(&shop, &shop.secret);

    let old = key.upload("photos", "a.png", "old", json!({})).await;
    refused(&key.start("photos", "a.png", 5, json!({})).await, 409, "already_exists");
    let new = key
        .upload(
            "photos",
            "a.png",
            "newer",
            json!({ "replace": true, "type": "image/jpeg" }),
        )
        .await;
    assert_eq!((&new["id"], &new["created_at"]), (&old["id"], &old["created_at"]));
    assert_ne!(new["updated_at"], old["updated_at"]);
    assert_eq!((new["size"].as_i64(), text(&new, "type")), (Some(5), "image/jpeg"));
    assert_eq!(read(text(&new, "url")).await, Ok("newer".into()));
    assert_eq!(read(text(&old, "url")).await, Ok("old".into()));

    let connections = connections().await?;
    assert_eq!(file_cleaning::clean(&connections).await?, 0);
    app.travel(11.minutes());
    assert_eq!(file_cleaning::clean(&connections).await?, 1);
    app.travel_back();
    assert_eq!(read(text(&old, "url")).await, Err(404));
    assert_eq!(
        read(text(&key.get("photos/a.png").await.json(), "url")).await,
        Ok("newer".into())
    );
    assert_eq!(used(&shop.project).await, 5);

    // Two people at once: both uploads are complete, the last one stays, and nothing is left over...
    let replace = json!({ "replace": true });
    let first = key.start("photos", "a.png", 1, replace.clone()).await.json();
    let second = key.start("photos", "a.png", 1, replace).await.json();
    send(&first, "1").await;
    send(&second, "2").await;
    let answers = futures_util::future::join(key.finish(&first), key.finish(&second)).await;
    for (answer, upload) in [(answers.0, &first), (answers.1, &second)] {
        if answer.status() != 200 {
            refused(&answer, 409, "write_conflict");
            key.finish(upload).await.assert_ok();
        }
    }
    app.travel(1.hours());
    file_cleaning::clean(&connections).await?;
    assert_eq!(stored(&shop.project).await.len(), 1);
    assert_eq!(used(&shop.project).await, 1);

    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn a_public_bucket_needs_approval_and_has_lasting_addresses(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Public").await?;
    let key = Someone::with(&shop, &shop.secret);
    let deploy = async |buckets: Value| {
        let answer = key
            .ask("post", "/deploys", json!({ "files": { "buckets": buckets } }))
            .await;
        answer.assert_ok();
        answer.json()
    };

    let applied = deploy(json!({ "logos": { "types": ["image/*"] } })).await;
    assert_eq!(applied["status"], "applied");
    assert_eq!(applied["plan"]["files"], json!(["stacship.toml"]));
    let logo = key.upload("logos", "a b/ö.png", "logo", json!({})).await;
    assert!(logo["url_expires_at"].is_string());
    let place = format!("/api/v1/public/{}/logos/a%20b/%C3%B6.png", shop.project.reference);
    let closed = app.get(&place).await;
    openapi::check(&closed, "get", "/public/{project}/{bucket}/{path}");
    refused(&closed, 404, "not_found");

    let waiting = deploy(json!({ "logos": { "types": ["image/*"], "public": true } })).await;
    assert_eq!(waiting["status"], "waiting");
    assert_eq!(waiting["plan"]["needs_approval"].as_array().unwrap().len(), 1);
    app.get(&place).await.assert_status(404);
    let decision = Deploy::query()
        .filter(Deploy::status.eq(DeployStatus::Waiting))
        .first()
        .await?
        .unwrap();
    let project = shop.project.fresh().await?.unwrap();
    deploys::approve(&connections().await?, &project, &decision, "Ada").await?;

    let logo = key.get("logos/a%20b/%C3%B6.png").await.json();
    assert_eq!(logo["url_expires_at"], Value::Null);
    assert!(text(&logo, "url").ends_with(&place));
    let answer = app.get(&place).await;
    answer
        .assert_status(302)
        .assert_header("cache-control", "public, max-age=60");
    assert_eq!(read(answer.header("location").unwrap()).await, Ok("logo".into()));
    for wrong in [
        format!("/api/v1/public/{}/logos/b.png", project.reference),
        format!("/api/v1/public/{}/other/b.png", project.reference),
        "/api/v1/public/p_nothing/logos/b.png".to_owned(),
    ] {
        assert_eq!(app.get(&wrong).await.json(), closed.json(), "{wrong}");
    }

    // Files of a bucket that is gone can still be found and deleted...
    let removed = deploy(Value::Null).await;
    assert_eq!(removed["status"], "applied");
    app.get(&place).await.assert_status(404);
    refused(
        &key.start("logos", "b.png", 1, json!({})).await,
        404,
        "bucket_not_found",
    );
    assert_eq!(key.paths("logos").await.len(), 1);
    key.delete("logos/a%20b/%C3%B6.png").await.assert_ok();
    refused(&key.get("logos").await, 404, "bucket_not_found");

    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn projects_cannot_reach_each_others_files(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let one = shop(&app, &mut server, "One").await?;
    let two = shop(&app, &mut server, "Two").await?;
    let session = one.join(&mail, ADA).await;
    let (key, stranger) = (Someone::with(&one, &one.secret), Someone::with(&two, &two.secret));

    let upload = key.start("photos", "a.png", 6, json!({})).await.json();
    send(&upload, "secret").await;
    refused(&stranger.finish(&upload).await, 404, "not_found");
    let file = key.finish(&upload).await.json();
    refused(&stranger.get("photos/a.png").await, 404, "not_found");
    refused(&stranger.delete("photos/a.png").await, 404, "not_found");
    assert!(stranger.paths("photos").await.is_empty());
    let foreign = Someone {
        token: Some(text(&session, "access_token")),
        ..Someone::with(&two, &two.public)
    };
    refused(&foreign.get("photos").await, 401, "token_invalid");

    // The project's own SQL can point to anything, and gets nothing for it...
    let id = text(&upload, "id");
    two.sql(&format!(
        "INSERT INTO storage.files (id, version, bucket, path, size, type)
         VALUES (gen_random_uuid(), '{id}', 'photos', 'stolen.png', 1, 'image/png'),
             (gen_random_uuid(), gen_random_uuid(), 'photos', '../../{}/files/{id}', 1, 'image/png')",
        one.project.reference
    ))
    .await?;
    let stolen = stranger.get("photos/stolen.png").await.json();
    assert_eq!(stolen["url"], Value::Null);
    for file in stranger.get("photos").await.json()["files"].as_array().unwrap() {
        assert_eq!(file["url"], Value::Null);
    }
    stranger.delete("photos/stolen.png").await.assert_ok();
    file_cleaning::compare(&connections().await?).await?;
    app.travel(1.hours());
    file_cleaning::clean(&connections().await?).await?;
    app.travel_back();
    assert_eq!(read(text(&file, "url")).await, Ok("secret".into()));

    // Deleting a project takes its files along, and nobody else's...
    let kept = stranger.upload("photos", "kept.png", "kept", json!({})).await;
    app.workflow(DeleteProject {
        project_id: one.project.id,
        reference: one.project.reference.clone(),
    })
    .await
    .assert_completed();
    assert!(stored(&one.project).await.is_empty());
    assert_eq!(
        StoredFile::query()
            .filter(StoredFile::project_id.eq(one.project.id))
            .count()
            .await?,
        0
    );
    assert_eq!(read(text(&kept, "url")).await, Ok("kept".into()));

    server.remove().await
}

/// An upload, a replacement and a deletion through the API are changes like any other.
#[laravel::test(app = with_storage)]
async fn files_start_things(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let shop = shop(&app, &mut server, "Files").await?;
    let changes = json!({
        "tag": { "table": "storage.files", "on": ["insert", "update"], "when": "NEW.bucket = 'photos'", "starts": "tag" },
        "log": { "table": "storage.files", "on": ["delete"], "starts": "tag" },
    });
    let files = json!({ "migrations": {}, "policies": {}, "jobs": { "tag": {} }, "changes": changes });
    let deployed = app
        .post("/api/v1/deploys")
        .token(&shop.secret)
        .json(json!({ "files": files }))
        .await;
    assert_eq!(deployed.json()["status"], "applied", "{}", deployed.text());

    let session = shop.join(&mail, ADA).await;
    let ada = Someone::signed_in(&shop, &session);
    ada.upload("photos", "a.png", "one", json!({})).await;
    ada.upload("photos", "a.png", "two", json!({ "replace": true })).await;
    Someone::with(&shop, &shop.secret)
        .upload("films", "b.png", "film", json!({}))
        .await;
    ada.delete("photos/a.png").await.assert_ok();

    let started = db::query!(
        "SELECT json_agg(json_build_array(source_name, input::json ->> 'event', input::json -> 'key', user_id) ORDER BY id)::text
         FROM project_jobs"
    )
    .scalar::<String>()
    .await?
    .unwrap();
    let (key, user) = (json!({ "bucket": "photos", "path": "a.png" }), &session["user"]["id"]);
    assert_eq!(
        serde_json::from_str::<Value>(&started)?,
        json!([
            ["tag", "insert", key, user],
            ["tag", "update", key, user],
            ["log", "delete", key, user]
        ])
    );

    server.remove().await
}

/// However a file's row goes away, its space comes back within seconds.
#[laravel::test(app = with_storage)]
async fn deleting_files_with_sql_frees_their_space_at_once(app: Application) -> laravel::Result<()> {
    let (mut server, mail) = (Server::new().await?, mail::fake());
    let (one, two) = (
        shop(&app, &mut server, "One").await?,
        shop(&app, &mut server, "Two").await?,
    );
    let ada = one.join(&mail, ADA).await;
    let own = Someone::signed_in(&one, &ada)
        .upload("photos", "a.png", "ada's", json!({}))
        .await;
    let key = Someone::with(&one, &one.secret);
    for path in ["b.png", "kept.png"] {
        key.upload("photos", path, "b", json!({})).await;
    }
    let other = Someone::with(&two, &two.secret)
        .upload("photos", "a.png", "other", json!({}))
        .await;
    let sql = async |shop: &Shop<'_>, sql: String| {
        connections()
            .await?
            .open(&shop.project)?
            .run_sql(&Caller::Service, true, async |tx| {
                tx.query(AssertSqlSafe(sql)).unprepared().await.map(drop)
            })
            .await
    };
    let clean = async || {
        app.tick("changes:recover").await?;
        app.travel(1.seconds());
        let done = app.tick("storage:clean").await.map(drop);
        app.travel_back();
        done
    };

    sql(&one, "DELETE FROM storage.files WHERE path = 'b.png'".into()).await?;
    clean().await?;
    assert_eq!((stored(&one.project).await.len(), used(&one.project).await), (2, 6));
    assert!(read(text(&own, "url")).await.is_ok());

    // Inside a larger statement, too, whoever the file belongs to...
    sql(
        &one,
        "WITH gone AS (DELETE FROM storage.files WHERE owner IS NOT NULL RETURNING *) SELECT count(*) FROM gone".into(),
    )
    .await?;
    clean().await?;
    assert_eq!((stored(&one.project).await.len(), used(&one.project).await), (1, 1));
    assert!(read(text(&own, "url")).await.is_err());

    // A project that says so about another one's file frees nothing...
    let foreign = text(&other, "id");
    sql(
        &one,
        format!(
            "INSERT INTO storage.files (id, version, bucket, path, size, type)
                 VALUES (gen_random_uuid(), '{foreign}', 'photos', 'x.png', 1, 'image/png');
             DELETE FROM storage.files WHERE path = 'x.png'"
        ),
    )
    .await?;
    let file = StoredFile::find(foreign.parse::<laravel::str::Uuid>()?).await?.unwrap();
    assert_eq!(file.check_after, None);
    clean().await?;
    assert_eq!(read(text(&other, "url")).await, Ok("other".into()));

    // Replacing a file isn't deleting it...
    sql(
        &one,
        "UPDATE storage.files SET path = 'new.png' WHERE path = 'kept.png'".into(),
    )
    .await?;
    clean().await?;
    assert_eq!((stored(&one.project).await.len(), used(&one.project).await), (1, 1));

    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn what_got_out_of_step_is_put_right(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Crashed").await?;
    let key = Someone::with(&shop, &shop.secret);
    let connections = connections().await?;
    let project = &shop.project;

    // The server stopped after saving the file, and before our own database knew...
    let file = key.upload("photos", "a.png", "a", json!({})).await;
    let id: laravel::str::Uuid = text(&file, "id").parse()?;
    let soon = laravel::time::Timestamp::from(laravel::now() + 1.minutes());
    let forget = async || {
        StoredFile::query()
            .filter(StoredFile::id.eq(id))
            .update()
            .check_after(soon)
            .await
    };
    forget().await?;
    assert_eq!(
        read(text(&key.get("photos/a.png").await.json(), "url")).await,
        Ok("a".into())
    );
    app.travel(1.hours());
    assert_eq!(file_cleaning::clean(&connections).await?, 0);
    app.travel_back();
    assert_eq!(StoredFile::find(id).await?.unwrap().check_after, None);
    assert_eq!(read(text(&file, "url")).await, Ok("a".into()));

    // The project deletes one with SQL, and someone uses an address again after the upload...
    let upload = key.start("photos", "b.png", 1, json!({})).await.json();
    send(&upload, "b").await;
    key.finish(&upload).await.assert_ok();
    send(&upload, "c").await;
    shop.sql("DELETE FROM storage.files WHERE path = 'b.png'").await?;
    assert_eq!(stored(project).await.len(), 3);
    app.travel(2.hours());
    let found = file_cleaning::compare(&connections).await?;
    assert_eq!((found.unused, found.strays, found.lost), (1, 1, 0));
    app.travel(1.minutes());
    assert_eq!(file_cleaning::clean(&connections).await?, 1);
    app.travel_back();
    assert_eq!(stored(project).await, BTreeSet::from([format!("files/{id}")]));
    assert_eq!(used(project).await, 1);

    // A project that can't be asked keeps everything...
    forget().await?;
    shop.sql("SET event_triggers = off; ALTER TABLE storage.files RENAME TO away")
        .await?;
    app.travel(1.hours());
    assert_eq!(file_cleaning::clean(&connections).await?, 0);
    assert_eq!(stored(project).await.len(), 1);

    server.remove().await
}

#[laravel::test]
async fn a_server_without_a_storage_says_so(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Without").await?;
    assert!(!file_storage::is_configured());
    let key = Someone::with(&shop, &shop.secret);
    refused(
        &key.start("photos", "a.png", 5, json!({})).await,
        503,
        "storage_unreachable",
    );
    app.workflow(DeleteProject {
        project_id: shop.project.id,
        reference: shop.project.reference.clone(),
    })
    .await
    .assert_completed();

    server.remove().await
}

#[laravel::test(app = with_storage)]
async fn a_team_looks_through_its_files(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Shop").await?;
    let other = self::shop(&app, &mut server, "Other").await?;
    let owner = Someone::with(&shop, &shop.secret);
    let odd = "trips/ä b?#&+%2F.png";
    owner.upload("photos", odd, "a beach", json!({})).await;
    owner.upload("photos", "zoo.png", "a zoo", json!({})).await;
    owner.upload("logos", "logo.png", "a logo", json!({})).await;
    let team = Team::of(&shop.project).await?;
    let files = format!("{}/files", team.url);
    let one = |bucket: &str, path: &str| {
        form_urlencoded::Serializer::new(String::new())
            .append_pair("bucket", bucket)
            .append_pair("path", path)
            .finish()
    };

    app.get(&files).await.assert_redirect_to("/login");
    app.get(&files).acting_as(&team.outsider).await.assert_not_found();
    let page = app.get(format!("{files}?bucket=photos")).acting_as(&team.viewer).await;
    page.assert_ok()
        .assert_inertia()
        .component("Projects/Files")
        .has_count("buckets", 5)
        .has_count("files", 2)
        .equals("files.0.path", odd)
        .equals("next", Value::Null);
    assert!(!page.text().contains("X-Amz-Signature"), "the page has addresses");
    let found = app
        .get(format!("{files}?bucket=photos&prefix=z"))
        .acting_as(&team.viewer)
        .await;
    found
        .assert_inertia()
        .has_count("files", 1)
        .equals("files.0.path", "zoo.png");
    let first = app.get(&files).acting_as(&team.viewer).await;
    first.assert_inertia().equals("bucket", "films").has_count("files", 0);
    let missing = app.get(format!("{files}?bucket=nope")).acting_as(&team.viewer).await;
    missing.assert_not_found();

    let open = async |user: &User, query: &str| app.get(format!("{files}/open?{query}")).acting_as(user).await;
    let answer = open(&team.viewer, &one("photos", odd)).await;
    answer.assert_status(302).assert_header("cache-control", "no-store");
    let address = answer.header("location").unwrap().to_owned();
    assert_eq!(read(&address).await.unwrap(), "a beach");
    open(&team.viewer, &one("photos", "nope.png")).await.assert_not_found();
    open(&team.viewer, "bucket=photos").await.assert_not_found();
    open(&team.outsider, &one("photos", odd)).await.assert_not_found();

    // The buckets for the project's server, with what is in them...
    let buckets = owner.ask("get", "/storage", Value::Null).await;
    buckets.assert_ok();
    let buckets = buckets.json();
    assert_eq!(buckets["used"], 18);
    let photos = buckets["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bucket| bucket["name"] == "photos");
    let photos = photos.unwrap();
    assert_eq!(
        (&photos["files"], &photos["size"], &photos["max_size"]),
        (&json!(2), &json!(12), &json!(1_000_000))
    );
    let public = Someone::with(&shop, &shop.public)
        .ask("get", "/storage", Value::Null)
        .await;
    refused(&public, 403, "permission_denied");
    let theirs = Someone::with(&other, &other.secret)
        .ask("get", "/storage", Value::Null)
        .await;
    assert_eq!(theirs.json()["used"], 0);

    let delete = async |user: &User, files: &str, query: &str| {
        app.delete(format!("{files}?{query}"))
            .header("referer", files)
            .acting_as(user)
            .await
    };
    delete(&team.viewer, &files, &one("photos", odd))
        .await
        .assert_forbidden();
    delete(&team.outsider, &files, &one("photos", odd))
        .await
        .assert_not_found();
    // Another team, with the same bucket and path, in its own project and in this one...
    let rivals = Team::of(&other.project).await?;
    let own = format!("{}/files", rivals.url);
    delete(&rivals.admin, &own, &one("photos", odd))
        .await
        .assert_redirect_back_with_errors(&["file"]);
    let foreign = own.replace(&other.project.reference, &shop.project.reference);
    delete(&rivals.admin, &foreign, &one("photos", odd))
        .await
        .assert_not_found();
    let theirs = app.get(format!("{own}?bucket=photos")).acting_as(&rivals.admin).await;
    theirs.assert_inertia().has_count("files", 0);
    let opened = app
        .get(format!("{own}/open?{}", one("photos", odd)))
        .acting_as(&rivals.admin)
        .await;
    opened.assert_not_found();
    assert_eq!(owner.paths("photos").await.len(), 2);

    delete(&team.admin, &files, &one("photos", odd))
        .await
        .assert_redirect_back_without_errors();
    assert_eq!(owner.paths("photos").await, ["zoo.png"]);

    // A bucket that is gone from the settings still shows its files...
    Project::query()
        .filter(Project::id.eq(shop.project.id))
        .update()
        .buckets(Buckets::default())
        .await?;
    let left = app.get(format!("{files}?bucket=photos")).acting_as(&team.viewer).await;
    left.assert_ok()
        .assert_inertia()
        .has_count("buckets", 2)
        .equals("buckets.1.removed", true)
        .has_count("files", 1);

    support::storage::empty().await;
    server.remove().await
}
