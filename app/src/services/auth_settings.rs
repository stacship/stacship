//! `[auth]` in `stacship.toml`: how a project's users sign up and in, and what their emails look like.

use serde::{Deserialize, Serialize};

use super::deploys::Plan;
use super::identity_providers::Provider;
use super::outside_requests::is_allowed;
use super::{emails, tokens};
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

const MAX_NAME: usize = 60;
const MAX_LIST: usize = 20;
const MAX_ISSUERS: usize = 5;
const MAX_ADDRESS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthSettings {
    /// What emails call the app. The project's name without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Who emails come from, such as `Bistro <hello@bistro.example>`. Needs the project's own mail server or key for
    /// Resend.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    /// Whether people can sign up themselves. If not, only a secret key adds them.
    pub sign_up: bool,
    /// Where a website or app may get someone back who signed in with Google or Apple in a browser.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub redirect_urls: Vec<String>,
    /// The app's client IDs at Google. The first one is for websites.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub google: Vec<String>,
    /// The app's IDs at Apple: first the Services ID for websites, then those of its apps.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub apple: Vec<String>,
    /// The Apple developer team, and the ID of its key in the secret `APPLE_PRIVATE_KEY`. Only websites need them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apple_team: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apple_key: Option<String>,
    /// Other services whose users are signed in here, too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub issuers: Vec<Issuer>,
}

/// A service that signs people in and whose tokens the project accepts, such as Supabase Auth.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Issuer {
    /// What its tokens have as `iss`.
    pub url: String,
    /// What they have as `aud`. Without it, only tokens that have none are accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
    /// Where its public keys are, if not at `/.well-known/jwks.json` below `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
}

impl Issuer {
    pub(super) fn keys(&self) -> String {
        self.keys
            .clone()
            .unwrap_or_else(|| format!("{}/.well-known/jwks.json", self.url.trim_end_matches('/')))
    }

    /// What a person approves. It has everything that decides whose tokens are accepted.
    fn describe(&self) -> String {
        let audience = match &self.audience {
            Some(audience) => format!("for `{audience}`"),
            None => "that name no audience".into(),
        };
        let keys = match &self.keys {
            Some(keys) => format!(" and signed with the keys at {keys}"),
            None => String::new(),
        };

        format!(
            "Accepts tokens of {} {audience}{keys}. Whoever controls that service can sign in as any user of this app",
            self.url
        )
    }

    fn check(&self) -> laravel::Result<()> {
        let is_address = |url: &str| url.len() <= MAX_ADDRESS && !url.contains(['?', '#', '`']) && is_allowed(url);
        if !is_address(&self.url) || !self.keys.as_deref().is_none_or(is_address) {
            return Err(invalid(
                "An issuer in `[auth]` has an address that can't be used.",
                "`url` is what its tokens have as `iss`, such as `https://abcd.supabase.co/auth/v1`. It starts with \
                 `https://`, and so does `keys`.",
            ));
        }
        if !self.audience.as_deref().is_none_or(is_plain) {
            return Err(invalid(
                "An issuer in `[auth]` has an `audience` that can't be used.",
                "Copy what its tokens have as `aud`, such as `authenticated` for Supabase.",
            ));
        }

        Ok(())
    }
}

/// Text that looks in a plan like what it is.
fn is_plain(text: &str) -> bool {
    (1..=MAX_ADDRESS).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_graphic() && byte != b'`')
}

/// Whether someone can be sent back there. The code that they bring along is worth nothing without the app's own secret,
/// but a page of someone else's shouldn't get it anyway.
fn is_redirect(url: &str) -> bool {
    use laravel::http::client::reqwest::Url;

    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or_default();
    let fits = match parsed.scheme() {
        "https" => host.contains('.') || host == "localhost",
        "http" => matches!(host, "localhost" | "127.0.0.1"),
        // These run or show something instead of leading somewhere...
        "javascript" | "data" | "file" | "blob" | "about" | "vbscript" | "view-source" | "ws" | "wss" | "ftp"
        | "mailto" => false,
        // An app's own, such as `bistro://welcome`...
        _ => true,
    };

    fits && is_plain(url)
        && !url.contains(['*', '#', '\\'])
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

impl Default for AuthSettings {
    fn default() -> Self {
        Self {
            name: None,
            sender: None,
            sign_up: true,
            redirect_urls: Vec::new(),
            google: Vec::new(),
            apple: Vec::new(),
            apple_team: None,
            apple_key: None,
            issuers: Vec::new(),
        }
    }
}

impl AuthSettings {
    pub fn of(project: &Project) -> Self {
        project
            .auth_settings
            .as_ref()
            .map(|settings| settings.0.clone())
            .unwrap_or_default()
    }

    /// The sender's name and address.
    pub(super) fn sender(&self) -> Option<(Option<&str>, &str)> {
        let sender = self.sender.as_deref()?;

        Some(match sender.split_once('<') {
            Some((name, address)) => (
                Some(name.trim()).filter(|name| !name.is_empty()),
                address.trim_end_matches('>').trim(),
            ),
            None => (None, sender.trim()),
        })
    }

    fn check(&self) -> laravel::Result<()> {
        let one_line = |text: &str| {
            !text.trim().is_empty()
                && text.chars().count() <= MAX_NAME
                && !text.contains(|c: char| c.is_control() || "<>\"".contains(c))
        };
        if self.name.as_deref().is_some_and(|name| !one_line(name)) {
            return Err(invalid(
                "`name` in `[auth]` isn't a name for an app.",
                "Use 1 to 60 characters on one line, without quotes and `<>`.",
            ));
        }
        let fits = self.sender().is_none_or(|(name, address)| {
            name.is_none_or(one_line)
                && emails::normalize(address).is_some()
                && self
                    .sender
                    .as_ref()
                    .is_some_and(|sender| sender.contains('<') == sender.trim_end().ends_with('>'))
        });
        if !fits {
            return Err(invalid(
                "`sender` in `[auth]` isn't an address that emails can come from.",
                "Write it like `Bistro <hello@bistro.example>`.",
            ));
        }
        if !distinct(&self.redirect_urls) || !self.redirect_urls.iter().all(|url| is_redirect(url)) {
            return Err(invalid(
                "`redirect_urls` in `[auth]` has an address that nobody can be sent back to.",
                "Use whole addresses without `*` and `#`, such as `https://app.example.com/welcome` or \
                 `bistro://welcome`. Only `http://localhost` works without HTTPS.",
            ));
        }
        let is_google = |id: &String| is_plain(id) && id.ends_with(".apps.googleusercontent.com");
        if !distinct(&self.google) || !self.google.iter().all(is_google) {
            return Err(invalid(
                "`google` in `[auth]` has something that isn't a client ID of Google.",
                "Copy them from the Google Cloud console. They end with `.apps.googleusercontent.com`.",
            ));
        }
        let is_apple = |id: &String| {
            (3..=200).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        };
        if !distinct(&self.apple) || !self.apple.iter().all(is_apple) {
            return Err(invalid(
                "`apple` in `[auth]` has something that isn't an ID of an app at Apple.",
                "Use the Services ID of the website first, then the bundle IDs of the apps, such as `com.example.app`.",
            ));
        }
        let is_code =
            |code: &String| code.len() == 10 && code.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        if !self.apple_team.iter().chain(&self.apple_key).all(is_code) {
            return Err(invalid(
                "`apple_team` or `apple_key` in `[auth]` isn't an ID of Apple.",
                "Both have 10 capital letters and digits. They're in the Apple developer account, under Membership and Keys.",
            ));
        }
        if self.issuers.len() > MAX_ISSUERS {
            return Err(invalid(
                "`[auth]` has more than 5 issuers.",
                "Remove those that no app uses.",
            ));
        }
        for (index, issuer) in self.issuers.iter().enumerate() {
            issuer.check()?;
            if self.issuers[..index].iter().any(|other| other.url == issuer.url) {
                return Err(invalid(
                    "`[auth]` has two issuers with the same `url`.",
                    "Keep one of them.",
                ));
            }
        }

        Ok(())
    }
}

fn distinct(list: &[String]) -> bool {
    list.len() <= MAX_LIST
        && list
            .iter()
            .enumerate()
            .all(|(index, item)| !list[..index].contains(item))
}

fn invalid(message: &'static str, fix: &'static str) -> laravel::Error {
    ApiError::build(ErrorCode::InvalidFiles, message, fix)
}

/// New settings, which take effect after the project's tables did.
#[derive(Default)]
pub(super) struct Change {
    project_id: u64,
    wanted: Option<AuthSettings>,
    pub plan: Plan,
}

impl Change {
    pub async fn to(project: &Project, wanted: AuthSettings) -> laravel::Result<Self> {
        wanted.check()?;
        let now = AuthSettings::of(project);
        let mut plan = Plan::default();
        if now != wanted {
            plan.files.push("stacship.toml".into());
        }
        for (field, from, to) in [
            ("name", &now.name, &wanted.name),
            ("sender", &now.sender, &wanted.sender),
            ("apple_team", &now.apple_team, &wanted.apple_team),
            ("apple_key", &now.apple_key, &wanted.apple_key),
        ] {
            match to {
                _ if from == to => {}
                Some(to) => plan.changes.push(format!("Sets `{field}` of [auth] to \"{to}\"")),
                None => plan.changes.push(format!("Removes `{field}` of [auth]")),
            }
        }
        match (now.sign_up, wanted.sign_up) {
            (true, false) => plan
                .changes
                .push("Closes sign-up. Only a secret key can add users".into()),
            (false, true) => plan.changes.push("Opens sign-up to everyone".into()),
            _ => {}
        }
        for (field, from, to) in [
            ("redirect_urls", &now.redirect_urls, &wanted.redirect_urls),
            ("google", &now.google, &wanted.google),
            ("apple", &now.apple, &wanted.apple),
        ] {
            if to.is_empty() && !from.is_empty() {
                plan.changes.push(format!("Removes `{field}` of [auth]"));
            } else if from != to {
                plan.changes
                    .push(format!("Sets `{field}` of [auth] to {}", to.join(", ")));
            }
        }
        for issuer in &wanted.issuers {
            if !now.issuers.contains(issuer) {
                plan.needs_approval.push(issuer.describe());
            }
        }
        for issuer in &now.issuers {
            if !wanted.issuers.iter().any(|other| other.url == issuer.url) {
                plan.changes.push(format!("Stops accepting tokens of {}", issuer.url));
            }
        }
        plan.notes = notes(project, &wanted).await?;
        // A project that doesn't mention sign-in shouldn't hear about it with each deploy.
        if wanted != AuthSettings::default() {
            plan.notes.extend(without_emails(project, &wanted).await?);
        }

        Ok(Self {
            project_id: project.id,
            wanted: (now != wanted).then_some(wanted),
            plan,
        })
    }

    pub async fn activate(self) -> laravel::Result<()> {
        if let Some(wanted) = self.wanted {
            Project::query()
                .filter(Project::id.eq(self.project_id))
                .update()
                .auth_settings(wanted)
                .await?;
        }

        Ok(())
    }
}

/// What doesn't work yet with these settings.
async fn notes(project: &Project, settings: &AuthSettings) -> laravel::Result<Vec<String>> {
    let mut notes = Vec::new();
    for provider in Provider::ALL {
        notes.extend(provider.missing_for_websites(project, settings).await?);
    }
    if settings.sender.is_some() && emails::are_sent() && !emails::has_own_sender(project, settings).await? {
        notes.push(format!(
            "Emails come from StacShip's address, at most {} an hour, until the secret `{}` has your mail server, or `{}` a \
             key of Resend",
            emails::SHARED_AN_HOUR,
            emails::SERVER,
            emails::KEY
        ));
    }
    if let Some(problem) = &project.email_problem {
        notes.push(format!("The last email couldn't be sent: {problem}"));
    }

    Ok(notes)
}

/// A server without a mail server is common at first, and people who sign up would wait for a code that never comes.
async fn without_emails(project: &Project, settings: &AuthSettings) -> laravel::Result<Option<String>> {
    if emails::are_sent() || emails::has_own_sender(project, settings).await? {
        return Ok(None);
    }

    Ok(Some(format!(
        "Emails reach nobody, so people can't get the code to sign up. This StacShip has no mail server yet and only \
         writes them to its log. Whoever runs it can set one up, or this project gets its own: `sender` in [auth], and \
         the secret `{}` or `{}`",
        emails::SERVER,
        emails::KEY
    )))
}

/// How people sign in now, for whoever sets it up.
#[derive(Debug, Serialize)]
pub struct Overview {
    /// What emails call the app.
    pub name: String,
    /// Where emails come from. Null for StacShip's address.
    pub sender: Option<String>,
    pub sign_up: bool,
    pub redirect_urls: Vec<String>,
    /// Google and Apple, if the app uses them.
    pub providers: Vec<UsedProvider>,
    pub issuers: Vec<Issuer>,
    /// Where other servers get the public keys to check access tokens.
    pub public_keys_url: String,
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct UsedProvider {
    pub name: &'static str,
    pub client_ids: Vec<String>,
    /// What to enter at the provider, for websites.
    pub callback_url: String,
}

pub async fn overview(project: &Project) -> laravel::Result<Overview> {
    let settings = AuthSettings::of(project);
    let providers = Provider::ALL
        .into_iter()
        .filter_map(|provider| {
            Some(UsedProvider {
                name: provider.name(),
                client_ids: provider.client_ids(&settings).ok()?.to_vec(),
                callback_url: provider.callback(),
            })
        })
        .collect();
    let mut notes = notes(project, &settings).await?;
    notes.extend(without_emails(project, &settings).await?);

    Ok(Overview {
        notes,
        sender: match emails::has_own_sender(project, &settings).await? {
            true => settings.sender.clone(),
            false => None,
        },
        name: settings.name.unwrap_or_else(|| project.name.clone()),
        sign_up: settings.sign_up,
        redirect_urls: settings.redirect_urls,
        providers,
        issuers: settings.issuers,
        public_keys_url: format!("{}/.well-known/jwks.json", tokens::issuer(project)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(name: Option<&str>, sender: Option<&str>) -> AuthSettings {
        AuthSettings {
            name: name.map(Into::into),
            sender: sender.map(Into::into),
            ..AuthSettings::default()
        }
    }

    #[test]
    fn people_only_get_back_to_whole_addresses() {
        for right in [
            "https://app.example.com/welcome?from=google",
            "http://localhost:3000/welcome",
            "http://127.0.0.1:8080/",
            "bistro://welcome",
            "com.example.app:/welcome",
        ] {
            assert!(is_redirect(right), "{right}");
        }
        for wrong in [
            "",
            "/welcome",
            "app.example.com",
            "http://app.example.com",
            "https://*.example.com",
            "https://app.example.com/#x",
            "https://user@app.example.com",
            "https://app.example.com\\@evil.example",
            "https://app.example.com/a b",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
        ] {
            assert!(!is_redirect(wrong), "{wrong}");
        }
    }

    #[test]
    fn an_issuer_is_public_and_only_once() {
        let issuer = |url: &str| Issuer {
            url: url.into(),
            audience: Some("authenticated".into()),
            keys: None,
        };
        let check = |issuers: Vec<Issuer>| {
            AuthSettings {
                issuers,
                ..AuthSettings::default()
            }
            .check()
            .is_ok()
        };
        let good = issuer("https://abcd.supabase.co/auth/v1");
        assert_eq!(good.keys(), "https://abcd.supabase.co/auth/v1/.well-known/jwks.json");
        assert!(check(vec![good.clone(), issuer("https://example.auth0.com/")]));
        assert!(!check(vec![good.clone(), good.clone()]));
        for wrong in [
            "http://example.com",
            "https://127.0.0.1",
            "https://10.0.0.1/x",
            "https://a@b.com",
            "example.com",
        ] {
            assert!(!check(vec![issuer(wrong)]), "{wrong}");
            assert!(
                !check(vec![Issuer {
                    keys: Some(wrong.into()),
                    ..good.clone()
                }]),
                "{wrong}"
            );
        }
    }

    #[test]
    fn a_sender_is_a_name_and_an_address() {
        for (sender, expected) in [
            (
                "Bistro <hello@bistro.example>",
                (Some("Bistro"), "hello@bistro.example"),
            ),
            ("hello@bistro.example", (None, "hello@bistro.example")),
            ("<hello@bistro.example>", (None, "hello@bistro.example")),
        ] {
            let settings = with(None, Some(sender));
            assert!(settings.check().is_ok(), "{sender}");
            assert_eq!(settings.sender(), Some(expected));
        }
        for wrong in [
            "Bistro",
            "",
            "A <a@b.co",
            "a@b.co>",
            "A\r\nBcc: x <a@b.co>",
            "A <a@b.co>, B <b@b.co>",
        ] {
            assert!(with(None, Some(wrong)).check().is_err(), "{wrong}");
        }
        assert!(with(Some("Ada's Café"), None).check().is_ok());
        for wrong in ["", " ", "a\nb", &"a".repeat(61)] {
            assert!(with(Some(wrong), None).check().is_err(), "{wrong}");
        }
    }
}
