//! The account of a person who uses the dashboard. `accounts` is about the users of customers' apps.

use laravel::auth::{Auth, MustVerifyEmail, PersonalAccessToken};
use laravel::db;
use laravel::hash::Password;
use laravel::mail;
use laravel::model::update;
use laravel::time::ToSpan;
use laravel::url;
use laravel::validation::invalid;
use sha2::{Digest, Sha256};

use super::audit;
use crate::config::contact;
use crate::errors::{ApiError, ErrorCode};
use crate::http::handlers::account_email;
use crate::mail::{AccountChanged, ConfirmNewAddress};
use crate::models::{Membership, Role, Team, User};

const LINK_MINUTES: i64 = 60;
/// What to do when someone else changed the account.
pub const RESET: &str = "If it wasn't you, reset your password now with “Forgot password?” on the login page.";

/// Fail unless `user` has shown that their address is theirs. The dashboard asks them on a page instead.
pub fn require_confirmed(user: &User) -> laravel::Result<()> {
    if user.has_verified_email() {
        return Ok(());
    }

    Err(ApiError::build(
        ErrorCode::EmailNotConfirmed,
        "The email address of this account isn't confirmed yet.",
        "Ask the person to open the link in the email from StacShip. The dashboard can send it again.",
    ))
}

pub async fn rename(user: &User, name: &str) -> laravel::Result<()> {
    let mut user = user.clone();
    db::transaction(async |_| {
        update!(user { name }).await?;

        audit::on_account(user.id, "account.renamed", format!("Changed the name to “{name}”")).await
    })
    .await
}

/// Send a link to the address that `user` wants to have. Nothing changes until they open it, so a mistyped address
/// neither locks them out nor lets a stranger in.
pub async fn ask_for_address(user: &User, email: &str) -> laravel::Result<()> {
    if email == user.email {
        invalid!(email => "This is already your address.");
    }
    let url = url::temporary_signed_route(
        account_email::confirm,
        LINK_MINUTES.minutes(),
        (fingerprint(user), email.to_owned()),
    )?;

    mail::to(email)
        .queue(ConfirmNewAddress {
            name: user.name.clone(),
            minutes: LINK_MINUTES,
            url,
        })
        .await?;

    Ok(())
}

/// Use the address of a link from [`ask_for_address`], which must be from `user` and from their current address.
pub async fn change_address(user: &User, from: &str, email: &str) -> laravel::Result<bool> {
    if from != fingerprint(user) {
        return Ok(false);
    }
    let changed = db::transaction(async |_| {
        let mut user = User::query()
            .filter(User::id.eq(user.id))
            .lock_for_update()
            .first_or_fail()
            .await?;
        // Someone else may have signed up with it since...
        if from != fingerprint(&user) || User::query().filter(User::email.eq(email)).exists().await? {
            return Ok(false);
        }
        update!(user {
            email,
            email_verified_at: laravel::now()
        })
        .await?;
        audit::on_account(
            user.id,
            "account.address_changed",
            format!("Changed the address to {email}"),
        )
        .await?;

        Ok(true)
    })
    .await?;
    if changed {
        let text = format!("Your account now uses {email}, so this address can't log in any more.");
        let advice = "If it wasn't you, write to us at once, because this address can't reset the password any more.";
        tell(user, "Your address for StacShip was changed", text, advice).await?;
    }

    Ok(changed)
}

/// Stands for a person and the address they have now, so a link stops working once that changes.
fn fingerprint(user: &User) -> String {
    hex::encode(Sha256::digest(format!("{}:{}", user.id, user.email)))
}

/// Change the password of whoever is logged in. Everyone else who knew it is logged out, command lines too.
pub async fn change_password(auth: &Auth<User>, user: &User, password: &Password) -> laravel::Result<()> {
    db::transaction(async |_| {
        auth.update_password(password).await?;
        PersonalAccessToken::revoke_all(user).await?;

        audit::on_account(user.id, "account.password_changed", "Changed the password").await
    })
    .await?;

    tell(
        user,
        "Your password for StacShip was changed",
        "Every other browser and command line was logged out.",
        RESET,
    )
    .await
}

/// Whether `user` gets emails about failed jobs and runs.
pub async fn want_failure_emails(user: &User, wanted: bool) -> laravel::Result<()> {
    if user.failure_emails == wanted {
        return Ok(());
    }
    let mut user = user.clone();
    db::transaction(async |_| {
        update!(user { failure_emails: wanted }).await?;
        let summary = if wanted { "Turned on" } else { "Turned off" };

        audit::on_account(
            user.id,
            "account.emails_changed",
            format!("{summary} emails about failed jobs and runs"),
        )
        .await
    })
    .await
}

/// Turn off the second factor of someone who can't use it any more. Only for whoever runs the server. Returns whether
/// there was one.
pub async fn reset_second_factor(user: &User) -> laravel::Result<bool> {
    if user.two_factor.is_none() {
        return Ok(false);
    }
    let mut user = user.clone();
    db::transaction(async |_| {
        // Without the token, no browser stays logged in by itself...
        update!(user {
            two_factor: None,
            remember_token: None
        })
        .await?;
        audit::on_account(
            user.id,
            "account.second_factor_reset",
            "Whoever runs the server turned off the second factor",
        )
        .await?;

        tell(
            &user,
            "The second factor of your StacShip account was turned off",
            "The people who run StacShip did this because someone told them that you lost it. Your password alone is \
             enough to log in now.",
            "If it wasn't you, reset your password now with “Forgot password?” on the login page, and set up a new \
             second factor.",
        )
        .await
    })
    .await?;

    Ok(true)
}

/// Write to `user` about their account, at the address they had when this was read.
pub async fn tell(user: &User, title: &str, text: impl Into<String>, advice: &str) -> laravel::Result<()> {
    mail::to(user)
        .queue(AccountChanged {
            reply_to: contact::reply_to(),
            title: title.into(),
            text: text.into(),
            advice: advice.into(),
        })
        .await?;

    Ok(())
}

/// Delete `user` with the teams that only they are in. Refuses while someone or something still needs them.
pub async fn delete(user: &User) -> laravel::Result<()> {
    db::transaction(async |_| {
        let teams = Team::query()
            .has_where(Team::memberships, Membership::user_id.eq(user.id))
            .order_by(Team::id)
            .lock_for_update()
            .get()
            .await?;
        for team in teams {
            let others = team
                .memberships()
                .filter(Membership::user_id.ne(user.id))
                .get()
                .await?;
            if team.role_of(user).await? != Some(Role::Owner) || others.iter().any(|other| other.role == Role::Owner) {
                audit::on_team(team.id, "member.left", "Left the team and deleted their account").await?;
                continue;
            }
            if !others.is_empty() {
                invalid!(account => format!("{} needs an owner. Make someone else one first, or remove the others.", team.name));
            }
            if team.suspended_at.is_some() {
                invalid!(account => format!("{} is suspended. Write to us first.", team.name));
            }
            if team.projects().exists().await? {
                invalid!(account => format!("{} still has projects. Delete them and remove them for good first, or make someone else an owner.", team.name));
            }
            audit::on_team(team.id, "team.deleted", format!("Deleted the team “{}”", team.name)).await?;
            team.delete().await?;
        }
        audit::on_account(user.id, "account.deleted", "Deleted the account").await?;
        PersonalAccessToken::revoke_all(user).await?;

        // Memberships and logins that wait go with it...
        User::query().filter(User::id.eq(user.id)).delete().await.map(drop)
    })
    .await
}
