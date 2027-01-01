//! `openapi.json` describes every route, and every error has the same shape. The tests of each route compare its answers
//! with the document as well.

mod support;

use std::collections::BTreeSet;

use app::errors::ErrorCode;
use app::http::handlers::api::openapi::DOCUMENT;
use app::models::{KeyKind, Scope, User};
use app::services::{api_keys, projects, teams};
use laravel::testing::prelude::*;
use laravel::workflow;
use serde_json::{Value, json};
use support::openapi;

#[laravel::test]
async fn the_document_is_public_and_has_every_route(app: Application) {
    let response = app.get("/api/v1/openapi.json").await;
    response.assert_ok().assert_header("content-type", "application/json");
    let document = response.json();
    assert_eq!(document, serde_json::from_str::<Value>(DOCUMENT).unwrap());

    let routes: BTreeSet<_> = app
        .routes()
        .iter()
        // What other services call is outside of the API, and says so with `servers`...
        .filter_map(|route| {
            let uri = &route.uri;
            let path = uri
                .strip_prefix("/api/v1")
                .or_else(|| uri.starts_with("/hooks/").then_some(uri))?;

            Some((path, &route.methods))
        })
        .flat_map(|(path, methods)| {
            methods
                .iter()
                // The document has no word for a parameter with slashes in it...
                .map(move |method| (path.replace("{*", "{"), method.to_lowercase()))
        })
        .filter(|(_, method)| method != "head")
        .collect();
    let described: BTreeSet<_> = document["paths"]
        .as_object()
        .unwrap()
        .iter()
        .flat_map(|(path, item)| {
            let methods = item
                .as_object()
                .unwrap()
                .keys()
                .filter(|key| !["parameters", "servers"].contains(&key.as_str()));
            methods.map(move |method| (path.clone(), method.clone()))
        })
        .collect();
    assert_eq!(routes, described);
}

#[test]
fn the_document_lists_every_error_code() {
    let document: Value = serde_json::from_str(DOCUMENT).unwrap();
    let schemas = &document["components"]["schemas"];
    assert_eq!(schemas["ErrorCode"]["enum"], json!(ErrorCode::VARIANTS));
    assert_eq!(schemas["Scope"]["enum"], json!(Scope::VARIANTS));

    // Every answer with an error has a real code in its example...
    for (name, response) in document["components"]["responses"].as_object().unwrap() {
        let code = &response["content"]["application/json"]["example"]["error"]["code"];
        assert!(json!(ErrorCode::VARIANTS).as_array().unwrap().contains(code), "{name}");
    }
}

#[laravel::test]
async fn errors_of_the_framework_have_the_same_shape(app: Application) -> laravel::Result<()> {
    let _workflows = workflow::fake();
    let owner = User::factory().create().await?;
    let team = teams::create(&owner, "Team").await?;
    let project = projects::create(&team, "Shop").await?;
    let all = [Scope::DataRead, Scope::DataWrite, Scope::Deploy];
    let (_, key) = api_keys::create(&project, "Agent", KeyKind::Secret, &all, None).await?;

    let known = app.get("/api/v1/project").token(&key).await;
    openapi::check(&known, "get", "/project");

    openapi::check(&app.get("/api/v1/project").await, "get", "/project");
    openapi::check(&app.get("/api/v1/project").token("wrong").await, "get", "/project");
    // The database isn't set up yet...
    let early = app.get("/api/v1/data/menus").token(&key).await;
    openapi::check(&early, "get", "/data/{table}");
    assert_eq!(openapi::error(&early).0, "project_not_ready");

    let missing = app.get("/api/v1/nothing").await;
    missing.assert_not_found();
    assert_eq!(openapi::error(&missing).0, "not_found");
    let method = app.delete("/api/v1/project").token(&key).await;
    method.assert_status(405);
    assert_eq!(openapi::error(&method).0, "method_not_allowed");

    let large = json!({ "text": "x".repeat(3_000_000) });
    let large = app.post("/api/v1/data/menus").token(&key).json(large).await;
    openapi::check(&large, "post", "/data/{table}");
    assert_eq!(openapi::error(&large).0, "body_too_large");

    let mut last = None;
    for _ in 0..31 {
        last = Some(app.post("/api/v1/deploys").token(&key).json(json!({})).await);
    }
    let limited = last.unwrap();
    openapi::check(&limited, "post", "/deploys");
    assert_eq!(openapi::error(&limited).0, "rate_limited");
    assert!(limited.header("retry-after").is_some());

    // People get the same text on a page...
    let page = app
        .post(format!("/teams/{}/projects/{}/sql", team.slug, project.reference))
        .json(json!({ "sql": "SELECT 1" }))
        .acting_as(&owner)
        .await;
    page.assert_status(409).assert_inertia().component("Error");
    page.assert_see("isn't ready. Check the project's status");

    Ok(())
}
