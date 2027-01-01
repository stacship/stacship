//! Files that agents read and change. Unlike an app's uploads, their content passes through the worker, so they are small.

use laravel::str::Uuid;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::failures::mistake;
use super::file_storage::Folder;
use super::files::{self, Entry, File, NewFile, Wanted};
use super::project_connections::ProjectConnections;
use super::project_database::{Caller, ProjectDatabase};
use super::storage_space::{self, NewUpload, in_words};
use super::{data_api, file_cleaning, limits};
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// On its way into an agent, a file takes about 14 times its size in the worker's memory.
const MAX_READ: i64 = 2_000_000;
/// How long to wait before looking whether the project uses content whose save failed. It may still be going on.
const DOUBT_MINUTES: i64 = 1;

/// The files that one call of an agent may use.
pub(super) struct AgentFiles<'a> {
    pub connections: &'a ProjectConnections,
    pub project: &'a Project,
    pub caller: &'a Caller,
    pub run: &'a str,
    /// Which call of the run this is. The same when a step runs again.
    pub key: &'a str,
}

/// What a finished write leaves for the case that it's asked again.
#[derive(Serialize, Deserialize)]
struct Written {
    file: Entry,
    replaced: Option<Uuid>,
}

impl AgentFiles<'_> {
    pub async fn find(&self, bucket: &str, path: &str) -> laravel::Result<Option<File>> {
        match files::get(self.connections, self.project, self.caller, bucket, path).await {
            Ok(file) => Ok(Some(file)),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn read(&self, bucket: &str, path: &str) -> laravel::Result<Vec<u8>> {
        let entry = files::open(self.connections, self.project)?
            .read(self.caller, async |tx| files::by_path(tx, bucket, path).await)
            .await
            .map_err(data_api::answer)?
            .ok_or_else(|| files::missing(self.project, bucket))?;
        let stored = storage_space::find(self.project.id, entry.version)
            .await?
            .ok_or_else(|| mistake(format!("the content of `{path}` is gone")))?;
        if stored.size > MAX_READ {
            return Err(mistake(format!(
                "`{path}` has {}, and an agent can read {} at once. Give its `url` to whoever needs the content",
                in_words(stored.size),
                in_words(MAX_READ)
            )));
        }

        Folder::of(&self.project.reference).await?.read(stored.id).await
    }

    /// Save a file, once for each call of the run.
    pub async fn write(&self, bucket: &str, wanted: &Wanted, content: Vec<u8>) -> laravel::Result<File> {
        let database = files::open(self.connections, self.project)?;
        let folder = Folder::of(&self.project.reference).await?;
        // First, because the file from before would be in the way of the same one, and takes space...
        let from_before = async || database.change_from_before(self.caller, self.run, self.key).await;
        let written = match from_before().await? {
            Some(saved) => serde_json::from_value(saved)?,
            None => match self.save(&database, &folder, bucket, wanted, content).await {
                Ok(written) => written,
                // Another worker with the same call may have been faster, and then its file was in the way...
                Err(error) => serde_json::from_value(from_before().await?.ok_or(error)?)?,
            },
        };
        let stored = storage_space::find(self.project.id, written.file.version).await?;

        files::show(self.project, &folder, written.file, stored.as_ref()).await
    }

    async fn save(
        &self,
        database: &ProjectDatabase,
        folder: &Folder,
        bucket: &str,
        wanted: &Wanted,
        content: Vec<u8>,
    ) -> laravel::Result<Written> {
        files::check(self.project, bucket, wanted)?;
        files::try_write(database, self.caller, bucket, wanted).await?;

        let upload = NewUpload {
            path: &wanted.path,
            size: wanted.size,
            file_type: &wanted.r#type,
            replaces: wanted.replace,
        };
        let uploader = files::name_of(self.caller);
        let kept = storage_space::reserve(self.project.id, bucket, &uploader, &upload).await?;
        let saved = async {
            folder.write(kept.id, &kept.r#type, content).await?;
            let file = NewFile {
                version: kept.id,
                bucket,
                path: &wanted.path,
                size: wanted.size,
                file_type: &wanted.r#type,
                replaces: wanted.replace,
            };

            database
                .change_once(self.caller, self.run, self.key, async |tx| {
                    let (file, replaced) = file.write(tx).await?;

                    Ok(serde_json::to_value(Written { file, replaced })?)
                })
                .await
                .map_err(data_api::answer)
        }
        .await;
        let written: Written = match saved {
            Ok(saved) => serde_json::from_value(saved)?,
            Err(error) => {
                // The connection may have been lost after the save, so the clean-up looks before it removes anything...
                storage_space::check_after(&[kept.id], DOUBT_MINUTES).await?;

                return Err(error);
            }
        };
        if written.file.version == kept.id {
            storage_space::settle(kept.id, written.replaced).await?;
            if let Err(error) = limits::warn([self.project.id]).await {
                laravel::report(error);
            }
        } else {
            // Another worker with the same call was faster...
            storage_space::check_after(&[kept.id], DOUBT_MINUTES).await?;
        }

        Ok(written)
    }

    /// Returns whether there was a file that the caller may see.
    pub async fn delete(&self, bucket: &str, path: &str) -> laravel::Result<bool> {
        let database = files::open(self.connections, self.project)?;
        let deleted: Value = database
            .change_once(self.caller, self.run, self.key, async |tx| {
                let version = files::remove_row(tx, bucket, path).await?.map(|entry| entry.version);

                Ok(serde_json::to_value(version)?)
            })
            .await
            .map_err(data_api::answer)?;
        let Some(version) = serde_json::from_value::<Option<Uuid>>(deleted)? else {
            return Ok(false);
        };
        if let Err(error) = file_cleaning::discard(self.project, version).await {
            laravel::report(error);
        }

        Ok(true)
    }
}

fn is_missing(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|error| error.code == ErrorCode::NotFound)
}
