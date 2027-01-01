//! Requests that agents send to other servers: over HTTPS, only to addresses that everyone can reach, and with secrets
//! that the agent never sees.

use std::error::Error as StdError;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use laravel::http::Method;
use laravel::http::client::reqwest::Url;
use laravel::http::client::reqwest::dns::{Addrs, Name, Resolve, Resolving};
use laravel::http::client::{self, Client, PendingRequest, reqwest};
use sha2::{Digest, Sha256};
use stacship_runtime::protocol::{HttpBody, HttpRequest, HttpResponse, HttpValue};

use super::failures::{mistake, temporary};
use super::model_providers::Provider;
use super::{metering, secrets};

/// For the whole request, with its redirects.
const TIME: Duration = Duration::from_secs(30);
/// For the project's turn, before that.
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const MAX_ANSWER: usize = 5_000_000;
const MAX_REDIRECTS: usize = 5;
/// These say where a request goes and where it ends, so an agent could use them to reach another server.
const RESERVED_HEADERS: [&str; 9] = [
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "upgrade",
    "te",
    "trailer",
    "expect",
    "keep-alive",
];

/// Sends them. It keeps connections open for a while, so there should be one per process.
#[derive(Clone)]
pub struct OutsideRequests(Client);

/// A request that is being sent, and the texts of its secrets.
struct Sending<'a> {
    project_id: u64,
    request: &'a HttpRequest,
    idempotency_key: String,
    /// Each text that must not come back, and what replaces it.
    hidden: Vec<(String, String)>,
}

impl Default for OutsideRequests {
    fn default() -> Self {
        Self(public_only(TIME))
    }
}

/// Reaches only names with public addresses, over HTTPS. It doesn't look at an address that is an IP itself: see
/// [`address`].
pub(super) fn public_only(time: Duration) -> Client {
    // A proxy would look names up itself, and redirects have to be checked like the first address...
    Client::new()
        .timeout(laravel::time::Span::new().seconds(time.as_secs().cast_signed()))
        .user_agent("StacShip")
        .configure_transport(|transport| {
            transport
                .https_only(true)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .dns_resolver(Arc::new(PublicOnly))
        })
}

/// Whether [`public_only`] may send something to this address.
pub(super) fn is_allowed(url: &str) -> bool {
    address(url).is_ok()
}

impl OutsideRequests {
    /// Send an agent's request. `key` is the same when its step runs again.
    pub async fn send(&self, project_id: u64, key: &str, request: &HttpRequest) -> laravel::Result<HttpResponse> {
        let mut sending = Sending {
            project_id,
            request,
            idempotency_key: hex::encode(&Sha256::digest(key)[..16]),
            hidden: Vec::new(),
        };

        wait_for_turn(project_id).await?;
        match tokio::time::timeout(TIME, self.follow(&mut sending)).await {
            Ok(answer) => answer,
            Err(_) => Err(temporary(format!(
                "the server didn't finish its answer within {} seconds",
                TIME.as_secs()
            ))),
        }
    }

    async fn follow(&self, sending: &mut Sending<'_>) -> laravel::Result<HttpResponse> {
        let first = address(&sending.request.url)?;
        let mut method = method(&sending.request.method)?;
        let (mut url, mut with_body) = (first.clone(), true);
        for _ in 0..=MAX_REDIRECTS {
            let request = sending
                .prepare(&self.0, method.clone(), &url, &first, with_body)
                .await?;
            let response = request.stream().await.map_err(|error| explain(error, &url))?;
            let status = response.status().as_u16();
            let target = match status {
                301 | 302 | 303 | 307 | 308 => response.header("location").map(str::to_owned),
                _ => None,
            };
            let Some(target) = target else {
                return sending.read(response, &url).await;
            };

            let next = url
                .join(&target)
                .map_err(|_| mistake(format!("{} redirected to something that isn't an address", host(&url))))?;
            // Browsers do the same: only these two repeat the request as it was...
            if !matches!(status, 307 | 308) && method != Method::GET && method != Method::HEAD {
                (method, with_body) = (Method::GET, false);
            }
            url = address(next.as_str())?;
            wait_for_turn(sending.project_id).await?;
        }

        Err(mistake(format!(
            "{} redirected more than {MAX_REDIRECTS} times",
            host(&first)
        )))
    }
}

/// Wait until the project may send another request. Otherwise many agents together could attack someone through us.
async fn wait_for_turn(project_id: u64) -> laravel::Result<()> {
    let until = Instant::now() + LONGEST_WAIT;
    while let Some(wait) = metering::count_outside(project_id).await? {
        if Instant::now() + wait > until {
            return Err(temporary(
                "this project sends too many requests to other servers at once",
            ));
        }
        tokio::time::sleep(wait).await;
    }

    Ok(())
}

impl Sending<'_> {
    async fn prepare(
        &mut self,
        client: &Client,
        method: Method,
        url: &Url,
        first: &Url,
        with_body: bool,
    ) -> laravel::Result<PendingRequest> {
        let request = self.request;
        // Whoever a server redirects to must not get what was meant for the server itself...
        let same_host = host(url) == host(first);
        let mut address = url.clone();
        // A redirect's address already has everything it needs...
        if url == first {
            for (name, value) in &request.query {
                let value = self.fill(value, url).await?;
                address.query_pairs_mut().append_pair(name, &value);
            }
        }
        let is_read = method == Method::GET || method == Method::HEAD;
        // Its path could be a secret as well, so nothing but the host goes in logs...
        let mut sent = client.request(method, address.as_str()).redact_url();

        let mut has_idempotency_key = false;
        for (name, value) in &request.headers {
            let name = name.to_ascii_lowercase();
            if RESERVED_HEADERS.contains(&name.as_str()) || name.starts_with("proxy-") {
                return Err(mistake(format!("an agent can't set the header `{name}`")));
            }
            let private = matches!(value, HttpValue::Secret { .. }) || name == "authorization" || name == "cookie";
            if private && !same_host {
                continue;
            }
            let value = self.fill(value, url).await?;
            if !is_header(&name, &value) {
                return Err(mistake(format!(
                    "the header `{}` has a character that isn't allowed there, such as a line break",
                    name.escape_debug()
                )));
            }
            has_idempotency_key |= name == "idempotency-key";
            sent = sent.header(&name, value);
        }
        if !is_read && !has_idempotency_key {
            sent = sent.header("idempotency-key", &self.idempotency_key);
        }
        if let Some((name, password)) = request.basic_auth.as_ref().filter(|_| same_host) {
            let (name, password) = (self.fill(name, url).await?, self.fill(password, url).await?);
            sent = sent.basic_auth(&name, &password);
            // The server could answer with what it got...
            if let Some(sent) = sent
                .header_value("authorization")
                .and_then(|value| value.split_once(' '))
            {
                self.hidden.push((sent.1.to_owned(), "[secret]".into()));
            }
        }

        Ok(match request.body.as_ref().filter(|_| with_body) {
            None => sent,
            Some(HttpBody::Json(body)) => sent.json(body),
            Some(HttpBody::Text { content_type, text }) if is_header("content-type", content_type) => {
                sent.body(text.clone(), content_type)
            }
            Some(HttpBody::Text { .. }) => return Err(mistake("the content type isn't one that can be sent")),
            Some(HttpBody::Form(fields)) => {
                let mut filled = Vec::new();
                for (name, value) in fields {
                    filled.push((name, self.fill(value, url).await?));
                }
                sent.form(filled)
            }
        })
    }

    /// The text to send to `url` for a value.
    async fn fill(&mut self, value: &HttpValue, url: &Url) -> laravel::Result<String> {
        let (name, prefix) = match value {
            HttpValue::Text(text) => return Ok(text.clone()),
            HttpValue::Secret { name, prefix } => (name, prefix),
        };
        if let Some(provider) = Provider::of_key(name) {
            return Err(mistake(format!(
                "`{name}` is only used for {}'s models, with `run.ai()`. For `run.http()`, save the secret under another \
                 name",
                provider.title()
            )));
        }
        let shown: String = name.chars().take(60).collect();
        let secret = secrets::find(self.project_id, name).await?.ok_or_else(|| {
            mistake(format!(
                "this project has no secret `{shown}`. Put it in `.env`, run `stacship secrets set {shown} --env-file .env \
                 --host {}`, and try the run again",
                host(url)
            ))
        })?;
        if secret.webhook {
            return Err(mistake(format!(
                "the secret `{shown}` only checks what a webhook receives, so it isn't sent anywhere. Save the one for \
                 `run.http()` under another name"
            )));
        }
        let allowed = secret.host.as_deref().unwrap_or_default();
        if allowed != host(url) {
            return Err(mistake(format!(
                "the secret `{shown}` is only for {allowed}, so it isn't sent to {}",
                host(url)
            )));
        }

        let text = secret.value.to_string();
        let escaped = serde_json::to_string(&text)?;
        let encoded: String = form_urlencoded::byte_serialize(text.as_bytes()).collect();
        for form in [text.as_str(), escaped.trim_matches('"'), &encoded] {
            if !self.hidden.iter().any(|(known, _)| known == form) {
                self.hidden.push((form.into(), format!("[secret {shown}]")));
            }
        }

        Ok(format!("{prefix}{text}"))
    }

    /// What the server answered, without the secrets it may repeat.
    async fn read(&self, response: client::StreamedResponse, url: &Url) -> laravel::Result<HttpResponse> {
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| (name.to_string(), self.hide(&String::from_utf8_lossy(value.as_bytes()))))
            .collect();
        let mut body = Vec::new();
        let mut chunks = response.chunks();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|error| explain(error, url))?;
            if body.len() + chunk.len() > MAX_ANSWER {
                return Err(mistake(format!(
                    "{} answered with more than {} MB. Ask for less at once",
                    host(url),
                    MAX_ANSWER / 1_000_000
                )));
            }
            body.extend_from_slice(&chunk);
        }
        let body = String::from_utf8(body)
            .map_err(|_| mistake(format!("{} answered with something that isn't text", host(url))))?;

        Ok(HttpResponse {
            status,
            headers,
            body: self.hide(&body),
        })
    }

    fn hide(&self, text: &str) -> String {
        // Postgres can't store this character, and the answer is saved with its step...
        let mut text = text.replace('\0', "");
        for (secret, shown) in &self.hidden {
            if text.contains(secret) {
                text = text.replace(secret, shown);
            }
        }

        text
    }
}

fn method(name: &str) -> laravel::Result<Method> {
    match name {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "PATCH" => Ok(Method::PATCH),
        "DELETE" => Ok(Method::DELETE),
        _ => Err(mistake("a request is GET, POST, PUT, PATCH or DELETE")),
    }
}

fn is_header(name: &str, value: &str) -> bool {
    use reqwest::header::{HeaderName, HeaderValue};

    HeaderName::from_bytes(name.as_bytes()).is_ok() && HeaderValue::from_str(value).is_ok()
}

/// Check everything about an address that is known before its name is looked up.
fn address(url: &str) -> laravel::Result<Url> {
    let url = Url::parse(url).map_err(|error| mistake(format!("this isn't an address: {error}")))?;
    if url.scheme() != "https" {
        return Err(mistake(
            "agents only send requests to addresses that start with `https://`",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(mistake(
            "the address has a name or password in it. Send them with `.basic_auth(..)`",
        ));
    }
    // An IP address isn't looked up. Its other spellings, such as `2130706433`, are already read as one here...
    let name = url.host_str().unwrap_or_default();
    if let Ok(ip) = name.trim_matches(['[', ']']).parse::<IpAddr>()
        && !is_public(ip)
    {
        return Err(not_public(&url));
    }

    Ok(url)
}

/// The host as secrets have it: with its port, unless that's the usual one.
pub(super) fn host(url: &Url) -> String {
    let name = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{name}:{port}"),
        None => name.into(),
    }
}

fn not_public(url: &Url) -> laravel::Error {
    mistake(format!(
        "{} isn't a public address. StacShip can't reach private networks",
        host(url)
    ))
}

/// The framework's own message can have the whole address, which may have a secret in it.
pub(super) fn explain(error: client::Error, url: &Url) -> laravel::Error {
    let mut cause: Option<&(dyn StdError + 'static)> = Some(&error);
    while let Some(reason) = cause {
        if reason.is::<NotPublic>() {
            return not_public(url);
        }
        cause = reason.source();
    }
    let host = host(url);
    if error.is_timeout() {
        return temporary(format!("{host} didn't answer within {} seconds", TIME.as_secs()));
    }

    match error {
        client::Error::Connection(_) => temporary(format!(
            "{host} couldn't be reached. Check the name, and that it has a valid certificate"
        )),
        _ => mistake(format!("the request to {host} couldn't be sent")),
    }
}

/// Looks names up, and refuses those with an address in a private network. The connection uses exactly the addresses
/// that were checked, so a name can't point somewhere else a moment later.
struct PublicOnly;

#[derive(Debug)]
struct NotPublic;

impl fmt::Display for NotPublic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the name has an address that isn't public")
    }
}

impl StdError for NotPublic {}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::task::spawn_blocking(move || (name.as_str(), 0).to_socket_addrs()).await??;
            let found: Vec<SocketAddr> = found.collect();
            if !found.iter().all(|address| is_public(address.ip())) {
                return Err(NotPublic.into());
            }

            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// Whether anyone on the internet could reach this address.
pub(super) fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();

    !(matches!(a, 0 | 10 | 127 | 224..)
        || (a == 100 && (64..128).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 168)
        || (a == 192 && b == 0 && matches!(c, 0 | 2))
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && matches!(b, 18 | 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113))
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    let parts = address.segments();
    let embedded = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        is_public_v4(Ipv4Addr::new(a, b, c, d))
    };

    match parts {
        // An IPv4 address written as IPv6, or reached through a translator...
        [0, 0, 0, 0, 0, 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] | [0x2002, high, low, ..] => {
            embedded(high, low)
        }
        // Special uses and examples...
        [0x2001, second, ..] => second >= 0x200 && second != 0xdb8,
        [0x3fff, second, ..] => second >= 0x1000,
        // Only this part of all addresses is in public use...
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_are_reachable() {
        for private in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "192.0.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2002:7f00:1::",
            "2002:a00:1::",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "2001::1",
            "2001:db8::1",
            "100::1",
            "64:ff9b:1::1",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in [
            "1.1.1.1",
            "100.63.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "8.8.8.8",
            "::ffff:8.8.8.8",
            "2606:4700::1111",
            "2001:4860:4860::8888",
            "2a00:1450::1",
        ] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }

    #[test]
    fn an_address_is_checked_before_anything_is_sent() {
        for (url, problem) in [
            ("http://example.com", "https://"),
            ("file:///etc/passwd", "https://"),
            ("https://127.0.0.1/", "isn't a public address"),
            ("https://127.1/", "isn't a public address"),
            ("https://2130706433/", "isn't a public address"),
            ("https://0x7f.0.0.1/", "isn't a public address"),
            ("https://[::1]:8443/", "isn't a public address"),
            ("https://[::ffff:169.254.169.254]/", "isn't a public address"),
            ("https://name:pass@example.com", "basic_auth"),
            ("example.com", "isn't an address"),
        ] {
            let error = address(url).unwrap_err().to_string();
            assert!(error.contains(problem), "{url}: {error}");
        }
        assert_eq!(
            host(&address("https://API.example.com:443/x").unwrap()),
            "api.example.com"
        );
        assert_eq!(
            host(&address("https://api.example.com:8443").unwrap()),
            "api.example.com:8443"
        );
    }
}
