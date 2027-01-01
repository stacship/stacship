//! Signing in with Google and Apple.

use laravel::container::Inject;
use laravel::http::{Response, StatusCode};
use laravel::prelude::*;
use serde::Deserialize;

use super::auth::session;
use super::read_body;
use crate::errors::{ApiError, ErrorCode};
use crate::http::guards::{origin, signed_in};
use crate::models::{ApiKey, Project};
use crate::services::end_users::EndUser;
use crate::services::identity_providers::Provider;
use crate::services::project_connections::ProjectConnections;
use crate::services::provider_accounts::{self, Proof, Returned, WebSignIn};

const TOKEN: &str = r#"{"provider": "google", "id_token": "...", "nonce": "..."}"#;
const CODE: &str = r#"{"code": "...", "code_verifier": "..."}"#;

pub async fn sign_in_with_token(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        provider: Provider,
        id_token: String,
        nonce: Option<String>,
    }

    let body: Body = read_body(&request, TOKEN)?;
    let project = Project::find_or_fail(key.project_id).await?;
    let proof = Proof::IdToken {
        provider: body.provider,
        id_token: &body.id_token,
        nonce: body.nonce.as_deref(),
    };

    provider_accounts::sign_in(&connections, &project, origin(&key, &request), proof)
        .await
        .map(session)
}

pub async fn start(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<WebSignIn>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        provider: Provider,
        redirect_url: String,
        code_challenge: String,
    }

    let body: Body = read_body(
        &request,
        r#"{"provider": "google", "redirect_url": "https://app.example.com/welcome", "code_challenge": "..."}"#,
    )?;
    let project = Project::find_or_fail(key.project_id).await?;
    let from = origin(&key, &request);
    let (url, challenge) = (&body.redirect_url, &body.code_challenge);

    provider_accounts::start(&connections, &project, from, body.provider, url, challenge)
        .await
        .map(Json)
}

/// A browser that comes from Google with a query, or from Apple with a form.
pub async fn come_back(
    Params(provider): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    let fields = if request.method() == laravel::http::Method::POST {
        request.content().or_abort(400)?.to_vec()
    } else {
        request.uri().query().unwrap_or_default().as_bytes().to_vec()
    };
    let mut returned = Returned::default();
    for (name, value) in form_urlencoded::parse(&fields) {
        match name.as_ref() {
            "state" => returned.state = Some(value.into()),
            "code" => returned.code = Some(value.into()),
            "error" => returned.error = Some(value.into()),
            _ => {}
        }
    }
    let next = match Provider::from_name(&provider) {
        Some(provider) => provider_accounts::come_back(&connections, provider, returned).await?,
        None => None,
    };
    let Some(next) = next else {
        // A person reads this...
        let text = "This sign-in took too long or was used already. Go back to the app and try again.";
        let headers = [("cache-control", "no-store")];
        return Ok((StatusCode::BAD_REQUEST, headers, text).into_response());
    };
    let headers = [
        ("location", next.as_str()),
        ("cache-control", "no-store"),
        // The address has a code...
        ("referrer-policy", "no-referrer"),
    ];

    Ok((StatusCode::SEE_OTHER, headers, "").into_response())
}

pub async fn sign_in_with_code(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        code: String,
        code_verifier: String,
    }

    let body: Body = read_body(&request, CODE)?;
    let project = Project::find_or_fail(key.project_id).await?;
    let proof = Proof::Code {
        code: &body.code,
        verifier: &body.code_verifier,
    };

    provider_accounts::sign_in(&connections, &project, origin(&key, &request), proof)
        .await
        .map(session)
}

/// Add a provider to the signed-in user's account.
pub async fn store(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<EndUser>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        provider: Option<Provider>,
        id_token: Option<String>,
        nonce: Option<String>,
        code: Option<String>,
        code_verifier: Option<String>,
        password: Option<String>,
    }

    let person = signed_in(&request)?;
    let body: Body = read_body(&request, TOKEN)?;
    let proof = match &body {
        Body {
            provider: Some(provider),
            id_token: Some(id_token),
            nonce,
            code: None,
            code_verifier: None,
            ..
        } => Proof::IdToken {
            provider: *provider,
            id_token,
            nonce: nonce.as_deref(),
        },
        Body {
            provider: None,
            id_token: None,
            nonce: None,
            code: Some(code),
            code_verifier: Some(verifier),
            ..
        } => Proof::Code { code, verifier },
        _ => {
            return Err(ApiError::build(
                ErrorCode::InvalidBody,
                "This doesn't say which account at a provider to add.",
                format!("Send `{TOKEN}` or `{CODE}`, and `password` if the user has one."),
            ));
        }
    };
    let project = Project::find_or_fail(key.project_id).await?;
    let from = origin(&key, &request);

    provider_accounts::add(&connections, &project, from, person, body.password.as_deref(), proof)
        .await
        .map(Json)
}

/// Remove a provider from the signed-in user's account.
pub async fn destroy(
    key: Authenticated<ApiKey>,
    Params(provider): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<EndUser>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        password: Option<String>,
    }

    let person = signed_in(&request)?;
    let body: Body = read_body(&request, r#"{"password": "..."}"#)?;
    let Some(provider) = Provider::from_name(&provider) else {
        return Err(ApiError::build(
            ErrorCode::NotFound,
            "There is no provider with this name.",
            "Use `google` or `apple`.",
        ));
    };
    let project = Project::find_or_fail(key.project_id).await?;
    let from = origin(&key, &request);

    provider_accounts::remove(&connections, &project, from, person, body.password.as_deref(), provider)
        .await
        .map(Json)
}
