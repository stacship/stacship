//! Which emails a person wants from us.

use laravel::inertia;
use laravel::prelude::*;

use crate::models::User;
use crate::services::dashboard_accounts;

#[laravel::input]
#[validate(authenticated)]
pub struct Notices {
    failures: bool,
}

pub async fn update(user: Authenticated<User>, Valid(form): Valid<Notices>) -> laravel::Result<Redirect> {
    dashboard_accounts::want_failure_emails(&user, form.failures).await?;
    inertia::flash(
        "toast",
        if form.failures {
            "We write to you when something fails."
        } else {
            "We won't write to you about failures."
        },
    )?;

    Ok(Redirect::back())
}
