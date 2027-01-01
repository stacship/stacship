//! The private S3 server of `scripts/dev-storage.sh`.

use std::collections::BTreeSet;
use std::process::Command;

use app::models::Project;
use app::services::{file_storage, storage_space};
use laravel::db;
use laravel::http::client::reqwest::Client;
use laravel::storage;
use laravel::testing::prelude::*;

/// An application whose files go to that server, in a folder of its own.
pub fn with_storage() -> Application {
    // Small enough that a test can fill it.
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/dev-storage.sh");
    let is_running = Command::new(script).arg("status").output().unwrap().status.success();
    assert!(
        is_running,
        "these tests need an S3 server: run scripts/dev-storage.sh start"
    );
    let settings = String::from_utf8(Command::new(script).arg("env").output().unwrap().stdout).unwrap();
    let mut app = app::testing::configure()
        .with_env("AWS_PREFIX", format!("test/{}", laravel::str::random(12)))
        .with_env("LIMIT_FILES_MB", "1000");
    for (name, value) in settings.lines().filter_map(|line| line.split_once('=')) {
        app = app.with_env(name, value);
    }

    app.create()
}

/// Remove what the test left there.
pub async fn empty() {
    if !file_storage::is_configured() {
        return;
    }
    let bucket = storage::disk("s3").unwrap().s3_bucket().await.unwrap();
    for folder in ["p_", "backups/p_"] {
        // Only the folder of a test, and never what a developer's own settings lead to...
        let folder = bucket.key(folder).unwrap();
        if !folder.starts_with("test/") {
            return;
        }
        let left = bucket
            .client
            .list_objects_v2()
            .bucket(&bucket.bucket)
            .prefix(folder)
            .send()
            .await
            .unwrap();
        for object in left.contents() {
            bucket
                .client
                .delete_object()
                .bucket(&bucket.bucket)
                .key(object.key().unwrap())
                .send()
                .await
                .unwrap();
        }
    }
}

/// What's at an address, or the status when it's not 200.
pub async fn read(address: &str) -> Result<String, u16> {
    let response = Client::new().get(address).send().await.unwrap();
    match response.status().as_u16() {
        200 => Ok(response.text().await.unwrap()),
        status => Err(status),
    }
}

/// The names of everything in the project's folder.
pub async fn stored(project: &Project) -> BTreeSet<String> {
    let bucket = storage::disk("s3").unwrap().s3_bucket().await.unwrap();
    let folder = bucket.key(&project.reference).unwrap() + "/";
    bucket
        .client
        .list_objects_v2()
        .bucket(&bucket.bucket)
        .prefix(&folder)
        .send()
        .await
        .unwrap()
        .contents()
        .iter()
        .map(|object| object.key().unwrap().strip_prefix(&folder).unwrap().to_owned())
        .collect()
}

/// The space that's taken, after checking that it's the sum of the files.
pub async fn used(project: &Project) -> i64 {
    let id = project.id;
    let sum = db::query!("SELECT coalesce(sum(size), 0)::bigint FROM stored_files WHERE project_id = {id}")
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap();
    let used = storage_space::used(id).await.unwrap();
    assert_eq!(used, sum);

    used
}
