//! Sessions of customers' users: from signing in until signing out, or 60 days without use.
//!
//! An app keeps a session with its refresh token, which changes with each use. When an old one comes back, someone else
//! has a copy, and the session ends for both.

use aws_lc_rs::rand;
use laravel::db::Transaction;

use super::api_keys::hash;
use super::email_codes::keyed_hash;
use super::end_users::{EndUser, USER, is_id};
use super::tokens::{self, SignedIn};

pub const LIFETIME_DAYS: i32 = 60;
/// How long the token before still works. Two tabs can refresh at once, and an answer can get lost.
pub const GRACE_SECONDS: i32 = 60;

/// How long ago someone without a password may have signed in to change their account.
pub const RECENT_MINUTES: i32 = 10;

const PREFIX: &str = "stacship_refresh_";

/// A refresh token's session, and what proves it. Only a hash of the proof is saved.
struct RefreshToken {
    session_id: String,
    proof: String,
}

impl RefreshToken {
    fn parse(token: &str) -> Option<Self> {
        let (session_id, proof) = token.trim().strip_prefix(PREFIX)?.split_once('_')?;

        (is_id(session_id) && proof.len() == 64).then(|| Self {
            session_id: session_id.into(),
            proof: proof.into(),
        })
    }

    /// The token that replaces this one. Always the same, so tabs that refresh at once all get it, although only its
    /// hash is saved. Only this server can work it out.
    fn next(&self) -> laravel::Result<Self> {
        Ok(Self {
            session_id: self.session_id.clone(),
            proof: keyed_hash(&format!("refresh token|{}|{}", self.session_id, self.proof))?,
        })
    }

    fn text(&self) -> String {
        format!("{PREFIX}{}_{}", self.session_id, self.proof)
    }
}

/// Start a session for a user who just proved who they are. Returns its refresh token, too.
pub(super) async fn start(tx: &mut Transaction<'_>, user_id: &str) -> laravel::Result<(SignedIn, String)> {
    tx.query("DELETE FROM auth.sessions WHERE expires_at < now()")
        .delete()
        .await?;
    let mut proof = [0; 32];
    rand::fill(&mut proof)?;
    let proof = hex::encode(proof);
    let session_id = tx
        .query(
            "INSERT INTO auth.sessions (user_id, token, expires_at)
             VALUES ($1::uuid, $2, now() + make_interval(days => $3)) RETURNING id::text",
        )
        .bind(user_id)
        .bind(hash(&proof))
        .bind(LIFETIME_DAYS)
        .scalar::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("the session wasn't saved"))?;
    let token = RefreshToken { session_id, proof };

    Ok((
        SignedIn {
            user_id: user_id.into(),
            session_id: token.session_id.clone(),
        },
        token.text(),
    ))
}

/// Exchange a refresh token. The transaction must be saved also when the answer is `None`, because that can have ended
/// the session.
pub(super) async fn refresh(
    tx: &mut Transaction<'_>,
    token: &str,
) -> laravel::Result<Option<(SignedIn, EndUser, String)>> {
    let Some(token) = RefreshToken::parse(token) else {
        return Ok(None);
    };
    // Locks the session, so of two requests with the same token the second sees what the first did...
    let rows = tx
        .query(laravel::db::AssertSqlSafe(format!(
            "SELECT s.token, s.previous_token, s.refreshed_at > now() - make_interval(secs => $2) AS recent, {USER} AS found
             FROM auth.sessions s JOIN auth.users u ON u.id = s.user_id
             WHERE s.id = $1::uuid AND s.expires_at > now() AND u.blocked_at IS NULL FOR UPDATE OF s"
        )))
        .bind(token.session_id.as_str())
        .bind(f64::from(GRACE_SECONDS))
        .select()
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let (current, previous): (Option<String>, Option<String>) = (row.try_get("token")?, row.try_get("previous_token")?);
    let (given, next) = (Some(hash(&token.proof)), token.next()?);
    let next_hash = Some(hash(&next.proof));

    if given == current {
        tx.query(
            "UPDATE auth.sessions SET token = $2, previous_token = $3, refreshed_at = now(),
                 expires_at = now() + make_interval(days => $4) WHERE id = $1::uuid",
        )
        .bind(token.session_id.as_str())
        .bind(next_hash)
        .bind(given)
        .bind(LIFETIME_DAYS)
        .update()
        .await?;
    } else if given != previous || next_hash != current || !row.try_get::<bool>("recent")? {
        end(tx, &token.session_id).await?;
        return Ok(None);
    }
    let user = EndUser::parse(&row.try_get::<String>("found")?)?;
    let signed_in = SignedIn {
        user_id: user.id.clone(),
        session_id: token.session_id,
    };

    Ok(Some((signed_in, user, next.text())))
}

/// End the session of a refresh token, or all sessions of its user. Returns how many ended.
pub(super) async fn sign_out(tx: &mut Transaction<'_>, token: &str, everywhere: bool) -> laravel::Result<u64> {
    let Some(token) = RefreshToken::parse(token) else {
        return Ok(0);
    };
    // Like refreshing: whoever has an old token may only end this session...
    let user_id = tx
        .query(
            "SELECT user_id::text FROM auth.sessions
             WHERE id = $1::uuid AND (token = $2 OR previous_token = $2 AND refreshed_at > now() - make_interval(secs => $3))",
        )
        .bind(token.session_id.as_str())
        .bind(hash(&token.proof))
        .bind(f64::from(GRACE_SECONDS))
        .scalar::<String>()
        .await?;

    match user_id {
        Some(user_id) if everywhere => end_all(tx, &user_id, None).await,
        _ => end(tx, &token.session_id).await,
    }
}

async fn end(tx: &mut Transaction<'_>, session_id: &str) -> laravel::Result<u64> {
    tx.query("DELETE FROM auth.sessions WHERE id = $1::uuid")
        .bind(session_id)
        .delete()
        .await
}

/// End the user's sessions, except for the one that asks.
pub(super) async fn end_all(tx: &mut Transaction<'_>, user_id: &str, except: Option<&str>) -> laravel::Result<u64> {
    tx.query("DELETE FROM auth.sessions WHERE user_id = $1::uuid AND id IS DISTINCT FROM $2::uuid")
        .bind(user_id)
        .bind(except)
        .delete()
        .await
}

/// Who a session belongs to.
pub(super) struct Current {
    pub user: EndUser,
    /// The hash of their password.
    pub password: Option<String>,
    /// Whether they signed in just now. Refreshing doesn't count.
    pub is_recent: bool,
}

/// The user of a checked token, if the session still lasts.
pub(super) async fn user(tx: &mut Transaction<'_>, signed_in: &SignedIn) -> laravel::Result<Current> {
    let rows = tx
        .query(laravel::db::AssertSqlSafe(format!(
            "SELECT {USER} AS found, u.password, s.created_at > now() - make_interval(mins => $3) AS recent FROM auth.sessions s JOIN auth.users u ON u.id = s.user_id
             WHERE s.id = $1::uuid AND s.user_id = $2::uuid AND s.expires_at > now() AND u.blocked_at IS NULL"
        )))
        .bind(signed_in.session_id.as_str())
        .bind(signed_in.user_id.as_str())
        .bind(RECENT_MINUTES)
        .select()
        .await?;
    let Some(row) = rows.first() else {
        return Err(tokens::signed_out());
    };

    Ok(Current {
        user: EndUser::parse(&row.try_get::<String>("found")?)?,
        password: row.try_get("password")?,
        is_recent: row.try_get("recent")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_refresh_tokens_are_read() {
        let id = "6f1c9d0e-3b52-4c1a-9a57-2f0f3f5f8b11";
        let proof = "a".repeat(64);
        let good = format!("{PREFIX}{id}_{proof}");
        assert_eq!(RefreshToken::parse(&good).unwrap().text(), good);
        for wrong in [
            "",
            PREFIX,
            id,
            &format!("{PREFIX}{id}"),
            &format!("{PREFIX}{id}_short"),
            &format!("{PREFIX}'; DROP TABLE x_{proof}"),
            &format!("{id}_{proof}"),
        ] {
            assert!(RefreshToken::parse(wrong).is_none(), "{wrong}");
        }
    }
}
