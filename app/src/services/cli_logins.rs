//! Signs in the command line without giving it a password: it shows a code, and a person approves that code in the
//! dashboard.

use laravel::auth::PersonalAccessToken;
use laravel::db;
use laravel::model::create;
use laravel::str;
use laravel::time::ToSpan;

use super::api_keys::hash;
use super::audit;
use crate::errors::{ApiError, ErrorCode};
use crate::models::{CliLogin, User};

pub const MINUTES: i64 = 10;
/// How long the command line stays signed in.
pub const DAYS: i64 = 90;

/// Without vowels, so no words, and without letters that look like others.
const LETTERS: &str = "BCDFGHJKLMNPQRSTVWXZ";

/// Start a sign-in, and return it with the secret that finishes it.
pub async fn start(name: &str) -> laravel::Result<(CliLogin, String)> {
    CliLogin::query()
        .filter(CliLogin::expires_at.le(laravel::now()))
        .delete()
        .await?;

    let secret = str::random(40);
    let login = create!(CliLogin {
        name,
        code: format_code(&str::random(200).to_uppercase()),
        hash: hash(&secret),
        expires_at: laravel::now() + MINUTES.minutes(),
    })
    .await?;

    Ok((login, secret))
}

/// The sign-in that waits for a person with this code, however they typed it.
pub async fn waiting(code: &str) -> laravel::Result<Option<CliLogin>> {
    CliLogin::query()
        .filter(CliLogin::code.eq(format_code(&code.to_uppercase())))
        .filter(CliLogin::expires_at.gt(laravel::now()) & CliLogin::user_id.is_null())
        .first()
        .await
}

/// Let the command line act for `user`. Returns whether it was still waiting.
pub async fn approve(login: &CliLogin, user: &User) -> laravel::Result<bool> {
    db::transaction(async |_| {
        let approved = CliLogin::query()
            .filter(CliLogin::id.eq(login.id) & CliLogin::user_id.is_null())
            .update()
            .user_id(user.id)
            .await?;
        if approved == 1 {
            let summary = format!("Logged in the command line “{}”", login.name);
            audit::on_account(user.id, "account.command_line_added", summary).await?;
        }

        Ok(approved == 1)
    })
    .await
}

/// Sign out a command line of `user`.
pub async fn sign_out(user: &User, token: &PersonalAccessToken) -> laravel::Result<()> {
    db::transaction(async |_| {
        token.revoke().await?;
        let summary = format!("Logged out the command line “{}”", token.name);

        audit::on_account(user.id, "account.command_line_removed", summary).await
    })
    .await
}

/// The token of an approved sign-in, only once. `None` while nobody has decided yet.
pub async fn finish(secret: &str) -> laravel::Result<Option<String>> {
    let login = CliLogin::query()
        .filter(CliLogin::hash.eq(hash(secret)) & CliLogin::expires_at.gt(laravel::now()))
        .first()
        .await?
        .ok_or_else(over)?;
    let Some(user_id) = login.user_id else {
        return Ok(None);
    };
    let user = User::find_or_fail(user_id).await?;

    db::transaction(async |_| {
        // Two requests at once mustn't both get a token...
        if CliLogin::query().filter(CliLogin::id.eq(login.id)).delete().await? != 1 {
            return Err(over());
        }
        let token = PersonalAccessToken::create(&user, &login.name)
            .expires_in(DAYS.days())
            .await?;

        Ok(Some(token.plain_text().to_owned()))
    })
    .await
}

fn over() -> laravel::Error {
    ApiError::build(
        ErrorCode::LoginExpired,
        "This sign-in was denied, has expired or was already used.",
        "Run `stacship login` again.",
    )
}

/// Keep the first eight letters that can be in a code, as `BCDF-GHJK`.
fn format_code(text: &str) -> String {
    let letters: String = text
        .chars()
        .filter(|letter| LETTERS.contains(*letter))
        .take(8)
        .collect();
    let (first, second) = letters.split_at(letters.len().min(4));

    format!("{first}-{second}")
}
