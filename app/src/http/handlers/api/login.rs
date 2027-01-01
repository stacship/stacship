//! Signs in the `stacship` command. See `services/cli_logins.rs`.

use laravel::auth::Auth;
use laravel::http::Created;
use laravel::prelude::*;
use laravel::url;
use serde_json::{Value, json};

use crate::http::handlers::command_line;
use crate::models::User;
use crate::services::cli_logins;

#[laravel::input]
#[validate(anyone)]
pub struct NewLogin {
    #[validate(required, max_length(100))]
    name: String,
}

pub async fn store(Valid(form): Valid<NewLogin>) -> laravel::Result<Created<Value>> {
    let (login, secret) = cli_logins::start(&form.name).await?;

    Ok(Created(json!({
        "code": login.code,
        "secret": secret,
        "url": format!("{}?code={}", url::route(command_line::show, ())?, login.code),
        "expires_at": login.expires_at,
    })))
}

#[laravel::input]
#[validate(anyone)]
pub struct Finish {
    #[validate(required, max_length(100))]
    secret: String,
}

pub async fn finish(Valid(form): Valid<Finish>) -> laravel::Result<Json<Value>> {
    Ok(Json(match cli_logins::finish(&form.secret).await? {
        Some(token) => json!({ "status": "approved", "token": token }),
        None => json!({ "status": "waiting" }),
    }))
}

/// Sign out the command line that asks for it.
pub async fn destroy(auth: Auth<User>) -> laravel::Result<Json<Value>> {
    if let (Some(user), Some(token)) = (auth.user().await?, auth.token().await?) {
        cli_logins::sign_out(&user, &token).await?;
    }

    Ok(Json(json!({ "status": "signed_out" })))
}
