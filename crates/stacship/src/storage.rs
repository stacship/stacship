use std::future::Future;
use std::ops::Deref;
use std::pin::Pin;

use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Value, json};

use crate::{Error, Result, rt};

/// The largest file that an agent can write.
const MAX_WRITE: usize = 1_000_000;

/// The project's files, with the permissions of whoever started the run.
#[derive(Clone, Copy, Debug)]
pub struct Storage(pub(crate) ());

impl Storage {
    /// A bucket from `[buckets]` in `stacship.toml`.
    pub fn bucket(self, name: impl Into<String>) -> Bucket {
        Bucket { name: name.into() }
    }
}

/// A bucket of the project's files.
///
/// ```no_run
/// # use stacship::prelude::*;
/// # async fn example(run: &Run) -> Result<()> {
/// let notes = run.storage().bucket("notes");
/// let text: String = run.step("load", notes.file("2026/monday.txt").text()).await?;
/// let short: String = text.chars().take(100).collect();
/// run.step("save", notes.file("2026/short.txt").write("text/plain", short).replace()).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Bucket {
    name: String,
}

impl Bucket {
    /// The file at `path`, such as `trips/beach.jpg`. It doesn't have to be there.
    pub fn file(&self, path: impl Into<String>) -> FileAt {
        FileAt {
            bucket: self.name.clone(),
            path: path.into(),
        }
    }

    /// The files whose path starts with `prefix`, in the order of their paths. With `""`, all of them.
    pub fn list(&self, prefix: impl Into<String>) -> List {
        List {
            bucket: self.name.clone(),
            prefix: prefix.into(),
            after: String::new(),
            limit: None,
        }
    }
}

/// A place for a file.
#[derive(Clone, Debug, PartialEq)]
pub struct FileAt {
    bucket: String,
    path: String,
}

impl FileAt {
    /// What is known about the file, with an address to give to others. `None` if there is no file that whoever started
    /// the run may read.
    pub async fn find(self) -> Result<Option<File>> {
        rt::function("storage.find", self.args()).await
    }

    /// The content, up to 2 MB. For larger files, give the `url` of [`find`](Self::find) to whoever needs it. It's an error if there is no file that whoever started the run may read.
    ///
    /// A step can return 1 MB, so work with larger ones inside the step, in an `async` block.
    pub async fn bytes(self) -> Result<Bytes> {
        #[derive(Deserialize)]
        struct Read {
            content: Bytes,
        }

        Ok(rt::function::<Read>("storage.read", self.args()).await?.content)
    }

    /// Like [`bytes`](Self::bytes), for a file that is text in UTF-8.
    pub async fn text(self) -> Result<String> {
        let path = self.path.clone();

        String::from_utf8(self.bytes().await?.0).map_err(|_| Error::new(format!("`{path}` isn't text in UTF-8")))
    }

    /// Like [`bytes`](Self::bytes), for a JSON file with your own type.
    pub async fn json<T: DeserializeOwned>(self) -> Result<T> {
        let path = self.path.clone();

        serde_json::from_slice(&self.bytes().await?)
            .map_err(|error| Error::new(format!("`{path}` isn't the JSON that this agent expects: {error}")))
    }

    /// Save a file of up to 1 MB. `file_type` is one such as `text/plain` or `image/png`.
    pub fn write(self, file_type: impl Into<String>, content: impl Into<Vec<u8>>) -> Save {
        Save {
            place: self,
            file_type: file_type.into(),
            content: content.into(),
            replace: false,
        }
    }

    /// Delete the file. Returns whether there was one that whoever started the run may read.
    pub async fn delete(self) -> Result<bool> {
        rt::function("storage.delete", self.args()).await
    }

    fn args(&self) -> Value {
        json!({ "bucket": self.bucket, "path": self.path })
    }
}

/// A file to save. Awaiting it returns the [`File`].
#[derive(Clone, Debug)]
#[must_use = "it does nothing until it's given to `run.step`"]
pub struct Save {
    place: FileAt,
    file_type: String,
    content: Vec<u8>,
    replace: bool,
}

impl Save {
    /// Replace the file that is there. Without this, that is an error.
    pub fn replace(mut self) -> Self {
        self.replace = true;
        self
    }

    fn args(self) -> Result<Value> {
        if self.content.len() > MAX_WRITE {
            return Err(Error::new(format!(
                "`{}` has more than 1 MB, which is the most that an agent can write at once",
                self.place.path
            )));
        }
        let mut args = self.place.args();
        args["type"] = json!(self.file_type);
        args["replace"] = json!(self.replace);
        args["content"] = json!(Bytes(self.content));

        Ok(args)
    }
}

impl IntoFuture for Save {
    type Output = Result<File>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output>>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move { rt::function("storage.write", self.args()?).await })
    }
}

/// Files to list. Awaiting it returns [`Files`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[must_use = "it does nothing until it's given to `run.step`"]
pub struct List {
    bucket: String,
    prefix: String,
    after: String,
    limit: Option<u32>,
}

impl List {
    /// Up to 1,000. Without this, 100.
    pub fn limit(mut self, files: u32) -> Self {
        self.limit = Some(files);
        self
    }

    /// Only files after this path: `next` of the page before.
    pub fn after(mut self, path: impl Into<String>) -> Self {
        self.after = path.into();
        self
    }
}

impl IntoFuture for List {
    type Output = Result<Files>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output>>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move { rt::function("storage.list", serde_json::to_value(self)?).await })
    }
}

/// A page of files.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Files {
    pub files: Vec<File>,
    /// Give this to [`List::after`] for more. `None` after the last page.
    pub next: Option<String>,
}

/// What is known about a file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub id: String,
    pub bucket: String,
    pub path: String,
    /// The ID of the user it belongs to.
    pub owner: Option<String>,
    /// In bytes.
    pub size: u64,
    #[serde(rename = "type")]
    pub file_type: String,
    pub created_at: String,
    pub updated_at: String,
    /// Where anyone can read it, for 10 minutes. In a public bucket the address lasts.
    pub url: Option<String>,
}

/// The content of a file. Use it like a `&[u8]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl Deref for Bytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl From<Bytes> for Vec<u8> {
    fn from(bytes: Bytes) -> Self {
        bytes.0
    }
}

// As base64, because a step's output is JSON, where a list of numbers takes almost three times as much...
impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;

        BASE64.decode(text).map(Self).map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_sent_as_the_platform_takes_it() {
        let save = Storage(()).bucket("notes").file("a/b.txt").write("text/plain", "héllo");
        assert_eq!(
            save.replace().args().unwrap(),
            json!({ "bucket": "notes", "path": "a/b.txt", "type": "text/plain", "replace": true, "content": "aMOpbGxv" })
        );
        let large = Storage(())
            .bucket("notes")
            .file("a")
            .write("text/plain", vec![0; MAX_WRITE + 1]);
        assert!(large.args().unwrap_err().to_string().contains("more than 1 MB"));
    }

    #[test]
    fn content_survives_being_saved() {
        let bytes = Bytes((0..=255).collect());
        let saved = serde_json::to_string(&bytes).unwrap();
        assert_eq!(serde_json::from_str::<Bytes>(&saved).unwrap(), bytes);
        assert_eq!(bytes.len(), 256);
    }
}
