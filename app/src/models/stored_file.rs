use laravel::model::model;
use laravel::str::Uuid;
use laravel::time::Timestamp;

/// The content of a file, or an upload that isn't done yet. The project's own `storage.files` has the file's place and
/// owner, and points here with `version`.
#[model]
pub struct StoredFile {
    /// Its name in the storage. The content under it never changes.
    pub id: Uuid,
    pub project_id: u64,
    /// Where it was uploaded for. The project may have moved it since.
    pub bucket: String,
    pub path: String,
    pub size: i64,
    pub r#type: String,
    /// Who may report the upload as done.
    pub uploader: String,
    /// Whether the upload may replace a file that is there.
    pub replaces: bool,
    /// When to look whether the project uses it, and to remove it if not. Null while it does.
    pub check_after: Option<Timestamp>,
    pub created_at: Timestamp,
}
