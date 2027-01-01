//! Talks to a StacShip server.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

use serde_json::Value;
use ureq::tls::{PemItem, RootCerts, TlsConfig, parse_pem};

use crate::problem::Problem;

pub struct Server {
    pub url: String,
    agent: ureq::Agent,
}

impl Server {
    pub fn new(url: &str) -> Result<Self, Problem> {
        let url = url.trim().trim_end_matches('/');
        if !is_secure(url) {
            return Err(Problem::new(
                "url_not_secure",
                format!("`{url}` isn't an https:// address, so anyone in between could read your keys."),
                "Use the https:// address of your StacShip server.",
            ));
        }

        // A deploy may take 2 minutes. A redirect could send a key somewhere else, so none are followed...
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_global(Some(Duration::from_secs(150)))
            .tls_config(TlsConfig::builder().root_certs(authorities()?).build())
            .build()
            .into();

        Ok(Self { url: url.into(), agent })
    }

    pub fn get(&self, path: &str, token: &str) -> Result<Value, Problem> {
        self.send("GET", path, Some(token), None)
    }

    pub fn post(&self, path: &str, token: Option<&str>, body: &Value) -> Result<Value, Problem> {
        self.send("POST", path, token, Some(body))
    }

    pub fn put(&self, path: &str, token: &str, body: &Value) -> Result<Value, Problem> {
        self.send("PUT", path, Some(token), Some(body))
    }

    /// Send a file as it is.
    pub fn put_file(&self, path: &str, token: &str, kind: &str, file: &[u8]) -> Result<Value, Problem> {
        self.send_bytes("PUT", path, Some(token), Some((kind, file)))
    }

    pub fn patch(&self, path: &str, token: &str, body: &Value) -> Result<Value, Problem> {
        self.send("PATCH", path, Some(token), Some(body))
    }

    /// Send a file where the answer to a new upload says. It's signed, so no key goes there.
    pub fn send_file(&self, upload: &Value, file: &File) -> Result<(), Problem> {
        let address = self.storage(upload["url"].as_str().unwrap_or_default())?;
        let mut request = self.agent.put(address).config().timeout_global(None).build();
        for (name, value) in upload["headers"].as_object().into_iter().flatten() {
            // Without a user's name or path in it, so there's nothing to escape...
            if !name.eq_ignore_ascii_case("host") {
                request = request.header(name, value.as_str().unwrap_or_default());
            }
        }
        let mut response = request.send(file).map_err(|error| storage_failed(&error))?;
        if !response.status().is_success() {
            let reason = response.body_mut().read_to_string().unwrap_or_default();
            return Err(storage_failed(&format!(
                "it answered with {} {}",
                response.status(),
                reason.chars().take(300).collect::<String>()
            )));
        }

        Ok(())
    }

    /// The content at a file's address.
    pub fn open_file(&self, address: &str) -> Result<impl Read + use<>, Problem> {
        // A file in a public bucket is at an address of ours that leads to the storage...
        let response = self
            .agent
            .get(self.storage(address)?)
            .config()
            .timeout_global(None)
            .max_redirects(1)
            .build()
            .call()
            .map_err(|error| storage_failed(&error))?;
        if !response.status().is_success() {
            return Err(storage_failed(&format!("it answered with {}", response.status())));
        }

        Ok(response.into_body().into_reader())
    }

    fn storage<'a>(&self, address: &'a str) -> Result<&'a str, Problem> {
        if !is_secure(address) {
            return Err(self.stranger("an address for a file that isn't https://"));
        }

        Ok(address)
    }

    pub fn delete(&self, path: &str, token: &str) -> Result<Value, Problem> {
        self.send("DELETE", path, Some(token), None)
    }

    fn send(&self, method: &str, path: &str, token: Option<&str>, body: Option<&Value>) -> Result<Value, Problem> {
        let body = body.map(Value::to_string);

        self.send_bytes(
            method,
            path,
            token,
            body.as_ref().map(|body| ("application/json", body.as_bytes())),
        )
    }

    fn send_bytes(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<(&str, &[u8])>,
    ) -> Result<Value, Problem> {
        let mut request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", self.url))
            .header("Accept", "application/json");
        if let Some(token) = token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let response = match body {
            Some((kind, body)) => request
                .header("Content-Type", kind)
                .body(body)
                .map_err(|error| self.unreachable(&error))
                .and_then(|request| self.agent.run(request).map_err(|error| self.unreachable(&error))),
            None => request
                .body(())
                .map_err(|error| self.unreachable(&error))
                .and_then(|request| self.agent.run(request).map_err(|error| self.unreachable(&error))),
        };
        self.read(response?)
    }

    /// Give each event of a run to `next` while it happens, until `next` returns false, the connection ends or `limit` is
    /// over.
    pub fn watch(
        &self,
        path: &str,
        token: &str,
        limit: Option<Duration>,
        next: &mut dyn FnMut(&Value) -> Result<bool, Problem>,
    ) -> Result<(), Problem> {
        let response = self
            .agent
            .get(format!("{}/api/v1{path}", self.url))
            .config()
            .timeout_global(limit)
            .timeout_recv_response(Some(Duration::from_secs(30)))
            // The server says something every 15 seconds, also when nothing happens...
            .timeout_per_read(Some(Duration::from_secs(45)))
            .build()
            .header("Accept", "text/event-stream")
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .map_err(|error| self.unreachable(&error))?;
        if !response.status().is_success() {
            return self.read(response).map(drop);
        }
        for line in BufReader::new(response.into_body().into_reader()).lines() {
            // Whoever watches connects again and continues after the last event...
            let Ok(line) = line else { break };
            let event = line
                .strip_prefix("data:")
                .and_then(|data| serde_json::from_str(data.trim()).ok());
            if let Some(event) = event
                && !next(&event)?
            {
                break;
            }
        }

        Ok(())
    }

    fn read(&self, mut response: ureq::http::Response<ureq::Body>) -> Result<Value, Problem> {
        let status = response.status();
        let body = response.body_mut().read_json::<Value>();

        match body {
            Ok(body) if status.is_success() => Ok(body),
            Ok(body) => Err(serde_json::from_value(body["error"].clone()).unwrap_or_else(|_| self.stranger(status))),
            Err(_) => Err(self.stranger(status)),
        }
    }

    fn unreachable(&self, error: &dyn std::fmt::Display) -> Problem {
        let error = error.to_string();
        let fix = if error.contains("certificate") {
            "If your server has a certificate of its own, set STACSHIP_CA_FILE to the one of whoever signed it. Otherwise someone may be in between."
        } else {
            "Check that the server runs, and the address in STACSHIP_URL or stacship.toml."
        };

        Problem::new(
            "server_unreachable",
            format!("Couldn't reach {}: {error}.", self.url),
            fix,
        )
    }

    fn stranger(&self, status: impl std::fmt::Display) -> Problem {
        Problem::new(
            "not_stacship",
            format!("{} answered with {status}, but not like StacShip does.", self.url),
            "Check the address in STACSHIP_URL or stacship.toml.",
        )
    }
}

/// Whose certificates count: the public ones, or those in `STACSHIP_CA_FILE` for a server with one of its own.
fn authorities() -> Result<RootCerts, Problem> {
    let Some(path) = std::env::var_os("STACSHIP_CA_FILE").filter(|path| !path.is_empty()) else {
        return Ok(RootCerts::WebPki);
    };
    let problem = |reason: &str| {
        Problem::new(
            "ca_file_unusable",
            format!("STACSHIP_CA_FILE is {}, but {reason}.", path.display()),
            "Set it to a file with the certificate of whoever signed your server's, in PEM format, or unset it.",
        )
    };
    let file = std::fs::read(&path).map_err(|error| problem(&format!("it can't be read: {error}")))?;
    let certificates: Vec<_> = parse_pem(&file)
        .filter_map(|item| match item {
            Ok(PemItem::Certificate(certificate)) => Some(certificate),
            _ => None,
        })
        .collect();
    if certificates.is_empty() {
        return Err(problem("it has no certificate"));
    }

    Ok(RootCerts::new_with_certs(&certificates))
}

/// Whether nobody in between can read what goes there.
fn is_secure(url: &str) -> bool {
    let host = url.strip_prefix("http://").map(|rest| {
        let host = rest.split('/').next().unwrap_or_default();
        // An IPv6 address is in brackets and has colons of its own...
        match host.strip_prefix('[').and_then(|host| host.split_once(']')) {
            Some((address, _)) => address,
            None => host.split(':').next().unwrap_or_default(),
        }
    });
    let is_local =
        host.is_some_and(|host| ["localhost", "127.0.0.1", "::1"].contains(&host) || host.ends_with(".localhost"));

    url.starts_with("https://") || is_local
}

fn storage_failed(error: &dyn std::fmt::Display) -> Problem {
    Problem::new(
        "storage_failed",
        format!("The file didn't get through to or from the storage: {error}."),
        "Try again. An address for a file only works for 10 minutes.",
    )
}

/// Text as a part of an address.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// A path with the values that are given.
pub fn with_query(path: &str, values: &[(&str, Option<String>)]) -> String {
    let given: Vec<_> = values
        .iter()
        .filter_map(|(name, value)| Some(format!("{name}={}", encode(value.as_deref()?))))
        .collect();

    if given.is_empty() {
        path.into()
    } else {
        format!("{path}?{}", given.join("&"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_only_go_over_https_or_stay_on_this_computer() {
        for url in [
            "https://stacship.test/",
            "http://localhost:8000",
            "http://127.0.0.1",
            "http://[::1]:8000",
        ] {
            assert_eq!(
                Server::new(url).map(|server| server.url).unwrap(),
                url.trim_end_matches('/')
            );
        }
        for url in [
            "http://stacship.test",
            "http://localhost.evil.test",
            "http://localhost@evil.test",
            "file:///etc",
            "",
        ] {
            assert_eq!(Server::new(url).err().unwrap().code, "url_not_secure", "{url}");
        }
    }
}
