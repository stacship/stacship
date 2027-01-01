use laravel::auth::Authenticatable;
use laravel::db::Json;
use laravel::hash::PasswordHash;
use laravel::model::{BelongsTo, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::Project;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum KeyKind {
    /// Safe in apps and browsers, because row-level security applies to it.
    Public,
    /// Only for servers and coding agents, because it skips row-level security.
    Secret,
}

impl KeyKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Secret => "secret",
        }
    }

    /// Starts every key of this kind, so people and secret scanners recognize one.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Public => "stacship_public_",
            Self::Secret => "stacship_secret_",
        }
    }
}

/// What a key may do. A new scope is never added to existing keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
pub enum Scope {
    #[serde(rename = "data:read")]
    DataRead,
    #[serde(rename = "data:write")]
    DataWrite,
    /// Change the project's tables and policies. Only for secret keys.
    #[serde(rename = "deploy")]
    Deploy,
    /// Start agents and see their runs. With a public key, only agents that allow it.
    #[serde(rename = "agents:run")]
    RunAgents,
    /// Decide what agents ask a person. Only for secret keys, and never part of the key that `stacship init` makes.
    #[serde(rename = "agents:approve")]
    ApproveAgents,
    /// Add, change and delete the app's users. Only for secret keys. Signing in needs no scope.
    #[serde(rename = "auth:users")]
    ManageUsers,
    /// Read files, as far as policies allow it.
    #[serde(rename = "storage:read")]
    StorageRead,
    /// Add, replace and delete files, as far as policies allow it.
    #[serde(rename = "storage:write")]
    StorageWrite,
    /// See the jobs with their input and results. Only for secret keys.
    #[serde(rename = "jobs:read")]
    ReadJobs,
    /// Queue, cancel and retry jobs, which also starts any agent, and pause schedules. Only for secret keys.
    #[serde(rename = "jobs:write")]
    QueueJobs,
    /// Fetch jobs and report their results, for a worker or server that does them. Only for secret keys.
    #[serde(rename = "jobs:work")]
    DoJobs,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Self::DataRead => "data:read",
            Self::DataWrite => "data:write",
            Self::Deploy => "deploy",
            Self::RunAgents => "agents:run",
            Self::ApproveAgents => "agents:approve",
            Self::ManageUsers => "auth:users",
            Self::StorageRead => "storage:read",
            Self::StorageWrite => "storage:write",
            Self::ReadJobs => "jobs:read",
            Self::QueueJobs => "jobs:write",
            Self::DoJobs => "jobs:work",
        }
    }

    /// Whether a public key, which anyone can copy out of an app, may have it.
    pub fn fits_public_keys(self) -> bool {
        matches!(
            self,
            Self::DataRead | Self::DataWrite | Self::RunAgents | Self::StorageRead | Self::StorageWrite
        )
    }
}

/// Lets a program use one project. The key itself is only known to whoever created it.
#[model]
pub struct ApiKey {
    pub id: u64,
    pub project_id: u64,
    pub name: String,
    pub kind: KeyKind,
    #[serde(skip)]
    pub hash: String,
    /// The key's last characters, to tell keys apart.
    pub ending: String,
    pub scopes: Json<Vec<Scope>>,
    /// Kept to the minute.
    pub last_used_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub created_at: Timestamp,

    #[belongs_to]
    pub project: BelongsTo<Project>,
}

impl ApiKey {
    pub fn allows(&self, scope: Scope) -> bool {
        self.scopes.contains(&scope)
    }
}

/// Requests under `/api/v1` are made by a key instead of a person.
impl Authenticatable for ApiKey {
    type Id = u64;

    fn auth_id(&self) -> u64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}
