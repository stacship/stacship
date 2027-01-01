//! Compares real answers with `openapi.json`, so the description can't say something else than the API does.

use std::sync::LazyLock;

use app::errors::ErrorCode;
use app::http::handlers::api::openapi::DOCUMENT;
use laravel::testing::TestResponse;
use serde_json::{Value, json};

/// With objects that refuse properties the document doesn't mention.
static STRICT: LazyLock<Value> = LazyLock::new(|| {
    let mut document: Value = serde_json::from_str(DOCUMENT).unwrap();
    close(&mut document["components"]["schemas"]);
    document
});

fn close(value: &mut Value) {
    if let Value::Object(object) = value {
        if object.contains_key("properties") && !object.contains_key("additionalProperties") {
            object.insert("additionalProperties".into(), json!(false));
        }
        object.values_mut().for_each(close);
    }
}

fn resolve(value: &Value) -> &Value {
    match value["$ref"].as_str() {
        Some(reference) => STRICT.pointer(reference.trim_start_matches('#')).expect(reference),
        None => value,
    }
}

/// `path` is one of the document's paths, such as `/data/{table}`.
pub fn check(response: &TestResponse, method: &str, path: &str) {
    let status = response.status().as_u16();
    let place = format!("{method} {path} answered {status}: {}", response.text());
    let responses = &STRICT["paths"][path][method]["responses"];
    assert!(responses.is_object(), "{place}");
    let documented = match &responses[status.to_string()] {
        Value::Null => resolve(&responses["default"]),
        found => resolve(found),
    };

    // What a stream has is compared event by event...
    if documented["content"]["text/event-stream"].is_object()
        && response.header("content-type") == Some("text/event-stream")
    {
        return;
    }
    let reference = documented["content"]["application/json"]["schema"]["$ref"].as_str();
    let body = response.json();
    fits(&body, reference.unwrap(), &place);

    if status >= 400 {
        let code: ErrorCode = serde_json::from_value(body["error"]["code"].clone()).unwrap();
        assert_eq!(code.status(), status, "{place}");
        let name = format!("`{}`", body["error"]["code"].as_str().unwrap());
        assert!(
            documented["description"].as_str().unwrap().contains(&name),
            "{name} isn't described for this answer. {place}"
        );
    }
}

/// Compare `value` with a schema of the document.
pub fn fits(value: &Value, reference: &str, place: &str) {
    let schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$ref": reference,
        "components": STRICT["components"],
    });
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap();
    if let Err(error) = validator.validate(value) {
        panic!("{place}\n{error}");
    }
}

/// An error's code, and its message with the fix.
pub fn error(response: &TestResponse) -> (String, String) {
    let error = &response.json()["error"];
    let text = |name: &str| error[name].as_str().unwrap_or_else(|| panic!("{error}")).to_owned();

    (text("code"), format!("{} {}", text("message"), text("fix")))
}
