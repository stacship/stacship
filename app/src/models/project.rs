use laravel::auth::{Access, policy};
use laravel::crypt::Encrypted;
use laravel::db::Json;
use laravel::model::{BelongsTo, HasMany, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::{AgentVersion, ApiKey, Deploy, ProjectBackup, ProjectRestore, Role, Secret, Team, User};
use crate::services::auth_settings::AuthSettings;
use crate::services::bucket_settings::Buckets;
use crate::services::change_settings::Changes;
use crate::services::live_settings::Live;
use crate::services::work_settings::Jobs;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    /// `ProvisionProject` is creating the database.
    Provisioning,
    Ready,
    /// Creating the database failed. Someone can try again or delete the project.
    Failed,
    /// Its team is suspended. Nothing runs, and everything is kept.
    Suspended,
    /// `RestoreProject` is putting another state of its database in place, which takes seconds.
    Restoring,
    /// Someone deleted it. Nothing runs, and everything is kept for some days in case they want it back.
    Deleted,
    /// `DeleteProject` is removing the database.
    Deleting,
    /// Some of the database may be gone, so the project can only be deleted again.
    DeletionFailed,
}

#[model(route_key = "reference")]
pub struct Project {
    pub id: u64,
    pub team_id: u64,
    pub name: String,
    /// Names the project's database and roles. Other projects can see it, so it's random.
    pub reference: String,
    pub status: ProjectStatus,
    /// Logs in as the project's login role.
    #[serde(skip)]
    pub database_password: Encrypted<String>,
    /// Which version of [`SCHEMA_VERSION`](crate::services::provisioning::SCHEMA_VERSION) its database has.
    #[serde(skip)]
    pub schema_version: i32,
    /// The agents that new runs use.
    pub agent_version_id: Option<u64>,
    /// What its agents may spend on models in a month, in cents. Without one, there is no limit.
    #[serde(skip)]
    pub monthly_limit: Option<i64>,
    /// `[auth]` as it was deployed last.
    #[serde(skip)]
    pub auth_settings: Option<Json<AuthSettings>>,
    /// `[buckets]` as it was deployed last.
    #[serde(skip)]
    pub buckets: Option<Json<Buckets>>,
    /// `[jobs]` as it was deployed last.
    #[serde(skip)]
    pub job_settings: Option<Json<Jobs>>,
    /// `[changes]` as it was deployed last.
    #[serde(skip)]
    pub change_settings: Option<Json<Changes>>,
    /// `[live]` as it was deployed last.
    #[serde(skip)]
    pub live_settings: Option<Json<Live>>,
    /// Signs what the customer's server gets.
    #[serde(skip)]
    pub job_secret: Option<Encrypted<String>>,
    /// The one before, which signs as well until the server knows the new one.
    #[serde(skip)]
    pub old_job_secret: Option<Encrypted<String>>,
    #[serde(skip)]
    pub old_job_secret_until: Option<Timestamp>,
    /// Why the last email with the project's own key wasn't sent.
    #[serde(skip)]
    pub email_problem: Option<String>,
    /// Since when it waits to be removed for good.
    pub deleted_at: Option<Timestamp>,
    /// When its database was looked at last for the daily copy.
    #[serde(skip)]
    pub backup_checked_at: Option<Timestamp>,
    /// How much had ever been changed in it then, so that a copy is only made when something is different.
    #[serde(skip)]
    pub backup_mark: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub team: BelongsTo<Team>,
    #[has_many]
    pub api_keys: HasMany<ApiKey>,
    #[has_many]
    pub deploys: HasMany<Deploy>,
    #[has_many]
    pub agent_versions: HasMany<AgentVersion>,
    #[has_many]
    pub secrets: HasMany<Secret>,
    #[has_many]
    pub backups: HasMany<ProjectBackup>,
    #[has_many]
    pub restores: HasMany<ProjectRestore>,
}

pub struct ProjectPolicy;

#[policy]
impl ProjectPolicy {
    pub async fn view(user: &User, project: &Project) -> laravel::Result<Access> {
        Role::check_member(user, project.team_id).await
    }

    pub async fn update(user: &User, project: &Project) -> laravel::Result<Access> {
        Role::check(user, project.team_id, Role::manages).await
    }

    pub async fn delete(user: &User, project: &Project) -> laravel::Result<Access> {
        Role::check(user, project.team_id, Role::manages).await
    }
}
