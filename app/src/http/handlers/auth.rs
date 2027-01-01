use laravel::auth::{Auth, EmailVerification};
use laravel::hash::Password;
use laravel::inertia::{self, Inertia, Page, props};
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use crate::edition;
use crate::http::handlers::dashboard;
use crate::models::User;
use crate::services::sign_ups;

#[laravel::auth::page(login)]
pub async fn show_login() -> Page {
    inertia::render("Auth/Login", props! {})
}

#[laravel::input]
#[validate(anyone)]
pub struct Login {
    #[transform(lowercase)]
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    password: Password,
    #[serde(default)]
    remember: bool,
}

pub async fn login(auth: Auth<User>, form: Valid<Login>) -> laravel::Result<Redirect> {
    auth.attempt(&form.email, &form.password)
        .remember(form.remember)
        .await?;

    Ok(Redirect::intended(dashboard::show, ()))
}

pub async fn show_register() -> laravel::Result<Page> {
    let is_full = !sign_ups::have_room().await?;

    Ok(inertia::render(
        "Auth/Register",
        props! {
            is_full => is_full,
            edition => edition::sign_up_page(),
        },
    ))
}

#[laravel::input]
#[validate(anyone)]
pub struct Register {
    #[validate(required, max_length(100))]
    name: String,
    #[transform(lowercase)]
    #[validate(required, email, max_length(255), unique(User::email))]
    email: String,
    #[validate(required, password)]
    password: Password,
    /// What the check against robots gave the page.
    robot_check: Option<String>,
}

pub async fn register(
    auth: Auth<User>,
    verification: EmailVerification<User>,
    form: ValidRequest<Register>,
) -> laravel::Result<Redirect> {
    sign_ups::check(form.robot_check.as_deref(), form.request().ip()).await?;
    let user = sign_ups::create(&form.name, &form.email, &form.password).await?;
    auth.login(&user).await?;
    verification.send_link(&user).await?;

    Ok(Redirect::intended(dashboard::show, ()))
}

pub async fn logout(auth: Auth<User>, inertia: Inertia) -> laravel::Result<Redirect> {
    auth.logout().await?;
    inertia.clear_history();

    Ok(Redirect::to("/"))
}
