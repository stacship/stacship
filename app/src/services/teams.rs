//! Teams, the people in them and their roles.

use laravel::db;
use laravel::mail;
use laravel::model::{create, update};
use laravel::rate_limit::{self, Limit};
use laravel::str::{self, Str};
use laravel::time::ToSpan;
use laravel::url;
use laravel::validation::invalid;

use super::api_keys::hash;
use super::{audit, sign_ups};
use crate::http::handlers::{invitations, link_accounts};
use crate::mail::TeamInvitation;
use crate::models::{Invitation, Membership, Role, Team, User};

const INVITATION_DAYS: i64 = 7;
/// So that nobody uses our address to write to strangers.
const INVITATIONS_A_DAY: u32 = 50;
const INVITATIONS_TO_ONE_A_DAY: u32 = 5;

/// Create a team that `owner` owns.
pub async fn create(owner: &User, name: &str) -> laravel::Result<Team> {
    let slug = format!("{}-{}", name.ascii().slug(), str::random(6).to_lowercase());
    let slug = slug.trim_start_matches('-');

    db::transaction(async |_| {
        let team = create!(Team { name, slug }).await?;
        create!(Membership {
            team: &team,
            user: owner,
            role: Role::Owner
        })
        .await?;
        audit::on_team(team.id, "team.created", format!("Created the team “{name}”")).await?;

        Ok(team)
    })
    .await
}

pub async fn rename(team: &Team, name: &str) -> laravel::Result<()> {
    let mut team = team.clone();
    db::transaction(async |_| {
        update!(team { name }).await?;

        audit::on_team(team.id, "team.renamed", format!("Renamed the team to “{name}”")).await
    })
    .await
}

/// Email an invitation. Replaces an earlier one for the same address.
pub async fn invite(team: &Team, inviter: &User, email: &str, role: Role) -> laravel::Result<()> {
    let member = team
        .memberships()
        .has_where(Membership::user, User::email.eq(email))
        .exists()
        .await?;
    if member {
        invalid!(email => "This person is already in the team.");
    }

    for (key, limit) in [
        (format!("team-invitations:{}", team.id), INVITATIONS_A_DAY),
        (format!("invitations-to:{}", hash(email)), INVITATIONS_TO_ONE_A_DAY),
    ] {
        if rate_limit::attempt(&key, Limit::per_day(limit)).await?.is_err() {
            invalid!(email => "Too many invitations were sent today. Try again tomorrow.");
        }
    }

    let invitation = db::transaction(async |_| {
        lock(team.id).await?;
        team.invitations().filter(Invitation::email.eq(email)).delete().await?;

        let invitation = create!(Invitation {
            team,
            email,
            role,
            expires_at: laravel::now() + INVITATION_DAYS.days(),
        })
        .await?;
        let summary = format!("Invited {email} as {}", role.name());
        audit::on_team(team.id, "member.invited", summary).await?;

        Ok(invitation)
    })
    .await?;

    mail::to(email)
        .queue(TeamInvitation {
            team: team.name.clone(),
            inviter: inviter.name.clone(),
            days: INVITATION_DAYS,
            url: invitation_url(&invitation)?,
        })
        .await?;

    Ok(())
}

pub async fn cancel_invitation(invitation: Invitation) -> laravel::Result<()> {
    db::transaction(async |_| {
        let summary = format!("Cancelled the invitation for {}", invitation.email);
        audit::on_team(invitation.team_id, "member.invitation_cancelled", summary).await?;

        invitation.delete().await
    })
    .await
}

/// The link that accepts an invitation. Whoever has it has shown that they can read the email.
pub fn invitation_url(invitation: &Invitation) -> laravel::Result<String> {
    if sign_ups::team_links_are_enough() {
        return url::signed_route(link_accounts::show_for_team, invitation);
    }

    page_of_invitation(invitation)
}

/// Where someone who is logged in accepts it.
pub fn page_of_invitation(invitation: &Invitation) -> laravel::Result<String> {
    url::signed_route(invitations::show, invitation)
}

/// Add `user` to the team they were invited to. An invitation works once.
pub async fn accept(invitation: &Invitation, user: &User) -> laravel::Result<()> {
    db::transaction(async |_| {
        let invitation = Invitation::query()
            .filter(Invitation::id.eq(invitation.id))
            .lock_for_update()
            .first_or_fail()
            .await?;
        if invitation.email != user.email {
            invalid!(invitation => "This invitation is for another email address.");
        }
        if invitation.has_expired() {
            invalid!(invitation => "This invitation has expired. Ask for a new one.");
        }

        Membership::first_or_create(
            Membership::team_id.eq(invitation.team_id) & Membership::user_id.eq(user.id),
            create!(Membership {
                team_id: invitation.team_id,
                user,
                role: invitation.role
            }),
        )
        .await?;
        let summary = format!("Joined the team as {}", invitation.role.name());
        audit::on_team(invitation.team_id, "member.joined", summary).await?;

        invitation.delete().await
    })
    .await
}

pub async fn change_role(membership: &Membership, role: Role) -> laravel::Result<()> {
    db::transaction(async |_| {
        lock(membership.team_id).await?;
        let mut membership = Membership::find_or_fail(membership.id).await?;
        if membership.role == Role::Owner && role != Role::Owner && is_last_owner(&membership).await? {
            invalid!(role => "A team needs an owner. Make someone else an owner first.");
        }

        let before = membership.role;
        update!(membership { role }).await?;
        let member = User::find_or_fail(membership.user_id).await?;
        let summary = format!(
            "Changed the role of {} from {} to {}",
            member.email,
            before.name(),
            role.name()
        );

        audit::on_team(membership.team_id, "member.role_changed", summary).await
    })
    .await
}

pub async fn remove(membership: &Membership) -> laravel::Result<()> {
    db::transaction(async |_| {
        lock(membership.team_id).await?;
        let membership = Membership::find_or_fail(membership.id).await?;
        if membership.role == Role::Owner && is_last_owner(&membership).await? {
            invalid!(member => "A team needs an owner. Make someone else an owner first, or delete the team.");
        }

        if audit::is_by(membership.user_id) {
            audit::on_team(membership.team_id, "member.left", "Left the team").await?;
        } else {
            let member = User::find_or_fail(membership.user_id).await?;
            let summary = format!("Removed {} from the team", member.email);
            audit::on_team(membership.team_id, "member.removed", summary).await?;
        }

        membership.delete().await
    })
    .await
}

pub async fn delete(team: Team) -> laravel::Result<()> {
    if team.projects().exists().await? {
        invalid!(team => "Delete this team's projects first. Those that you deleted already can be removed for good on their pages.");
    }

    db::transaction(async |_| {
        audit::on_team(team.id, "team.deleted", format!("Deleted the team “{}”", team.name)).await?;

        team.delete().await
    })
    .await
}

/// Make changes to a team's people wait for each other, so two owners can't both leave at once.
async fn lock(team_id: u64) -> laravel::Result<()> {
    Team::query()
        .filter(Team::id.eq(team_id))
        .lock_for_no_key_update()
        .first_or_fail()
        .await?;

    Ok(())
}

async fn is_last_owner(membership: &Membership) -> laravel::Result<bool> {
    let another = Membership::query()
        .filter(Membership::team_id.eq(membership.team_id) & Membership::role.eq(Role::Owner))
        .filter(Membership::id.ne(membership.id))
        .exists()
        .await?;

    Ok(!another)
}
