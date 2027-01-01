use std::future::Future;
use std::pin::Pin;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use stacship_protocol::HttpBody;
pub use stacship_protocol::HttpValue;

use crate::{Error, Result, rt};

/// How much of an answer an error repeats.
const SHOWN: usize = 500;

/// Sends requests to other servers.
#[derive(Clone, Copy, Debug)]
pub struct Http(pub(crate) ());

impl Http {
    pub fn get(&self, url: impl Into<String>) -> HttpRequest {
        self.request("GET", url)
    }

    pub fn post(&self, url: impl Into<String>) -> HttpRequest {
        self.request("POST", url)
    }

    pub fn put(&self, url: impl Into<String>) -> HttpRequest {
        self.request("PUT", url)
    }

    pub fn patch(&self, url: impl Into<String>) -> HttpRequest {
        self.request("PATCH", url)
    }

    pub fn delete(&self, url: impl Into<String>) -> HttpRequest {
        self.request("DELETE", url)
    }

    fn request(self, method: &str, url: impl Into<String>) -> HttpRequest {
        HttpRequest {
            request: stacship_protocol::HttpRequest {
                method: method.into(),
                url: url.into(),
                ..Default::default()
            },
            problem: None,
        }
    }
}

/// A secret's place in a request. The agent never has its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Secret {
    pub(crate) name: String,
    pub(crate) prefix: String,
}

impl Secret {
    /// Put `prefix` before the secret, as in `run.secret("PUSH_KEY").after("Token ")`.
    #[must_use]
    pub fn after(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }
}

impl From<Secret> for HttpValue {
    fn from(secret: Secret) -> Self {
        Self::Secret {
            name: secret.name,
            prefix: secret.prefix,
        }
    }
}

/// A request to another server.
///
/// ```no_run
/// # use stacship::prelude::*;
/// # async fn example(run: &Run) -> Result<()> {
/// #[derive(Serialize, Deserialize)]
/// struct Weather {
///     degrees: f64,
/// }
///
/// let weather: Weather = run
///     .step("weather", run.http().get("https://api.example.com/today").query("city", "Lahore").json())
///     .await?;
///
/// let message = json!({ "text": format!("It is {} degrees.", weather.degrees) });
/// run.step(
///     "tell",
///     run.http().post("https://chat.example.com/messages").bearer(run.secret("CHAT_KEY")).body(message),
/// )
/// .await?;
/// # Ok(()) }
/// ```
///
/// Awaiting it returns an [`HttpResponse`], and [`json`](Self::json) your own type. Both fail when the server answers with
/// an error: a step tries again after a 429 or 5xx, and fails at once after another one. Use
/// [`any_status`](Self::any_status) to look at such answers yourself.
///
/// - Only `https://` addresses that everyone can reach work, and answers up to 5 MB within 30 seconds.
/// - A step that runs again sends the request again, with the same `Idempotency-Key` header. Servers that know this header
///   do the work once.
#[must_use = "it does nothing until it's given to `run.step`"]
#[derive(Clone, Debug)]
pub struct HttpRequest {
    request: stacship_protocol::HttpRequest,
    problem: Option<Error>,
}

impl HttpRequest {
    /// Add `name=value` to the address, with special characters escaped.
    pub fn query(mut self, name: impl Into<String>, value: impl IntoHttpValue) -> Self {
        self.request.query.push((name.into(), value.into_http_value()));
        self
    }

    pub fn header(mut self, name: impl Into<String>, value: impl IntoHttpValue) -> Self {
        self.request.headers.push((name.into(), value.into_http_value()));
        self
    }

    /// Send `Authorization: Bearer …`.
    pub fn bearer(self, token: Secret) -> Self {
        self.header("authorization", token.after("Bearer "))
    }

    /// Send a name and a password the way old APIs want them.
    pub fn basic_auth(mut self, name: impl IntoHttpValue, password: impl IntoHttpValue) -> Self {
        self.request.basic_auth = Some((name.into_http_value(), password.into_http_value()));
        self
    }

    /// Send `body` as JSON.
    pub fn body(mut self, body: impl Serialize) -> Self {
        match serde_json::to_value(body) {
            Ok(body) => self.request.body = Some(HttpBody::Json(body)),
            Err(error) => self.problem = Some(error.into()),
        }
        self
    }

    /// Send a field the way HTML forms do. Call it once for each field.
    pub fn form(mut self, name: impl Into<String>, value: impl IntoHttpValue) -> Self {
        let mut fields = match self.request.body.take() {
            Some(HttpBody::Form(fields)) => fields,
            _ => Vec::new(),
        };
        fields.push((name.into(), value.into_http_value()));
        self.request.body = Some(HttpBody::Form(fields));
        self
    }

    /// Send text of another type, such as `text/csv`.
    pub fn text(mut self, content_type: impl Into<String>, text: impl Into<String>) -> Self {
        self.request.body = Some(HttpBody::Text {
            content_type: content_type.into(),
            text: text.into(),
        });
        self
    }

    /// Read the answer as JSON.
    pub async fn json<T: DeserializeOwned>(self) -> Result<T> {
        self.await?.json()
    }

    /// Return the answer whatever its status is.
    pub async fn any_status(self) -> Result<HttpResponse> {
        if let Some(problem) = self.problem {
            return Err(problem);
        }

        rt::function("http.send", serde_json::to_value(self.request)?).await
    }
}

impl IntoFuture for HttpRequest {
    type Output = Result<HttpResponse>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output>>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let place = format!("{} {}", self.request.method, without_query(&self.request.url));

            self.any_status().await?.successful(&place)
        })
    }
}

/// The part of an address that has no private values.
fn without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// What can be put in a request: a text, a number or a [`Secret`].
pub trait IntoHttpValue {
    fn into_http_value(self) -> HttpValue;
}

impl IntoHttpValue for Secret {
    fn into_http_value(self) -> HttpValue {
        self.into()
    }
}

macro_rules! texts {
    ($($type:ty),*) => {
        $(impl IntoHttpValue for $type {
            fn into_http_value(self) -> HttpValue {
                HttpValue::Text(self.to_string())
            }
        })*
    };
}

texts!(&str, String, &String, i32, i64, u32, u64, usize, f64, bool);

/// What another server answered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The first header with this name, in upper or lower case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Read the body as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_str(&self.body).map_err(|error| {
            Error::new(format!(
                "the answer isn't the JSON that this agent expects: {error}. It starts with: {}",
                self.start()
            ))
        })
    }

    fn successful(self, place: &str) -> Result<Self> {
        if self.is_success() {
            return Ok(self);
        }
        let message = format!("{place} answered {}: {}", self.status, self.start());

        Err(match self.status {
            408 | 425 | 429 | 500.. => Error::temporary(message),
            _ => Error::new(message),
        })
    }

    fn start(&self) -> String {
        self.body.chars().take(SHOWN).collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::Run;

    fn response(status: u16, body: &str) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![("x-id".into(), "7".into())],
            body: body.into(),
        }
    }

    #[test]
    fn a_secret_is_never_a_text() {
        let run = Run(());
        let request = run
            .http()
            .post("https://api.example.com/items?a=1")
            .bearer(run.secret("KEY"))
            .query("page", 2)
            .form("name", "soup")
            .form("token", run.secret("KEY"));
        let sent: Value = serde_json::to_value(&request.request).unwrap();
        let secret = |prefix: &str| json!({ "secret": { "name": "KEY", "prefix": prefix } });
        assert_eq!(sent["headers"], json!([["authorization", secret("Bearer ")]]));
        assert_eq!(sent["query"], json!([["page", { "text": "2" }]]));
        assert_eq!(
            sent["body"],
            json!({ "form": [["name", { "text": "soup" }], ["token", secret("")]] })
        );
    }

    #[test]
    fn an_error_says_where_and_whether_to_try_again() {
        let place = format!("GET {}", without_query("https://a.example.com/x?key=1"));
        let gone = response(404, "no such thing").successful(&place).unwrap_err();
        assert_eq!(
            gone.to_string(),
            "GET https://a.example.com/x answered 404: no such thing"
        );
        assert!(!gone.is_temporary());
        assert!(response(503, "").successful(&place).unwrap_err().is_temporary());

        let fine = response(200, "{}").successful(&place).unwrap();
        assert_eq!(fine.header("X-Id"), Some("7"));
        assert!(
            fine.json::<Vec<i32>>()
                .unwrap_err()
                .to_string()
                .contains("starts with: {}")
        );
    }
}
