use laravel::auth::{Access, policy};
use laravel::model::{BelongsTo, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::{Team, User};
use crate::services::suspensions;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Everything, including deleting the team and choosing other owners.
    Owner,
    /// Manages projects and everyone who isn't an owner.
    Admin,
    /// Sees the projects, changes nothing.
    Viewer,
}

impl Role {
    pub async fn of(user_id: u64, team_id: u64) -> laravel::Result<Option<Self>> {
        Membership::query()
            .filter(Membership::user_id.eq(user_id) & Membership::team_id.eq(team_id))
            .value(Membership::role)
            .await
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Viewer => "viewer",
        }
    }

    pub fn manages(self) -> bool {
        matches!(self, Self::Owner | Self::Admin)
    }

    pub fn may_assign(self, role: Self) -> bool {
        self == Self::Owner || (self == Self::Admin && role != Self::Owner)
    }

    /// Let everyone in the team look. Anyone else is told that it doesn't exist.
    pub(super) async fn check_member(user: &User, team_id: u64) -> laravel::Result<Access> {
        Ok(match Self::of(user.id, team_id).await? {
            None => Access::deny_as_not_found(),
            Some(_) => Access::allow(),
        })
    }

    /// Let `user` change something when their role in the team passes `allowed`. Nobody can in a suspended team.
    pub(super) async fn check(user: &User, team_id: u64, allowed: impl Fn(Self) -> bool) -> laravel::Result<Access> {
        Ok(match Self::of(user.id, team_id).await? {
            None => Access::deny_as_not_found(),
            Some(role) if !allowed(role) => Access::deny("Your role in this team doesn't allow this."),
            Some(_) if suspensions::is_suspended(team_id).await? => Access::deny(suspensions::MESSAGE),
            Some(_) => Access::allow(),
        })
    }
}

#[model]
pub struct Membership {
    pub id: u64,
    pub team_id: u64,
    pub user_id: u64,
    pub role: Role,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub team: BelongsTo<Team>,
    #[belongs_to]
    pub user: BelongsTo<User>,
}

pub struct MembershipPolicy;

#[policy]
impl MembershipPolicy {
    pub async fn update(user: &User, membership: &Membership, role: &Role) -> laravel::Result<Access> {
        Role::check(user, membership.team_id, |mine| {
            mine.may_assign(membership.role) && mine.may_assign(*role)
        })
        .await
    }

    /// Anyone may leave.
    pub async fn delete(user: &User, membership: &Membership) -> laravel::Result<Access> {
        Role::check(user, membership.team_id, |mine| {
            user.id == membership.user_id || mine.may_assign(membership.role)
        })
        .await
    }
}
