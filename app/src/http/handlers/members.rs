use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::json;

use crate::http::handlers::dashboard;
use crate::http::handlers::teams::TeamView;
use crate::models::{Invitation, Membership, MembershipPolicy, Role, Team, User};
use crate::services::{emails, teams};

pub async fn index(user: Authenticated<User>, team: Team) -> laravel::Result<Page> {
    let view = TeamView::new(&user, &team).await?;
    let mine = team.role_of(&user).await?.or_abort(404)?;

    let members: Vec<_> = team
        .memberships()
        .with(Membership::user)
        .order_by(Membership::id)
        .get()
        .await?
        .iter()
        .map(|membership| {
            json!({
                "id": membership.id,
                "name": membership.user.name,
                "email": membership.user.email,
                "role": membership.role,
                "is_you": membership.user_id == user.id,
                "can_change": mine.may_assign(membership.role),
            })
        })
        .collect();

    // The links let whoever has them join, so only people who may invite see them...
    let mut invitations = Vec::new();
    if mine.manages() {
        for invitation in team.invitations().order_by(Invitation::id).get().await? {
            let can_change = mine.may_assign(invitation.role);
            invitations.push(json!({
                "id": invitation.id,
                "email": invitation.email,
                "role": invitation.role,
                "expired": invitation.has_expired(),
                "can_change": can_change,
                "url": if can_change { Some(teams::invitation_url(&invitation)?) } else { None },
            }));
        }
    }
    let roles: Vec<_> = [Role::Owner, Role::Admin, Role::Viewer]
        .into_iter()
        .filter(|role| mine.may_assign(*role))
        .collect();

    Ok(inertia::render(
        "Teams/Members",
        props! {
            "team" => view,
            "sends_emails" => emails::are_sent(),
            members,
            invitations,
            roles,
        },
    ))
}

#[laravel::input]
#[validate(authenticated)]
pub struct EditMember {
    role: Role,
}

pub async fn update(
    user: Authenticated<User>,
    membership: Membership,
    Valid(form): Valid<EditMember>,
) -> laravel::Result<Redirect> {
    user.authorize(MembershipPolicy::update, (&membership, &form.role))
        .await?;
    teams::change_role(&membership, form.role).await?;
    inertia::flash("toast", "Role changed.")?;

    Ok(Redirect::back())
}

pub async fn destroy(user: Authenticated<User>, membership: Membership) -> laravel::Result<Redirect> {
    user.authorize(MembershipPolicy::delete, &membership).await?;
    teams::remove(&membership).await?;

    if membership.user_id == user.id {
        inertia::flash("toast", "You left the team.")?;
        return Ok(redirect!(dashboard::show));
    }
    inertia::flash("toast", "Member removed.")?;

    Ok(Redirect::back())
}
