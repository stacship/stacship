//! Keys that let programs use a project. Only their hashes are stored.

use laravel::db;
use laravel::model::create;
use laravel::str;
use laravel::time::ToSpan;
use sha2::{Digest, Sha256};

use super::audit;
use crate::models::{ApiKey, KeyKind, Project, Scope};

/// About 238 bits of randomness, which is why a fast hash without a salt is enough.
const RANDOM_LENGTH: usize = 40;

/// Create a key and return it with its plain text, which can't be read again later.
pub async fn create(
    project: &Project,
    name: &str,
    kind: KeyKind,
    scopes: &[Scope],
    days: Option<i64>,
) -> laravel::Result<(ApiKey, String)> {
    let plain = format!("{}{}", kind.prefix(), str::random(RANDOM_LENGTH));
    let key = db::transaction(async |_| {
        let key = create!(ApiKey {
            project,
            name,
            kind,
            hash: hash(&plain),
            ending: &plain[plain.len() - 4..],
            scopes: scopes.to_vec(),
            expires_at: days.map(|days| laravel::now() + days.days()),
        })
        .await?;
        let scopes: Vec<_> = scopes.iter().map(|scope| scope.name()).collect();
        let summary = format!("Created the {} key “{name}” with {}", kind.name(), scopes.join(", "));
        audit::on_project(project.id, "key.created", summary).await?;

        Ok(key)
    })
    .await?;

    Ok((key, plain))
}

pub async fn revoke(key: ApiKey) -> laravel::Result<()> {
    db::transaction(async |_| {
        let summary = format!("Revoked the {} key “{}”", key.kind.name(), key.name);
        audit::on_project(key.project_id, "key.revoked", summary).await?;

        key.delete().await
    })
    .await
}

/// The key with this plain text, unless it was revoked or has expired.
pub async fn find(plain: &str) -> laravel::Result<Option<ApiKey>> {
    if ![KeyKind::Public, KeyKind::Secret]
        .iter()
        .any(|kind| plain.starts_with(kind.prefix()))
    {
        return Ok(None);
    }
    let now = laravel::now();
    let Some(key) = ApiKey::first_where(ApiKey::hash.eq(hash(plain))).await? else {
        return Ok(None);
    };
    if key
        .expires_at
        .is_some_and(|expires_at| expires_at <= now.clone().into())
    {
        return Ok(None);
    }

    // At most one write a minute, however busy the key is...
    let stale = (now.clone() - 1.minutes()).into();
    if key.last_used_at.is_none_or(|last_used_at| last_used_at <= stale) {
        ApiKey::query()
            .filter(ApiKey::id.eq(key.id))
            .update()
            .last_used_at(now)
            .await?;
    }

    Ok(Some(key))
}

pub(crate) fn hash(plain: &str) -> String {
    hex::encode(Sha256::digest(plain))
}
