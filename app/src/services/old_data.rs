//! Removes what nobody needs any more and what may have personal data in it.

use laravel::db;
use laravel::time::{Timestamp, ToSpan};

use crate::edition;

/// Work of StacShip itself that failed, such as an email with its address and text.
pub const FAILED_WORK_DAYS: i64 = 30;

/// Returns how much was removed.
pub async fn prune() -> laravel::Result<u64> {
    let before = Timestamp::from(laravel::now() - (FAILED_WORK_DAYS * 24).hours());
    let failed = db::query!("DELETE FROM failed_jobs WHERE failed_at < {before}")
        .delete()
        .await?;

    Ok(failed + edition::prune().await?)
}
