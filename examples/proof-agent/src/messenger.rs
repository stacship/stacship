//! An agent that sends requests to other servers, with a secret that it never sees.

use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Input {
    url: String,
    /// The secret's name.
    #[serde(default)]
    secret: Option<String>,
    /// Where it goes: `bearer`, `header`, `query`, `form` or `basic`.
    #[serde(default)]
    place: String,
}

/// Sends a request and returns the answer.
#[stacship::agent]
async fn messenger(run: &Run, input: Input) -> Result<Value> {
    let http = run.http();
    let secret = || run.secret(input.secret.clone().unwrap_or_default());
    let request = match input.place.as_str() {
        "" => http.get(&input.url),
        "bearer" => http.post(&input.url).bearer(secret()).body(json!({ "text": "hi" })),
        "header" => http.get(&input.url).header("x-api-key", secret().after("key ")),
        "query" => http.get(&input.url).query("key", secret()).query("q", "a b"),
        "form" => http.post(&input.url).form("key", secret()).form("q", "a b"),
        "basic" => http.get(&input.url).basic_auth("me", secret()),
        "host" => http.get(&input.url).header("Host", "internal"),
        place => return Err(Error::new(format!("unknown place `{place}`"))),
    };
    let answer = run.step("send", request).await?;
    run.log(format!("{}: {}", answer.status, answer.body));

    Ok(json!({ "status": answer.status, "id": answer.header("X-Id"), "body": answer.body }))
}
