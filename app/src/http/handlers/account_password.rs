use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::inertia;
use laravel::prelude::*;

use crate::models::User;
use crate::services::dashboard_accounts;

#[laravel::input]
#[validate(authenticated)]
pub struct NewPassword {
    #[validate(required, current_password)]
    current_password: Password,
    #[validate(required, password)]
    password: Password,
}

pub async fn update(
    auth: Auth<User>,
    user: Authenticated<User>,
    Valid(form): Valid<NewPassword>,
) -> laravel::Result<Redirect> {
    dashboard_accounts::change_password(&auth, &user, &form.password).await?;
    inertia::flash(
        "toast",
        "Password changed. Every other browser and command line is logged out.",
    )?;

    Ok(Redirect::back())
}
