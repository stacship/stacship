use laravel::auth::RequestGuard;
use laravel::container::singleton;
use laravel::prelude::*;

use crate::errors::{ApiError, ErrorCode};
use crate::models::{ApiKey, KeyKind, Project};
use crate::services::metering::Sender;
use crate::services::project_database::Caller;
use crate::services::sign_in_limits::Origin;
use crate::services::tokens::Person;
use crate::services::{api_keys, audit, metering, tokens};

/// Reads a project's key, and the token of the app's user if there is one.
///
/// The key is in `apikey`, and the token in `Authorization: Bearer`. Without a token the key can also be there.
#[singleton]
pub struct ApiKeys;

/// The user that a request acts for, for handlers and middleware behind [`ApiKeys`].
#[derive(Clone)]
struct EndUser(Person);

/// Whose permissions a request has. A token only ever takes some away: with a secret key, policies apply as well.
pub fn caller(key: &ApiKey, request: &Request) -> Caller {
    match (request.extension::<EndUser>(), key.kind) {
        (Some(EndUser(Person::SignedIn(signed_in))), _) => Caller::SignedIn(signed_in.clone()),
        (Some(EndUser(Person::Outside(outside))), _) => Caller::Outside(outside.clone()),
        (None, KeyKind::Public) => Caller::Anonymous,
        (None, KeyKind::Secret) => Caller::Service,
    }
}

/// The user who is signed in, for what only they may do with their account.
pub fn signed_in(request: &Request) -> laravel::Result<&tokens::SignedIn> {
    match request.extension::<EndUser>() {
        Some(EndUser(Person::SignedIn(signed_in))) => Ok(signed_in),
        Some(EndUser(Person::Outside(_))) => Err(ApiError::build(
            ErrorCode::PermissionDenied,
            "This user has their account at another service.",
            "Let them change it there.",
        )),
        None => Err(tokens::refuse(
            "This needs a signed-in user.",
            "Send `Bearer` and the user's access token in the `Authorization` header, next to the key in `apikey`.",
        )),
    }
}

/// Where a request comes from, for limits on guessing.
pub fn origin(key: &ApiKey, request: &Request) -> Origin {
    Origin((key.kind == KeyKind::Public).then(|| request.ip()))
}

/// Whether the request acts for a user of the app.
pub fn has_user(request: &Request) -> bool {
    request.extension::<EndUser>().is_some()
}

/// Reads only the project's key, for signing in and refreshing. An app may still send a token that has expired there.
#[singleton]
pub struct ApiKeysAlone;

/// The key and the token as they were sent.
fn credentials(request: &Request) -> laravel::Result<(&str, Option<&str>)> {
    let (key, bearer) = (request.header("apikey"), request.bearer_token());
    match (key, bearer) {
        // Some clients send the key in both when nobody is signed in...
        (Some(key), Some(bearer)) => Ok((key, (bearer != key).then_some(bearer))),
        // Not to be ignored, because someone meant to say who they are...
        (Some(_), None) if request.header("authorization").is_some() => Err(tokens::refuse(
            "The `Authorization` header can't be read.",
            "Send `Bearer` and the user's access token, or leave the header out.",
        )),
        (Some(key), None) => Ok((key, None)),
        (None, Some(bearer)) if tokens::looks_like_one(bearer) => Err(key_missing(
            "This request has a user's token but no API key.",
            "Send the project's public API key in the `apikey` header as well.",
        )),
        (None, Some(bearer)) => Ok((bearer, None)),
        (None, None) => Err(key_missing(
            "This request has no API key.",
            "Send a project API key in the `apikey` header. The dashboard makes them.",
        )),
    }
}

fn key_missing(message: &'static str, fix: &'static str) -> laravel::Error {
    ApiError::build(ErrorCode::KeyMissing, message, fix).with_header("WWW-Authenticate", "Bearer")
}

impl RequestGuard for ApiKeys {
    type User = ApiKey;

    async fn user(&self, request: &mut Request) -> laravel::Result<Option<ApiKey>> {
        let (plain, token) = credentials(request)?;
        let key = find(plain).await?;
        audit::comes_from(request.ip().to_string());
        audit::acts_with(&key);
        if let Some(token) = token {
            // The key decides which project this is, so the token must be from the same one...
            let project = Project::find_or_fail(key.project_id).await?;
            let person = tokens::check(&project, token).await?;
            request.extensions_mut().insert(EndUser(person));
        }

        Ok(Some(key))
    }
}

impl RequestGuard for ApiKeysAlone {
    type User = ApiKey;

    async fn user(&self, request: &mut Request) -> laravel::Result<Option<ApiKey>> {
        let plain = match request.header("apikey") {
            Some(key) => key,
            None => credentials(request)?.0,
        };

        find(plain).await.map(Some)
    }
}

async fn find(plain: &str) -> laravel::Result<ApiKey> {
    let key = api_keys::find(plain).await?.ok_or_else(|| {
        ApiError::build(
            ErrorCode::KeyInvalid,
            "This API key doesn't exist, was revoked or has expired.",
            "Create a new one in the dashboard.",
        )
        .with_header("WWW-Authenticate", "Bearer error=\"invalid_token\"")
    })?;
    metering::count_request(key.project_id, Sender::Key).await?;

    Ok(key)
}
