use laravel::auth::{Access, policy};
use laravel::model::{BelongsTo, model};
use laravel::time::Timestamp;

use crate::models::{Role, Team, User};

/// An offer to join a team. The link to accept it is signed, so nothing secret is stored.
#[model]
pub struct Invitation {
    pub id: u64,
    pub team_id: u64,
    pub email: String,
    pub role: Role,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub team: BelongsTo<Team>,
}

impl Invitation {
    pub fn has_expired(&self) -> bool {
        self.expires_at <= laravel::now().into()
    }
}

pub struct InvitationPolicy;

#[policy]
impl InvitationPolicy {
    pub async fn delete(user: &User, invitation: &Invitation) -> laravel::Result<Access> {
        Role::check(user, invitation.team_id, |mine| mine.may_assign(invitation.role)).await
    }
}
