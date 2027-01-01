//! Keeps copies of databases in the S3 storage, encrypted before they leave this server.
//!
//! A copy is cut into parts of 8 MB, so that one of any size only takes that much memory. Each part is encrypted with
//! AES-256-GCM and the copy's own key. The number of the part, and whether it's the last, go into the nonce: a part that
//! is missing, changed or in the wrong place can't be decrypted. Without its row in our database, a copy is only noise.

use std::time::Duration;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use laravel::storage::aws_sdk_s3::error::{DisplayErrorContext, ProvideErrorMetadata, SdkError};
use laravel::storage::aws_sdk_s3::primitives::{ByteStream, DateTime};
use laravel::storage::aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
use laravel::storage::{self, S3Bucket};
use laravel::str::Uuid;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use super::file_storage;
use super::provisioning::ProjectRef;
use crate::config::backups::Backups;

/// Larger than the 5 MB that S3 wants for all parts but the last.
const PART: usize = 8 * 1024 * 1024;
const TAG: usize = 16;
/// For one part.
const PART_LIMIT: Duration = Duration::from_secs(300);
/// What nobody knows is removed when it's older, because someone may still be saving it.
const STRAY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// The key of one copy.
pub(super) struct Key(LessSafeKey);

impl Key {
    /// A new one, and how to write it down.
    pub fn new() -> laravel::Result<(Self, String)> {
        let mut bytes = [0; 32];
        aws_lc_rs::rand::fill(&mut bytes)?;

        Ok((Self::of(&bytes)?, hex::encode(bytes)))
    }

    pub fn read(written: &str) -> laravel::Result<Self> {
        Self::of(&hex::decode(written)?)
    }

    fn of(bytes: &[u8]) -> laravel::Result<Self> {
        Ok(Self(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, bytes)?)))
    }

    fn close(&self, number: u32, is_last: bool, part: &mut Vec<u8>) -> laravel::Result<()> {
        Ok(self
            .0
            .seal_in_place_append_tag(nonce(number, is_last), Aad::empty(), part)?)
    }

    fn open<'a>(&self, number: u32, is_last: bool, part: &'a mut [u8]) -> laravel::Result<&'a [u8]> {
        self.0
            .open_in_place(nonce(number, is_last), Aad::empty(), part)
            .map(|part| &*part)
            .map_err(|_| laravel::Error::msg("the copy was changed, or its key is wrong"))
    }
}

/// Every copy has a key of its own, so the number of the part is enough to never use one twice.
fn nonce(number: u32, is_last: bool) -> Nonce {
    let mut nonce = [0; 12];
    nonce[..4].copy_from_slice(&number.to_be_bytes());
    nonce[4] = u8::from(is_last);

    Nonce::assume_unique_for_key(nonce)
}

/// One project's copies.
pub(super) struct Vault {
    storage: S3Bucket,
    bucket: String,
    folder: String,
}

impl Vault {
    /// `None` on a server without a storage.
    pub async fn of(project: &str) -> laravel::Result<Option<Self>> {
        if !file_storage::is_configured() {
            return Ok(None);
        }
        // Its characters are safe in an address...
        let project = ProjectRef::new(project)?;
        let storage = storage::disk(file_storage::DISK)?.s3_bucket().await?;
        let own_bucket = laravel::config().section::<Backups>().bucket.clone();

        Ok(Some(Self {
            bucket: own_bucket
                .filter(|bucket| !bucket.is_empty())
                .unwrap_or_else(|| storage.bucket.clone()),
            // No project's folder of files can have this name...
            folder: storage.key(&format!("backups/{}", project.database()))?,
            storage,
        }))
    }

    fn name(&self, object: Uuid) -> String {
        format!("{}/{object}", self.folder)
    }

    /// Save everything that `source` says, unless `check` then finds that something was wrong with it. Returns the size.
    pub async fn save(
        &self,
        object: Uuid,
        key: &Key,
        source: &mut (impl AsyncRead + Unpin),
        check: impl AsyncFnOnce() -> laravel::Result<()>,
    ) -> laravel::Result<i64> {
        let mut parts = Parts::new(source);
        let mut first = parts.next().await?;
        key.close(0, first.is_last, &mut first.content)?;
        let mut size = first.content.len();
        if first.is_last {
            check().await?;
            let request = self
                .storage
                .client
                .put_object()
                .bucket(&self.bucket)
                .key(self.name(object))
                .body(ByteStream::from(first.content));
            answer(request.send()).await?;
            return Ok(i64::try_from(size)?);
        }

        let client = &self.storage.client;
        let name = self.name(object);
        let upload = answer(client.create_multipart_upload().bucket(&self.bucket).key(&name).send()).await?;
        let upload = upload
            .upload_id()
            .ok_or_else(|| laravel::Error::msg("the storage: no id for the upload"))?;
        let all = async {
            let (mut part, mut number, mut done) = (first, 1, Vec::new());
            loop {
                let is_last = part.is_last;
                let request = client
                    .upload_part()
                    .bucket(&self.bucket)
                    .key(&name)
                    .upload_id(upload)
                    .part_number(number)
                    .body(ByteStream::from(part.content));
                let saved = answer(request.send()).await?;
                done.push(
                    CompletedPart::builder()
                        .part_number(number)
                        .set_e_tag(saved.e_tag().map(Into::into))
                        .build(),
                );
                if is_last {
                    break;
                }
                part = parts.next().await?;
                key.close(u32::try_from(number)?, part.is_last, &mut part.content)?;
                size += part.content.len();
                number += 1;
            }
            check().await?;
            let request = client
                .complete_multipart_upload()
                .bucket(&self.bucket)
                .key(&name)
                .upload_id(upload)
                .multipart_upload(CompletedMultipartUpload::builder().set_parts(Some(done)).build());
            answer(request.send()).await.map(drop)
        };
        if let Err(error) = all.await {
            // What stays is removed with the strays...
            let _ = self.give_up(&name, upload).await;
            return Err(error);
        }

        Ok(i64::try_from(size)?)
    }

    async fn give_up(&self, name: &str, upload: &str) -> laravel::Result<()> {
        let request = self
            .storage
            .client
            .abort_multipart_upload()
            .bucket(&self.bucket)
            .key(name)
            .upload_id(upload);

        answer(request.send()).await.map(drop)
    }

    /// Give a copy of this size to `sink`, one part after the other. Each is asked for on its own, so it doesn't matter
    /// how long the sink takes.
    pub async fn read(
        &self,
        object: Uuid,
        size: i64,
        key: &Key,
        sink: &mut (impl AsyncWrite + Unpin),
    ) -> laravel::Result<()> {
        let (size, whole) = (usize::try_from(size)?, PART + TAG);
        for (number, start) in (0..size).step_by(whole).enumerate() {
            let end = (start + whole).min(size);
            let request = self
                .storage
                .client
                .get_object()
                .bucket(&self.bucket)
                .key(self.name(object))
                .range(format!("bytes={start}-{}", end - 1));
            let content = async {
                let found = answer(request.send()).await?;

                found
                    .body
                    .collect()
                    .await
                    .map(|content| content.to_vec())
                    .map_err(|error| laravel::Error::msg(format!("the storage: {error}")))
            };
            let mut content = timeout(PART_LIMIT, content).await??;
            sink.write_all(key.open(u32::try_from(number)?, end == size, &mut content)?)
                .await?;
        }
        sink.shutdown().await?;

        Ok(())
    }

    pub async fn remove(&self, object: Uuid) -> laravel::Result<()> {
        self.remove_name(&self.name(object)).await
    }

    async fn remove_name(&self, name: &str) -> laravel::Result<()> {
        let request = self.storage.client.delete_object().bucket(&self.bucket).key(name);

        answer(request.send()).await.map(drop)
    }

    /// Remove everything, because the project is being removed.
    pub async fn clear(&self) -> laravel::Result<()> {
        self.remove_others(None).await
    }

    /// Remove what a server left behind that stopped while it was saving.
    pub async fn remove_strays(&self, known: &[Uuid]) -> laravel::Result<()> {
        self.remove_others(Some(known)).await
    }

    /// All, or only what isn't in `known` and is older than a day.
    async fn remove_others(&self, known: Option<&[Uuid]>) -> laravel::Result<()> {
        let client = &self.storage.client;
        let since = laravel::now().timestamp().as_second() - i64::try_from(STRAY_AFTER.as_secs())?;
        let is_old = |at: Option<&DateTime>| known.is_none() || at.is_none_or(|at| at.secs() < since);
        // Ends with a slash, or `p_a` would also be the start of `p_ab`...
        let folder = format!("{}/", self.folder);
        let mut after = None;
        loop {
            let request = client
                .list_objects_v2()
                .bucket(&self.bucket)
                .prefix(&folder)
                .set_start_after(after);
            let page = answer(request.send()).await?;
            for object in page.contents() {
                let Some(name) = object.key() else { continue };
                let id = name.strip_prefix(&folder).and_then(|id| id.parse().ok());
                let is_known = known.is_some_and(|known| id.is_some_and(|id| known.contains(&id)));
                if !is_known && is_old(object.last_modified()) {
                    self.remove_name(name).await?;
                }
            }
            after = page.contents().last().and_then(|object| object.key()).map(Into::into);
            if page.is_truncated() != Some(true) {
                break;
            }
        }
        let uploads = answer(
            client
                .list_multipart_uploads()
                .bucket(&self.bucket)
                .prefix(&folder)
                .send(),
        )
        .await?;
        for upload in uploads.uploads() {
            if let (Some(name), Some(id), true) = (upload.key(), upload.upload_id(), is_old(upload.initiated())) {
                self.give_up(name, id).await?;
            }
        }

        Ok(())
    }
}

struct Part {
    content: Vec<u8>,
    is_last: bool,
}

/// Cuts a stream into parts. It reads one byte ahead, to know which part is the last.
struct Parts<'a, S> {
    source: &'a mut S,
    ahead: Option<u8>,
}

impl<'a, S: AsyncRead + Unpin> Parts<'a, S> {
    fn new(source: &'a mut S) -> Self {
        Self { source, ahead: None }
    }

    async fn next(&mut self) -> laravel::Result<Part> {
        let mut content = Vec::with_capacity(PART + TAG);
        content.extend(self.ahead.take());
        let missing = PART + 1 - content.len();
        let limit = u64::try_from(missing)?;
        (&mut *self.source).take(limit).read_to_end(&mut content).await?;
        let is_last = content.len() <= PART;
        if !is_last {
            self.ahead = content.pop();
        }

        Ok(Part { content, is_last })
    }
}

async fn answer<T, E>(request: impl Future<Output = Result<T, SdkError<E>>>) -> laravel::Result<T>
where
    E: std::error::Error + ProvideErrorMetadata + Send + Sync + 'static,
{
    timeout(PART_LIMIT, request)
        .await
        .map_err(|_| laravel::Error::msg("the storage took too long to answer"))?
        .map_err(|error| laravel::Error::msg(format!("the storage: {}", DisplayErrorContext(error))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[laravel::test]
    async fn a_stream_is_cut_into_parts() -> laravel::Result<()> {
        for (size, expected) in [
            (0, vec![0]),
            (5, vec![5]),
            (PART, vec![PART]),
            (PART + 1, vec![PART, 1]),
            (2 * PART, vec![PART, PART]),
        ] {
            let content: Vec<u8> = (0..size).map(|place| (place % 251) as u8).collect();
            let mut source = &content[..];
            let mut parts = Parts::new(&mut source);
            let mut found = Vec::new();
            loop {
                let part = parts.next().await?;
                found.push(part.content);
                if part.is_last {
                    break;
                }
            }
            assert_eq!(found.iter().map(Vec::len).collect::<Vec<_>>(), expected);
            assert_eq!(found.concat(), content);
        }

        Ok(())
    }

    #[test]
    fn a_part_only_opens_in_its_place() {
        let (key, written) = Key::new().unwrap();
        let mut closed = b"rows".to_vec();
        key.close(1, false, &mut closed).unwrap();
        assert!(!closed.windows(4).any(|part| part == b"rows"));

        let same = Key::read(&written).unwrap();
        assert_eq!(same.open(1, false, &mut closed.clone()).unwrap(), b"rows");
        for (number, is_last) in [(0, false), (2, false), (1, true)] {
            assert!(same.open(number, is_last, &mut closed.clone()).is_err());
        }
        assert!(Key::new().unwrap().0.open(1, false, &mut closed.clone()).is_err());
        closed[0] ^= 1;
        assert!(same.open(1, false, &mut closed).is_err());
    }
}
