//! Where a person signs in the `stacship` command, and signs it out again.

use laravel::auth::PersonalAccessToken;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;

use crate::models::User;
use crate::services::cli_logins;

#[laravel::query]
pub struct Shown {
    #[default]
    code: String,
}

pub async fn show(
    Authenticated(user): Authenticated<User>,
    Query(Shown { code }): Query<Shown>,
) -> laravel::Result<Page> {
    let waiting = match code.as_str() {
        "" => None,
        code => cli_logins::waiting(code).await?,
    };

    Ok(inertia::render(
        "CommandLine",
        props! {
            code,
            waiting,
            "days" => cli_logins::DAYS,
            "logins" => PersonalAccessToken::of(&user).await?,
        },
    ))
}

#[laravel::input]
#[validate(authenticated)]
pub struct Decision {
    #[validate(required, max_length(20))]
    code: String,
    approve: bool,
}

pub async fn decide(user: Authenticated<User>, Valid(form): Valid<Decision>) -> laravel::Result<Redirect> {
    let Some(login) = cli_logins::waiting(&form.code).await? else {
        invalid!(code => "This code has expired. Run `stacship login` again.");
    };
    if !form.approve {
        login.delete().await?;
        inertia::flash("toast", "Denied. The command line wasn't signed in.")?;
    } else if cli_logins::approve(&login, &user).await? {
        inertia::flash(
            "toast",
            format!("{} is signed in. Go back to your terminal.", login.name),
        )?;
    }

    Ok(redirect!(show))
}

pub async fn destroy(Authenticated(user): Authenticated<User>, Params(id): Params<i64>) -> laravel::Result<Redirect> {
    let token = PersonalAccessToken::find(&user, id).await?.or_abort(404)?;
    cli_logins::sign_out(&user, &token).await?;
    inertia::flash("toast", format!("{} signed out.", token.name))?;

    Ok(redirect!(show))
}
