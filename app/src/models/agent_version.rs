use laravel::db::Json;
use laravel::model::{BelongsTo, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use stacship_runtime::protocol::AgentInfo;

use crate::models::Project;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum AgentVersionStatus {
    /// `CheckAgents` is looking at the file.
    Checking,
    Ready,
    /// It can't be deployed. `problem` says why.
    Refused,
}

/// All agents of a project, compiled into one file. The file never changes.
#[model]
pub struct AgentVersion {
    pub id: u64,
    pub project_id: u64,
    pub sha256: String,
    /// In bytes.
    pub size: i32,
    pub status: AgentVersionStatus,
    /// What the agents say about themselves. Empty until the file is checked.
    pub agents: Json<Vec<AgentInfo>>,
    pub problem: Option<String>,
    /// The API key that sent it, which may be gone by now.
    pub key_name: String,
    /// Counts the project's versions from 1. Files that were never deployed have none.
    pub number: Option<i32>,
    /// The last time it became the active version.
    pub deployed_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub project: BelongsTo<Project>,
}
