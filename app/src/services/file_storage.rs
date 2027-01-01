//! The S3 storage behind every project's files. An app's files never pass through this server: it signs addresses, and
//! tells the storage to copy and delete. Only the small files that agents use are read and written here.
//!
//! Each project has a folder. An upload goes to `uploads/<id>` in it, and is copied to `files/<id>` once it's checked. No
//! address is ever signed for writing there, so nobody can change a file after the check.

use std::error::Error as StdError;
use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt, stream};
use laravel::config::filesystems::{DiskConfig, Filesystems};
use laravel::storage::aws_sdk_s3::error::{DisplayErrorContext, ProvideErrorMetadata, SdkError};
use laravel::storage::aws_sdk_s3::presigning::{PresignedRequest, PresigningConfig};
use laravel::storage::aws_sdk_s3::primitives::ByteStream;
use laravel::storage::aws_sdk_s3::types::{CorsConfiguration, CorsRule};
use laravel::storage::{self, S3Bucket};
use laravel::str::Uuid;
use tokio::time::timeout;

use super::provisioning::ProjectRef;
use super::storage_space::ADDRESS_MINUTES;
use crate::errors::{ApiError, ErrorCode};

pub(super) const DISK: &str = "s3";
const ANSWER_LIMIT: Duration = Duration::from_secs(15);
/// Sending or getting an agent's whole file.
const CONTENT_LIMIT: Duration = Duration::from_secs(60);
/// Copying takes longer the larger a file is.
const COPY_LIMIT: Duration = Duration::from_secs(300);
/// How many files are deleted at the same time.
const AT_ONCE: usize = 16;

/// Where a file is in a project's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Upload,
    File,
}

impl Place {
    fn folder(self) -> &'static str {
        match self {
            Self::Upload => "uploads",
            Self::File => "files",
        }
    }
}

/// What someone uploaded.
pub(super) struct Uploaded {
    pub size: i64,
    pub file_type: String,
    version: Option<String>,
}

/// Something in a project's folder.
pub(super) struct Found {
    pub place: Place,
    pub id: Uuid,
}

/// One project's folder.
pub(super) struct Folder {
    storage: S3Bucket,
    project: String,
}

/// Whether this server has a storage for files.
pub fn is_configured() -> bool {
    let config = laravel::config();

    matches!(config.section::<Filesystems>().disks.get(DISK), Some(DiskConfig::S3(disk)) if !disk.bucket.is_empty())
}

async fn storage() -> laravel::Result<S3Bucket> {
    if !is_configured() {
        return Err(ApiError::build(
            ErrorCode::StorageUnreachable,
            "This StacShip server has no storage for files.",
            "Whoever runs the server sets `AWS_BUCKET` and the other `AWS_` settings, and then runs `storage:prepare`.",
        ));
    }

    storage::disk(DISK)?.s3_bucket().await
}

/// Let browsers upload to the storage from every website. The addresses are what protects it.
pub async fn prepare() -> laravel::Result<()> {
    let storage = storage().await?;
    let rule = CorsRule::builder()
        .allowed_origins("*")
        .allowed_methods("GET")
        .allowed_methods("HEAD")
        .allowed_methods("PUT")
        .allowed_headers("*")
        .expose_headers("ETag")
        .max_age_seconds(3600)
        .build()?;
    let rules = CorsConfiguration::builder().cors_rules(rule).build()?;
    storage
        .client
        .put_bucket_cors()
        .bucket(&storage.bucket)
        .cors_configuration(rules)
        .send()
        .await
        .map_err(|error| laravel::Error::msg(DisplayErrorContext(error).to_string()))?;

    Ok(())
}

impl Folder {
    pub async fn of(project: &str) -> laravel::Result<Self> {
        // Its characters are safe in an address...
        let project = ProjectRef::new(project)?;

        Ok(Self {
            storage: storage().await?,
            project: project.database().into(),
        })
    }

    fn key(&self, place: Place, id: Uuid) -> laravel::Result<String> {
        self.storage.key(&format!("{}/{}/{id}", self.project, place.folder()))
    }

    /// An address that takes one upload of exactly this size and type, and the headers to send with it.
    pub async fn sign_upload(
        &self,
        id: Uuid,
        size: i64,
        file_type: &str,
    ) -> laravel::Result<(String, Vec<(String, String)>)> {
        let signed = self
            .storage
            .client
            .put_object()
            .bucket(&self.storage.bucket)
            .key(self.key(Place::Upload, id)?)
            .content_length(size)
            .content_type(file_type)
            .presigned(lifetime()?)
            .await
            .map_err(unreachable)?;
        // Clients count the size themselves, and browsers don't let anyone set it...
        let headers = signed
            .headers()
            .filter(|(name, _)| !name.eq_ignore_ascii_case("content-length"))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();

        Ok((signed.uri().to_owned(), headers))
    }

    /// An address to read a file.
    pub async fn sign_download(&self, id: Uuid) -> laravel::Result<String> {
        let signed: PresignedRequest = self
            .storage
            .client
            .get_object()
            .bucket(&self.storage.bucket)
            .key(self.key(Place::File, id)?)
            .presigned(lifetime()?)
            .await
            .map_err(unreachable)?;

        Ok(signed.uri().to_owned())
    }

    /// What was uploaded, if anything.
    pub async fn uploaded(&self, id: Uuid) -> laravel::Result<Option<Uploaded>> {
        let request = self
            .storage
            .client
            .head_object()
            .bucket(&self.storage.bucket)
            .key(self.key(Place::Upload, id)?);
        let head = match timeout(ANSWER_LIMIT, request.send()).await.map_err(late)? {
            Ok(head) => head,
            Err(error) if status(&error) == Some(404) => return Ok(None),
            Err(error) => return Err(unreachable(error)),
        };

        Ok(Some(Uploaded {
            size: head.content_length().unwrap_or_default(),
            file_type: head.content_type().unwrap_or_default().into(),
            version: head.e_tag().map(Into::into),
        }))
    }

    /// Copy an upload to where files are. Returns false when it isn't what was checked any more.
    pub async fn keep(&self, id: Uuid, checked: &Uploaded) -> laravel::Result<bool> {
        let source = format!("{}/{}", self.storage.bucket, self.key(Place::Upload, id)?);
        let request = self
            .storage
            .client
            .copy_object()
            .bucket(&self.storage.bucket)
            .key(self.key(Place::File, id)?)
            .copy_source(source)
            .set_copy_source_if_match(checked.version.clone());

        match timeout(COPY_LIMIT, request.send()).await.map_err(late)? {
            Ok(_) => Ok(true),
            Err(error) if matches!(status(&error), Some(404 | 412)) => Ok(false),
            Err(error) => Err(unreachable(error)),
        }
    }

    /// The content of a file. Only for small ones, because all of it is in memory.
    pub async fn read(&self, id: Uuid) -> laravel::Result<Vec<u8>> {
        let request = self
            .storage
            .client
            .get_object()
            .bucket(&self.storage.bucket)
            .key(self.key(Place::File, id)?);
        let content = async {
            let found = request.send().await.map_err(unreachable)?;

            found.body.collect().await.map_err(|error| {
                laravel::report(laravel::Error::msg(format!("the storage: {error}")));

                refuse()
            })
        };

        Ok(timeout(CONTENT_LIMIT, content).await.map_err(late)??.to_vec())
    }

    /// Save the content of a file that nobody uploaded.
    pub async fn write(&self, id: Uuid, file_type: &str, content: Vec<u8>) -> laravel::Result<()> {
        let request = self
            .storage
            .client
            .put_object()
            .bucket(&self.storage.bucket)
            .key(self.key(Place::File, id)?)
            .content_type(file_type)
            .body(ByteStream::from(content));

        timeout(CONTENT_LIMIT, request.send())
            .await
            .map_err(late)?
            .map(drop)
            .map_err(unreachable)
    }

    pub async fn remove(&self, place: Place, id: Uuid) -> laravel::Result<()> {
        self.remove_key(self.key(place, id)?).await
    }

    async fn remove_key(&self, key: String) -> laravel::Result<()> {
        let request = self
            .storage
            .client
            .delete_object()
            .bucket(&self.storage.bucket)
            .key(key);

        // Fine when there is nothing...
        match timeout(ANSWER_LIMIT, request.send()).await.map_err(late)? {
            Ok(_) => Ok(()),
            Err(error) if status(&error) == Some(404) => Ok(()),
            Err(error) => Err(unreachable(error)),
        }
    }

    /// Up to 1000 names in the folder that come after `after`, and whether there may be more.
    async fn keys(&self, after: Option<String>) -> laravel::Result<(Vec<String>, bool)> {
        let request = self
            .storage
            .client
            .list_objects_v2()
            .bucket(&self.storage.bucket)
            .prefix(self.prefix()?)
            .set_start_after(after);
        let page = timeout(ANSWER_LIMIT, request.send())
            .await
            .map_err(late)?
            .map_err(unreachable)?;
        let keys = page
            .contents()
            .iter()
            .filter_map(|object| object.key().map(Into::into))
            .collect();

        Ok((keys, page.is_truncated() == Some(true)))
    }

    /// Ends with a slash, or `p_a` would also be the start of `p_ab`.
    fn prefix(&self) -> laravel::Result<String> {
        Ok(format!("{}/", self.storage.key(&self.project)?))
    }

    /// What's in the folder, 1000 at a time, and where to go on.
    pub async fn list(&self, after: Option<String>) -> laravel::Result<(Vec<Found>, Option<String>)> {
        let prefix = self.prefix()?;
        let (keys, more) = self.keys(after).await?;
        let found = keys
            .iter()
            .filter_map(|key| {
                let (folder, id) = key.strip_prefix(&prefix)?.split_once('/')?;
                let place = [Place::Upload, Place::File]
                    .into_iter()
                    .find(|place| place.folder() == folder)?;

                Some(Found {
                    place,
                    id: id.parse().ok()?,
                })
            })
            .collect();

        Ok((found, keys.last().filter(|_| more).cloned()))
    }

    /// Delete everything in the folder.
    pub async fn clear(&self) -> laravel::Result<()> {
        loop {
            let (keys, more) = self.keys(None).await?;
            stream::iter(keys)
                .map(|key| self.remove_key(key))
                .buffer_unordered(AT_ONCE)
                .try_collect::<()>()
                .await?;
            if !more {
                return Ok(());
            }
        }
    }
}

fn lifetime() -> laravel::Result<PresigningConfig> {
    Ok(PresigningConfig::expires_in(Duration::from_secs(
        ADDRESS_MINUTES.unsigned_abs() * 60,
    ))?)
}

fn status<E>(error: &SdkError<E>) -> Option<u16> {
    error.raw_response().map(|response| response.status().as_u16())
}

/// Callers learn that it's not their mistake. What it was is only for our log.
fn unreachable<E>(error: SdkError<E>) -> laravel::Error
where
    E: StdError + ProvideErrorMetadata + Send + Sync + 'static,
{
    laravel::report(laravel::Error::msg(format!(
        "the storage: {}",
        DisplayErrorContext(error)
    )));

    refuse()
}

fn late(_: tokio::time::error::Elapsed) -> laravel::Error {
    laravel::report(laravel::Error::msg("the storage took too long to answer"));

    refuse()
}

fn refuse() -> laravel::Error {
    ApiError::build(
        ErrorCode::StorageUnreachable,
        "The storage for files doesn't answer.",
        "Try again in a moment.",
    )
}
