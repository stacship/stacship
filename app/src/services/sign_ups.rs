//! New accounts of people who build with StacShip, and how many there can be.

use std::net::IpAddr;

use laravel::db;
use laravel::hash::Password;
use laravel::model::create;
use laravel::rate_limit::{self, Limit};
use laravel::time::{Timestamp, ToSpan};
use laravel::url;
use laravel::validation::invalid;

use super::sign_in_limits::place;
use super::{audit, teams};
use crate::config::sign_ups::SignUps;
use crate::edition;
use crate::http::handlers::link_accounts;
use crate::models::{Invitation, User};

/// From one network. An office or a school can share one.
const FROM_ONE_NETWORK: [Limit; 2] = [Limit::per_hour(5), Limit::per_day(20)];
/// People whom a team invited can always sign up, once the team is this old. Otherwise a robot with one account could
/// invite all its others.
const TRUSTED_AFTER_DAYS: i64 = 7;
pub const LINK_DAYS: i64 = 7;

fn a_day() -> Option<i64> {
    let ours = laravel::config().section::<SignUps>().a_day;

    ours.or(edition::SIGN_UPS_A_DAY)
}

/// Whether a team's link is enough for an account, without an email to its address. Only while everyone here was let in by
/// someone, or else a robot could make accounts for addresses of strangers.
pub fn team_links_are_enough() -> bool {
    edition::TRUSTS_ITS_TEAMS && a_day() == Some(0)
}

pub async fn has_account(email: &str) -> laravel::Result<bool> {
    User::query().filter(User::email.eq(email)).exists().await
}

/// Whether someone without an invitation can still sign up today.
pub async fn have_room() -> laravel::Result<bool> {
    let Some(limit) = a_day() else {
        return Ok(true);
    };
    let since = Timestamp::from(laravel::now() - 24.hours());
    let accounts = db::query!("SELECT count(*) FROM users WHERE created_at > {since}")
        .scalar::<i64>()
        .await?;

    Ok(accounts.unwrap_or_default() < limit)
}

/// Fail for robots, and when too many came from this network.
pub async fn check(robot_check: Option<&str>, address: IpAddr) -> laravel::Result<()> {
    edition::check_sign_up(robot_check, address).await?;
    for (index, limit) in FROM_ONE_NETWORK.into_iter().enumerate() {
        let key = format!("sign-ups:{}:{index}", place(address));
        if let Err(too_many) = rate_limit::attempt(&key, limit).await? {
            let minutes = too_many.retry_after().as_secs() / 60 + 1;
            let wait = match minutes {
                1 => "a minute".into(),
                2..=90 => format!("{minutes} minutes"),
                _ => format!("{} hours", minutes.div_ceil(60)),
            };
            invalid!(robot_check => format!("Too many people signed up from your network. Try again in {wait}."));
        }
    }

    Ok(())
}

/// Make an account, and a team unless someone invited them to theirs.
pub async fn create(name: &str, email: &str, password: &Password) -> laravel::Result<User> {
    db::transaction(async |tx| {
        // One after the other, or many at the same moment would all find room...
        tx.query("SELECT pg_advisory_xact_lock(7823020)::text")
            .select_one()
            .await?;
        if !have_room().await? && !is_expected(email).await? {
            invalid!(email => edition::NO_ROOM);
        }
        let user = create!(User { name, email, password }).await?;
        settle(&user, "Signed up").await?;

        Ok(user)
    })
    .await
}

/// The first things of a new account.
async fn settle(user: &User, summary: &str) -> laravel::Result<()> {
    audit::acts_as(user, None);
    audit::on_account(user.id, "account.created", summary).await?;
    // Someone who was invited is here to join that team, not to start one...
    if !Invitation::query()
        .filter(Invitation::email.eq(&user.email))
        .exists()
        .await?
    {
        teams::create(user, &format!("{}'s team", user.name)).await?;
    }

    edition::signed_up(&user.email).await
}

/// A link that makes an account for `email`. Only for whoever runs this server, who knows whose address it is. It works
/// once, also while sign-up is closed.
pub fn link_for(email: &str) -> laravel::Result<String> {
    url::temporary_signed_route(link_accounts::show, LINK_DAYS.days(), email.to_owned())
}

/// Make the account of someone with a link from [`link_for`].
pub async fn create_with_link(name: &str, email: &str, password: &Password) -> laravel::Result<User> {
    db::transaction(async |_| {
        let user = create_confirmed(name, email, password).await?;
        settle(&user, "Signed up with a link from whoever runs the server").await?;

        Ok(user)
    })
    .await
}

/// Make the account of someone with the link of a team, and let them join it.
pub async fn create_for_invitation(invitation: &Invitation, name: &str, password: &Password) -> laravel::Result<User> {
    db::transaction(async |_| {
        let user = create_confirmed(name, &invitation.email, password).await?;
        settle(&user, "Signed up with the link of a team").await?;
        teams::accept(invitation, &user).await?;

        Ok(user)
    })
    .await
}

async fn create_confirmed(name: &str, email: &str, password: &Password) -> laravel::Result<User> {
    create!(User {
        name,
        email,
        password,
        email_verified_at: laravel::now()
    })
    .await
}

/// Whether whoever runs this server wrote to them, or a team that isn't new invited them.
async fn is_expected(email: &str) -> laravel::Result<bool> {
    let now = laravel::now();
    let (now, trusted) = (
        Timestamp::from(now.clone()),
        Timestamp::from(now - (TRUSTED_AFTER_DAYS * 24).hours()),
    );
    let is_expected = db::query!(
        "SELECT EXISTS (SELECT FROM invitations i JOIN teams t ON t.id = i.team_id
                        WHERE i.email = {email} AND i.expires_at > {now} AND t.created_at < {trusted}
                            AND t.suspended_at IS NULL)"
    )
    .scalar::<bool>()
    .await?;

    Ok(is_expected == Some(true) || edition::is_expected(email).await?)
}
