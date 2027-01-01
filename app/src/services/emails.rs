//! Emails to customers' users. A job sends them, so an answer never waits for one, or says whether there was one.

use laravel::http::client;
use laravel::mail::{self, Email, SentMessage, Transport};
use laravel::queue::Refused;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::api_keys::hash;
use super::auth_settings::AuthSettings;
use super::email_codes::{self, Purpose};
use super::failures::clean;
use super::identity_providers::Provider;
use super::project_connections::ProjectConnections;
use super::smtp::{ProjectServer, SmtpTransport};
use super::{end_users, metering, secrets, sign_in_limits};
use crate::config::services::SharedEmails;
use crate::edition;
use crate::jobs::SendAccountEmail;
use crate::mail::{AccountEmail, OwnKey};
use crate::models::Project;

/// The secret with a project's own key for Resend.
pub const KEY: &str = "RESEND_API_KEY";
/// The secret with a project's own mail server and the password for it. It counts when a project has both.
pub const SERVER: &str = "SMTP_URL";
/// The name of the mailer that uses them.
pub const OWN_MAILER: &str = "projects-own";
/// How many emails an hour a project can send with StacShip's address.
pub const SHARED_AN_HOUR: u32 = 30;
/// And how many one person gets in a day, from all projects together.
pub(super) const SHARED_TO_ONE_A_DAY: u32 = 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    SignUp,
    ResetPassword,
    /// The user wants this address instead of the one they have.
    ChangeEmail {
        user_id: String,
    },
    PasswordChanged,
    EmailChanged,
    /// The account can now be used with Google or Apple, too.
    ProviderAdded {
        provider: Provider,
    },
}

/// The address as it's saved, or `None` if it isn't one. Capital letters make no difference to who gets an email.
pub fn normalize(email: &str) -> Option<String> {
    let email = email.trim().to_ascii_lowercase();
    let (name, host) = email.split_once('@')?;
    // Letters outside ASCII can look like others and become the same when they're compared...
    let fits = email.len() <= 254
        && (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~.".contains(c))
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains("..")
        && host.contains('.')
        && host.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && !part.starts_with('-')
                && !part.ends_with('-')
        });

    fits.then_some(email)
}

/// Whether StacShip's own emails reach anyone. Otherwise they only end up in the log.
pub fn are_sent() -> bool {
    laravel::config().mail.default != "log"
}

/// Whether the project's emails come from its own address.
pub(super) async fn has_own_sender(project: &Project, settings: &AuthSettings) -> laravel::Result<bool> {
    if settings.sender.is_none() {
        return Ok(false);
    }

    Ok(secrets::find(project.id, SERVER).await?.is_some() || secrets::find(project.id, KEY).await?.is_some())
}

/// How many emails all projects together can send in a day with StacShip's address.
pub(super) fn shared_a_day() -> Option<u32> {
    let ours = laravel::config().section::<SharedEmails>().a_day;

    ours.or(edition::SHARED_EMAILS_A_DAY)
}

/// Have an email sent. The caller has counted it.
pub(super) async fn queue(project: &Project, to: &str, reason: Reason) -> laravel::Result<()> {
    SendAccountEmail {
        project_id: project.id,
        to: to.into(),
        reason,
    }
    .dispatch()
    .await?;

    Ok(())
}

/// Tell someone about a change to their account, unless the project has no emails left.
pub(super) async fn tell(project: &Project, to: &str, reason: Reason) -> laravel::Result<()> {
    match sign_in_limits::use_shared_sender(project, &hash(to)).await {
        Ok(()) => queue(project, to, reason).await,
        Err(_) => {
            tracing::warn!(project = project.reference, ?reason, "no emails left for this project");
            Ok(())
        }
    }
}

/// Work out what to write, and send it.
pub async fn deliver(
    connections: &ProjectConnections,
    project_id: u64,
    to: &str,
    reason: &Reason,
) -> laravel::Result<()> {
    // The project may be gone by now...
    let Some(project) = Project::find(project_id).await? else {
        return Ok(());
    };
    let settings = AuthSettings::of(&project);
    let app = settings.name.clone().unwrap_or_else(|| project.name.clone());
    let (purpose, subject) = match reason {
        Reason::SignUp => (Purpose::SignUp, to),
        Reason::ResetPassword => (Purpose::ResetPassword, to),
        Reason::ChangeEmail { user_id } => (Purpose::ChangeEmail, user_id.as_str()),
        Reason::PasswordChanged => return send(&project, &settings, to, AccountEmail::password_changed(app)).await,
        Reason::EmailChanged => return send(&project, &settings, to, AccountEmail::email_changed(app)).await,
        Reason::ProviderAdded { provider } => {
            let email = AccountEmail::provider_added(app, provider.title());
            return send(&project, &settings, to, email).await;
        }
    };

    let code = connections
        .open(&project)?
        .run_for_sign_in(async |tx| {
            let account = end_users::find_by_email(tx, to).await?;
            // Signing up needs an address without an account, and a forgotten password one with it...
            let wanted = match purpose {
                Purpose::ResetPassword => account.is_some_and(|user| !user.blocked),
                Purpose::SignUp | Purpose::ChangeEmail => account.is_none(),
            };
            if !wanted {
                return Ok(None);
            }

            email_codes::make(tx, &project, purpose, subject, to).await.map(Some)
        })
        .await?;
    let email = match (purpose, code) {
        (Purpose::SignUp, Some(code)) => AccountEmail::sign_up(app, code),
        (Purpose::ChangeEmail, Some(code)) => AccountEmail::change_email(app, code),
        (Purpose::ResetPassword, Some(code)) => AccountEmail::reset_password(app, code),
        (Purpose::SignUp | Purpose::ChangeEmail, None) => AccountEmail::has_account(app),
        // Nobody has this address, or they are blocked...
        (Purpose::ResetPassword, None) => return Ok(()),
    };

    send(&project, &settings, to, email).await
}

async fn send(project: &Project, settings: &AuthSettings, to: &str, mut email: AccountEmail) -> laravel::Result<()> {
    if !has_own_sender(project, settings).await? {
        mail::to(to).send(email).await?;

        return metering::count_email(project.id).await;
    }
    if let Some((name, address)) = settings.sender() {
        email.sent_by(project.id, name, address);
    }

    let result = mail::mailer(OWN_MAILER).to(to).send(email).await;
    let problem = result.as_ref().err().map(|error| clean(&format!("{error:#}")));
    if problem != project.email_problem {
        Project::query()
            .filter(Project::id.eq(project.id))
            .update()
            .email_problem(problem)
            .await?;
    }

    match result {
        // Trying again wouldn't help. Whoever deploys next sees the problem...
        Err(error) if error.is::<Refused>() => {
            tracing::warn!(project = project.reference, "an email of this project was refused");
            Ok(())
        }
        Ok(_) => metering::count_email(project.id).await,
        Err(error) => Err(error),
    }
}

/// Sends with the project's own mail server, or its own key for Resend.
pub struct OwnTransport;

impl Transport for OwnTransport {
    async fn send(&self, email: &Email) -> laravel::Result<SentMessage> {
        #[derive(Deserialize)]
        struct Accepted {
            id: String,
        }

        let OwnKey(project_id) = email
            .option::<OwnKey>()?
            .ok_or_else(|| laravel::Error::msg("the email doesn't say whose key to use"))?;
        if let Some(server) = secrets::find(project_id, SERVER).await? {
            let server = ProjectServer::parse(&server.value)
                .ok_or_else(|| Refused::new(format!("The secret `{SERVER}` isn't the address of a mail server")))?;

            return SmtpTransport::of_project(&server).await?.send(email).await;
        }
        let Some(key) = secrets::find(project_id, KEY).await? else {
            return Err(Refused::new(format!("The secret `{SERVER}` or `{KEY}` is gone")).into());
        };
        let config = laravel::config();
        let server = config
            .section::<crate::config::services::Resend>()
            .url
            .trim_end_matches('/');
        let response = client::post(format!("{server}/emails"))
            .token(key.value.as_str())
            .header("Idempotency-Key", email.id())
            .json(json!({
                "from": email.from().to_string(),
                "to": email.to().iter().map(ToString::to_string).collect::<Vec<_>>(),
                "subject": email.subject(),
                "html": email.html(),
                "text": email.text(),
            }))
            .send()
            .await?;
        if response.successful() {
            return Ok(SentMessage::new(response.json::<Accepted>()?.id));
        }

        let status = response.status().as_u16();
        let message = response.json::<Value>().ok();
        let message = message
            .as_ref()
            .and_then(|body| body["message"].as_str())
            .unwrap_or("no reason given");
        let problem = format!(
            "Resend answered {status}: {}",
            message.chars().take(300).collect::<String>()
        );

        Err(match status {
            408 | 409 | 429 | 500.. => laravel::Error::msg(problem),
            _ => Refused::new(problem).into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn addresses_are_checked_and_made_the_same() {
        assert_eq!(normalize(" Ada.L+x@Example.COM ").unwrap(), "ada.l+x@example.com");
        for wrong in [
            "",
            "ada",
            "ada@",
            "@example.com",
            "ada@example",
            "a@b@example.com",
            "ada@example..com",
            ".ada@example.com",
            "a..b@example.com",
            "ada@-example.com",
            "ada lovelace@example.com",
            "ada@example.com\r\nBcc: ben@example.com",
            "Ada <ada@example.com>",
            "ada@example.com,ben@example.com",
            // The sign for Kelvin becomes a `k`...
            "\u{212a}im@example.com",
            &format!("{}@example.com", "a".repeat(65)),
        ] {
            assert!(normalize(wrong).is_none(), "{wrong}");
        }
    }
}
