//! Checks tokens that others signed: Google, Apple, and the services whose users a project accepts.
//!
//! Their public keys are fetched when a token needs them, and kept for a while in this process.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use jsonwebtoken::jwk::{Jwk, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use laravel::container::singleton;
use laravel::http::client::Client;
use laravel::time::{Timestamp, ToSpan};
use serde_json::Value;

use super::outside_requests::public_only;
use crate::errors::{ApiError, ErrorCode};

/// How long keys are used without asking again.
const FRESH_MINUTES: i64 = 10;
/// How long they are still used when their server can't be reached.
const STALE_HOURS: i64 = 24;
/// Anyone can send a token with a key nobody knows, so that may not have us ask each time.
const ASK_AGAIN_SECONDS: i64 = 30;
/// Clocks differ.
const LEEWAY: i64 = 60;
const TIME: Duration = Duration::from_secs(10);
const MAX_ANSWER: usize = 200_000;
const MAX_KEYS: usize = 50;
const MAX_SERVERS: usize = 200;

/// Only signatures that need a private key. With the others, whoever can check a token can also make one.
const ALGORITHMS: [Algorithm; 9] = [
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

/// What a token must be.
pub(super) struct Expected<'a> {
    /// Where the public keys are.
    pub keys: &'a str,
    /// Whether StacShip's own configuration has that address. A project's may only lead to public ones.
    pub is_ours: bool,
    pub issuers: &'a [&'a str],
    /// Who the token must be for. Without any, only a token that names nobody is accepted.
    pub audiences: &'a [String],
}

/// Why a token isn't accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flaw {
    Expired,
    /// It's for someone else.
    Audience,
    /// Not signed by whom it says, or not a token at all.
    Forged,
}

/// The public keys of other servers.
pub struct OutsideKeys {
    client: Client,
    /// Reaches only public addresses, for those that projects choose.
    public_only: Client,
    servers: Mutex<HashMap<String, Arc<Server>>>,
}

#[derive(Default)]
struct Server(tokio::sync::Mutex<Known>);

#[derive(Default)]
struct Known {
    keys: Vec<Jwk>,
    fetched: Option<Timestamp>,
    tried: Option<Timestamp>,
}

#[singleton]
async fn outside_keys() -> laravel::Result<OutsideKeys> {
    Ok(OutsideKeys {
        client: Client::new()
            .timeout(laravel::time::Span::new().seconds(TIME.as_secs().cast_signed()))
            .user_agent("StacShip"),
        public_only: public_only(TIME),
        servers: Mutex::default(),
    })
}

/// What a token says, once its signature, issuer, audience and time are right.
pub(super) async fn check(expected: &Expected<'_>, token: &str) -> laravel::Result<Result<Value, Flaw>> {
    let Ok(header) = jsonwebtoken::decode_header(token) else {
        return Ok(Err(Flaw::Forged));
    };
    if !ALGORITHMS.contains(&header.alg) {
        return Ok(Err(Flaw::Forged));
    }
    let keys = laravel::resolve::<OutsideKeys>().await?;
    let Some(key) = keys.find(expected, header.kid.as_deref()).await? else {
        return Ok(Err(Flaw::Forged));
    };
    // A key that says what it's for isn't used for anything else...
    let fits = key
        .common
        .key_algorithm
        .is_none_or(|own| own.to_string() == format!("{:?}", header.alg));
    let Some(key) = fits.then(|| DecodingKey::from_jwk(&key).ok()).flatten() else {
        return Ok(Err(Flaw::Forged));
    };

    let mut rules = Validation::new(header.alg);
    rules.set_issuer(expected.issuers);
    rules.set_required_spec_claims(&["exp", "iss", "sub"]);
    // Checked below, with our own clock and with an answer of its own...
    rules.validate_exp = false;
    rules.validate_aud = false;
    let Ok(token) = jsonwebtoken::decode::<Value>(token, &key, &rules) else {
        return Ok(Err(Flaw::Forged));
    };

    Ok(look(
        token.claims,
        expected.audiences,
        laravel::now().timestamp().as_second(),
    ))
}

fn look(claims: Value, audiences: &[String], now: i64) -> Result<Value, Flaw> {
    let time = |name: &str| claims[name].as_f64();
    #[expect(clippy::cast_precision_loss, reason = "times are far below 2^52")]
    let (earliest, latest) = ((now - LEEWAY) as f64, (now + LEEWAY) as f64);
    if time("exp").is_none_or(|end| end <= earliest) {
        return Err(Flaw::Expired);
    }
    if time("nbf").is_some_and(|start| start > latest) {
        return Err(Flaw::Expired);
    }
    let named: Vec<&str> = match &claims["aud"] {
        Value::Null => Vec::new(),
        Value::String(name) => vec![name],
        Value::Array(names) => names.iter().map(|name| name.as_str().unwrap_or_default()).collect(),
        _ => return Err(Flaw::Forged),
    };
    let fits = if audiences.is_empty() {
        named.is_empty()
    } else {
        named.iter().any(|name| audiences.iter().any(|wanted| wanted == name))
    };
    if !fits {
        return Err(Flaw::Audience);
    }

    Ok(claims)
}

impl OutsideKeys {
    async fn find(&self, expected: &Expected<'_>, name: Option<&str>) -> laravel::Result<Option<Jwk>> {
        let address = expected.keys;
        let client = if expected.is_ours {
            &self.client
        } else {
            &self.public_only
        };
        let server = self.server(address);
        // Requests that need the same keys wait here for the first one...
        let mut known = server.0.lock().await;
        let now = Timestamp::from(laravel::now());
        let ago = |minutes: i64| Timestamp::from(laravel::now() - minutes.minutes());
        let is_fresh = known.fetched.is_some_and(|at| at > ago(FRESH_MINUTES));
        if is_fresh && let Some(key) = known.pick(name) {
            return Ok(Some(key));
        }

        let soon = Timestamp::from(laravel::now() - ASK_AGAIN_SECONDS.seconds());
        if known.tried.is_none_or(|at| at <= soon) {
            known.tried = Some(now);
            match fetch(client, address).await {
                Ok(keys) => (known.keys, known.fetched) = (keys, Some(now)),
                Err(problem) => tracing::warn!(address, problem, "public keys couldn't be fetched"),
            }
        }
        if known.fetched.is_none_or(|at| at <= ago(STALE_HOURS * 60)) {
            return Err(unreachable(address));
        }

        Ok(known.pick(name))
    }

    fn server(&self, address: &str) -> Arc<Server> {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        if servers.len() >= MAX_SERVERS && !servers.contains_key(address) {
            // They are fetched again when someone needs them...
            servers.clear();
        }

        Arc::clone(servers.entry(address.into()).or_default())
    }
}

async fn fetch(client: &Client, address: &str) -> Result<Vec<Jwk>, String> {
    let response = client
        .get(address)
        .header("accept", "application/json")
        .stream()
        .await
        .map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("the server answered {}", response.status().as_u16()));
    }
    let mut body = Vec::new();
    let mut chunks = response.chunks();
    while let Some(chunk) = chunks.next().await {
        body.extend_from_slice(&chunk.map_err(|error| error.to_string())?);
        if body.len() > MAX_ANSWER {
            return Err("the answer is too large".into());
        }
    }
    let answer: Value = serde_json::from_slice(&body).map_err(|_| "the answer isn't JSON".to_owned())?;
    let keys = answer["keys"].as_array().ok_or("the answer has no `keys`")?;

    // One that we can't read doesn't spoil the others...
    Ok(keys
        .iter()
        .filter_map(|key| serde_json::from_value::<Jwk>(key.clone()).ok())
        .filter(|key| !matches!(key.common.public_key_use, Some(PublicKeyUse::Encryption)))
        .take(MAX_KEYS)
        .collect())
}

impl Known {
    /// The key with this name. A token may leave it out when there's only one.
    fn pick(&self, name: Option<&str>) -> Option<Jwk> {
        match name {
            Some(name) => self.keys.iter().find(|key| key.common.key_id.as_deref() == Some(name)),
            None => self.keys.first().filter(|_| self.keys.len() == 1),
        }
        .cloned()
    }
}

pub(super) fn unreachable(address: &str) -> laravel::Error {
    let host = address.split('/').nth(2).unwrap_or(address);

    ApiError::build(
        ErrorCode::ProviderUnreachable,
        format!("{host} doesn't answer as it should."),
        "Try again in a moment. If it stays, check the addresses in `[auth]` of `stacship.toml`.",
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn a_token_is_for_us_or_for_nobody() {
        let audiences = ["ours".to_owned(), "also ours".to_owned()];
        let claims = |aud: Value| json!({ "exp": 99_999_999_999_u64, "aud": aud });
        for right in [json!("ours"), json!(["other", "also ours"])] {
            assert!(look(claims(right), &audiences, NOW).is_ok());
        }
        for wrong in [json!("other"), json!(["other"]), json!([]), json!(null)] {
            assert_eq!(look(claims(wrong), &audiences, NOW), Err(Flaw::Audience));
        }
        assert_eq!(look(claims(json!(5)), &audiences, NOW), Err(Flaw::Forged));
        assert!(look(claims(json!(null)), &[], NOW).is_ok());
        assert_eq!(look(claims(json!("ours")), &[], NOW), Err(Flaw::Audience));
    }

    #[test]
    fn a_token_has_an_end_and_may_have_a_start() {
        let now = NOW;
        for (claims, expected) in [
            (json!({ "exp": now - 30 }), true),
            (json!({ "exp": now - 90 }), false),
            (json!({}), false),
            (json!({ "exp": "tomorrow" }), false),
            (json!({ "exp": now + 90, "nbf": now + 30 }), true),
            (json!({ "exp": now + 900, "nbf": now + 90 }), false),
        ] {
            assert_eq!(look(claims.clone(), &[], NOW).is_ok(), expected, "{claims}");
        }
    }
}
