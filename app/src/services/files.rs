//! A project's files. Policies on `storage.files` decide who may read, add, replace and delete them.
//!
//! 1. The app asks for an upload. We check the bucket, the policies and the space, and answer a signed address.
//! 2. The app sends the file straight to the storage.
//! 3. The app reports it. We check what's there, copy it to its final place, and only then does the file exist.
//!
//! The row in the project's database decides what a file's content is: committing it is what adds, replaces or deletes
//! the file. Our own [`StoredFile`]s follow, and `file_cleaning` catches up when a server stopped in between.

use std::collections::{BTreeMap, HashMap};

use laravel::config::app::App;
use laravel::db::{DatabaseError, Row, Transaction};
use laravel::str::Uuid;
use laravel::time::{Timestamp, ToSpan};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};

use super::audit;
use super::bucket_settings::{Bucket, Buckets, is_type};
use super::file_storage::{Folder, Place};
use super::metering::Sender;
use super::project_connections::ProjectConnections;
use super::project_database::{Caller, ProjectDatabase};
use super::storage_space::{self, ADDRESS_MINUTES, NewUpload, in_words};
use super::{data_api, file_cleaning, limits, metering};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{Project, StoredFile};

const SINCE_SCHEMA: i32 = 5;
const MAX_PATH: usize = 500;
pub const MAX_FILES: u32 = 1000;
const USUAL_FILES: u32 = 100;

/// What an address leaves as it is. Everything else in a path is encoded, except the slashes between its parts.
const PLAIN: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'/');

/// A file that someone wants to upload.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    pub path: String,
    pub size: i64,
    pub r#type: String,
    /// Whether it may replace a file that is there.
    #[serde(default)]
    pub replace: bool,
}

/// Where and how to send a file.
#[derive(Debug, Serialize)]
pub struct Upload {
    pub id: String,
    pub method: &'static str,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub expires_at: Timestamp,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct File {
    pub id: String,
    pub bucket: String,
    pub path: String,
    pub owner: Option<String>,
    pub size: i64,
    pub r#type: String,
    pub created_at: String,
    pub updated_at: String,
    /// Null when the content is gone or was never there, which only the project's own SQL can cause.
    pub url: Option<String>,
    /// Null when the address lasts.
    pub url_expires_at: Option<Timestamp>,
}

#[derive(Debug, Serialize)]
pub struct Files {
    pub files: Vec<File>,
    /// Ask with this as `after` for more.
    pub next: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Deleted {
    /// The file's ID.
    pub deleted: String,
}

/// A bucket, and what is in it.
#[derive(Debug, PartialEq, Serialize)]
pub struct BucketSummary {
    pub name: String,
    pub public: bool,
    /// The largest file that it takes, in bytes.
    pub max_size: i64,
    /// Any type when empty.
    pub types: Vec<String>,
    pub files: i64,
    pub size: i64,
    /// Whether it's gone from the settings, so it takes no new files.
    pub removed: bool,
}

/// A page of files before anyone gets an address for them.
#[derive(Debug)]
pub struct Found {
    entries: Vec<Entry>,
    pub next: Option<String>,
}

/// A file as people see it in a list.
#[derive(Debug, Serialize)]
pub struct Listed {
    pub id: String,
    pub path: String,
    pub owner: Option<String>,
    pub size: i64,
    pub r#type: String,
    pub updated_at: String,
}

impl Found {
    pub fn listed(self) -> Vec<Listed> {
        self.entries
            .into_iter()
            .map(|entry| Listed {
                id: entry.id,
                path: entry.path,
                owner: entry.owner,
                size: entry.size,
                r#type: entry.file_type,
                updated_at: entry.updated_at,
            })
            .collect()
    }
}

/// Which files to list.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Which {
    pub prefix: String,
    pub after: String,
    pub limit: Option<u32>,
}

/// A row of `storage.files`.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Entry {
    id: String,
    bucket: String,
    path: String,
    owner: Option<String>,
    size: i64,
    file_type: String,
    pub(super) version: Uuid,
    created_at: String,
    updated_at: String,
}

const COLUMNS: &str = "id::text AS id, bucket, path, owner::text AS owner, size, type, version::text AS version, \
     to_json(created_at) #>> '{}' AS created_at, to_json(updated_at) #>> '{}' AS updated_at";

impl Entry {
    fn read(row: &Row) -> laravel::Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            bucket: row.try_get("bucket")?,
            path: row.try_get("path")?,
            owner: row.try_get("owner")?,
            size: row.try_get("size")?,
            file_type: row.try_get("type")?,
            version: row.try_get::<String>("version")?.parse()?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

/// Undoes what was only tried.
#[derive(Debug, thiserror::Error)]
#[error("only a try")]
struct Undo;

/// Let `caller` upload a file, if they may add it and there is space.
pub async fn start(
    connections: &ProjectConnections,
    project: &Project,
    caller: &Caller,
    bucket: &str,
    wanted: &Wanted,
) -> laravel::Result<Upload> {
    let database = open(connections, project)?;
    check(project, bucket, wanted)?;
    let folder = Folder::of(&project.reference).await?;
    try_write(&database, caller, bucket, wanted).await?;

    let expires_at = Timestamp::from(laravel::now() + ADDRESS_MINUTES.minutes());
    let upload = NewUpload {
        path: &wanted.path,
        size: wanted.size,
        file_type: &wanted.r#type,
        replaces: wanted.replace,
    };
    let kept = storage_space::reserve(project.id, bucket, &name_of(caller), &upload).await?;
    let (url, headers) = folder.sign_upload(kept.id, kept.size, &kept.r#type).await?;

    Ok(Upload {
        id: kept.id.to_string(),
        method: "PUT",
        url,
        headers: headers.into_iter().collect(),
        expires_at,
    })
}

/// Fail unless `caller` may save this file. Postgres knows that best, so this does it and undoes it.
pub(super) async fn try_write(
    database: &ProjectDatabase,
    caller: &Caller,
    bucket: &str,
    wanted: &Wanted,
) -> laravel::Result<()> {
    let file = NewFile {
        version: laravel::str::uuid(),
        bucket,
        path: &wanted.path,
        size: wanted.size,
        file_type: &wanted.r#type,
        replaces: wanted.replace,
    };
    let tried = database
        .run(caller, async |tx| {
            file.write(tx).await?;

            Err::<(), _>(Undo.into())
        })
        .await;

    match tried {
        Err(error) if error.is::<Undo>() => Ok(()),
        Err(error) => Err(answer(error)),
        Ok(()) => Err(laravel::Error::msg("the try wasn't undone")),
    }
}

/// Make an upload a file, now that everything was sent. Doing it again answers the same.
pub async fn finish(
    connections: &ProjectConnections,
    project: &Project,
    caller: &Caller,
    id: &str,
) -> laravel::Result<File> {
    let database = open(connections, project)?;
    let upload = match id.parse() {
        Ok(id) => storage_space::find(project.id, id).await?,
        Err(_) => None,
    };
    let upload = upload
        .filter(|upload| upload.uploader == name_of(caller))
        .ok_or_else(no_upload)?;
    let folder = Folder::of(&project.reference).await?;
    if upload.check_after.is_none() {
        let entry = database
            .read(caller, async |tx| by_version(tx, upload.id).await)
            .await
            .map_err(answer)?
            .ok_or_else(no_upload)?;

        return show(project, &folder, entry, Some(&upload)).await;
    }

    // From here on, nobody gives the upload up while this runs...
    if !storage_space::hold(upload.id).await? {
        return Err(no_upload());
    }
    let uploaded = folder.uploaded(upload.id).await?.ok_or_else(|| {
        incomplete(
            "Nothing has arrived at this upload's address yet.",
            "Send the file with PUT and the given headers. Report the upload once that was answered with 200.",
        )
    })?;
    // Not every storage checks what was signed...
    if uploaded.size != upload.size || !uploaded.file_type.eq_ignore_ascii_case(&upload.r#type) {
        folder.remove(Place::Upload, upload.id).await?;

        return Err(incomplete(
            "What arrived has another size or type than this upload was for.",
            "Send the file again, or start another upload with the right `size` and `type`.",
        ));
    }
    if !folder.keep(upload.id, &uploaded).await? || !storage_space::hold(upload.id).await? {
        return Err(incomplete(
            "The file changed while it was being checked.",
            "Report the upload again once everything was sent.",
        ));
    }

    let file = NewFile {
        version: upload.id,
        bucket: &upload.bucket,
        path: &upload.path,
        size: upload.size,
        file_type: &upload.r#type,
        replaces: upload.replaces,
    };
    let (entry, replaced) = database
        .run(caller, async |tx| file.write(tx).await)
        .await
        .map_err(answer)?;
    storage_space::settle(upload.id, replaced).await?;

    // The file is there now, so nothing that fails after this may look like it isn't...
    if let Err(error) = folder.remove(Place::Upload, upload.id).await {
        laravel::report(error);
    }
    if let Err(error) = limits::warn([project.id]).await {
        laravel::report(error);
    }

    show(project, &folder, entry, Some(&upload)).await
}

/// A file with an address to read it.
pub async fn get(
    connections: &ProjectConnections,
    project: &Project,
    caller: &Caller,
    bucket: &str,
    path: &str,
) -> laravel::Result<File> {
    let entry = open(connections, project)?
        .read(caller, async |tx| by_path(tx, bucket, path).await)
        .await
        .map_err(answer)?
        .ok_or_else(|| missing(project, bucket))?;
    let folder = Folder::of(&project.reference).await?;
    let stored = storage_space::find(project.id, entry.version).await?;

    show(project, &folder, entry, stored.as_ref()).await
}

/// The project's buckets by name, with those that were removed but still have files.
pub async fn buckets(project: &Project) -> laravel::Result<Vec<BucketSummary>> {
    let settings = Buckets::of(project);
    let mut buckets: BTreeMap<String, BucketSummary> = settings
        .iter()
        .map(|(name, bucket)| (name.clone(), summary(name, bucket, false)))
        .collect();
    for (name, files, size) in storage_space::by_bucket(project.id).await? {
        let bucket = buckets
            .entry(name.clone())
            .or_insert_with(|| summary(&name, &Bucket::default(), true));
        (bucket.files, bucket.size) = (files, size);
    }

    Ok(buckets.into_values().collect())
}

fn summary(name: &str, bucket: &Bucket, removed: bool) -> BucketSummary {
    BucketSummary {
        name: name.into(),
        public: bucket.public,
        max_size: bucket.largest(),
        types: bucket.types.clone(),
        files: 0,
        size: 0,
        removed,
    }
}

/// An address of a file's content.
pub async fn address(
    connections: &ProjectConnections,
    project: &Project,
    caller: &Caller,
    bucket: &str,
    path: &str,
) -> laravel::Result<String> {
    get(connections, project, caller, bucket, path)
        .await?
        .url
        .ok_or_else(|| {
            ApiError::build(
                ErrorCode::NotFound,
                "The content of this file is gone.",
                "Delete the file, or upload it again with `replace`.",
            )
        })
}

/// The files that `caller` may read, in the order of their paths, each with an address.
pub async fn list(
    connections: &ProjectConnections,
    project: &Project,
    caller: &Caller,
    bucket: &str,
    which: &Which,
) -> laravel::Result<Files> {
    let Found { entries, next } = browse(connections, project, caller, bucket, which).await?;
    let folder = Folder::of(&project.reference).await?;
    let versions = entries.iter().map(|entry| entry.version).collect();
    let stored: HashMap<_, _> = storage_space::find_all(project.id, versions)
        .await?
        .into_iter()
        .map(|stored| (stored.id, stored))
        .collect();
    let mut files = Vec::with_capacity(entries.len());
    for entry in entries {
        let stored = stored.get(&entry.version);
        files.push(show(project, &folder, entry, stored).await?);
    }

    Ok(Files { files, next })
}

/// The same without addresses, which needs no storage.
pub async fn browse(
    connections: &ProjectConnections,
    project: &Project,
    caller: &Caller,
    bucket: &str,
    which: &Which,
) -> laravel::Result<Found> {
    let limit = which.limit.unwrap_or(USUAL_FILES);
    if !(1..=MAX_FILES).contains(&limit) {
        return Err(ApiError::build(
            ErrorCode::InvalidQuery,
            format!("`limit` can be 1 to {MAX_FILES}."),
            "Use `next` of the answer as `after` to get the files after that.",
        ));
    }
    if which.prefix.contains('\0') || which.after.contains('\0') {
        return Err(ApiError::build(
            ErrorCode::InvalidQuery,
            "`prefix` and `after` can't contain a null character.",
            "Use the start of a path, such as `trips/`.",
        ));
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM storage.files
         WHERE bucket = $1 AND path >= $2 AND path > $3 AND starts_with(path, $2) ORDER BY path LIMIT $4"
    );
    let mut entries = open(connections, project)?
        .read(caller, async |tx| {
            tx.query(laravel::db::AssertSqlSafe(sql))
                .bind(bucket)
                .bind(which.prefix.as_str())
                .bind(which.after.as_str())
                .bind(i64::from(limit) + 1)
                .select()
                .await?
                .iter()
                .map(Entry::read)
                .collect::<laravel::Result<Vec<_>>>()
        })
        .await
        .map_err(answer)?;
    if entries.is_empty() && Buckets::of(project).get(bucket).is_none() {
        return Err(missing(project, bucket));
    }
    let more = entries.len() > limit as usize;
    entries.truncate(limit as usize);
    let next = entries.last().filter(|_| more).map(|entry| entry.path.clone());

    Ok(Found { entries, next })
}

pub async fn delete(
    connections: &ProjectConnections,
    project: &Project,
    caller: &Caller,
    bucket: &str,
    path: &str,
) -> laravel::Result<Deleted> {
    let entry = open(connections, project)?
        .run(caller, async |tx| {
            let removed = remove_row(tx, bucket, path).await?;
            if removed.is_some() {
                let summary = format!("Deleted the file {path} in {bucket}");
                audit::on_project_by_person(project.id, "file.deleted", summary).await?;
            }

            Ok(removed)
        })
        .await
        .map_err(answer)?
        .ok_or_else(|| missing(project, bucket))?;
    // It's gone for everyone now. If the storage doesn't answer, the clean-up removes the content later...
    if let Err(error) = file_cleaning::discard(project, entry.version).await {
        laravel::report(error);
    }

    Ok(Deleted { deleted: entry.id })
}

/// Delete a file as whoever `tx` belongs to, if they can see one. Its content is still there after this.
pub(super) async fn remove_row(tx: &mut Transaction<'_>, bucket: &str, path: &str) -> laravel::Result<Option<Entry>> {
    let Some(entry) = by_path(tx, bucket, path).await? else {
        return Ok(None);
    };
    let deleted = tx
        .query("DELETE FROM storage.files WHERE id = $1::uuid AND version = $2::uuid")
        .bind(entry.id.as_str())
        .bind(entry.version.to_string())
        .delete()
        .await?;
    if deleted == 0 {
        return Err(not_changed(tx, &entry, "delete").await?);
    }

    Ok(Some(entry))
}

/// An address for a file in a public bucket, for anyone who asks.
pub async fn public_address(
    connections: &ProjectConnections,
    reference: &str,
    bucket: &str,
    path: &str,
) -> laravel::Result<String> {
    // The same answer for everything that isn't there, so it tells nobody which projects and buckets exist...
    let nothing = || {
        ApiError::build(
            ErrorCode::NotFound,
            "There is no public file at this address.",
            "Files in other buckets need `/api/v1/storage/{bucket}/{path}` and a key.",
        )
    };
    let project = Project::query()
        .filter(Project::reference.eq(reference))
        .first()
        .await?
        .ok_or_else(nothing)?;
    if !Buckets::of(&project).get(bucket).is_some_and(|bucket| bucket.public) {
        return Err(nothing());
    }
    metering::count_request(project.id, Sender::Stranger).await?;
    let entry = open(connections, &project)?
        .read(&Caller::Service, async |tx| by_path(tx, bucket, path).await)
        .await
        .map_err(answer)?
        .ok_or_else(nothing)?;
    let stored = storage_space::find(project.id, entry.version)
        .await?
        .ok_or_else(nothing)?;

    Folder::of(&project.reference).await?.sign_download(stored.id).await
}

/// The project's database, if it has files.
pub(super) fn open(connections: &ProjectConnections, project: &Project) -> laravel::Result<ProjectDatabase> {
    let database = connections.open(project)?;
    if project.schema_version < SINCE_SCHEMA {
        return Err(ApiError::build(
            ErrorCode::ProjectNotReady,
            "This project was made before StacShip had files.",
            "Whoever runs the StacShip server upgrades it with the command `projects:upgrade`.",
        ));
    }

    Ok(database)
}

pub(super) fn check(project: &Project, bucket: &str, wanted: &Wanted) -> laravel::Result<()> {
    let buckets = Buckets::of(project);
    let Some(settings) = buckets.get(bucket) else {
        return Err(no_bucket(&buckets, bucket));
    };
    if !is_path(&wanted.path) {
        return Err(ApiError::build(
            ErrorCode::InvalidBody,
            "`path` can't be used for a file.",
            format!(
                "Use up to {MAX_PATH} bytes such as `trips/2026/beach.jpg`, without a slash at the start or end, empty \
                 parts, `.`, `..`, `\\` and control characters."
            ),
        ));
    }
    if !is_type(&wanted.r#type) {
        return Err(ApiError::build(
            ErrorCode::InvalidBody,
            "`type` isn't a type of file.",
            "Use one such as `image/png` or `application/pdf`.",
        ));
    }
    if wanted.size < 0 {
        return Err(ApiError::build(
            ErrorCode::InvalidBody,
            "`size` can't be below zero.",
            "Send how many bytes the file has.",
        ));
    }
    if wanted.size > settings.largest() {
        return Err(ApiError::build(
            ErrorCode::FileTooLarge,
            format!(
                "This file has {}, and bucket `{bucket}` takes {} at most.",
                in_words(wanted.size),
                in_words(settings.largest())
            ),
            "Send a smaller file, or raise `max_size` in `[buckets]` of `stacship.toml`.",
        ));
    }
    if !settings.takes(&wanted.r#type) {
        return Err(ApiError::build(
            ErrorCode::FileTypeRefused,
            format!("Bucket `{bucket}` doesn't take files of type `{}`.", wanted.r#type),
            format!(
                "It takes {}. `types` in `[buckets]` of `stacship.toml` decides.",
                settings.types.join(", ")
            ),
        ));
    }

    Ok(())
}

/// Paths are never part of a name in the storage, so this only keeps them readable, and the same in every address.
fn is_path(path: &str) -> bool {
    path.len() <= MAX_PATH
        && !path.contains(|c: char| c.is_control() || c == '\\')
        && path.split('/').all(|part| !["", ".", ".."].contains(&part))
}

/// Who an upload belongs to, so nobody else can report it.
pub(super) fn name_of(caller: &Caller) -> String {
    match caller {
        Caller::Service => "key".into(),
        Caller::Anonymous => "anyone".into(),
        Caller::SignedIn(session) => format!("user {}", session.user_id),
        Caller::Account(id) => format!("user {id}"),
        Caller::Outside(outside) => format!("user {} of {}", outside.subject, outside.issuer),
        Caller::User(claims) => format!("user {}", claims["sub"].as_str().unwrap_or_default()),
    }
}

/// What to save in `storage.files`.
pub(super) struct NewFile<'a> {
    pub version: Uuid,
    pub bucket: &'a str,
    pub path: &'a str,
    pub size: i64,
    pub file_type: &'a str,
    pub replaces: bool,
}

impl NewFile<'_> {
    /// Add or replace the file, as whoever `tx` belongs to. Returns the version it had before, too.
    pub async fn write(&self, tx: &mut Transaction<'_>) -> laravel::Result<(Entry, Option<Uuid>)> {
        let version = self.version.to_string();
        let Some(old) = by_path(tx, self.bucket, self.path).await? else {
            return self.add(tx).await.map(|entry| (entry, None));
        };
        if old.version == self.version {
            // An earlier try saved it and stopped after that...
            return Ok((old, None));
        }
        if !self.replaces {
            return Err(ApiError::build(
                ErrorCode::AlreadyExists,
                format!(
                    "There is already a file at `{}` in bucket `{}`.",
                    self.path, self.bucket
                ),
                "Use another path, or start the upload with `\"replace\": true`.",
            ));
        }
        let changed = tx
            .query(
                "UPDATE storage.files SET version = $3::uuid, size = $4, type = $5, updated_at = now()
                 WHERE id = $1::uuid AND version = $2::uuid",
            )
            .bind(old.id.as_str())
            .bind(old.version.to_string())
            .bind(version)
            .bind(self.size)
            .bind(self.file_type)
            .update()
            .await?;
        if changed == 0 {
            return Err(not_changed(tx, &old, "replace").await?);
        }
        let replaced = old.version;

        Ok((
            Entry {
                version: self.version,
                size: self.size,
                file_type: self.file_type.into(),
                updated_at: now_and_user(tx).await?.0,
                ..old
            },
            Some(replaced),
        ))
    }

    /// Without `RETURNING`, because not everyone who may add a file may also read it.
    async fn add(&self, tx: &mut Transaction<'_>) -> laravel::Result<Entry> {
        let version = self.version.to_string();
        tx.query(
            "INSERT INTO storage.files (id, version, bucket, path, owner, size, type)
             VALUES ($1::uuid, $1::uuid, $2, $3, auth.uid(), $4, $5)",
        )
        .bind(version.as_str())
        .bind(self.bucket)
        .bind(self.path)
        .bind(self.size)
        .bind(self.file_type)
        .insert()
        .await
        .map_err(taken)?;
        let (now, owner) = now_and_user(tx).await?;

        Ok(Entry {
            id: version,
            bucket: self.bucket.into(),
            path: self.path.into(),
            owner,
            size: self.size,
            file_type: self.file_type.into(),
            version: self.version,
            created_at: now.clone(),
            updated_at: now,
        })
    }
}

async fn now_and_user(tx: &mut Transaction<'_>) -> laravel::Result<(String, Option<String>)> {
    let row = tx
        .query("SELECT to_json(now()) #>> '{}' AS now, auth.uid()::text AS uid")
        .select_one()
        .await?
        .ok_or_else(|| laravel::Error::msg("Postgres doesn't know the time"))?;

    Ok((row.try_get("now")?, row.try_get("uid")?))
}

/// Why a file that can be read wasn't changed.
async fn not_changed(tx: &mut Transaction<'_>, old: &Entry, what: &str) -> laravel::Result<laravel::Error> {
    let now = by_path(tx, &old.bucket, &old.path).await?;
    if now.is_none_or(|now| now.version != old.version) {
        return Ok(ApiError::build(
            ErrorCode::WriteConflict,
            "Another request changed this file at the same time.",
            "Send the request again.",
        ));
    }

    Ok(ApiError::build(
        ErrorCode::PermissionDenied,
        format!("No policy lets you {what} this file."),
        "Allow it with a policy for `storage.files` in the project's `policies` folder, or use a secret key on a server.",
    ))
}

fn taken(error: laravel::Error) -> laravel::Error {
    let code = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
        .and_then(|server| server.code.as_deref());
    if code != Some("23505") {
        return error;
    }

    ApiError::build(
        ErrorCode::AlreadyExists,
        "There is already a file at this path, and no policy lets you read it.",
        "Use another path. Paths that start with the user's ID never collide.",
    )
}

pub(super) async fn by_path(tx: &mut Transaction<'_>, bucket: &str, path: &str) -> laravel::Result<Option<Entry>> {
    // Postgres can't take one, and no path has one...
    if path.contains('\0') || bucket.contains('\0') {
        return Ok(None);
    }
    let sql = format!("SELECT {COLUMNS} FROM storage.files WHERE bucket = $1 AND path = $2");

    tx.query(laravel::db::AssertSqlSafe(sql))
        .bind(bucket)
        .bind(path)
        .select_one()
        .await?
        .as_ref()
        .map(Entry::read)
        .transpose()
}

async fn by_version(tx: &mut Transaction<'_>, version: Uuid) -> laravel::Result<Option<Entry>> {
    let sql = format!("SELECT {COLUMNS} FROM storage.files WHERE version = $1::uuid");

    tx.query(laravel::db::AssertSqlSafe(sql))
        .bind(version.to_string())
        .select_one()
        .await?
        .as_ref()
        .map(Entry::read)
        .transpose()
}

/// Without `stored`, there is no content.
pub(super) async fn show(
    project: &Project,
    folder: &Folder,
    entry: Entry,
    stored: Option<&StoredFile>,
) -> laravel::Result<File> {
    let is_public = Buckets::of(project)
        .get(&entry.bucket)
        .is_some_and(|bucket| bucket.public);
    let (url, url_expires_at) = match stored {
        None => (None, None),
        Some(_) if is_public => (Some(lasting_address(project, &entry)), None),
        Some(stored) => {
            let until = laravel::now() + ADDRESS_MINUTES.minutes();
            (Some(folder.sign_download(stored.id).await?), Some(until.into()))
        }
    };

    Ok(File {
        // The project's SQL can write anything into its row, so what we saw ourselves counts...
        size: stored.map_or(entry.size, |stored| stored.size),
        r#type: stored.map_or(entry.file_type, |stored| stored.r#type.clone()),
        id: entry.id,
        bucket: entry.bucket,
        path: entry.path,
        owner: entry.owner,
        created_at: entry.created_at,
        updated_at: entry.updated_at,
        url,
        url_expires_at,
    })
}

fn lasting_address(project: &Project, entry: &Entry) -> String {
    let config = laravel::config();
    let base = config.section::<App>().url.trim_end_matches('/').to_owned();
    let encode = |text: &str| utf8_percent_encode(text, PLAIN).to_string();

    format!(
        "{base}/api/v1/public/{}/{}/{}",
        project.reference,
        encode(&entry.bucket),
        encode(&entry.path)
    )
}

fn no_upload() -> laravel::Error {
    ApiError::build(
        ErrorCode::NotFound,
        "There is no such upload.",
        "It may have taken too long, or belong to someone else. Start another one.",
    )
}

fn incomplete(message: &'static str, fix: &'static str) -> laravel::Error {
    ApiError::build(ErrorCode::UploadIncomplete, message, fix)
}

fn no_bucket(buckets: &Buckets, bucket: &str) -> laravel::Error {
    let names = buckets.names();

    ApiError::build(
        ErrorCode::BucketNotFound,
        format!("This project has no bucket `{bucket}`."),
        if names.is_empty() {
            format!("Add `[buckets.{bucket}]` to `stacship.toml` and run `stacship deploy`.")
        } else {
            format!(
                "Use one of its buckets: {names}. New ones come from `[buckets]` in `stacship.toml` and `stacship deploy`."
            )
        },
    )
}

/// A file that a policy hides is one that doesn't exist, as in the Data API.
pub(super) fn missing(project: &Project, bucket: &str) -> laravel::Error {
    let buckets = Buckets::of(project);
    if buckets.get(bucket).is_none() {
        return no_bucket(&buckets, bucket);
    }

    ApiError::build(
        ErrorCode::NotFound,
        "There is no file at this path that you can read.",
        "Check the path, and that a policy for `storage.files` lets this user read it.",
    )
}

fn answer(error: laravel::Error) -> laravel::Error {
    data_api::answer(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_plain() {
        for right in [
            "a.png",
            "trips/2026/beach.jpg",
            "Größe 1.pdf",
            "a..b",
            ".hidden",
            "a?b#c%2e",
        ] {
            assert!(is_path(right), "{right}");
        }
        let long = "a".repeat(501);
        for wrong in [
            "", "/a", "a/", "a//b", "../a", "a/../b", "a/..", ".", "a/./b", "a\\b", "a\nb", "a\0b", &long,
        ] {
            assert!(!is_path(wrong), "{wrong:?}");
        }
    }
}
