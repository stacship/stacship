//! What agents use without seeing it: the keys of model providers, and secrets for `run.http()`. Also the keys that send
//! the project's emails, for signing in with Google and Apple, and for checking what webhooks receive.
//!
//! A secret is encrypted with `APP_KEY` and decrypted only to send it. Nothing returns its text again.

use laravel::db;
use laravel::model::create;

use super::audit;
use super::emails;
use super::identity_providers::{APPLE_SECRET, GOOGLE_SECRET, is_apple_key};
use super::model_providers::Provider;
use super::smtp::ProjectServer;
use crate::errors::{ApiError, ErrorCode};
use crate::models::{Project, ProjectStatus, Secret};

const MAX_NAME: usize = 60;
/// Shorter ones can't be told apart from other text, so they couldn't be removed from what a server answers.
const MIN_VALUE: usize = 8;
const MAX_VALUE: usize = 10_000;
const MAX_SECRETS: u64 = 100;

fn invalid(message: impl Into<String>, fix: &'static str) -> laravel::Error {
    ApiError::build(ErrorCode::InvalidRequest, message.into(), fix)
}

/// What a secret is for.
#[derive(Clone, Copy, Debug)]
pub enum Use<'a> {
    /// What its name says: a provider of models, the emails or signing in.
    Name,
    /// `run.http()`, which sends it to this host only.
    Host(&'a str),
    /// Checking what a webhook receives. It's never sent anywhere.
    Webhook,
}

impl<'a> Use<'a> {
    pub fn of(host: Option<&'a str>, webhook: bool) -> laravel::Result<Self> {
        match (host, webhook) {
            (None, false) => Ok(Self::Name),
            (Some(host), false) => Ok(Self::Host(host)),
            (None, true) => Ok(Self::Webhook),
            (Some(_), true) => Err(invalid(
                "A secret for webhooks is never sent, so it takes no host.",
                "Leave out one of both. If `run.http()` needs the same secret, save it again under another name.",
            )),
        }
    }
}

/// Save a secret, or replace the one with this name.
pub async fn set(project: &Project, name: &str, value: &str, used: Use<'_>) -> laravel::Result<Secret> {
    check_name(name)?;
    if !(MIN_VALUE..=MAX_VALUE).contains(&value.len()) {
        return Err(invalid(
            format!("A secret has {MIN_VALUE} to {MAX_VALUE} characters."),
            "Check that the whole secret was copied.",
        ));
    }
    let host = match (Provider::of_key(name), used) {
        (Some(_), Use::Name) => None,
        (Some(provider), _) => {
            return Err(invalid(
                format!(
                    "`{name}` is only used for {}'s models, so it takes no host and isn't for webhooks.",
                    provider.title()
                ),
                "Leave that out. For `run.http()` or a webhook, save the secret under another name.",
            ));
        }
        // Then only the emails and sign-in of the project's users use it...
        (None, Use::Name) if name == emails::KEY || name == GOOGLE_SECRET => None,
        (None, Use::Name) if name == emails::SERVER => {
            if ProjectServer::parse(value).is_none() {
                return Err(invalid(
                    "This isn't the address of a mail server with a name and a password.",
                    "Write it like `smtps://name:password@smtp.example.com:465`, or `smtp://` with port 587 for STARTTLS. \
                     In the name and the password, write `@` as `%40`, `:` as `%3A` and `/` as `%2F`.",
                ));
            }
            None
        }
        (None, Use::Name) if name == APPLE_SECRET => {
            if !is_apple_key(value) {
                return Err(invalid(
                    "This isn't a private key of Apple.",
                    "Use what is in the `.p8` file from the Apple developer account, also on one line.",
                ));
            }
            None
        }
        (None, Use::Name) => {
            return Err(invalid(
                format!("`{name}` needs the host that it may be sent to, or that it's for a webhook."),
                "Add the host, such as `api.stripe.com`, or `--webhook` if it checks what a webhook receives. The keys for \
                 models are named ANTHROPIC_API_KEY, OPENAI_API_KEY and GEMINI_API_KEY, those for emails \
                 SMTP_URL or RESEND_API_KEY, and those for signing in GOOGLE_CLIENT_SECRET and APPLE_PRIVATE_KEY. They need neither.",
            ));
        }
        (None, Use::Webhook) if [emails::KEY, emails::SERVER, GOOGLE_SECRET, APPLE_SECRET].contains(&name) => {
            return Err(invalid(
                format!("`{name}` is a name with another purpose."),
                "Save the secret of the webhook under another name, such as `STRIPE_WEBHOOK`.",
            ));
        }
        (None, Use::Webhook) => None,
        (None, Use::Host(host)) => Some(check_host(host)?),
    };
    let webhook = matches!(used, Use::Webhook);

    db::transaction(async |tx| {
        // One change at a time, and none after someone started to delete the project...
        tx.query("SELECT id FROM projects WHERE id = $1 FOR UPDATE")
            .bind(project.id)
            .scalar::<u64>()
            .await?;
        let status = Project::find_or_fail(project.id).await?.status;
        if matches!(
            status,
            ProjectStatus::Deleted | ProjectStatus::Deleting | ProjectStatus::DeletionFailed
        ) {
            return Err(ApiError::build(
                ErrorCode::ProjectNotReady,
                "This project was deleted.",
                "Use another project.",
            ));
        }
        let others = project.secrets().filter(Secret::name.ne(name)).count().await?;
        if others >= MAX_SECRETS {
            return Err(invalid(
                format!("A project has {MAX_SECRETS} secrets at most."),
                "Remove one that no agent uses.",
            ));
        }
        let replaced = project.secrets().filter(Secret::name.eq(name)).delete().await? > 0;
        let summary = format!("{} the secret {name}", if replaced { "Replaced" } else { "Saved" });
        audit::on_project(project.id, "secret.saved", summary).await?;

        create!(Secret {
            project,
            name,
            value,
            host,
            webhook,
        })
        .await
    })
    .await
}

pub async fn list(project: &Project) -> laravel::Result<Vec<Secret>> {
    project.secrets().order_by(Secret::name).get().await
}

pub async fn remove(project: &Project, name: &str) -> laravel::Result<()> {
    db::transaction(async |_| {
        if project.secrets().filter(Secret::name.eq(name)).delete().await? == 0 {
            return Err(ApiError::build(
                ErrorCode::NotFound,
                "This project has no secret with this name.",
                "`stacship secrets` lists them.",
            ));
        }

        audit::on_project(project.id, "secret.removed", format!("Removed the secret {name}")).await
    })
    .await
}

/// For whoever is about to send it. Don't put its text in an error, a log or an answer.
pub(super) async fn find(project_id: u64, name: &str) -> laravel::Result<Option<Secret>> {
    Secret::first_where(Secret::project_id.eq(project_id) & Secret::name.eq(name)).await
}

/// The text of a secret for webhooks. Others can't be used for one.
pub(super) async fn for_webhook(project_id: u64, name: &str) -> laravel::Result<Option<String>> {
    let found = find(project_id, name).await?.filter(|secret| secret.webhook);

    Ok(found.map(|secret| secret.value.to_string()))
}

pub async fn remove_all(project_id: u64) -> laravel::Result<()> {
    Secret::query()
        .filter(Secret::project_id.eq(project_id))
        .delete()
        .await?;

    Ok(())
}

fn check_name(name: &str) -> laravel::Result<()> {
    if is_name(name) {
        return Ok(());
    }

    Err(invalid(
        "This isn't a name for a secret.",
        "Use up to 60 capital letters, digits and `_`, such as `STRIPE_KEY`.",
    ))
}

pub(super) fn is_name(name: &str) -> bool {
    name.len() <= MAX_NAME
        && name.starts_with(|first: char| first.is_ascii_uppercase())
        && name
            .chars()
            .all(|letter| letter.is_ascii_uppercase() || letter.is_ascii_digit() || letter == '_')
}

/// The host as addresses have it, with its port unless that's the usual one.
fn check_host(host: &str) -> laravel::Result<String> {
    let host = host.trim().to_ascii_lowercase();
    let (name, port) = host.split_once(':').unwrap_or((&host, "443"));
    let is_name = name.contains('.')
        && name.len() <= 200
        && name.split('.').all(|part| {
            !part.is_empty() && !part.starts_with('-') && !part.ends_with('-')
                && part.chars().all(|letter| letter.is_ascii_alphanumeric() || letter == '-')
        })
        // Not an IP address...
        && !name.ends_with(|last: char| last.is_ascii_digit());
    match port.parse::<u16>() {
        Ok(443) if is_name => Ok(name.into()),
        Ok(port) if is_name && port > 0 => Ok(format!("{name}:{port}")),
        _ => Err(invalid(
            "This isn't a host that a secret can be sent to.",
            "Give only the host of the address, such as `api.stripe.com`, without `https://` or a path.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_only_a_host() {
        assert_eq!(check_host(" API.Stripe.com ").unwrap(), "api.stripe.com");
        assert_eq!(check_host("api.stripe.com:443").unwrap(), "api.stripe.com");
        assert_eq!(check_host("api.stripe.com:8443").unwrap(), "api.stripe.com:8443");
        for wrong in [
            "https://api.stripe.com",
            "api.stripe.com/v1",
            "*.stripe.com",
            "localhost",
            "127.0.0.1",
            "[::1]",
            "a@b.com",
            "api..com",
            "api.stripe.com:0",
            "",
        ] {
            assert!(check_host(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_name_looks_like_an_environment_variable() {
        assert!(check_name("STRIPE_KEY_2").is_ok());
        for wrong in ["", "stripe", "2FA", "_KEY", "A-B", "A B", &"A".repeat(61)] {
            assert!(check_name(wrong).is_err(), "{wrong}");
        }
    }
}
