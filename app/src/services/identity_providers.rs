//! Google and Apple: which of their tokens we believe, and how someone signs in there with a browser.

use jsonwebtoken::{Algorithm, EncodingKey, Header};
use laravel::config::app::App;
use laravel::http::client::reqwest::Url;
use laravel::http::client::{self, Client};
use laravel::time::ToSpan;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::auth_settings::AuthSettings;
use super::failures::clean;
use super::outside_tokens::{self, Expected, Flaw};
use super::{emails, secrets};
use crate::config::services::IdentityProviders;
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

pub const GOOGLE_SECRET: &str = "GOOGLE_CLIENT_SECRET";
pub const APPLE_SECRET: &str = "APPLE_PRIVATE_KEY";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Google,
    Apple,
}

/// Someone at a provider, as its signed token says.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Identity {
    /// Never changes, unlike the address.
    pub subject: String,
    /// Only if the provider has checked that it's theirs.
    pub email: Option<String>,
    /// Whether the address surely still is. Google checks foreign ones only once.
    pub is_current: bool,
}

/// What ties a token to the sign-in that asked for it.
#[derive(Clone, Copy)]
pub(super) enum Nonce<'a> {
    /// What the app says that it asked for, if anything.
    App(Option<&'a str>),
    /// What we asked for.
    Ours(&'a str),
}

struct Addresses {
    authorize: String,
    token: String,
    keys: String,
}

impl Provider {
    pub const ALL: [Self; 2] = [Self::Google, Self::Apple];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|provider| provider.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Apple => "apple",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Apple => "Apple",
        }
    }

    /// The secret that only websites need.
    fn secret(self) -> &'static str {
        match self {
            Self::Google => GOOGLE_SECRET,
            Self::Apple => APPLE_SECRET,
        }
    }

    fn issuers(self) -> &'static [&'static str] {
        match self {
            Self::Google => &["https://accounts.google.com", "accounts.google.com"],
            Self::Apple => &["https://appleid.apple.com"],
        }
    }

    fn addresses(self) -> Addresses {
        let config = laravel::config();
        let replaced = config.section::<IdentityProviders>();
        let server = match self {
            Self::Google => &replaced.google,
            Self::Apple => &replaced.apple,
        };
        if let Some(server) = server {
            return Addresses {
                authorize: format!("{server}/authorize"),
                token: format!("{server}/token"),
                keys: format!("{server}/keys"),
            };
        }
        let [authorize, token, keys] = match self {
            Self::Google => [
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://oauth2.googleapis.com/token",
                "https://www.googleapis.com/oauth2/v3/certs",
            ],
            Self::Apple => [
                "https://appleid.apple.com/auth/authorize",
                "https://appleid.apple.com/auth/token",
                "https://appleid.apple.com/auth/keys",
            ],
        };

        Addresses {
            authorize: authorize.into(),
            token: token.into(),
            keys: keys.into(),
        }
    }

    /// The app's IDs there, or an error when the project doesn't use this provider.
    pub(super) fn client_ids(self, settings: &AuthSettings) -> laravel::Result<&[String]> {
        let ids = match self {
            Self::Google => &settings.google,
            Self::Apple => &settings.apple,
        };
        if ids.is_empty() {
            return Err(ApiError::build(
                ErrorCode::PermissionDenied,
                format!("This app doesn't let people sign in with {}.", self.title()),
                format!(
                    "Add the app's client IDs as `{}` in `[auth]` of `stacship.toml`, and deploy.",
                    self.name()
                ),
            ));
        }

        Ok(ids)
    }

    /// Where the provider sends the browser back to. Its console has to know this address.
    pub(super) fn callback(self) -> String {
        let config = laravel::config();
        let server = config.section::<App>().url.trim_end_matches('/');

        format!("{server}/api/v1/auth/callback/{}", self.name())
    }

    /// What a deploy points out when apps can use this provider but websites can't yet.
    pub(super) async fn missing_for_websites(
        self,
        project: &Project,
        settings: &AuthSettings,
    ) -> laravel::Result<Option<String>> {
        if settings.redirect_urls.is_empty() || self.client_ids(settings).is_err() {
            return Ok(None);
        }
        let mut missing = Vec::new();
        if self == Self::Apple && settings.apple_team.is_none() {
            missing.push("`apple_team`".to_owned());
        }
        if self == Self::Apple && settings.apple_key.is_none() {
            missing.push("`apple_key`".to_owned());
        }
        if secrets::find(project.id, self.secret()).await?.is_none() {
            missing.push(format!("the secret `{}`", self.secret()));
        }

        Ok((!missing.is_empty()).then(|| {
            format!(
                "Signing in with {} on websites still needs {}. {} must also know the address {}",
                self.title(),
                missing.join(" and "),
                self.title(),
                self.callback()
            )
        }))
    }

    /// Who an ID token stands for.
    pub(super) async fn identify(
        self,
        settings: &AuthSettings,
        id_token: &str,
        nonce: Nonce<'_>,
    ) -> laravel::Result<Identity> {
        let audiences = self.client_ids(settings)?;
        let config = laravel::config();
        let replaced = config.section::<IdentityProviders>();
        let expected = Expected {
            keys: &self.addresses().keys,
            is_ours: match self {
                Self::Google => replaced.google.is_some(),
                Self::Apple => replaced.apple.is_some(),
            },
            issuers: self.issuers(),
            audiences,
        };
        let claims = outside_tokens::check(&expected, id_token)
            .await?
            .map_err(|flaw| self.refuse(flaw))?;
        if !self.nonce_fits(&claims, nonce) {
            return Err(failed(
                format!(
                    "The nonce in {}'s token isn't the one that was asked for.",
                    self.title()
                ),
                "Send the `nonce` that the app made for this sign-in, as it was before hashing it. Make a new one each time.",
            ));
        }

        self.read(&claims).ok_or_else(|| self.refuse(Flaw::Forged))
    }

    fn nonce_fits(self, claims: &Value, nonce: Nonce<'_>) -> bool {
        match (claims["nonce"].as_str(), nonce) {
            (Some(found), Nonce::Ours(wanted)) => found == wanted,
            // Apps give the provider either the nonce or its hash...
            (Some(found), Nonce::App(Some(sent))) => {
                found == sent || found == hex::encode(Sha256::digest(sent)) || found == hash_url_safe(sent)
            }
            // Google's kit for iPhones adds one of its own, which the app never learns...
            (Some(_), Nonce::App(None)) => self == Self::Google,
            (None, Nonce::App(None)) => true,
            (None, _) => false,
        }
    }

    fn read(self, claims: &Value) -> Option<Identity> {
        let subject = claims["sub"].as_str().filter(|id| (1..=255).contains(&id.len()))?;
        // Apple sends this as text...
        let verified = claims["email_verified"] == json!(true) || claims["email_verified"] == json!("true");
        let email = claims["email"]
            .as_str()
            .filter(|_| verified)
            .and_then(emails::normalize);
        let is_current = match self {
            // https://developers.google.com/identity/gsi/web/guides/verify-google-id-token
            Self::Google => {
                claims["hd"].as_str().is_some_and(|domain| !domain.is_empty())
                    || email.as_deref().is_some_and(|email| email.ends_with("@gmail.com"))
            }
            Self::Apple => true,
        };

        Some(Identity {
            subject: subject.into(),
            is_current: is_current && email.is_some(),
            email,
        })
    }

    fn refuse(self, flaw: Flaw) -> laravel::Error {
        let title = self.title();
        match flaw {
            Flaw::Expired => failed(
                format!("This token of {title} has expired."),
                "Have the person sign in there again, and send the new token at once.",
            ),
            Flaw::Audience => failed(
                format!("This token of {title} is for another app."),
                format!(
                    "Add the client ID that the app uses to `{}` in `[auth]` of `stacship.toml`.",
                    self.name()
                ),
            ),
            Flaw::Forged => failed(
                format!("This isn't an ID token of {title}."),
                "Send the ID token, not the access token or the authorization code.",
            ),
        }
    }

    /// Where someone signs in with a browser.
    pub(super) async fn authorize_url(
        self,
        project: &Project,
        settings: &AuthSettings,
        state: &str,
        nonce: &str,
    ) -> laravel::Result<String> {
        let client_id = &self.client_ids(settings)?[0];
        // Better now than after the person signed in there...
        self.client_secret(project, settings).await?;
        let mut url = Url::parse(&self.addresses().authorize)?;
        url.query_pairs_mut()
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", &self.callback())
            .append_pair("response_type", "code")
            .append_pair("state", state)
            .append_pair("nonce", nonce);
        match self {
            Self::Google => url
                .query_pairs_mut()
                .append_pair("scope", "openid email")
                // Without this, whoever used the browser last is signed in again without a question...
                .append_pair("prompt", "select_account"),
            // Apple only tells the address in a form...
            Self::Apple => url
                .query_pairs_mut()
                .append_pair("scope", "email")
                .append_pair("response_mode", "form_post"),
        };

        Ok(url.into())
    }

    /// Exchange what a browser brought back for an ID token. `Err` inside says why the provider refused.
    pub(super) async fn exchange(
        self,
        project: &Project,
        settings: &AuthSettings,
        code: &str,
    ) -> laravel::Result<Result<String, String>> {
        let client_id = &self.client_ids(settings)?[0];
        let secret = self.client_secret(project, settings).await?;
        let address = self.addresses().token;
        let response = Client::new()
            .timeout(10.seconds())
            .post(&address)
            .form([
                ("grant_type", "authorization_code"),
                ("code", code),
                ("client_id", client_id),
                ("client_secret", &secret),
                ("redirect_uri", &self.callback()),
            ])
            .send()
            .await;
        let response = match response {
            Ok(response) if response.status().as_u16() < 500 => response,
            Ok(_) | Err(client::Error::Connection(_)) => return Err(outside_tokens::unreachable(&address)),
            Err(error) => return Err(error.into()),
        };
        let answer: Value = response.json().unwrap_or_default();
        if let Some(token) = answer["id_token"].as_str() {
            return Ok(Ok(token.into()));
        }
        let reason = answer["error"].as_str().unwrap_or("no ID token");
        let detail = answer["error_description"].as_str().unwrap_or_default();

        Ok(Err(clean(&format!("{} answered: {reason} {detail}", self.title()))
            .replace(&secret, "[secret]")
            .trim()
            .chars()
            .take(200)
            .collect()))
    }

    async fn client_secret(self, project: &Project, settings: &AuthSettings) -> laravel::Result<String> {
        let incomplete = || {
            ApiError::build(
                ErrorCode::PermissionDenied,
                format!(
                    "This app can't let people sign in with {} in a browser yet.",
                    self.title()
                ),
                match self {
                    Self::Google => "Save the client secret as the secret `GOOGLE_CLIENT_SECRET`.",
                    Self::Apple => {
                        "Set `apple_team` and `apple_key` in `[auth]` of `stacship.toml`, and save the secret \
                         `APPLE_PRIVATE_KEY`."
                    }
                },
            )
        };
        let Some(secret) = secrets::find(project.id, self.secret()).await? else {
            return Err(incomplete());
        };
        if self == Self::Google {
            return Ok(secret.value.trim().to_owned());
        }
        let (Some(team), Some(key)) = (&settings.apple_team, &settings.apple_key) else {
            return Err(incomplete());
        };

        // Apple wants a token instead of a secret, signed with the developer's key...
        let now = laravel::now();
        let claims = json!({
            "iss": team,
            "iat": now.timestamp().as_second(),
            "exp": (now + 5.minutes()).timestamp().as_second(),
            "aud": "https://appleid.apple.com",
            "sub": self.client_ids(settings)?[0],
        });
        let header = Header {
            kid: Some(key.clone()),
            ..Header::new(Algorithm::ES256)
        };

        Ok(jsonwebtoken::encode(&header, &claims, &apple_key(&secret.value)?)?)
    }
}

/// Whether Apple's private key can be read, to say so when it's saved instead of when someone signs in.
pub(super) fn is_apple_key(text: &str) -> bool {
    apple_key(text).is_ok_and(|key| jsonwebtoken::encode(&Header::new(Algorithm::ES256), &json!({}), &key).is_ok())
}

/// Reads the `.p8` file however it was copied: as it is, on one line, or without its first and last line.
fn apple_key(text: &str) -> laravel::Result<EncodingKey> {
    let content: String = text
        .replace("-----BEGIN PRIVATE KEY-----", "")
        .replace("-----END PRIVATE KEY-----", "")
        .replace("\\n", "")
        .split_whitespace()
        .collect();
    let mut pem = "-----BEGIN PRIVATE KEY-----\n".to_owned();
    for (index, letter) in content.chars().enumerate() {
        if index > 0 && index % 64 == 0 {
            pem.push('\n');
        }
        pem.push(letter);
    }
    pem.push_str("\n-----END PRIVATE KEY-----\n");

    // The library's own error could repeat a part of the key...
    EncodingKey::from_ec_pem(pem.as_bytes()).map_err(|_| laravel::Error::msg("Apple's private key can't be read"))
}

/// The SHA-256 of a text, the way OAuth writes it.
pub(super) fn hash_url_safe(text: &str) -> String {
    use base64::prelude::{BASE64_URL_SAFE_NO_PAD, Engine};

    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(text))
}

fn failed(message: String, fix: impl Into<std::borrow::Cow<'static, str>>) -> laravel::Error {
    ApiError::build(ErrorCode::SignInFailed, message, fix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_checked_addresses_count() {
        let read = |provider: Provider, claims: Value| {
            let identity = provider.read(&claims).unwrap();
            (identity.email, identity.is_current)
        };
        let ada = || Some("ada@gmail.com".to_owned());
        let of = |email: &str, verified: Value| json!({ "sub": "1", "email": email, "email_verified": verified });
        assert_eq!(read(Provider::Google, of("Ada@gmail.com", json!(true))), (ada(), true));
        assert_eq!(read(Provider::Google, of("ada@gmail.com", json!(false))), (None, false));
        assert_eq!(
            read(Provider::Google, of("ada@example.com", json!(true))),
            (Some("ada@example.com".into()), false)
        );
        let mut company = of("ada@example.com", json!(true));
        company["hd"] = json!("example.com");
        assert!(read(Provider::Google, company.clone()).1);
        company["email_verified"] = json!("false");
        assert_eq!(read(Provider::Google, company), (None, false));
        assert_eq!(read(Provider::Apple, of("ada@gmail.com", json!("true"))), (ada(), true));
        assert_eq!(read(Provider::Apple, json!({ "sub": "1" })), (None, false));
        assert!(Provider::Apple.read(&json!({ "sub": "" })).is_none());
        assert!(Provider::Apple.read(&json!({ "sub": 5 })).is_none());
    }

    #[test]
    fn a_nonce_must_be_the_one_that_was_asked_for() {
        let with = |nonce: &str| json!({ "nonce": nonce });
        for provider in Provider::ALL {
            assert!(provider.nonce_fits(&with("n"), Nonce::Ours("n")));
            assert!(!provider.nonce_fits(&with("x"), Nonce::Ours("n")));
            assert!(!provider.nonce_fits(&json!({}), Nonce::Ours("n")));
            assert!(provider.nonce_fits(&with("n"), Nonce::App(Some("n"))));
            assert!(provider.nonce_fits(&with(&hex::encode(Sha256::digest("n"))), Nonce::App(Some("n"))));
            assert!(!provider.nonce_fits(&with("x"), Nonce::App(Some("n"))));
            assert!(!provider.nonce_fits(&json!({}), Nonce::App(Some("n"))));
            assert!(provider.nonce_fits(&json!({}), Nonce::App(None)));
        }
        assert!(Provider::Google.nonce_fits(&with("n"), Nonce::App(None)));
        assert!(!Provider::Apple.nonce_fits(&with("n"), Nonce::App(None)));
    }

    #[test]
    fn apples_key_can_be_copied_in_any_way() {
        use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
        use base64::prelude::{BASE64_STANDARD, Engine};

        let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let line = BASE64_STANDARD.encode(pair.to_pkcs8v1().unwrap().as_ref());
        let (start, end) = line.split_at(64);
        for text in [
            format!("-----BEGIN PRIVATE KEY-----\n{start}\n{end}\n-----END PRIVATE KEY-----\n"),
            format!("-----BEGIN PRIVATE KEY-----\\n{start}\\n{end}\\n-----END PRIVATE KEY-----"),
            format!("-----BEGIN PRIVATE KEY-----{line}-----END PRIVATE KEY-----"),
            line.clone(),
        ] {
            assert!(is_apple_key(&text), "{text}");
        }
        assert!(!is_apple_key(start));
        assert!(!is_apple_key("not a key"));
    }
}
