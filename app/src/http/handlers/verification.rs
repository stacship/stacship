//! Showing that the address someone signed up with is theirs.

use laravel::auth::{EmailVerification, InvalidVerificationLink, MustVerifyEmail};
use laravel::inertia::{self, props};
use laravel::prelude::*;
use laravel::url::InvalidSignature;

use crate::http::handlers::dashboard;
use crate::models::User;
use crate::services::audit;

#[laravel::auth::page(verification_notice)]
pub async fn show(user: Authenticated<User>) -> Response {
    if user.has_verified_email() {
        return Redirect::intended(dashboard::show, ()).into_response();
    }

    inertia::render("Auth/VerifyEmail", props! { "email" => &user.email }).into_response()
}

/// Send the link again.
pub async fn store(user: Authenticated<User>, verification: EmailVerification<User>) -> laravel::Result<Redirect> {
    if user.has_verified_email() {
        return Ok(Redirect::intended(dashboard::show, ()));
    }
    verification.send_link(&user).await?;

    Ok(Redirect::back().with("status", "We sent you a new link."))
}

#[laravel::auth::page(verify_email)]
pub async fn update(user: Authenticated<User>, verification: EmailVerification<User>) -> laravel::Result<Redirect> {
    let confirmed = laravel::db::transaction(async |_| {
        verification.verify().await?;
        if !user.has_verified_email() {
            audit::on_account(user.id, "account.address_confirmed", "Confirmed the address").await?;
        }

        Ok(())
    })
    .await;
    if let Err(error) = confirmed {
        if error.is::<InvalidSignature>() || error.is::<InvalidVerificationLink>() {
            return Ok(redirect!(show).with(
                "status",
                "This link has expired or is for another address. Ask for a new one.",
            ));
        }

        return Err(error);
    }
    inertia::flash("toast", "Your address is confirmed.")?;

    Ok(Redirect::intended(dashboard::show, ()))
}
