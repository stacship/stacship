//! How often someone may try to sign in or have an email sent. Whether an account exists never makes a difference.

use std::net::IpAddr;

use laravel::rate_limit::{self, Limit};

use super::api_keys::hash;
use super::auth_settings::AuthSettings;
use super::{emails, plans};
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// Counts the emails of all projects with StacShip's address.
const SHARED: &str = "shared-emails";

/// Where a request comes from. A secret key's requests come from the customer's server, on behalf of many people, so
/// their address says nothing.
#[derive(Clone, Copy, Debug)]
pub struct Origin(pub Option<IpAddr>);

/// Count a try to sign in, or to use a code. Call [`succeeded`] when it was right.
pub(super) async fn try_password(project: &Project, origin: Origin, who: &str) -> laravel::Result<()> {
    from_address(project, origin, "tries", &[Limit::per_minute(30), Limit::per_hour(300)]).await?;
    for (key, limit) in keys(project, origin, who) {
        rate_limit::attempt(&key, limit).await??;
    }

    Ok(())
}

pub(super) async fn succeeded(project: &Project, origin: Origin, who: &str) -> laravel::Result<()> {
    for (key, _) in keys(project, origin, who) {
        rate_limit::clear(&key).await?;
    }

    Ok(())
}

/// A person's mistakes from one place, and everyone's together, so many computers can't guess more either.
fn keys(project: &Project, Origin(address): Origin, who: &str) -> [(String, Limit); 2] {
    let who = hash(who);
    let place = address.map_or_else(|| "server".into(), place);

    [
        (format!("user-tries:{}:{who}:{place}", project.id), Limit::per_minute(5)),
        (format!("user-tries:{}:{who}", project.id), Limit::per_hour(50)),
    ]
}

/// Count something that needs no password or code.
pub(super) async fn try_anything(project: &Project, origin: Origin) -> laravel::Result<()> {
    from_address(project, origin, "requests", &[Limit::per_minute(300)]).await
}

/// Count an email that someone asks for.
pub(super) async fn send_email(project: &Project, origin: Origin, to: &str) -> laravel::Result<()> {
    from_address(project, origin, "emails", &[Limit::per_hour(30)]).await?;
    let to = hash(to);
    for (name, limit) in [("minute", Limit::per_minute(1)), ("hour", Limit::per_hour(5))] {
        rate_limit::attempt(&format!("user-emails:{}:{to}:{name}", project.id), limit).await??;
    }

    use_shared_sender(project, &to).await
}

/// Count an email of StacShip's sender to someone, of whom this is the hash. Projects with their own can send as many as
/// their mail server lets them.
///
/// All projects share it, and once too many call its emails unwanted, nobody gets them any more. So there is a limit for
/// a project, for one address and for everything together.
pub(super) async fn use_shared_sender(project: &Project, to: &str) -> laravel::Result<()> {
    if emails::has_own_sender(project, &AuthSettings::of(project)).await? {
        return Ok(());
    }
    let id = project.id;
    let mut counted = vec![(format!("project-emails:{id}"), Limit::per_hour(emails::SHARED_AN_HOUR))];
    if let Some(a_day) = plans::limits(id).await?.emails {
        counted.push((format!("project-emails:{id}:day"), Limit::per_day(a_day)));
    }
    counted.push((
        format!("shared-emails-to:{to}"),
        Limit::per_day(emails::SHARED_TO_ONE_A_DAY),
    ));
    if let Some(a_day) = emails::shared_a_day() {
        counted.push((SHARED.into(), Limit::per_day(a_day)));
    }
    for (key, limit) in counted {
        let Err(refused) = rate_limit::attempt(&key, limit).await? else {
            continue;
        };
        let message = if key == SHARED {
            tracing::error!("StacShip's address sent all its emails for today. Look which projects sent them");
            "StacShip's address can't send more emails today, for any project."
        } else {
            "This project sent all the emails that it can send with StacShip's address for now."
        };

        return Err(ApiError::build(
            ErrorCode::RateLimited,
            message,
            "For more, set `sender` in `[auth]` of `stacship.toml` and save the secret `SMTP_URL` or \
             `RESEND_API_KEY`.",
        )
        .with_header("Retry-After", refused.retry_after().as_secs().max(1).to_string()));
    }

    Ok(())
}

async fn from_address(project: &Project, origin: Origin, what: &str, limits: &[Limit]) -> laravel::Result<()> {
    let Origin(Some(address)) = origin else {
        return Ok(());
    };
    let place = place(address);
    for (index, limit) in limits.iter().enumerate() {
        rate_limit::attempt(&format!("user-{what}:{}:{place}:{index}", project.id), *limit).await??;
    }

    Ok(())
}

/// One connection's address. With IPv6, it has all that begin with the same half.
pub(crate) fn place(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("{:x}", address.to_bits() >> 64),
    }
}
