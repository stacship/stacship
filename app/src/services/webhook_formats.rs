//! How services sign what they send to a webhook, and where their events have an ID and a name.
//!
//! Each format follows the provider's own documentation, listed in `docs/15-webhooks.md`. A signature is for the exact bytes
//! of the body, so they are checked before anything reads them. All comparisons take the same time for every wrong one.

use aws_lc_rs::hmac;
use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use laravel::http::HeaderMap;
use laravel::http::header::{HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Older requests are refused where the time is signed, so that a copied one is worthless soon.
const TOLERANCE_SECONDS: i64 = 300;
const MAX_HEADERS: usize = 10;
const MAX_TEXT: usize = 200;
/// How Standard Webhooks marks a secret. What follows is Base64.
const STANDARD_PREFIX: &str = "whsec_";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Stripe,
    Github,
    /// WhatsApp, Instagram, Messenger and Facebook.
    Meta,
    Slack,
    Shopify,
    /// Standard Webhooks, also with the headers of Svix.
    Standard,
    /// Any other one, described by [`Hmac`].
    Hmac,
}

impl Format {
    pub fn title(self) -> &'static str {
        match self {
            Self::Stripe => "Stripe",
            Self::Github => "GitHub",
            Self::Meta => "Meta",
            Self::Slack => "Slack",
            Self::Shopify => "Shopify",
            Self::Standard => "Standard Webhooks",
            Self::Hmac => "HMAC",
        }
    }
}

/// How a service signs that isn't among the known ones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hmac {
    /// The header with the signature.
    pub header: String,
    /// What is before the signature, such as `sha256=`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    #[serde(default)]
    pub algorithm: Algorithm,
    #[serde(default)]
    pub encoding: Encoding,
    /// What is signed, with `{body}` and, if it's signed too, `{timestamp}` and `{id}`.
    #[serde(default = "only_body")]
    pub signed: String,
    /// Seconds or milliseconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_header: Option<String>,
    /// Where the event's ID is, to find duplicates. Without it and `id_field`, the same body counts as the same event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_header: Option<String>,
    /// The same, as a field of the JSON body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_field: Option<String>,
    /// Other headers that whoever gets the event needs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
}

fn only_body() -> String {
    "{body}".into()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Algorithm {
    Sha1,
    #[default]
    Sha256,
    Sha512,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Encoding {
    #[default]
    Hex,
    Base64,
}

impl Encoding {
    fn decode(self, text: &str) -> Option<Vec<u8>> {
        match self {
            Self::Hex => hex::decode(text).ok(),
            Self::Base64 => BASE64.decode(text).ok(),
        }
    }

    fn encode(self, bytes: &[u8]) -> String {
        match self {
            Self::Hex => hex::encode(bytes),
            Self::Base64 => BASE64.encode(bytes),
        }
    }
}

impl Algorithm {
    fn hmac(self) -> hmac::Algorithm {
        match self {
            Self::Sha1 => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => hmac::HMAC_SHA256,
            Self::Sha512 => hmac::HMAC_SHA512,
        }
    }
}

impl Hmac {
    /// What is wrong with these settings.
    pub fn problem(&self) -> Option<&'static str> {
        let is_header = |name: &String| HeaderName::from_bytes(name.as_bytes()).is_ok();
        let named = [&self.timestamp_header, &self.id_header].into_iter().flatten();
        if !std::iter::once(&self.header)
            .chain(named)
            .chain(&self.headers)
            .all(is_header)
        {
            return Some("It names a header that can't exist.");
        }
        if self.headers.len() > MAX_HEADERS {
            return Some("`headers` can have 10 names at most.");
        }
        let texts = [&self.prefix, &self.signed];
        if texts
            .into_iter()
            .chain(&self.id_field)
            .any(|text| text.len() > MAX_TEXT)
        {
            return Some("One of its texts is longer than 200 characters.");
        }
        let count = |part: &str| self.signed.matches(part).count();
        if count("{body}") != 1 || count("{") != count("{body}") + count("{timestamp}") + count("{id}") {
            return Some(
                "`signed` needs `{body}` once, and can also have `{timestamp}` and `{id}`, but nothing else in `{}`.",
            );
        }
        // A time that isn't signed protects from nothing, as whoever copies the request can change it...
        if (count("{timestamp}") > 0) != self.timestamp_header.is_some() {
            return Some("`timestamp_header` and `{timestamp}` in `signed` belong together.");
        }
        if count("{id}") > 0 && self.id_header.is_none() {
            return Some("`{id}` in `signed` needs `id_header`.");
        }
        if self.id_header.is_some() && self.id_field.is_some() {
            return Some("The event's ID is either in `id_header` or in `id_field`.");
        }

        None
    }

    /// In one pass, because the body may have text such as `{id}` as well.
    fn content(&self, id: &str, timestamp: &str, body: &[u8]) -> Vec<u8> {
        let mut content = Vec::with_capacity(self.signed.len() + body.len());
        let mut rest = self.signed.as_str();
        while let Some(start) = rest.find('{') {
            content.extend_from_slice(&rest.as_bytes()[..start]);
            rest = &rest[start..];
            let parts = [
                ("{body}", body),
                ("{timestamp}", timestamp.as_bytes()),
                ("{id}", id.as_bytes()),
            ];
            let Some((name, value)) = parts.into_iter().find(|(name, _)| rest.starts_with(name)) else {
                break;
            };
            content.extend_from_slice(value);
            rest = &rest[name.len()..];
        }
        content.extend_from_slice(rest.as_bytes());

        content
    }
}

/// What a service sent, once it's clear that it was that service.
#[derive(Debug, PartialEq)]
pub enum Message {
    Event(Event),
    /// Whether the address is ours. The answer is this text.
    Question(String),
    /// Only a try, which starts nothing.
    Ping,
}

#[derive(Debug, PartialEq)]
pub struct Event {
    /// The service sends the same one again when it's unsure whether we got it.
    pub id: Option<String>,
    /// What happened, such as `invoice.paid`.
    pub name: Option<String>,
    /// Those of the service, without the signature.
    pub headers: Map<String, Value>,
    pub body: Value,
}

/// What makes this event the same as another one.
pub fn identity(id: Option<&str>, body: &[u8]) -> String {
    match id {
        Some(id) => format!("id {id}"),
        None => format!("body {}", hex::encode(Sha256::digest(body))),
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn needed<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, String> {
    header(headers, name).ok_or_else(|| format!("The request has no `{name}` header."))
}

fn is_signed(algorithm: hmac::Algorithm, secrets: &[Vec<u8>], content: &[u8], signature: &[u8]) -> bool {
    secrets
        .iter()
        .any(|secret| hmac::verify(&hmac::Key::new(algorithm, secret), content, signature).is_ok())
}

fn check_signature(is_right: bool) -> Result<(), String> {
    if is_right {
        return Ok(());
    }

    Err("The signature doesn't match. The secret may be another one, or something on the way changed the body.".into())
}

fn check_time(timestamp: &str, now: i64) -> Result<(), String> {
    let time = timestamp
        .parse::<i64>()
        .map_err(|_| "The request's time isn't a number.")?;
    // No service sends seconds that are thousands of years away, so these are milliseconds...
    let time = if time > 100_000_000_000 { time / 1_000 } else { time };
    if now.abs_diff(time) <= TOLERANCE_SECONDS.unsigned_abs() {
        return Ok(());
    }

    Err("The request was signed more than 5 minutes ago, or in the future.".into())
}

/// Check who sent this. The error says why it's refused, without anything about the secret.
pub fn check(
    format: Format,
    other: Option<&Hmac>,
    secrets: &[String],
    headers: &HeaderMap,
    body: &[u8],
    now: i64,
) -> Result<(), String> {
    let as_text: Vec<Vec<u8>> = secrets.iter().map(|secret| secret.as_bytes().to_vec()).collect();
    let sha256 = |content: &[u8], signature: &[u8]| is_signed(hmac::HMAC_SHA256, &as_text, content, signature);
    let joined = |parts: &[&str]| [parts.concat().as_bytes(), body].concat();

    match format {
        Format::Stripe => {
            let given: Vec<(&str, &str)> = needed(headers, "stripe-signature")?
                .split(',')
                .filter_map(|part| part.trim().split_once('='))
                .collect();
            let timestamp = given
                .iter()
                .find(|(name, _)| *name == "t")
                .map(|(_, time)| *time)
                .ok_or("The `stripe-signature` header has no time.")?;
            // The other schemes in it, such as `v0`, prove nothing...
            let content = joined(&[timestamp, "."]);
            let is_right = given
                .iter()
                .filter(|(name, _)| *name == "v1")
                .filter_map(|(_, signature)| hex::decode(signature).ok())
                .any(|signature| sha256(&content, &signature));
            check_signature(is_right)?;
            check_time(timestamp, now)?;
        }
        Format::Github | Format::Meta => {
            let signature = needed(headers, "x-hub-signature-256")?.strip_prefix("sha256=");
            let signature = signature.and_then(|signature| hex::decode(signature).ok());
            check_signature(signature.is_some_and(|signature| sha256(body, &signature)))?;
        }
        Format::Shopify => {
            let signature = BASE64.decode(needed(headers, "x-shopify-hmac-sha256")?).ok();
            check_signature(signature.is_some_and(|signature| sha256(body, &signature)))?;
        }
        Format::Slack => {
            let timestamp = needed(headers, "x-slack-request-timestamp")?;
            let signature = needed(headers, "x-slack-signature")?.strip_prefix("v0=");
            let signature = signature.and_then(|signature| hex::decode(signature).ok());
            let content = joined(&["v0:", timestamp, ":"]);
            check_signature(signature.is_some_and(|signature| sha256(&content, &signature)))?;
            check_time(timestamp, now)?;
        }
        Format::Standard => {
            let [id, timestamp, signatures] = standard_headers(headers)?;
            let decoded = |secret: &String| BASE64.decode(secret.trim_start_matches(STANDARD_PREFIX)).ok();
            let keys: Vec<Vec<u8>> = secrets.iter().filter_map(decoded).collect();
            if keys.is_empty() {
                return Err(
                    "The secret of this webhook isn't one of Standard Webhooks, which start with `whsec_`.".into(),
                );
            }
            let content = joined(&[id, ".", timestamp, "."]);
            let is_right = signatures
                .split(' ')
                .filter_map(|signature| BASE64.decode(signature.strip_prefix("v1,")?).ok())
                .any(|signature| is_signed(hmac::HMAC_SHA256, &keys, &content, &signature));
            check_signature(is_right)?;
            check_time(timestamp, now)?;
        }
        Format::Hmac => {
            let settings = other.ok_or("This webhook has no `hmac` settings.")?;
            let signature = needed(headers, &settings.header)?.strip_prefix(settings.prefix.as_str());
            let signature = signature.and_then(|signature| settings.encoding.decode(signature.trim()));
            let given = |name: &Option<String>| name.as_deref().map(|name| needed(headers, name)).transpose();
            let (timestamp, id) = (given(&settings.timestamp_header)?, given(&settings.id_header)?);
            let content = settings.content(id.unwrap_or_default(), timestamp.unwrap_or_default(), body);
            let algorithm = settings.algorithm.hmac();
            check_signature(signature.is_some_and(|signature| is_signed(algorithm, &as_text, &content, &signature)))?;
            if let Some(timestamp) = timestamp {
                check_time(timestamp, now)?;
            }
        }
    }

    Ok(())
}

/// The same three under the names of the standard, or those of Svix, which it comes from.
fn standard_headers(headers: &HeaderMap) -> Result<[&str; 3], String> {
    let prefix = if headers.contains_key("svix-id") && !headers.contains_key("webhook-id") {
        "svix"
    } else {
        "webhook"
    };

    Ok([
        needed(headers, &format!("{prefix}-id"))?,
        needed(headers, &format!("{prefix}-timestamp"))?,
        needed(headers, &format!("{prefix}-signature"))?,
    ])
}

/// Read what was sent, after `check`.
pub fn read(format: Format, other: Option<&Hmac>, headers: &HeaderMap, body: &[u8]) -> Result<Message, String> {
    let is_form = header(headers, "content-type").is_some_and(|kind| {
        kind.trim_start()
            .to_ascii_lowercase()
            .starts_with("application/x-www-form-urlencoded")
    });
    let body = if is_form { read_form(body) } else { read_text(body)? };
    let text = |path: &str| body.pointer(path).and_then(as_text);
    let named = |name: &str| header(headers, name).map(str::to_owned);
    let starting = |prefix: &str, signature: &str| {
        let names = headers.keys().map(HeaderName::as_str);
        chosen(
            headers,
            names.filter(|name| name.starts_with(prefix) && *name != signature),
        )
    };

    let (id, name, passed) = match format {
        Format::Stripe => (text("/id"), text("/type"), Map::new()),
        Format::Github => {
            let name = named("x-github-event");
            if name.as_deref() == Some("ping") {
                return Ok(Message::Ping);
            }
            (named("x-github-delivery"), name, starting("x-github-", ""))
        }
        // Several events can come in one request, and only some of them have an ID...
        Format::Meta => (None, text("/object"), Map::new()),
        Format::Slack => {
            if text("/type").as_deref() == Some("url_verification") {
                let challenge = text("/challenge").ok_or("Slack's question has no `challenge`.")?;
                return Ok(Message::Question(challenge));
            }
            let name = text("/event/type")
                .or_else(|| text("/type"))
                .or_else(|| text("/command"));
            (text("/event_id"), name, Map::new())
        }
        Format::Shopify => (
            named("x-shopify-webhook-id"),
            named("x-shopify-topic"),
            starting("x-shopify-", "x-shopify-hmac-sha256"),
        ),
        Format::Standard => {
            let [id, ..] = standard_headers(headers)?;
            (Some(id.to_owned()), text("/type"), Map::new())
        }
        Format::Hmac => {
            let settings = other.ok_or("This webhook has no `hmac` settings.")?;
            let id = match (&settings.id_header, &settings.id_field) {
                (Some(name), _) => named(name),
                (None, Some(field)) => body.get(field).and_then(as_text),
                (None, None) => None,
            };
            (
                id,
                text("/type"),
                chosen(headers, settings.headers.iter().map(String::as_str)),
            )
        }
    };

    Ok(Message::Event(Event {
        id: id.filter(|id| !id.is_empty()),
        name,
        headers: passed,
        body,
    }))
}

/// What to send as a test. Without a body, it's a small one of this service.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    /// What happened, such as `invoice.paid`.
    pub event: Option<String>,
    pub body: Option<Value>,
}

/// Send `sample` as the service would, with a signature of `secret`. For the owner of the secret only.
pub fn imitate(
    format: Format,
    other: Option<&Hmac>,
    secret: &str,
    sample: &Sample,
    id: &str,
    now: i64,
) -> Result<(HeaderMap, Vec<u8>), String> {
    let event = |usual: &'static str| sample.event.as_deref().unwrap_or(usual);
    let body = sample.body.clone().unwrap_or_else(|| match format {
        Format::Stripe => json!({
            "id": id, "object": "event", "type": event("invoice.paid"), "created": now, "livemode": false,
            "data": { "object": {} },
        }),
        Format::Github => json!({ "action": "test" }),
        Format::Meta => json!({ "object": event("whatsapp_business_account"), "entry": [] }),
        Format::Slack => json!({
            "type": "event_callback", "event_id": id, "event_time": now, "event": { "type": event("message") },
        }),
        Format::Shopify => json!({ "id": 1 }),
        Format::Standard => json!({ "type": event("test"), "data": {} }),
        Format::Hmac => {
            let mut body = json!({ "type": event("test") });
            if let Some(field) = other.and_then(|settings| settings.id_field.as_ref()) {
                body[field] = id.into();
            }
            body
        }
    });
    let body = body.to_string().into_bytes();
    let time = now.to_string();
    let sign = |algorithm, key: &[u8], before: &str| {
        let content = [before.as_bytes(), &body].concat();
        hmac::sign(&hmac::Key::new(algorithm, key), &content).as_ref().to_vec()
    };
    let sha256 = |before: &str| sign(hmac::HMAC_SHA256, secret.as_bytes(), before);
    let hex_of = |before: &str| hex::encode(sha256(before));

    let mut given: Vec<(&str, String)> = vec![("content-type", "application/json".into())];
    match format {
        Format::Stripe => given.push((
            "stripe-signature",
            format!("t={time},v1={}", hex_of(&format!("{time}."))),
        )),
        Format::Github => given.extend([
            ("x-hub-signature-256", format!("sha256={}", hex_of(""))),
            ("x-github-delivery", id.into()),
            ("x-github-event", event("push").into()),
        ]),
        Format::Meta => given.push(("x-hub-signature-256", format!("sha256={}", hex_of("")))),
        Format::Slack => given.extend([
            ("x-slack-signature", format!("v0={}", hex_of(&format!("v0:{time}:")))),
            ("x-slack-request-timestamp", time),
        ]),
        Format::Shopify => given.extend([
            ("x-shopify-hmac-sha256", BASE64.encode(sha256(""))),
            ("x-shopify-webhook-id", id.into()),
            ("x-shopify-topic", event("orders/create").into()),
        ]),
        Format::Standard => {
            // `check` says what's wrong with a secret that isn't Base64...
            let key = BASE64
                .decode(secret.trim_start_matches(STANDARD_PREFIX))
                .unwrap_or_default();
            let signature = sign(hmac::HMAC_SHA256, &key, &format!("{id}.{time}."));
            given.extend([
                ("webhook-id", id.into()),
                ("webhook-signature", format!("v1,{}", BASE64.encode(signature))),
                ("webhook-timestamp", time),
            ]);
        }
        Format::Hmac => {
            let settings = other.ok_or("This webhook has no `hmac` settings.")?;
            let key = hmac::Key::new(settings.algorithm.hmac(), secret.as_bytes());
            let signature = hmac::sign(&key, &settings.content(id, &time, &body));
            let signature = settings.encoding.encode(signature.as_ref());
            given.push((&settings.header, format!("{}{signature}", settings.prefix)));
            given.extend(settings.id_header.as_deref().map(|name| (name, id.to_owned())));
            given.extend(settings.timestamp_header.as_deref().map(|name| (name, time)));
        }
    }

    let mut headers = HeaderMap::new();
    for (name, value) in given {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "It names a header that can't exist.")?;
        let value = HeaderValue::from_str(&value).map_err(|_| "The event's name has characters that no header can.")?;
        headers.insert(name, value);
    }

    Ok((headers, body))
}

fn chosen<'a>(headers: &HeaderMap, names: impl Iterator<Item = &'a str>) -> Map<String, Value> {
    names
        .filter_map(|name| Some((name.to_ascii_lowercase(), header(headers, name)?.into())))
        .collect()
}

fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// JSON as it is, and anything else as text.
fn read_text(body: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(body).or_else(|_| match std::str::from_utf8(body) {
        Ok(text) => Ok(text.into()),
        Err(_) => Err("The body is neither JSON nor text.".into()),
    })
}

/// A form's fields. GitHub and Slack can also send one whose only field `payload` has JSON.
fn read_form(body: &[u8]) -> Value {
    let fields: Map<String, Value> = form_urlencoded::parse(body)
        .map(|(name, value)| (name.into_owned(), Value::String(value.into_owned())))
        .collect();
    let payload = fields
        .get("payload")
        .filter(|_| fields.len() == 1)
        .and_then(Value::as_str)
        .and_then(|payload| serde_json::from_str(payload).ok());

    payload.unwrap_or(Value::Object(fields))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn headers(given: &[(&str, &str)]) -> HeaderMap {
        given
            .iter()
            .map(|(name, value)| (HeaderName::from_bytes(name.as_bytes()).unwrap(), value.parse().unwrap()))
            .collect()
    }

    fn sign(algorithm: hmac::Algorithm, secret: &[u8], content: &str) -> Vec<u8> {
        hmac::sign(&hmac::Key::new(algorithm, secret), content.as_bytes())
            .as_ref()
            .to_vec()
    }

    fn sha256(secret: &str, content: &str) -> String {
        hex::encode(sign(hmac::HMAC_SHA256, secret.as_bytes(), content))
    }

    fn get(format: Format, secret: &str, given: &[(&str, &str)], body: &str, now: i64) -> Result<Message, String> {
        let (given, body) = (headers(given), body.as_bytes());
        super::check(format, None, &[secret.into()], &given, body, now)?;
        read(format, None, &given, body)
    }

    fn described(
        settings: &Hmac,
        secrets: &[String],
        given: &HeaderMap,
        body: &str,
        now: i64,
    ) -> Result<Message, String> {
        super::check(Format::Hmac, Some(settings), secrets, given, body.as_bytes(), now)?;
        read(Format::Hmac, Some(settings), given, body.as_bytes())
    }

    fn event(message: Result<Message, String>) -> Event {
        match message.unwrap() {
            Message::Event(event) => event,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_test_is_like_what_the_service_sends() {
        let other = |settings: Value| Some(serde_json::from_value::<Hmac>(settings).unwrap());
        let body = json!({ "id": "one", "text": "{id} is no place for anything" });
        for (format, settings, secret, name) in [
            (Format::Stripe, None, "whsec_abc", Some("order.paid")),
            (Format::Github, None, "secret", Some("order.paid")),
            (Format::Meta, None, "secret", Some("order.paid")),
            (Format::Slack, None, "secret", Some("order.paid")),
            (Format::Shopify, None, "secret", Some("order.paid")),
            (Format::Standard, None, "whsec_c2VjcmV0", Some("order.paid")),
            (
                Format::Hmac,
                other(json!({ "header": "X-Sign", "id_field": "number" })),
                "secret",
                Some("order.paid"),
            ),
            (
                Format::Hmac,
                other(json!({
                    "header": "x-sign", "prefix": "v1=", "algorithm": "sha512", "encoding": "base64",
                    "signed": "{id}.{timestamp}.{body}", "timestamp_header": "x-time", "id_header": "x-id",
                })),
                "secret",
                Some("order.paid"),
            ),
        ] {
            let sent = |sample: &Sample, secret: &str| {
                let (headers, body) = imitate(format, settings.as_ref(), secret, sample, "test_1", NOW)?;
                super::check(
                    format,
                    settings.as_ref(),
                    &["whsec_abc".into(), "secret".into(), "whsec_c2VjcmV0".into()],
                    &headers,
                    &body,
                    NOW,
                )?;
                read(format, settings.as_ref(), &headers, &body)
            };
            let usual = event(sent(&Sample::default(), secret));
            assert!(usual.name.is_some(), "{format:?}");
            // Meta's events have none...
            assert_eq!(
                usual.id.as_deref(),
                (format != Format::Meta).then_some("test_1"),
                "{format:?}"
            );
            let named = Sample {
                event: name.map(Into::into),
                body: None,
            };
            assert_eq!(event(sent(&named, secret)).name.as_deref(), name, "{format:?}");
            let own = Sample {
                event: None,
                body: Some(body.clone()),
            };
            assert_eq!(event(sent(&own, secret)).body, body, "{format:?}");
            assert!(sent(&named, "another secret").is_err(), "{format:?}");
        }
        let wrong = Sample {
            event: Some("a\nb".into()),
            body: None,
        };
        assert!(imitate(Format::Github, None, "secret", &wrong, "test_1", NOW).is_err());
    }

    /// https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries
    #[test]
    fn github_s_own_example_is_right() {
        let (secret, body) = ("It's a Secret to Everybody", "Hello, World!");
        let signature = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        let given = [
            ("X-Hub-Signature-256", signature),
            ("X-GitHub-Delivery", "72d3162e"),
            ("X-GitHub-Event", "push"),
            ("X-Forwarded-For", "192.0.2.1"),
        ];
        assert_eq!(
            event(get(Format::Github, secret, &given, body, NOW)),
            Event {
                id: Some("72d3162e".into()),
                name: Some("push".into()),
                headers: Map::from_iter([
                    ("x-github-delivery".into(), json!("72d3162e")),
                    ("x-github-event".into(), json!("push")),
                ]),
                body: json!(body),
            }
        );
        assert!(get(Format::Github, secret, &given, "Hello, World?", NOW).is_err());
        assert!(get(Format::Github, "another secret", &given, body, NOW).is_err());
        assert!(get(Format::Github, secret, &given[1..], body, NOW).is_err());
        // Without the prefix, cut off, or the older and weaker one...
        for wrong in [&signature[7..], &signature[..40], "sha256=", "sha1=757107ea"] {
            let given = [("X-Hub-Signature-256", wrong)];
            assert!(get(Format::Github, secret, &given, body, NOW).is_err(), "{wrong}");
        }
        let ping = [("X-Hub-Signature-256", signature), ("X-GitHub-Event", "ping")];
        assert_eq!(get(Format::Github, secret, &ping, body, NOW), Ok(Message::Ping));
    }

    /// https://docs.slack.dev/authentication/verifying-requests-from-slack
    #[test]
    fn slack_s_own_example_is_right() {
        let (secret, time) = ("8f742231b10e8888abcd99yyyzzz85a5", 1_531_420_618);
        let body = "token=xyzz0WbapA4vBCDEFasx0q6G&team_id=T1DC2JH3J&team_domain=testteamnow&channel_id=G8PSS9T3V&\
                    channel_name=foobar&user_id=U2CERLKJA&user_name=roadrunner&command=%2Fwebhook-collect&text=&\
                    response_url=https%3A%2F%2Fhooks.slack.com%2Fcommands%2FT1DC2JH3J%2F397700885554%2F\
                    96rGlfmibIGlgcZRskXaIFfN&trigger_id=398738663015.47445629121.803a0bc887a14d10d2c447fce8b6703c";
        let given = [
            (
                "X-Slack-Signature",
                "v0=a2114d57b48eac39b9ad189dd8316235a7b4a8d21a10bd27519666489c69b503",
            ),
            ("X-Slack-Request-Timestamp", "1531420618"),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ];
        let found = event(get(Format::Slack, secret, &given, body, time + 299));
        assert_eq!(found.name.as_deref(), Some("/webhook-collect"));
        assert_eq!(
            (&found.body["user_name"], &found.body["text"]),
            (&json!("roadrunner"), &json!(""))
        );
        for late in [time + 301, time - 301] {
            let error = get(Format::Slack, secret, &given, body, late).unwrap_err();
            assert!(error.contains("5 minutes"), "{error}");
        }
    }

    #[test]
    fn slack_asks_whether_the_address_is_ours() {
        let secret = "slack-signing-secret";
        let ask = |body: &str| {
            let signature = format!("v0={}", sha256(secret, &format!("v0:{NOW}:{body}")));
            let time = NOW.to_string();
            let given = [
                ("x-slack-signature", signature.as_str()),
                ("x-slack-request-timestamp", &time),
            ];
            get(Format::Slack, secret, &given, body, NOW)
        };
        assert_eq!(
            ask(r#"{"token": "x", "challenge": "3eZbrw1aB", "type": "url_verification"}"#),
            Ok(Message::Question("3eZbrw1aB".into()))
        );
        let found = event(ask(
            r#"{"type": "event_callback", "event_id": "Ev1", "event": {"type": "app_mention"}}"#,
        ));
        assert_eq!(
            (found.id.as_deref(), found.name.as_deref()),
            (Some("Ev1"), Some("app_mention"))
        );
    }

    /// https://docs.stripe.com/webhooks, and how Stripe's own library checks it
    #[test]
    fn stripe_signs_the_time_as_well() {
        let (secret, body) = ("whsec_test_secret", r#"{"id": "evt_1", "type": "invoice.paid"}"#);
        let right = sha256(secret, &format!("{NOW}.{body}"));
        let check = |header: &str, now: i64| get(Format::Stripe, secret, &[("Stripe-Signature", header)], body, now);

        let found = event(check(&format!("t={NOW},v1={right},v0=6ffbb59b"), NOW));
        assert_eq!(
            (found.id.as_deref(), found.name.as_deref()),
            (Some("evt_1"), Some("invoice.paid"))
        );
        // While a secret is replaced, there is a signature for each...
        assert!(check(&format!("t={NOW},v1={},v1={right}", "0".repeat(64)), NOW + 300).is_ok());
        for (wrong, now) in [
            (format!("t={NOW},v1={right}"), NOW + 301),
            (format!("t={NOW},v1={right}"), NOW - 301),
            (format!("t={},v1={right}", NOW + 1), NOW),
            (format!("t={NOW},v0={right}"), NOW),
            (format!("t={NOW}"), NOW),
            (format!("v1={right}"), NOW),
            (format!("t=,v1={right}"), NOW),
            (String::new(), NOW),
        ] {
            assert!(check(&wrong, now).is_err(), "{wrong}");
        }
    }

    /// https://shopify.dev/docs/apps/build/webhooks/verify-deliveries
    #[test]
    fn shopify_uses_base64() {
        let (secret, body) = ("shpss_client_secret", r#"{"id": 820982911946154508}"#);
        let signature = BASE64.encode(sign(hmac::HMAC_SHA256, secret.as_bytes(), body));
        let given = [
            ("X-Shopify-Hmac-Sha256", signature.as_str()),
            ("X-Shopify-Topic", "orders/create"),
            ("X-Shopify-Webhook-Id", "b54557e4"),
            ("X-Shopify-Shop-Domain", "shop.myshopify.com"),
        ];
        let found = event(get(Format::Shopify, secret, &given, body, NOW));
        assert_eq!(
            (found.id.as_deref(), found.name.as_deref()),
            (Some("b54557e4"), Some("orders/create"))
        );
        assert_eq!(found.headers["x-shopify-shop-domain"], "shop.myshopify.com");
        assert!(!found.headers.contains_key("x-shopify-hmac-sha256"));
        assert_eq!(found.body.to_string(), r#"{"id":820982911946154508}"#);
        assert!(get(Format::Shopify, "another", &given, body, NOW).is_err());
    }

    #[test]
    fn meta_sends_no_id() {
        let (secret, body) = ("app-secret", r#"{"object": "whatsapp_business_account", "entry": []}"#);
        let signature = format!("sha256={}", sha256(secret, body));
        let found = event(get(
            Format::Meta,
            secret,
            &[("X-Hub-Signature-256", &signature)],
            body,
            NOW,
        ));
        assert_eq!(
            (found.id, found.name.as_deref()),
            (None, Some("whatsapp_business_account"))
        );
        assert_ne!(identity(None, b"a"), identity(None, b"b"));
        assert_ne!(identity(None, b"a"), identity(Some("a"), b"a"));
    }

    /// The example is Svix's: https://docs.svix.com/receiving/verifying-payloads/how-manual
    #[test]
    fn standard_webhooks_work_under_both_names() {
        let (secret, time) = ("whsec_plJ3nmyCDGBKInavdOK15jsl", 1_731_705_121);
        let body = r#"{"event_type":"ping","data":{"success":true}}"#;
        let signature = "v1,rAvfW3dJ/X/qxhsaXPOyyCGmRKsaKWcsNccKXlIktD0=";
        for prefix in ["svix", "webhook"] {
            let names = ["id", "timestamp", "signature"].map(|name| format!("{prefix}-{name}"));
            let several = format!("v1,AAAA v2a,kG9X {signature}");
            for signature in [signature, &several] {
                let given = [
                    (names[0].as_str(), "msg_loFOjxBNrRLzqYUf"),
                    (&names[1], "1731705121"),
                    (&names[2], signature),
                ];
                let found = event(get(Format::Standard, secret, &given, body, time));
                assert_eq!(found.id.as_deref(), Some("msg_loFOjxBNrRLzqYUf"));
                assert!(get(Format::Standard, secret, &given, body, time + 301).is_err());
                assert!(get(Format::Standard, secret, &given, &format!("{body} "), time).is_err());
                let error = get(Format::Standard, "not base64!", &given, body, time).unwrap_err();
                assert!(error.contains("whsec_"), "{error}");
            }
            let other_id = [
                (names[0].as_str(), "msg_other"),
                (&names[1], "1731705121"),
                (&names[2], signature),
            ];
            assert!(get(Format::Standard, secret, &other_id, body, time).is_err());
        }
    }

    fn other(settings: Value) -> Hmac {
        serde_json::from_value(settings).unwrap()
    }

    #[test]
    fn other_services_are_described() {
        // The body has the names of the parts too, which stay as they are...
        let (secret, body) = ("secret", r#"{"event": {"no": 7}, "nr": 7, "text": "{id}{timestamp}"}"#);
        let settings = other(json!({
            "header": "X-Signature", "prefix": "sha512:", "algorithm": "sha512", "encoding": "base64",
            "signed": "{timestamp}|{id}|{body}", "timestamp_header": "X-Time", "id_header": "X-Id", "headers": ["X-Kind"],
        }));
        assert_eq!(settings.problem(), None);
        // In milliseconds...
        let time = (NOW * 1_000).to_string();
        let content = format!("{time}|e1|{body}");
        let signature = format!(
            "sha512:{}",
            BASE64.encode(sign(hmac::HMAC_SHA512, secret.as_bytes(), &content))
        );
        let given = headers(&[
            ("X-Signature", &signature),
            ("X-Time", &time),
            ("X-Id", "e1"),
            ("X-Kind", "paid"),
            ("X-Other", "no"),
        ]);
        let secrets = ["new secret".into(), secret.into()];
        let check = |now| described(&settings, &secrets, &given, body, now);
        let found = event(check(NOW));
        assert_eq!(found.id.as_deref(), Some("e1"));
        assert_eq!(found.headers, Map::from_iter([("x-kind".into(), json!("paid"))]));
        assert!(check(NOW + 301).is_err());

        let plain = other(json!({ "header": "x-hub-signature", "algorithm": "sha1", "id_field": "nr" }));
        let signature = hex::encode(sign(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret.as_bytes(), body));
        let given = headers(&[("x-hub-signature", &signature)]);
        let found = event(described(&plain, &secrets, &given, body, NOW));
        assert_eq!(found.id.as_deref(), Some("7"));
    }

    #[test]
    fn mistakes_in_the_description_are_found() {
        for wrong in [
            json!({ "header": "a b" }),
            json!({ "header": "" }),
            json!({ "header": "x", "signed": "" }),
            json!({ "header": "x", "signed": "{body}{body}" }),
            json!({ "header": "x", "signed": "{url}{body}" }),
            json!({ "header": "x", "signed": "{timestamp}.{body}" }),
            json!({ "header": "x", "timestamp_header": "x-time" }),
            json!({ "header": "x", "signed": "{id}.{body}" }),
            json!({ "header": "x", "id_header": "x-id", "id_field": "id" }),
            json!({ "header": "x", "headers": ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"] }),
            json!({ "header": "x", "prefix": "x".repeat(201) }),
        ] {
            assert!(other(wrong.clone()).problem().is_some(), "{wrong}");
        }
        assert!(serde_json::from_value::<Hmac>(json!({ "header": "x", "algorithm": "md5" })).is_err());
    }

    #[test]
    fn bodies_are_read_as_what_they_are() {
        assert_eq!(read_form(b"payload=%7B%22a%22%3A1%7D"), json!({ "a": 1 }));
        assert_eq!(
            read_form(b"payload=%7B%7D&b=c+d"),
            json!({ "payload": "{}", "b": "c d" })
        );
        assert_eq!(read_text(b"[1]"), Ok(json!([1])));
        assert_eq!(read_text(b"a,b"), Ok(json!("a,b")));
        assert!(read_text(&[0xff, 0xfe]).is_err());
    }
}
