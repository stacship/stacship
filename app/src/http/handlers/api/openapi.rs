use laravel::prelude::*;

/// `tests/openapi.rs` keeps it the same as the routes, and the other API tests check their answers with it.
pub const DOCUMENT: &str = include_str!("../../../../openapi.json");

/// How to use everything under `/api/v1`, for people, coding agents and SDK generators. Needs no key.
pub async fn show() -> Response {
    ([("content-type", "application/json")], DOCUMENT).into_response()
}
