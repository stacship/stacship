//! Setting up a second factor. Each action answers at the same address, so that reloading the page works.

use laravel::auth::TwoFactor;
use laravel::db;
use laravel::hash::Password;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::json;

use crate::http::handlers::account::WithPassword;
use crate::models::User;
use crate::services::{audit, dashboard_accounts};

pub async fn show(user: Authenticated<User>, two_factor: TwoFactor<User>) -> laravel::Result<Page> {
    let setup = match two_factor.pending()? {
        Some(setup) => Some(json!({ "qr_code": setup.qr_code_svg()?, "key": setup.secret() })),
        None => None,
    };
    let codes_left = user
        .two_factor
        .as_ref()
        .map(|credentials| credentials.recovery_codes().len());

    Ok(inertia::render("Account/SecondFactor", props! { setup, codes_left }))
}

/// Start to set it up. It counts once the first code is right.
pub async fn store(two_factor: TwoFactor<User>, Valid(_): Valid<WithPassword>) -> laravel::Result<Redirect> {
    two_factor.enable().await?;

    Ok(redirect!(show))
}

#[laravel::input]
#[validate(authenticated)]
pub struct FirstCode {
    #[validate(required)]
    code: Password,
}

pub async fn update(
    user: Authenticated<User>,
    two_factor: TwoFactor<User>,
    Valid(form): Valid<FirstCode>,
) -> laravel::Result<Page> {
    db::transaction(async |_| {
        two_factor.confirm(&form.code).await?;

        audit::on_account(user.id, "account.second_factor_on", "Turned on the second factor").await
    })
    .await?;

    with_codes(user.id, two_factor).await
}

/// New recovery codes. The old ones stop working, and nobody can see them again.
pub async fn replace_codes(
    user: Authenticated<User>,
    two_factor: TwoFactor<User>,
    Valid(_): Valid<WithPassword>,
) -> laravel::Result<Page> {
    db::transaction(async |_| {
        two_factor.regenerate_recovery_codes().await?;

        audit::on_account(user.id, "account.recovery_codes_replaced", "Made new recovery codes").await
    })
    .await?;

    with_codes(user.id, two_factor).await
}

/// Not a redirect, because that would save the codes in the session until the next page.
async fn with_codes(user_id: u64, two_factor: TwoFactor<User>) -> laravel::Result<Page> {
    let user = User::find_or_fail(user_id).await?;
    let codes = user
        .two_factor
        .as_ref()
        .map(|credentials| credentials.recovery_codes().to_vec());

    Ok(show(Authenticated(user), two_factor)
        .await?
        .flash("recovery_codes", codes))
}

pub async fn destroy(
    user: Authenticated<User>,
    two_factor: TwoFactor<User>,
    Valid(_): Valid<WithPassword>,
) -> laravel::Result<Redirect> {
    let was_on = user.has_two_factor();
    db::transaction(async |_| {
        two_factor.disable().await?;
        if was_on {
            audit::on_account(user.id, "account.second_factor_off", "Turned off the second factor").await?;
        }

        Ok(())
    })
    .await?;
    if was_on {
        let title = "The second factor of your StacShip account was turned off";
        let text = "Your password alone is enough to log in now.";
        dashboard_accounts::tell(&user, title, text, dashboard_accounts::RESET).await?;
        inertia::flash("toast", "The second factor is off.")?;
    }

    Ok(redirect!(show))
}
