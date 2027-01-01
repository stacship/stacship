use laravel::crypt::Encrypted;
use laravel::model::{BelongsTo, model};
use laravel::time::Timestamp;

use crate::models::Project;

/// Something a project's agents may use, but never see, or that checks what a webhook receives.
#[model]
pub struct Secret {
    pub id: u64,
    pub project_id: u64,
    /// Such as `STRIPE_KEY`.
    pub name: String,
    #[serde(skip)]
    pub value: Encrypted<String>,
    /// The only host that `run.http()` sends it to. Null for the keys of model providers, which `run.http()` can't use.
    pub host: Option<String>,
    /// Only checks what webhooks receive, and is never sent.
    pub webhook: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub project: BelongsTo<Project>,
}
