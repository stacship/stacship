use laravel::model::{BelongsTo, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::Project;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum RestoreStatus {
    Running,
    Done,
    /// The project has the database that it had before.
    Failed,
}

/// Bringing back a [`ProjectBackup`](super::ProjectBackup).
#[model]
pub struct ProjectRestore {
    pub id: u64,
    pub project_id: u64,
    /// Null once that copy is gone.
    pub backup_id: Option<u64>,
    pub backup_taken_at: Timestamp,
    /// The copy of what was there before.
    pub before_id: Option<u64>,
    /// The email address of the person.
    pub requested_by: String,
    pub status: RestoreStatus,
    /// Files that the restored database knows, but whose content was deleted since.
    pub missing_files: Option<i32>,
    pub problem: Option<String>,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,

    #[belongs_to]
    pub project: BelongsTo<Project>,
}
