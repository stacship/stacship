use laravel::db::Json;
use laravel::model::{BelongsTo, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::Project;
use crate::services::deploys::{Files, Plan};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum DeployStatus {
    Waiting,
    Approved,
    Rejected,
}

/// A deploy that needed a person's approval. All others leave their history in the project's own database.
#[model]
pub struct Deploy {
    pub id: u64,
    pub project_id: u64,
    /// The API key that asked for it, which may be gone by now.
    pub key_name: String,
    /// Kept until someone decides.
    pub files: Json<Option<Files>>,
    pub plan: Json<Plan>,
    pub status: DeployStatus,
    /// The email address of the person.
    pub decided_by: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub project: BelongsTo<Project>,
}
