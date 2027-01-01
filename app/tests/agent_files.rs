//! Agents that use files, with a real S3 server. Start it with `scripts/dev-storage.sh start`, and run
//! `scripts/build-example-agent.sh` first.

mod support;

use app::models::Project;
use app::services::agent_functions::ProjectFunctions;
use app::services::agents::{FunctionCall, Functions};
use app::services::bucket_settings::Buckets;
use app::services::file_cleaning;
use app::services::project_database::Caller;
use laravel::db;
use laravel::http::client::reqwest::Client;
use laravel::mail;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::workflow::RunId;
use serde_json::{Value, json};
use support::Server;
use support::people::{ADA, Shop, text};
use support::shop::deploy;
use support::storage::{read, stored, used, with_storage};

const BEN: &str = "ben@example.com";

/// A shop where each user has a folder for their notes.
async fn shop<'a>(app: &'a Application, server: &mut Server, name: &str) -> laravel::Result<Shop<'a>> {
    let mut shop = Shop::new(app, server, name).await?;
    let buckets: Buckets = serde_json::from_value(json!({
        "notes": { "max_size": "10 MB", "types": ["text/*", "application/json"] },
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
        .run_as_owner(async |tx| {
            tx.query(
                "CREATE POLICY own_notes ON storage.files USING (bucket = 'notes' AND owner = auth.uid())
                     WITH CHECK (bucket = 'notes' AND owner = auth.uid() AND starts_with(path, auth.uid()::text || '/'))",
            )
            .unprepared()
            .await
            .map(drop)
        })
        .await?;
    deploy(&shop.project, 0).await?;

    Ok(shop)
}

/// Run the agent as the user of `session`, or as a server. Returns what the developers see.
async fn run(shop: &Shop<'_>, session: Option<&Value>, input: Value) -> Value {
    let (key, token) = match session {
        Some(session) => (&shop.public, Some(text(session, "access_token"))),
        None => (&shop.secret, None),
    };
    let started = shop
        .ask("post", "/agents/librarian/runs", key, token, json!({ "input": input }))
        .await;
    started.assert_created();
    let place = format!("/runs/{}", text(&started.json(), "id"));

    shop.ask("get", &place, &shop.secret, None, Value::Null).await.json()
}

#[laravel::test(app = with_storage)]
async fn an_agent_uses_the_files_of_its_user(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Files").await?;
    let other = self::shop(&app, &mut server, "Other").await?;
    let (ada, ben) = (shop.join(&mail, ADA).await, shop.join(&mail, BEN).await);
    let me = text(&shop.user(&ada).await.json(), "id").to_owned();

    let tour = run(&shop, Some(&ada), json!({ "task": "tour" })).await;
    assert_eq!(
        tour["output"],
        json!({
            "owner": me,
            "first": { "stars": 4 },
            "second": "four stars",
            "bytes": 10,
            "type": "text/plain",
            "listed": 1,
            "deleted": true,
            "gone": true,
        }),
        "{tour}"
    );

    let path = format!("{me}/a.txt");
    let write = json!({ "task": "write", "path": path, "text": "ada's" });
    assert_eq!(run(&shop, Some(&ada), write.clone()).await["output"], path);
    // The app sees the same file, and its content is what the agent wrote...
    let token = Some(text(&ada, "access_token"));
    let file = shop
        .ask(
            "get",
            &format!("/storage/notes/{path}"),
            &shop.public,
            token,
            Value::Null,
        )
        .await
        .json();
    assert_eq!((&file["owner"], &file["size"]), (&json!(me), &json!(5)));
    assert_eq!(read(text(&file, "url")).await, Ok("ada's".into()));

    let fails = async |shop: &Shop<'_>, session: Option<&Value>, input: Value, why: &str| {
        let seen = run(shop, session, input).await;
        assert_eq!(seen["status"], "failed", "{seen}");
        assert!(text(&seen, "error").contains(why), "{seen}");
    };
    let task = |task: &str, path: &str| json!({ "task": task, "path": path, "text": "x" });
    // Other users and other projects don't even learn that it's there...
    fails(&shop, Some(&ben), task("read", &path), "no file at this path").await;
    assert_eq!(run(&shop, Some(&ben), task("list", "")).await["output"], json!([]));
    assert_eq!(run(&shop, Some(&ben), task("delete", &path)).await["output"], false);
    fails(&shop, Some(&ben), task("write", &path), "").await;
    fails(&other, None, task("read", &path), "no file at this path").await;
    let up = format!("../{}/a.txt", shop.project.reference);
    fails(&other, None, task("write", &up), "can't be used for a file").await;
    // A path that isn't theirs, one that's taken, and what the bucket doesn't take...
    fails(&shop, Some(&ada), task("write", "elsewhere.txt"), "row-level security").await;
    fails(&shop, Some(&ada), write, "already a file").await;
    let large = json!({ "task": "write", "path": format!("{me}/b.txt"), "text": "x".repeat(990_000) });
    assert_eq!(run(&shop, Some(&ada), large).await["status"], "completed");
    // A server's agent reaches everything...
    assert_eq!(run(&shop, None, task("read", &path)).await["output"], "ada's");
    assert_eq!(run(&shop, None, task("delete", &path)).await["output"], true);
    // What the tour replaced stays for a while, because someone may have an address for it...
    let replaced = i64::try_from(r#"{"stars":4}"#.len())?;
    assert_eq!(used(&shop.project).await, 990_000 + replaced);

    // The largest file that an agent can read, and one that is too large...
    for (size, fits) in [(2_000_000, true), (2_000_001, false)] {
        let path = format!("{me}/{size}.txt");
        let wanted = json!({ "path": path, "size": size, "type": "text/plain" });
        let upload = shop
            .ask("post", "/storage/notes", &shop.public, token, wanted)
            .await
            .json();
        let sent = Client::new()
            .put(text(&upload, "url"))
            .header("content-type", "text/plain")
            .body("x".repeat(size));
        assert_eq!(sent.send().await.unwrap().status(), 200);
        let report = format!("/uploads/{}", text(&upload, "id"));
        shop.ask("post", &report, &shop.public, token, Value::Null)
            .await
            .assert_ok();
        let measure = json!({ "task": "measure", "path": path, "text": "1" });
        if fits {
            assert_eq!(run(&shop, Some(&ada), measure).await["output"], size);
        } else {
            fails(&shop, Some(&ada), measure, "can read 2 MB at once").await;
        }
    }

    // Space counts for agents, too...
    let project = shop.project.id;
    let full = 1_000_000_000 - used(&shop.project).await;
    db::query!("UPDATE storage_totals SET bytes = bytes + {full} WHERE project_id = {project}")
        .update()
        .await?;
    fails(&shop, Some(&ada), task("write", &format!("{me}/c.txt")), "left of").await;

    server.remove().await
}

/// Like a worker that stopped right after the change. `scripts/crash-test.sh agent-files` really stops one.
#[laravel::test(app = with_storage)]
async fn a_change_that_comes_again_changes_nothing(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = shop(&app, &mut server, "Files").await?;
    let functions = ProjectFunctions::new(server.connections.clone());
    let run: RunId = "01942000-0000-7000-8000-000000000001".parse()?;
    let call = async |key: &str, function: &str, args: Value| {
        let call = FunctionCall {
            project_id: shop.project.id,
            caller: &Caller::Service,
            run,
            key: key.into(),
            function,
            args,
        };
        functions.call(call).await
    };
    // "one", "two!"...
    let write = |content: &str, replace| json!({ "bucket": "notes", "path": "a.txt", "type": "text/plain", "content": content, "replace": replace });
    let place = json!({ "bucket": "notes", "path": "a.txt" });

    let first = call("save call 1", "storage.write", write("b25l", false)).await?;
    let again = call("save call 1", "storage.write", write("b25l", false)).await?;
    assert_eq!(
        (&again["id"], &again["updated_at"]),
        (&first["id"], &first["updated_at"])
    );
    assert_eq!((used(&shop.project).await, stored(&shop.project).await.len()), (3, 1));
    // Two workers with the same call at once, for a new path and for one that's taken...
    let new = json!({ "bucket": "notes", "path": "b.txt", "type": "text/plain", "content": "b25l" });
    let (one, two) = tokio::join!(
        call("save call 5", "storage.write", new.clone()),
        call("save call 5", "storage.write", new.clone())
    );
    assert_eq!(one?["id"], two?["id"]);
    let gone = json!({ "bucket": "notes", "path": "b.txt" });
    assert_eq!(call("delete call 2", "storage.delete", gone).await?, true);
    let (one, two) = tokio::join!(
        call("save call 2", "storage.write", write("dHdvIQ==", true)),
        call("save call 2", "storage.write", write("dHdvIQ==", true))
    );
    assert_eq!(one?["updated_at"], two?["updated_at"]);
    // An old call doesn't bring the old content back...
    call("save call 1", "storage.write", write("b25l", false)).await?;
    let content = call("read", "storage.read", place.clone()).await?;
    assert_eq!(content["content"], "dHdvIQ==");
    // What was replaced or lost the race goes away, and the space with it...
    app.travel(11.minutes());
    file_cleaning::clean(&server.connections).await?;
    assert_eq!((used(&shop.project).await, stored(&shop.project).await.len()), (4, 1));

    assert_eq!(call("delete call 1", "storage.delete", place.clone()).await?, true);
    let third = call("save call 3", "storage.write", write("b25l", false)).await?;
    // Deleting again doesn't touch the new file...
    assert_eq!(call("delete call 1", "storage.delete", place.clone()).await?, true);
    assert_eq!(call("find", "storage.find", place).await?["id"], third["id"]);
    assert_eq!((used(&shop.project).await, stored(&shop.project).await.len()), (3, 1));

    let broken = call("save call 4", "storage.write", write("not base64!", false)).await;
    assert!(broken.unwrap_err().to_string().contains("base64"));
    let unknown = json!({ "bucket": "photos", "path": "a.txt" });
    let error = call("read", "storage.read", unknown).await.unwrap_err().to_string();
    assert!(error.contains("no bucket `photos`"), "{error}");

    server.remove().await
}
