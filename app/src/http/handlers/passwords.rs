use laravel::auth::{Passwords, PersonalAccessToken};
use laravel::db;
use laravel::hash::Password;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::auth;
use crate::models::User;
use crate::services::audit;

pub async fn show_forgot_password() -> Page {
    inertia::render("Auth/ForgotPassword", props! {})
}

#[laravel::input]
#[validate(anyone)]
pub struct ForgotPassword {
    #[transform(lowercase)]
    #[validate(required, email)]
    email: String,
}

pub async fn send_reset_link(
    passwords: Passwords<User>,
    Valid(form): Valid<ForgotPassword>,
) -> laravel::Result<Redirect> {
    passwords.send_reset_link(&form.email).await?;

    Ok(Redirect::back().with("status", "If that email has an account, we've sent it a reset link."))
}

#[laravel::query]
pub struct ResetLink {
    #[default]
    email: String,
}

#[laravel::auth::page(reset_password)]
pub async fn show_reset_password(Params(token): Params<String>, Query(ResetLink { email }): Query<ResetLink>) -> Page {
    inertia::render("Auth/ResetPassword", props! { token, email })
}

#[laravel::input]
#[validate(anyone)]
pub struct ResetPassword {
    #[validate(required)]
    token: String,
    #[transform(lowercase)]
    #[validate(required, email)]
    email: String,
    #[validate(required, password)]
    password: Password,
}

pub async fn reset_password(
    passwords: Passwords<User>,
    Valid(form): Valid<ResetPassword>,
) -> laravel::Result<Redirect> {
    db::transaction(async |_| {
        let user = passwords.reset(&form.email, &form.token, &form.password).await?;
        // Whoever knew the old password may have signed in a command line...
        PersonalAccessToken::revoke_all(&user).await?;
        audit::acts_as(&user, None);

        audit::on_account(user.id, "account.password_reset", "Reset the password with a link").await
    })
    .await?;

    Ok(redirect!(auth::show_login).with("status", "Your password has been changed. Log in with the new one."))
}
