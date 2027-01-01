//! Access tokens: what an app sends to act as one of its users.
//!
//! A token says who signed in and with which session. What the user may do isn't taken from it: requests look that up
//! with the session, in the same transaction as their query.

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use laravel::config::app::App;
use laravel::time::ToSpan;
use serde::{Deserialize, Serialize};

use super::auth_settings::AuthSettings;
use super::outside_tokens::{self, Expected, Flaw};
use super::{end_users, signing_keys};
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

pub const LIFETIME_MINUTES: i64 = 15;

/// What a token contains. Other servers read it, too, so names keep their meaning.
#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    iss: String,
    /// The project's reference.
    aud: String,
    sub: String,
    session_id: String,
    /// Always `authenticated`, which other tools expect.
    role: String,
    user_role: String,
    iat: i64,
    exp: i64,
}

/// Who a checked token stands for. Whether the session still lasts is checked with the query.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedIn {
    pub user_id: String,
    pub session_id: String,
}

/// Someone who signed in at another service that the project accepts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outside {
    pub issuer: String,
    /// Their ID there.
    pub subject: String,
}

/// Whose token a request has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Person {
    SignedIn(SignedIn),
    Outside(Outside),
}

/// Where a project's public keys are, below `/.well-known/jwks.json`. The same for every request, whatever host it names.
pub fn issuer(project: &Project) -> String {
    let config = laravel::config();
    let server = config.section::<App>().url.trim_end_matches('/');

    format!("{server}/api/v1/auth/{}", project.reference)
}

/// Make a token for a session that was just checked.
pub async fn issue(project: &Project, signed_in: &SignedIn, user_role: &str) -> laravel::Result<String> {
    let key = signing_keys::signer(project.id).await?;
    let now = laravel::now();
    let claims = Claims {
        iss: issuer(project),
        aud: project.reference.clone(),
        sub: signed_in.user_id.clone(),
        session_id: signed_in.session_id.clone(),
        role: "authenticated".into(),
        user_role: user_role.into(),
        iat: now.timestamp().as_second(),
        exp: (now + LIFETIME_MINUTES.minutes()).timestamp().as_second(),
    };
    let header = Header {
        kid: Some(key.name.clone()),
        ..Header::new(Algorithm::ES256)
    };
    let private = hex::decode(key.private_key.as_str())?;

    Ok(jsonwebtoken::encode(
        &header,
        &claims,
        &EncodingKey::from_ec_der(&private),
    )?)
}

/// Who `token` stands for, if this project or a service that it accepts signed it, and it hasn't expired.
pub async fn check(project: &Project, token: &str) -> laravel::Result<Person> {
    // Only says who to ask. Whoever that is must have signed it...
    let named = jsonwebtoken::dangerous::insecure_decode_claims::<Named>(token).ok();
    let named = named
        .and_then(|named| named.iss)
        .filter(|name| *name != issuer(project));
    if let Some(named) = named {
        return outside(project, token, &named).await.map(Person::Outside);
    }

    ours(project, token).await.map(Person::SignedIn)
}

#[derive(Deserialize)]
struct Named {
    iss: Option<String>,
}

async fn outside(project: &Project, token: &str, named: &str) -> laravel::Result<Outside> {
    let settings = AuthSettings::of(project);
    let Some(issuer) = settings.issuers.iter().find(|issuer| issuer.url == named) else {
        return Err(refuse(
            "This project doesn't accept tokens of the service that signed this one.",
            "Send the token that signing in to this project answered. `issuers` in `[auth]` of `stacship.toml` adds a service.",
        ));
    };
    end_users::check_version(project)?;
    let expected = Expected {
        keys: &issuer.keys(),
        is_ours: false,
        issuers: &[&issuer.url],
        audiences: issuer.audience.as_slice(),
    };
    let claims = outside_tokens::check(&expected, token).await?.map_err(|flaw| match flaw {
        Flaw::Expired => refuse(
            "This access token has expired.",
            "Get a new one from the service that signed it.",
        ),
        Flaw::Audience => refuse(
            "This token is for another audience.",
            "Set `audience` of the issuer in `[auth]` to what its tokens have as `aud`, or leave it out if they have none.",
        ),
        Flaw::Forged => refuse(
            "The service that this token names didn't sign it.",
            "Send the access token of that service as it is. It must sign with a key pair, such as ES256 or RS256, not with \
             a shared secret.",
        ),
    })?;
    let subject = claims["sub"]
        .as_str()
        .filter(|id| (1..=255).contains(&id.len()) && !id.contains(char::is_control))
        .ok_or_else(|| {
            refuse(
                "This token doesn't say who it stands for.",
                "It needs `sub` with the user's ID.",
            )
        })?;

    Ok(Outside {
        issuer: issuer.url.clone(),
        subject: subject.into(),
    })
}

async fn ours(project: &Project, token: &str) -> laravel::Result<SignedIn> {
    let claims = match read(project, token).await? {
        Some(claims) if claims.exp > laravel::now().timestamp().as_second() => claims,
        Some(_) => {
            return Err(refuse(
                "This access token has expired.",
                "Get a new one with the refresh token.",
            ));
        }
        None => {
            return Err(refuse(
                "The `Authorization` header has no access token of a user of this project.",
                "Send the token that signing in answered. Without a user, send only the key.",
            ));
        }
    };

    Ok(SignedIn {
        user_id: claims.sub,
        session_id: claims.session_id,
    })
}

/// Whether this is meant to be a token, not a key.
pub fn looks_like_one(text: &str) -> bool {
    jsonwebtoken::decode_header(text).is_ok()
}

async fn read(project: &Project, token: &str) -> laravel::Result<Option<Claims>> {
    let Some(name) = jsonwebtoken::decode_header(token).ok().and_then(|header| header.kid) else {
        return Ok(None);
    };
    let keys = signing_keys::public(project.id).await?;
    let Some((_, key)) = keys.into_iter().find(|(known, _)| *known == name) else {
        return Ok(None);
    };
    // Only this algorithm, whatever the token says...
    let mut rules = Validation::new(Algorithm::ES256);
    rules.set_audience(&[&project.reference]);
    rules.set_issuer(&[issuer(project)]);
    rules.set_required_spec_claims(&["exp", "aud", "iss", "sub"]);
    // Checked by the caller, which answers differently...
    rules.validate_exp = false;
    let key = DecodingKey::from_ec_components(&key.x, &key.y)?;

    Ok(jsonwebtoken::decode::<Claims>(token, &key, &rules)
        .ok()
        .map(|token| token.claims))
}

/// The answer to a token that doesn't work, or no longer does.
pub fn refuse(message: &'static str, fix: &'static str) -> laravel::Error {
    ApiError::build(ErrorCode::TokenInvalid, message, fix)
        .with_header("WWW-Authenticate", "Bearer error=\"invalid_token\"")
}

/// The answer to a token whose session is over.
pub(super) fn signed_out() -> laravel::Error {
    refuse("This user has signed out or can't sign in any more.", "Sign in again.")
}
