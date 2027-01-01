use laravel::crypt::Encrypted;
use laravel::db::Json;
use laravel::model::{BelongsTo, model};
use laravel::prelude::*;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::Project;
use crate::services::change_settings::Changes;
use crate::services::live_settings::Live;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum BackupReason {
    Daily,
    /// What was there before another copy was restored.
    BeforeRestore,
}

/// What we know about a database that isn't in it, or that a copy leaves out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BackupDetails {
    /// `[changes]` and `[live]`, which belong to triggers in the database.
    pub changes: Option<Changes>,
    pub live: Option<Live>,
    /// What `ALTER DATABASE … SET` changed, such as `statement_timeout=7s`.
    pub settings: Vec<String>,
}

/// A copy of a project's database. The content is in the storage, and only this row has the key to it.
#[model]
pub struct ProjectBackup {
    pub id: u64,
    pub project_id: u64,
    pub why: BackupReason,
    /// Its name in the storage.
    #[serde(skip)]
    pub object: Uuid,
    #[serde(skip)]
    pub key: Encrypted<String>,
    /// In the storage, in bytes.
    pub size: i64,
    /// Of the database when it was copied, in bytes.
    pub database_size: i64,
    #[serde(skip)]
    pub schema_version: i32,
    #[serde(skip)]
    pub details: Json<BackupDetails>,
    /// When it was last restored and compared to see that it works.
    #[serde(skip)]
    pub tested_at: Option<Timestamp>,
    pub taken_at: Timestamp,

    #[belongs_to]
    pub project: BelongsTo<Project>,
}
