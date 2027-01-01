//! Signing in with Google and Apple, and adding them to an account.
//!
//! An app on a phone gets an ID token from Google or Apple itself. A website sends the browser there with our address
//! as the way back. The browser then brings a code to the website, which proves with a secret of its own that it began
//! this sign-in. Nothing changes before that, so nobody can finish what someone else began.

use aws_lc_rs::rand;
use laravel::db::Transaction;
use laravel::http::client::reqwest::Url;
use serde::Serialize;

use super::accounts::{self, Session};
use super::api_keys::hash;
use super::auth_settings::AuthSettings;
use super::email_codes::keyed_hash;
use super::emails::{self, Reason};
use super::end_users::{self, EndUser, open};
use super::identity_providers::{Identity, Nonce, Provider, hash_url_safe};
use super::project_connections::ProjectConnections;
use super::sessions;
use super::sign_in_limits::{self, Origin};
use super::tokens::SignedIn;
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

/// How long someone may take to sign in at the provider.
const START_MINUTES: i32 = 10;
/// How long the app has to use the code that the browser brings. It does that at once.
const CODE_SECONDS: i32 = 120;

/// How an app shows who someone is.
pub enum Proof<'a> {
    IdToken {
        provider: Provider,
        id_token: &'a str,
        nonce: Option<&'a str>,
    },
    /// From a sign-in in a browser, with the secret that only the app that began it has.
    Code { code: &'a str, verifier: &'a str },
}

/// Where to send the browser.
#[derive(Debug, Serialize)]
pub struct WebSignIn {
    pub url: String,
    /// Seconds until the person has to be back.
    pub expires_in: i32,
}

/// What a browser brought back from a provider.
#[derive(Debug, Default)]
pub struct Returned {
    pub state: Option<String>,
    pub code: Option<String>,
    pub error: Option<String>,
}

/// Begin a sign-in in a browser. `challenge` is the hash of the secret that the app keeps.
pub async fn start(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    provider: Provider,
    redirect_url: &str,
    challenge: &str,
) -> laravel::Result<WebSignIn> {
    let database = open(connections, project)?;
    sign_in_limits::try_anything(project, origin).await?;
    let settings = AuthSettings::of(project);
    if !settings.redirect_urls.iter().any(|url| url == redirect_url) {
        return Err(ApiError::build(
            ErrorCode::InvalidBody,
            "Nobody may be sent back to this `redirect_url`.",
            "Add exactly this address to `redirect_urls` in `[auth]` of `stacship.toml`, and deploy.",
        ));
    }
    if challenge.len() != 43 || !is_url_safe(challenge) {
        return Err(ApiError::build(
            ErrorCode::InvalidBody,
            "`code_challenge` isn't a SHA-256 hash in base64url.",
            "Make a random `code_verifier` with 43 to 128 letters and digits, keep it, and send its hash (PKCE, S256).",
        ));
    }

    let secret = random()?;
    // The reference tells which project's database to look in when the browser comes back...
    let state = format!("{}.{secret}", project.reference);
    let url = provider
        .authorize_url(project, &settings, &state, &nonce_of(&state)?)
        .await?;
    database
        .run_for_sign_in(async |tx| {
            tx.query("DELETE FROM auth.web_sign_ins WHERE expires_at < now()")
                .delete()
                .await?;
            save(tx, &secret, provider, redirect_url, challenge, None, START_MINUTES * 60).await
        })
        .await?;

    Ok(WebSignIn {
        url,
        expires_in: START_MINUTES * 60,
    })
}

/// Take what the browser brought from the provider. Returns where to send it next, or `None` when nobody waits for it.
///
/// It isn't known who this browser belongs to, so this only keeps what the provider said for the app that began.
pub async fn come_back(
    connections: &ProjectConnections,
    provider: Provider,
    returned: Returned,
) -> laravel::Result<Option<String>> {
    let Some((state, (reference, secret))) = returned
        .state
        .as_deref()
        .and_then(|state| state.split_once('.').map(|parts| (state, parts)))
    else {
        return Ok(None);
    };
    let Some(project) = Project::first_where(Project::reference.eq(reference)).await? else {
        return Ok(None);
    };
    let Ok(database) = open(connections, &project) else {
        return Ok(None);
    };
    let started = database
        .run_for_sign_in(async |tx| {
            let rows = tx
                .query(
                    "DELETE FROM auth.web_sign_ins WHERE key = $1 AND provider = $2 AND identity IS NULL
                         AND expires_at > now() RETURNING redirect_url, challenge",
                )
                .bind(hash(secret))
                .bind(provider.name())
                .select()
                .await?;

            match rows.first() {
                Some(row) => Ok(Some((
                    row.try_get::<String>("redirect_url")?,
                    row.try_get::<String>("challenge")?,
                ))),
                None => Ok(None),
            }
        })
        .await?;
    let Some((redirect_url, challenge)) = started else {
        return Ok(None);
    };

    // From here on the app gets every answer...
    let identity = match (&returned.code, &returned.error) {
        (Some(code), None) => ask(&project, provider, code, &nonce_of(state)?).await,
        (_, Some(error)) if error == "access_denied" || error == "user_cancelled_authorize" => {
            Err(("access_denied".into(), "The person didn't go on.".into()))
        }
        (_, error) => Err((
            "sign_in_failed".into(),
            format!(
                "{} answered: {}",
                provider.title(),
                error
                    .as_deref()
                    .unwrap_or("nothing")
                    .chars()
                    .filter(|letter| !letter.is_control())
                    .take(100)
                    .collect::<String>()
            ),
        )),
    };
    let identity = match identity {
        Ok(identity) => identity,
        Err((error, description)) => {
            tracing::info!(
                project = project.reference,
                provider = provider.name(),
                error,
                description,
                "sign-in failed"
            );
            let answer = [("error", error.as_str()), ("error_description", &description)];
            return with_query(&redirect_url, &answer).map(Some);
        }
    };
    let code = random()?;
    database
        .run_for_sign_in(async |tx| {
            let identity = serde_json::to_string(&identity)?;
            save(
                tx,
                &code,
                provider,
                &redirect_url,
                &challenge,
                Some(identity),
                CODE_SECONDS,
            )
            .await
        })
        .await?;

    with_query(&redirect_url, &[("code", &code)]).map(Some)
}

/// Who the provider says it is, or an error for the app with its code and a description.
async fn ask(project: &Project, provider: Provider, code: &str, nonce: &str) -> Result<Identity, (String, String)> {
    let settings = AuthSettings::of(project);
    let result = async {
        match provider.exchange(project, &settings, code).await? {
            Ok(id_token) => provider
                .identify(&settings, &id_token, Nonce::Ours(nonce))
                .await
                .map(Ok),
            Err(reason) => Ok(Err(("sign_in_failed".to_owned(), reason))),
        }
    };

    result.await.unwrap_or_else(|error| {
        Err(match error.downcast_ref::<ApiError>() {
            Some(known) => (
                serde_json::to_value(known.code)
                    .ok()
                    .and_then(|code| code.as_str().map(Into::into))
                    .unwrap_or_default(),
                known.message.to_string(),
            ),
            None => {
                tracing::error!(project = project.reference, "sign-in with a provider failed: {error:#}");
                ("server_error".into(), "This is a problem in StacShip.".into())
            }
        })
    })
}

/// Sign someone in, with a new account if they have none.
pub async fn sign_in(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    proof: Proof<'_>,
) -> laravel::Result<Session> {
    let database = open(connections, project)?;
    sign_in_limits::try_anything(project, origin).await?;
    let settings = AuthSettings::of(project);
    let (provider, identity) = prove(connections, project, &settings, proof).await?;
    let (started, added) = database
        .run_for_sign_in(async |tx| {
            let (user, added) = account(tx, &settings, provider, &identity).await?;
            if user.blocked {
                return Err(accounts::blocked());
            }
            let (signed_in, refresh_token) = sessions::start(tx, &user.id).await?;

            Ok(((signed_in, user, refresh_token), added))
        })
        .await?;
    if added {
        emails::tell(project, &started.1.email, Reason::ProviderAdded { provider }).await?;
    }

    accounts::answer(project, started).await
}

/// Let the signed-in user sign in with a provider as well, whatever address they have there.
pub async fn add(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    signed_in: &SignedIn,
    password: Option<&str>,
    proof: Proof<'_>,
) -> laravel::Result<EndUser> {
    let user = accounts::confirm(connections, project, origin, signed_in, password).await?;
    let settings = AuthSettings::of(project);
    let (provider, identity) = prove(connections, project, &settings, proof).await?;
    let (user, added) = open(connections, project)?
        .run_for_sign_in(async |tx| {
            let owner = owner_of(tx, provider, &identity).await?;
            if owner.as_ref().is_some_and(|owner| owner.id == user.id) {
                return Ok((user, false));
            }
            if owner.is_some() || !attach(tx, provider, &identity, &user.id).await? {
                return Err(taken(provider));
            }

            Ok((end_users::by_id(tx, &user.id).await?.unwrap_or(user), true))
        })
        .await?;
    if added {
        emails::tell(project, &user.email, Reason::ProviderAdded { provider }).await?;
    }

    Ok(user)
}

/// Stop signing in with a provider.
pub async fn remove(
    connections: &ProjectConnections,
    project: &Project,
    origin: Origin,
    signed_in: &SignedIn,
    password: Option<&str>,
    provider: Provider,
) -> laravel::Result<EndUser> {
    let user = accounts::confirm(connections, project, origin, signed_in, password).await?;
    let name = provider.name();
    if !user.providers.iter().any(|known| known == name) {
        return Err(ApiError::build(
            ErrorCode::NotFound,
            format!("This user doesn't sign in with {}.", provider.title()),
            "`providers` of the user has those that they use.",
        ));
    }

    open(connections, project)?
        .run_for_sign_in(async |tx| {
            // Locked, so two requests can't each remove one of the last two...
            tx.query("SELECT id::text FROM auth.users WHERE id = $1::uuid FOR UPDATE")
                .bind(user.id.as_str())
                .scalar::<String>()
                .await?;
            tx.query("DELETE FROM auth.identities WHERE user_id = $1::uuid AND provider = $2")
                .bind(user.id.as_str())
                .bind(name)
                .delete()
                .await?;
            let user = end_users::by_id(tx, &user.id).await?.unwrap_or(user);
            if !user.has_password && user.providers.is_empty() {
                return Err(ApiError::build(
                    ErrorCode::PermissionDenied,
                    "This is the only way the user can sign in.",
                    "Set a password first, with `POST /api/v1/auth/user/password`.",
                ));
            }

            Ok(user)
        })
        .await
}

/// Check what an app sent. A code works once, also when this fails.
async fn prove(
    connections: &ProjectConnections,
    project: &Project,
    settings: &AuthSettings,
    proof: Proof<'_>,
) -> laravel::Result<(Provider, Identity)> {
    let (code, verifier) = match proof {
        Proof::IdToken {
            provider,
            id_token,
            nonce,
        } => {
            let identity = provider.identify(settings, id_token, Nonce::App(nonce)).await?;
            return Ok((provider, identity));
        }
        Proof::Code { code, verifier } => (code, verifier),
    };
    let found = open(connections, project)?
        .run_for_sign_in(async |tx| {
            let rows = tx
                .query(
                    "DELETE FROM auth.web_sign_ins WHERE key = $1 AND identity IS NOT NULL AND expires_at > now()
                     RETURNING provider, challenge, identity",
                )
                .bind(hash(code))
                .select()
                .await?;

            match rows.first() {
                Some(row) => Ok(Some((
                    row.try_get::<String>("provider")?,
                    row.try_get::<String>("challenge")?,
                    row.try_get::<String>("identity")?,
                ))),
                None => Ok(None),
            }
        })
        .await?;
    let fits = (43..=128).contains(&verifier.len()) && is_verifier(verifier);
    let found = found.filter(|(_, challenge, _)| fits && hash_url_safe(verifier) == *challenge);
    let Some((provider, _, identity)) = found else {
        return Err(ApiError::build(
            ErrorCode::CodeInvalid,
            "This code is wrong, was used already or has expired, or the `code_verifier` doesn't belong to it.",
            "Begin again with `POST /api/v1/auth/sign-in/web`, and use the code at once, with the verifier from that time.",
        ));
    };
    let provider = Provider::from_name(&provider).ok_or_else(|| laravel::Error::msg("the provider is unknown"))?;

    Ok((provider, serde_json::from_str(&identity)?))
}

/// The user this identity belongs to, and whether it was just added to an account that was there before.
async fn account(
    tx: &mut Transaction<'_>,
    settings: &AuthSettings,
    provider: Provider,
    identity: &Identity,
) -> laravel::Result<(EndUser, bool)> {
    // Once more when another request made the account at the same moment...
    for _ in 0..2 {
        if let Some(user) = owner_of(tx, provider, identity).await? {
            return Ok((user, false));
        }
        let Some(email) = &identity.email else {
            return Err(ApiError::build(
                ErrorCode::SignInFailed,
                format!(
                    "{} didn't say which email address is surely this person's.",
                    provider.title()
                ),
                "Ask the provider for the `email` scope. Someone with an unconfirmed address confirms it there first.",
            ));
        };
        let (user, is_new) = match end_users::find_by_email(tx, email).await? {
            // It was theirs once, but may be someone else's now...
            Some(_) if !identity.is_current => {
                return Err(ApiError::build(
                    ErrorCode::AlreadyExists,
                    format!(
                        "There is an account with this address already, and {} can't say for sure that it's the same person.",
                        provider.title()
                    ),
                    "Have them sign in with their password or a code by email, then add the provider with \
                     `POST /api/v1/auth/user/providers`.",
                ));
            }
            Some(user) => (user, false),
            None if !settings.sign_up => return Err(accounts::closed()),
            None => match end_users::add(tx, email, None, None).await? {
                Some(user) => (user, true),
                None => continue,
            },
        };
        if attach(tx, provider, identity, &user.id).await? {
            let user = end_users::by_id(tx, &user.id).await?.unwrap_or(user);
            return Ok((user, !is_new));
        }
    }

    Err(taken(provider))
}

async fn owner_of(
    tx: &mut Transaction<'_>,
    provider: Provider,
    identity: &Identity,
) -> laravel::Result<Option<EndUser>> {
    end_users::by_identity(tx, provider.name(), &identity.subject).await
}

/// Returns whether it was added. It isn't when it belongs to someone, or the user has another one.
async fn attach(
    tx: &mut Transaction<'_>,
    provider: Provider,
    identity: &Identity,
    user_id: &str,
) -> laravel::Result<bool> {
    let added = tx
        .query(
            "INSERT INTO auth.identities (provider, subject, user_id) VALUES ($1, $2, $3::uuid) ON CONFLICT DO NOTHING",
        )
        .bind(provider.name())
        .bind(identity.subject.as_str())
        .bind(user_id)
        .insert()
        .await?
        .rows_affected();

    Ok(added == 1)
}

async fn save(
    tx: &mut Transaction<'_>,
    secret: &str,
    provider: Provider,
    redirect_url: &str,
    challenge: &str,
    identity: Option<String>,
    seconds: i32,
) -> laravel::Result<()> {
    tx.query(
        "INSERT INTO auth.web_sign_ins (key, provider, redirect_url, challenge, identity, expires_at)
         VALUES ($1, $2, $3, $4, $5, now() + make_interval(secs => $6))",
    )
    .bind(hash(secret))
    .bind(provider.name())
    .bind(redirect_url)
    .bind(challenge)
    .bind(identity)
    .bind(f64::from(seconds))
    .insert()
    .await?;

    Ok(())
}

fn taken(provider: Provider) -> laravel::Error {
    ApiError::build(
        ErrorCode::AlreadyExists,
        format!(
            "This {0} account belongs to another user, or the user has another {0} account already.",
            provider.title()
        ),
        "Remove the other one first, with `DELETE /api/v1/auth/user/providers/{provider}`.",
    )
}

/// What the provider has to put into the token for this sign-in.
fn nonce_of(state: &str) -> laravel::Result<String> {
    keyed_hash(&format!("sign-in nonce|{state}"))
}

fn random() -> laravel::Result<String> {
    let mut bytes = [0; 32];
    rand::fill(&mut bytes)?;

    Ok(hex::encode(bytes))
}

fn is_url_safe(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn is_verifier(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte))
}

fn with_query(url: &str, pairs: &[(&str, &str)]) -> laravel::Result<String> {
    let mut url = Url::parse(url)?;
    url.query_pairs_mut().extend_pairs(pairs);

    Ok(url.into())
}
