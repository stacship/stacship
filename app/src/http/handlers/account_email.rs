//! Changing the address of one's own account. `verification` is for the address someone signed up with.

use laravel::hash::Password;
use laravel::inertia;
use laravel::prelude::*;

use crate::http::handlers::account;
use crate::models::User;
use crate::services::dashboard_accounts;

#[laravel::input]
#[validate(authenticated)]
pub struct NewAddress {
    #[transform(lowercase)]
    #[validate(required, email, max_length(255), unique(User::email))]
    email: String,
    #[validate(required, current_password)]
    current_password: Password,
}

/// Send a link to the new address.
pub async fn update(user: Authenticated<User>, Valid(form): Valid<NewAddress>) -> laravel::Result<Redirect> {
    dashboard_accounts::ask_for_address(&user, &form.email).await?;
    inertia::flash(
        "toast",
        format!(
            "We sent a link to {}. Your address changes when you open it.",
            form.email
        ),
    )?;

    Ok(Redirect::back())
}

pub async fn confirm(
    user: Authenticated<User>,
    Params((from, email)): Params<(String, String)>,
) -> laravel::Result<Redirect> {
    let toast = if user.email == email {
        // The link was opened twice...
        format!("Your address is {email}.")
    } else if dashboard_accounts::change_address(&user, &from, &email).await? {
        format!("Your address is {email} now.")
    } else {
        "This link is for another account, or your address was changed since. Ask for a new one.".into()
    };
    inertia::flash("toast", toast)?;

    Ok(redirect!(account::show))
}
