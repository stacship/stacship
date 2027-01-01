use laravel::config::mail::Mail;
use laravel::mail::{Address, Mailable, Message, TransportOption};
use laravel::view::{data, view};
use serde::{Deserialize, Serialize};

use crate::services::email_codes::LIFETIME_MINUTES;

#[derive(Mailable)]
#[mail(subject = "Join {team} on StacShip")]
pub struct TeamInvitation {
    pub team: String,
    pub inviter: String,
    pub days: i64,
    pub url: String,
}

/// Asks for the new address of someone's own account. The old one counts until they open the link.
#[derive(Mailable)]
#[mail(subject = "Confirm your new address for StacShip")]
pub struct ConfirmNewAddress {
    pub name: String,
    pub minutes: i64,
    pub url: String,
}

/// Tells people that something about signing in to their account was changed.
#[derive(Mailable)]
#[mail(subject = "{title}")]
pub struct AccountChanged {
    #[mail(reply_to)]
    pub reply_to: Vec<String>,
    pub title: String,
    pub text: String,
    pub advice: String,
}

/// Tells a team's owners that a project has almost used up something, or all of it.
#[derive(Mailable)]
#[mail(subject = "{title}")]
pub struct LimitReached {
    pub title: String,
    pub text: String,
    pub advice: String,
    pub url: String,
}

/// Tells whoever runs this server what is wrong with it.
#[derive(Mailable)]
#[mail(subject = "{title}")]
pub struct ServerProblems {
    pub title: String,
    pub host: String,
    pub problems: Vec<Told>,
    /// The titles of those that are gone.
    pub solved: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Told {
    pub title: String,
    pub advice: String,
}

/// Tells a team that a job is dead or that a run failed.
#[derive(Mailable)]
#[mail(subject = "{title}")]
pub struct WorkFailed {
    pub title: String,
    pub text: String,
    /// What the job or the agent said.
    pub error: String,
    pub button: String,
    pub url: String,
    pub settings_url: String,
}

/// An email to a user of a customer's app. It has no links, so nobody learns to trust one.
#[derive(Debug)]
pub struct AccountEmail {
    pub app: String,
    pub title: String,
    pub text: String,
    pub code: Option<String>,
    pub note: String,
    /// The project that sends it itself, and the address it comes from.
    pub own: Option<(u64, Address)>,
}

/// Whose mail server or key for Resend sends an email.
#[derive(Debug, Serialize, Deserialize)]
pub struct OwnKey(pub u64);

impl TransportOption for OwnKey {
    const NAME: &'static str = "stacship.own_key";
}

impl AccountEmail {
    fn new(app: String, title: String, text: String, note: &str) -> Self {
        Self {
            app,
            title,
            text,
            code: None,
            note: note.into(),
            own: None,
        }
    }

    fn with_code(app: String, title: String, text: String, code: String) -> Self {
        let mut email = Self::new(
            app,
            title,
            text,
            "Don't give this code to anyone. If you didn't ask for it, you can ignore this email.",
        );
        email.code = Some(code);

        email
    }

    pub fn sign_up(app: String, code: String) -> Self {
        let title = format!("Your code for {app}");
        Self::with_code(app, title, "Enter this code to finish signing up:".into(), code)
    }

    pub fn reset_password(app: String, code: String) -> Self {
        let title = format!("Reset your password for {app}");
        Self::with_code(app, title, "Enter this code to choose a new password:".into(), code)
    }

    pub fn change_email(app: String, code: String) -> Self {
        let title = format!("Confirm your new email address for {app}");
        Self::with_code(
            app,
            title,
            "Enter this code to use this address from now on:".into(),
            code,
        )
    }

    pub fn has_account(app: String) -> Self {
        let title = format!("You already have an account for {app}");
        let text = "Someone just wanted to use this address for a new account, but it already has one. If it was you, \
                    sign in instead. If you forgot your password, you can reset it there."
            .into();
        Self::new(app, title, text, "If it wasn't you, there is nothing to do.")
    }

    pub fn password_changed(app: String) -> Self {
        let title = format!("Your password for {app} was changed");
        let text = "Your password was just changed, and every other device was signed out.".into();
        Self::new(app, title, text, "If it wasn't you, reset your password now.")
    }

    pub fn email_changed(app: String) -> Self {
        let title = format!("Your email address for {app} was changed");
        let text = "Your account now uses another address, so this one can't sign in any more.".into();
        Self::new(
            app,
            title,
            text,
            "If it wasn't you, contact the people who run the app.",
        )
    }

    pub fn provider_added(app: String, provider: &str) -> Self {
        let title = format!("{provider} was added to your account for {app}");
        let text = format!("You can now sign in to {app} with {provider} as well.");
        Self::new(
            app,
            title,
            text,
            "If it wasn't you, reset your password and remove it, or contact the people who run the app.",
        )
    }

    /// Send it with the project's own key, from its own address.
    pub fn sent_by(&mut self, project_id: u64, name: Option<&str>, address: &str) {
        let name = name.unwrap_or(&self.app).to_owned();
        self.own = Some((project_id, Address::new(address).with_name(name)));
    }
}

impl Mailable for AccountEmail {
    fn build(&self) -> laravel::Result<Message> {
        let Self {
            app,
            title,
            text,
            code,
            note,
            own,
        } = self;
        let shared = own.is_none();
        let body = view(
            "mail.account",
            data! { app_name => app, app, title, text, code, note, shared, minutes => LIFETIME_MINUTES },
        );
        let message = Message::new().subject(title.clone()).view(body);

        Ok(match own {
            Some((project_id, sender)) => message.from(sender.clone()).with(OwnKey(*project_id)),
            None => {
                let config = laravel::config();
                let address = config.section::<Mail>().from.email().to_owned();
                message.from(Address::new(address).with_name(app))
            }
        })
    }
}
