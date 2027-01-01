//! The keys that sign the access tokens of a project's users. Each project has its own.
//!
//! The newest key that may sign already does. When another takes over, the old one is still accepted until its last
//! token has expired.

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use jsonwebtoken::jwk::{AlgorithmParameters, Jwk};
use jsonwebtoken::{Algorithm, EncodingKey};
use laravel::db;
use laravel::model::create;
use laravel::str;
use laravel::time::{Timestamp, ToSpan};

use super::{audit, tokens};
use crate::models::{PublicKey, SigningKey};

/// How long others may keep the public keys before they ask again.
pub const CACHED_MINUTES: i64 = 10;
/// How long a new key is public before it signs.
const PUBLISHED_MINUTES: i64 = 60;

/// Give a project its first key, unless it has one.
pub async fn ensure(project_id: u64) -> laravel::Result<()> {
    db::transaction(async |_| {
        lock(project_id).await?;
        if keys(project_id).await?.is_empty() {
            generate(project_id, laravel::now().into()).await?;
        }

        Ok(())
    })
    .await
}

/// Replace the key that signs. Returns when the new one starts.
///
/// With `at_once`, tokens that the old key signed stop working now. That's for a key that someone else may know.
pub async fn rotate(project_id: u64, at_once: bool) -> laravel::Result<Timestamp> {
    db::transaction(async |_| {
        lock(project_id).await?;
        let now = Timestamp::from(laravel::now());
        if at_once {
            remove_all(project_id).await?;
            generate(project_id, now).await?;
            let summary = "Replaced the key that signs users' tokens, at once";
            audit::on_project(project_id, "signing_key.replaced", summary).await?;

            return Ok(now);
        }
        // One that's waiting already does the same...
        if let Some(next) = keys(project_id).await?.first().filter(|key| key.signs_from > now) {
            return Ok(next.signs_from);
        }
        let start = Timestamp::from(laravel::now() + PUBLISHED_MINUTES.minutes());
        generate(project_id, start).await?;
        let summary = "Replaced the key that signs users' tokens";
        audit::on_project(project_id, "signing_key.replaced", summary).await?;

        Ok(start)
    })
    .await
}

/// The key that signs now.
pub(super) async fn signer(project_id: u64) -> laravel::Result<SigningKey> {
    let now = Timestamp::from(laravel::now());

    SigningKey::query()
        .filter(SigningKey::project_id.eq(project_id) & SigningKey::signs_from.le(now))
        .order_by(SigningKey::signs_from.desc())
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("the project has no signing key"))
}

/// The keys that others may meet in a token, by name, with the next one first.
pub async fn public(project_id: u64) -> laravel::Result<Vec<(String, PublicKey)>> {
    let keys = keys(project_id).await?;
    let count = keys.len() - expired(&keys);

    Ok(keys
        .into_iter()
        .take(count)
        .map(|key| (key.name, key.public_key.0))
        .collect())
}

/// Remove keys whose last token has expired. Returns how many.
pub async fn prune() -> laravel::Result<u64> {
    let mut removed = 0;
    let projects = db::query!("SELECT project_id FROM signing_keys GROUP BY project_id HAVING count(*) > 1")
        .select()
        .await?;
    for row in &projects {
        let mut keys = keys(row.try_get("project_id")?).await?;
        let old = keys.split_off(keys.len() - expired(&keys));
        for key in old {
            removed += SigningKey::query().filter(SigningKey::id.eq(key.id)).delete().await?;
        }
    }

    Ok(removed)
}

pub async fn remove_all(project_id: u64) -> laravel::Result<()> {
    SigningKey::query()
        .filter(SigningKey::project_id.eq(project_id))
        .delete()
        .await?;

    Ok(())
}

/// One change at a time for each project.
async fn lock(project_id: u64) -> laravel::Result<()> {
    db::query!("SELECT id FROM projects WHERE id = {project_id} FOR NO KEY UPDATE")
        .scalar::<u64>()
        .await?;

    Ok(())
}

/// The newest first. There are rarely more than two.
async fn keys(project_id: u64) -> laravel::Result<Vec<SigningKey>> {
    SigningKey::query()
        .filter(SigningKey::project_id.eq(project_id))
        .order_by(SigningKey::signs_from.desc())
        .get()
        .await
}

/// How many of the keys, from the end of the list, can't have a valid token any more.
fn expired(keys: &[SigningKey]) -> usize {
    // A minute more, for servers whose clocks differ...
    let last_token = Timestamp::from(laravel::now() - (tokens::LIFETIME_MINUTES + 1).minutes());
    let replaced = keys.iter().position(|key| key.signs_from <= last_token);

    // Everything after the first key that has signed for longer than a token lasts...
    replaced.map_or(0, |index| keys.len() - index - 1)
}

async fn generate(project_id: u64, signs_from: Timestamp) -> laravel::Result<()> {
    let failed = |_| laravel::Error::msg("the signing key couldn't be made");
    let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).map_err(failed)?;
    let private = pair.to_pkcs8v1().map_err(failed)?;
    let public = Jwk::from_encoding_key(&EncodingKey::from_ec_der(private.as_ref()), Algorithm::ES256)?;
    let AlgorithmParameters::EllipticCurve(point) = public.algorithm else {
        return Err(laravel::Error::msg("the signing key has the wrong type"));
    };
    let public_key = PublicKey {
        kty: "EC".into(),
        crv: "P-256".into(),
        x: point.x,
        y: point.y,
    };
    create!(SigningKey {
        project_id,
        name: str::random(20),
        private_key: hex::encode(private.as_ref()),
        public_key,
        signs_from,
    })
    .await?;

    Ok(())
}
