//! The six digits in an email that prove who reads it.
//!
//! Only a hash is saved, made with a key that isn't in the database. Without that key, trying all million codes would
//! find the right one at once.

use aws_lc_rs::{hmac, rand};
use laravel::config::app::App;
use laravel::db::Transaction;

use crate::models::Project;

pub const LIFETIME_MINUTES: u32 = 10;
/// Whoever guesses gets 5 of a million codes right once in 200,000 emails, and there are 5 emails an hour.
const MAX_TRIES: i32 = 5;

/// What a code allows. The subject is the address, or the user who wants another address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Purpose {
    SignUp,
    ResetPassword,
    ChangeEmail,
}

impl Purpose {
    fn name(self) -> &'static str {
        match self {
            Self::SignUp => "sign_up",
            Self::ResetPassword => "reset_password",
            Self::ChangeEmail => "change_email",
        }
    }
}

/// Make a code to send to `email`. It replaces the last one for the same purpose.
pub(super) async fn make(
    tx: &mut Transaction<'_>,
    project: &Project,
    purpose: Purpose,
    subject: &str,
    email: &str,
) -> laravel::Result<String> {
    let code = random()?;
    tx.query("DELETE FROM auth.codes WHERE expires_at < now()")
        .delete()
        .await?;
    tx.query(
        "INSERT INTO auth.codes (purpose, subject, email, code, expires_at)
         VALUES ($1, $2, $3, $4, now() + make_interval(mins => $5))
         ON CONFLICT (purpose, subject) DO UPDATE
             SET email = excluded.email, code = excluded.code, expires_at = excluded.expires_at, tries = 0",
    )
    .bind(purpose.name())
    .bind(subject)
    .bind(email)
    .bind(hash(project, purpose, subject, &code)?)
    .bind(i32::try_from(LIFETIME_MINUTES)?)
    .insert()
    .await?;

    Ok(code)
}

/// The address that `code` was sent to, if it's right. It works once, and a wrong one counts as a try.
///
/// The transaction must be saved either way, or guessing would be free.
pub(super) async fn redeem(
    tx: &mut Transaction<'_>,
    project: &Project,
    purpose: Purpose,
    subject: &str,
    code: &str,
) -> laravel::Result<Option<String>> {
    // Locks the row, so tries made at the same moment are counted one by one...
    let rows = tx
        .query(
            "UPDATE auth.codes SET tries = tries + 1
             WHERE purpose = $1 AND subject = $2 AND tries < $3 AND expires_at > now()
             RETURNING code, email",
        )
        .bind(purpose.name())
        .bind(subject)
        .bind(MAX_TRIES)
        .select()
        .await?;
    let expected = hash(project, purpose, subject, code.trim())?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let saved: String = row.try_get("code")?;
    if aws_lc_rs::constant_time::verify_slices_are_equal(saved.as_bytes(), expected.as_bytes()).is_err() {
        return Ok(None);
    }
    tx.query("DELETE FROM auth.codes WHERE purpose = $1 AND subject = $2")
        .bind(purpose.name())
        .bind(subject)
        .delete()
        .await?;

    Ok(Some(row.try_get("email")?))
}

fn hash(project: &Project, purpose: Purpose, subject: &str, code: &str) -> laravel::Result<String> {
    keyed_hash(&format!(
        "email code|{}|{}|{subject}|{code}",
        project.reference,
        purpose.name()
    ))
}

/// A hash that only this server can make.
pub(super) fn keyed_hash(text: &str) -> laravel::Result<String> {
    let config = laravel::config();
    let Some(key) = &config.section::<App>().key else {
        return Err(laravel::Error::msg("APP_KEY isn't set"));
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());

    Ok(hex::encode(hmac::sign(&key, text.as_bytes())))
}

fn random() -> laravel::Result<String> {
    // The numbers above this would make some codes more likely than others...
    const FAIR: u32 = u32::MAX - u32::MAX % 1_000_000;
    loop {
        let mut bytes = [0; 4];
        rand::fill(&mut bytes)?;
        let number = u32::from_le_bytes(bytes);
        if number < FAIR {
            return Ok(format!("{:06}", number % 1_000_000));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_have_six_digits() {
        let codes: Vec<String> = (0..200).map(|_| random().unwrap()).collect();
        assert!(
            codes
                .iter()
                .all(|code| code.len() == 6 && code.bytes().all(|digit| digit.is_ascii_digit()))
        );
        assert!(codes.iter().any(|code| code.starts_with('0')));
        assert!(codes.iter().any(|code| code.starts_with('9')));
    }
}
