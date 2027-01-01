//! A person's own account.

use laravel::auth::{Auth, MustVerifyEmail};
use laravel::hash::Password;
use laravel::inertia::{self, Inertia, Page, props};
use laravel::prelude::*;

use crate::models::User;
use crate::services::audit::{self, Filter};
use crate::services::dashboard_accounts;

const SHOWN: i64 = 20;

pub async fn show(user: Authenticated<User>) -> laravel::Result<Page> {
    let filter = Filter {
        limit: SHOWN,
        ..Filter::default()
    };
    let (activity, _) = audit::of_account(user.id, &filter).await?;

    Ok(inertia::render(
        "Account/Show",
        props! {
            "confirmed" => user.has_verified_email(),
            "second_factor" => user.has_two_factor(),
            "failure_emails" => user.failure_emails,
            activity,
        },
    ))
}

#[laravel::input]
#[validate(authenticated)]
pub struct EditAccount {
    #[validate(required, max_length(100))]
    name: String,
}

pub async fn update(user: Authenticated<User>, Valid(form): Valid<EditAccount>) -> laravel::Result<Redirect> {
    dashboard_accounts::rename(&user, &form.name).await?;
    inertia::flash("toast", "Name changed.")?;

    Ok(Redirect::back())
}

/// The password again, before something that someone at an unlocked computer mustn't do.
#[laravel::input]
#[validate(authenticated)]
pub struct WithPassword {
    #[validate(required, current_password)]
    pub current_password: Password,
}

pub async fn destroy(
    auth: Auth<User>,
    user: Authenticated<User>,
    inertia: Inertia,
    Valid(_): Valid<WithPassword>,
) -> laravel::Result<Redirect> {
    dashboard_accounts::delete(&user).await?;
    auth.logout().await?;
    inertia.clear_history();

    Ok(Redirect::to("/"))
}
