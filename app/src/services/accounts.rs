//! What people do with their own account in a customer's app: sign up, sign in and out, and change it.
//!
//! No answer says whether an address has an account, and none takes longer because of it. What depends on that happens
//! in the job that sends the email.

use laravel::db::DatabaseError;
use serde::Serialize;

use super::auth_settings::AuthSettings;
use super::email_codes::{self, LIFETIME_MINUTES, Purpose};
use super::emails::{self, Reason};
use super::end_users::{self, EndUser, checked_email, open};
use super::project_connections::ProjectConnections;
use super::sessions::{Current, RECENT_MINUTES};
use super::sign_in_limits::{self, Origin};
use super::tokens::{self, SignedIn};
use super::{passwords, sessions};
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// What an app needs to act as a user.
#[derive(Debug, Serialize)]
pub struct Session {
    pub access_token: String,
    /// Seconds until the access token expires.
    pub expires_in: i64,
    pub refresh_token: String,
    pub user: EndUser,
}

/// The answer when an email may have been sent.
#[derive(Debug, Serialize)]
pub struct CodeSent {
    pub email: String,
    /// Seconds until the code expires.
    pub expires_in: u32,
}

/// Send a code to an address that wants an account. There is none until [`verify`], so nobody can take an address, or
/// choose a password for it, before its owner does.
pub async fn sign_up(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    email: &str,
) -> laravel::Result<CodeSent> {
    open(connections, project)?;
    if !AuthSettings::of(project).sign_up {
        return Err(closed());
    }

    send_code(project, origin, email, Reason::SignUp).await
}

/// Make the account of whoever got the code, and sign them in.
pub async fn verify(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    email: &str,
    code: &str,
    password: &str,
) -> laravel::Result<Session> {
    let (email, hash) = redeem(connections, project, origin, Purpose::SignUp, email, code, password).await?;
    let started = open(connections, project)?
        .run_for_sign_in(async |tx| {
            // Someone else can only be there when a secret key added them just now...
            let Some(user) = end_users::add(tx, &email, Some(&hash), None).await? else {
                return Ok(None);
            };
            let (signed_in, refresh_token) = sessions::start(tx, &user.id).await?;

            Ok(Some((signed_in, user, refresh_token)))
        })
        .await?;

    answer(project, started.ok_or_else(wrong_code)?).await
}

pub async fn sign_in(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    email: &str,
    password: &str,
) -> laravel::Result<Session> {
    let database = open(connections, project)?;
    let email = checked_email(email)?;
    sign_in_limits::try_password(project, origin, &email).await?;

    let found = database
        .run_for_sign_in(async |tx| {
            let hash = tx
                .query("SELECT password FROM auth.users WHERE lower(email) = $1")
                .bind(email.as_str())
                .scalar::<Option<String>>()
                .await?
                .flatten();

            Ok((hash, end_users::find_by_email(tx, &email).await?))
        })
        .await?;
    let (hash, user) = found;
    // Also without a user, so the answer takes as long...
    let right = passwords::verify(password, hash.as_deref()).await?;
    let (true, Some(user), Some(hash)) = (right, user, hash) else {
        return Err(refused());
    };
    if user.blocked {
        return Err(blocked());
    }
    let started = database
        .run_for_sign_in(async |tx| {
            // The password may have changed since, and the user can be blocked or gone...
            let same = tx
                .query("SELECT true FROM auth.users WHERE id = $1::uuid AND password = $2 AND blocked_at IS NULL FOR UPDATE")
                .bind(user.id.as_str())
                .bind(hash.as_str())
                .scalar::<bool>()
                .await?;
            if same.is_none() {
                return Ok(None);
            }

            sessions::start(tx, &user.id).await.map(Some)
        })
        .await?;
    let (signed_in, refresh_token) = started.ok_or_else(refused)?;
    sign_in_limits::succeeded(project, origin, &email).await?;

    answer(project, (signed_in, user, refresh_token)).await
}

/// Exchange a refresh token for new tokens.
pub async fn refresh(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    token: &str,
) -> laravel::Result<Session> {
    let database = open(connections, project)?;
    sign_in_limits::try_anything(project, origin).await?;
    let refreshed = database
        .run_for_sign_in(async |tx| sessions::refresh(tx, token).await)
        .await?;

    answer(
        project,
        refreshed.ok_or_else(|| tokens::refuse("This refresh token doesn't work any more.", "Sign in again."))?,
    )
    .await
}

/// Returns how many sessions ended. Signing out of one that's over is fine.
pub async fn sign_out(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    token: &str,
    everywhere: bool,
) -> laravel::Result<u64> {
    let database = open(connections, project)?;
    sign_in_limits::try_anything(project, origin).await?;

    database
        .run_for_sign_in(async |tx| sessions::sign_out(tx, token, everywhere).await)
        .await
}

/// Send a code for a new password, if there is an account.
pub async fn forgot_password(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    email: &str,
) -> laravel::Result<CodeSent> {
    open(connections, project)?;

    send_code(project, origin, email, Reason::ResetPassword).await
}

/// Set a new password for whoever got the code. Signs them in here and out everywhere else.
pub async fn reset_password(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    email: &str,
    code: &str,
    password: &str,
) -> laravel::Result<Session> {
    let (email, hash) = redeem(
        connections,
        project,
        origin,
        Purpose::ResetPassword,
        email,
        code,
        password,
    )
    .await?;
    let started = open(connections, project)?
        .run_for_sign_in(async |tx| {
            let Some(user) = end_users::find_by_email(tx, &email).await?.filter(|user| !user.blocked) else {
                return Ok(None);
            };
            set_password(tx, &user.id, &hash).await?;
            sessions::end_all(tx, &user.id, None).await?;
            let (signed_in, refresh_token) = sessions::start(tx, &user.id).await?;

            Ok(Some((signed_in, user, refresh_token)))
        })
        .await?;
    let started = started.ok_or_else(wrong_code)?;
    emails::tell(project, &email, Reason::PasswordChanged).await?;

    answer(project, started).await
}

pub async fn user(
    connections: &ProjectConnections,
    project: &Project,
    signed_in: &SignedIn,
) -> laravel::Result<EndUser> {
    open(connections, project)?
        .run_for_sign_in(async |tx| sessions::user(tx, signed_in).await)
        .await
        .map(|current| current.user)
}

/// Returns how many other sessions ended. Someone who only signed in with a provider so far has no current password.
pub async fn change_password(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    signed_in: &SignedIn,
    current: Option<&str>,
    new: &str,
) -> laravel::Result<u64> {
    passwords::check_length(new)?;
    let user = confirm(connections, project, origin, signed_in, current).await?;
    let hash = passwords::hash(new).await?;
    let ended = open(connections, project)?
        .run_for_sign_in(async |tx| {
            set_password(tx, &user.id, &hash).await?;
            sessions::end_all(tx, &user.id, Some(&signed_in.session_id)).await
        })
        .await?;
    emails::tell(project, &user.email, Reason::PasswordChanged).await?;

    Ok(ended)
}

/// Send a code to the address that the user wants instead of theirs.
pub async fn change_email(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    signed_in: &SignedIn,
    email: &str,
    password: Option<&str>,
) -> laravel::Result<CodeSent> {
    checked_email(email)?;
    let user = confirm(connections, project, origin, signed_in, password).await?;

    send_code(project, origin, email, Reason::ChangeEmail { user_id: user.id }).await
}

/// Use the new address that got the code.
pub async fn confirm_email(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    signed_in: &SignedIn,
    code: &str,
) -> laravel::Result<EndUser> {
    let database = open(connections, project)?;
    sign_in_limits::try_password(project, origin, &signed_in.user_id).await?;
    let changed = database
        .run_for_sign_in(async |tx| {
            let user = sessions::user(tx, signed_in).await?.user;
            let Some(email) = email_codes::redeem(tx, project, Purpose::ChangeEmail, &user.id, code).await? else {
                return Ok(None);
            };
            tx.query("UPDATE auth.users SET email = $2, updated_at = now() WHERE id = $1::uuid")
                .bind(user.id.as_str())
                .bind(email.as_str())
                .update()
                .await?;

            Ok(Some((user, email)))
        })
        .await
        .map_err(|error| if is_taken(&error) { wrong_code() } else { error })?;
    let (before, email) = changed.ok_or_else(wrong_code)?;
    sign_in_limits::succeeded(project, origin, &before.id).await?;
    emails::tell(project, &before.email, Reason::EmailChanged).await?;

    Ok(EndUser { email, ..before })
}

/// Delete the user's own account for good.
pub async fn delete(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    signed_in: &SignedIn,
    password: Option<&str>,
) -> laravel::Result<()> {
    let user = confirm(connections, project, origin, signed_in, password).await?;

    end_users::delete(connections, project, &user.id).await
}

async fn send_code(project: &Project, origin: Origin, email: &str, reason: Reason) -> laravel::Result<CodeSent> {
    let email = checked_email(email)?;
    sign_in_limits::send_email(project, origin, &email).await?;
    emails::queue(project, &email, reason).await?;

    Ok(CodeSent {
        email,
        expires_in: LIFETIME_MINUTES * 60,
    })
}

/// Use up a code that comes with a new password. Returns the address and the password's hash.
async fn redeem(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    purpose: Purpose,
    email: &str,
    code: &str,
    password: &str,
) -> laravel::Result<(String, String)> {
    let database = open(connections, project)?;
    let email = checked_email(email)?;
    // Before the code is used up, because the person can correct this...
    passwords::check_length(password)?;
    sign_in_limits::try_password(project, origin, &email).await?;
    let sent_to = database
        .run_for_sign_in(async |tx| email_codes::redeem(tx, project, purpose, &email, code).await)
        .await?;
    let Some(email) = sent_to else {
        return Err(wrong_code());
    };
    sign_in_limits::succeeded(project, origin, &email).await?;
    let hash = passwords::hash(password).await?;

    Ok((email, hash))
}

/// Check the password of someone who is signed in, before something that a stolen token mustn't be enough for. Someone
/// without one must have signed in just now.
pub(super) async fn confirm(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    signed_in: &SignedIn,
    password: Option<&str>,
) -> laravel::Result<EndUser> {
    let database = open(connections, project)?;
    sign_in_limits::try_password(project, origin, &signed_in.user_id).await?;
    let Current {
        user,
        password: hash,
        is_recent,
    } = database
        .run_for_sign_in(async |tx| sessions::user(tx, signed_in).await)
        .await?;
    if hash.is_none() {
        return if is_recent { Ok(user) } else { Err(too_long_ago()) };
    }
    if !passwords::verify(password.unwrap_or_default(), hash.as_deref()).await? {
        return Err(ApiError::build(
            ErrorCode::SignInFailed,
            "This isn't the user's current password.",
            "Ask for it again. Someone who forgot it gets a code with `POST /api/v1/auth/forgot-password`.",
        ));
    }
    sign_in_limits::succeeded(project, origin, &signed_in.user_id).await?;

    Ok(user)
}

async fn set_password(tx: &mut laravel::db::Transaction<'_>, id: &str, hash: &str) -> laravel::Result<()> {
    tx.query("UPDATE auth.users SET password = $2, updated_at = now() WHERE id = $1::uuid")
        .bind(id)
        .bind(hash)
        .update()
        .await?;

    Ok(())
}

pub(super) async fn answer(
    project: &Project,
    (signed_in, user, refresh_token): (SignedIn, EndUser, String),
) -> laravel::Result<Session> {
    Ok(Session {
        access_token: tokens::issue(project, &signed_in, &user.role).await?,
        expires_in: tokens::LIFETIME_MINUTES * 60,
        refresh_token,
        user,
    })
}

fn is_taken(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
        .is_some_and(|server| server.code.as_deref() == Some("23505"))
}

fn too_long_ago() -> laravel::Error {
    ApiError::build(
        ErrorCode::RecentSignInRequired,
        format!("This needs a sign-in from the last {RECENT_MINUTES} minutes, because the user has no password."),
        "Have them sign in with Google or Apple again, then repeat this with the new access token.",
    )
}

pub(super) fn closed() -> laravel::Error {
    ApiError::build(
        ErrorCode::PermissionDenied,
        "Nobody can sign up for this app themselves.",
        "A server adds people with `POST /api/v1/auth/users`. `sign_up` in `[auth]` of `stacship.toml` changes this.",
    )
}

pub(super) fn blocked() -> laravel::Error {
    ApiError::build(
        ErrorCode::PermissionDenied,
        "This user is blocked.",
        "Tell them to contact the people who run the app. A server unblocks them with `PATCH /api/v1/auth/users/{user}`.",
    )
}

fn refused() -> laravel::Error {
    ApiError::build(
        ErrorCode::SignInFailed,
        "The email address or the password is wrong.",
        "Ask for both again, or offer `POST /api/v1/auth/forgot-password`.",
    )
}

fn wrong_code() -> laravel::Error {
    ApiError::build(
        ErrorCode::CodeInvalid,
        "This code is wrong, was used already or has expired.",
        "Ask for the code of the latest email. After 5 wrong ones or 10 minutes, send another email.",
    )
}
