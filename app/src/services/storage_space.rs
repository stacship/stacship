//! What each project keeps in the storage, and how much of its space that takes.
//!
//! This is in our own database, because a project can change its `storage.files`. The total is always the sum of the
//! project's [`StoredFile`]s: finished files, uploads that are going on, and content that will be removed soon.

use laravel::db;
use laravel::model::create;
use laravel::str::Uuid;
use laravel::time::{Timestamp, ToSpan};
use serde::Serialize;

use super::limits::{self, ALMOST, Used, larger_files};
use super::plans::{self, TeamPlan};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{Project, StoredFile};

/// How long an address for a file works.
pub const ADDRESS_MINUTES: i64 = 10;
/// How long reporting an upload may take: copying a large file, and saving it.
const FINISH_MINUTES: i64 = 15;
/// The slowest upload we wait for, in bytes a second.
const SLOWEST: i64 = 100_000;

/// How full a project's storage is, for the dashboard.
#[derive(Debug, PartialEq, Serialize)]
pub struct Space {
    pub used: String,
    /// Null when there is none.
    pub limit: Option<String>,
    pub almost_full: bool,
}

pub async fn of(project: &Project) -> laravel::Result<Space> {
    let Used { used, limit, percent } = Used::new(used(project.id).await?, plans::limits(project.id).await?.files);

    Ok(Space {
        used: in_words(used),
        limit: limit.map(in_words),
        almost_full: percent.is_some_and(|percent| percent >= ALMOST),
    })
}

/// In bytes.
pub async fn used(project_id: u64) -> laravel::Result<i64> {
    let used = db::query!("SELECT bytes FROM storage_totals WHERE project_id = {project_id}")
        .scalar::<i64>()
        .await?;

    Ok(used.unwrap_or_default())
}

/// How many files are in each bucket, and their size together. Without uploads that aren't done.
pub(super) async fn by_bucket(project_id: u64) -> laravel::Result<Vec<(String, i64, i64)>> {
    db::query!(
        "SELECT bucket, count(*) AS files, sum(size)::bigint AS size FROM stored_files
         WHERE project_id = {project_id} AND check_after IS NULL GROUP BY bucket"
    )
    .select()
    .await?
    .iter()
    .map(|row| Ok((row.try_get("bucket")?, row.try_get("files")?, row.try_get("size")?)))
    .collect()
}

/// Such as `1.2 MB`. Rounded down, so nothing looks full before it is.
#[must_use]
pub fn in_words(bytes: i64) -> String {
    let (unit, name) = match bytes {
        1_000_000_000.. => (1_000_000_000, "GB"),
        1_000_000.. => (1_000_000, "MB"),
        1000.. => (1000, "KB"),
        _ => return format!("{bytes} bytes"),
    };
    match (bytes / unit, bytes % unit * 10 / unit) {
        (whole, 0) => format!("{whole} {name}"),
        (whole, tenth) => format!("{whole}.{tenth} {name}"),
    }
}

/// An upload that someone asks for.
pub(super) struct NewUpload<'a> {
    pub path: &'a str,
    pub size: i64,
    pub file_type: &'a str,
    pub replaces: bool,
}

/// Keep space for an upload until it's done or was given up. Many at once can't take more than there is.
pub(super) async fn reserve(
    project_id: u64,
    bucket: &str,
    uploader: &str,
    upload: &NewUpload<'_>,
) -> laravel::Result<StoredFile> {
    let NewUpload {
        path,
        size,
        file_type,
        replaces,
    } = *upload;
    let (now, plan) = (laravel::now(), plans::of_project(project_id).await?);
    let limit = plan.limits.files;
    // The address only has to work when an upload starts, so a slow one can take longer...
    let until = now.clone() + ADDRESS_MINUTES.minutes() + (size / SLOWEST).seconds() + FINISH_MINUTES.minutes();

    db::transaction(async |_| {
        db::query!("INSERT INTO storage_totals (project_id, bytes) VALUES ({project_id}, 0) ON CONFLICT DO NOTHING")
            .insert()
            .await?;
        let fits = db::query!(
            "UPDATE storage_totals SET bytes = bytes + {size} WHERE project_id = {project_id} 
                 AND ({limit}::bigint IS NULL OR bytes + {size} <= {limit})"
        )
        .update()
        .await?;
        if fits == 0 {
            return Err(full(project_id, size, &plan).await?);
        }

        create!(StoredFile {
            project_id,
            bucket,
            path,
            size,
            r#type: file_type,
            uploader,
            replaces,
            check_after: Some(Timestamp::from(until)),
            created_at: now,
        })
        .await
    })
    .await
}

async fn full(project_id: u64, size: i64, plan: &TeamPlan) -> laravel::Result<laravel::Error> {
    let limit = plan.limits.files.unwrap_or_default();
    let free = (limit - used(project_id).await?).max(0);

    Ok(ApiError::build(
        ErrorCode::StorageFull,
        format!(
            "This file has {}, and the project has {} left of {}. Uploads that aren't done count, too.",
            in_words(size),
            in_words(free),
            in_words(limit)
        ),
        format!(
            "Delete files that aren't needed any more. Unfinished uploads are given up after a while.{}",
            larger_files(plan)
        ),
    ))
}

pub(super) async fn find(project_id: u64, id: Uuid) -> laravel::Result<Option<StoredFile>> {
    StoredFile::query()
        .filter(StoredFile::id.eq(id) & StoredFile::project_id.eq(project_id))
        .first()
        .await
}

/// The contents with these names that belong to the project.
pub(super) async fn find_all(project_id: u64, ids: Vec<Uuid>) -> laravel::Result<Vec<StoredFile>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }

    StoredFile::query()
        .filter(StoredFile::project_id.eq(project_id) & StoredFile::id.is_in(ids))
        .get()
        .await
}

/// Keep an upload that someone is reporting from being given up meanwhile. Returns whether it was still there.
pub(super) async fn hold(id: Uuid) -> laravel::Result<bool> {
    let now = laravel::now();
    let held = StoredFile::query()
        .filter(StoredFile::id.eq(id) & StoredFile::check_after.gt(Timestamp::from(now.clone())))
        .update()
        .check_after(Timestamp::from(now + FINISH_MINUTES.minutes()))
        .await?;

    Ok(held > 0)
}

/// The project uses this content now, instead of `replaced`.
pub(super) async fn settle(id: Uuid, replaced: Option<Uuid>) -> laravel::Result<()> {
    db::transaction(async |_| {
        StoredFile::query()
            .filter(StoredFile::id.eq(id))
            .update()
            .check_after(None::<Timestamp>)
            .await?;
        if let Some(replaced) = replaced {
            // Someone may just have got an address for it...
            check_after(&[replaced], ADDRESS_MINUTES).await?;
        }

        Ok(())
    })
    .await
}

/// Look in some minutes whether the project still uses these.
pub(super) async fn check_after(ids: &[Uuid], minutes: i64) -> laravel::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    StoredFile::query()
        .filter(StoredFile::id.is_in(ids.to_vec()))
        .update()
        .check_after(Timestamp::from(laravel::now() + minutes.minutes()))
        .await?;

    Ok(())
}

/// Look right away whether the project still uses these, because it says that they were deleted.
pub(super) async fn check_now(project_id: u64, ids: Vec<Uuid>) -> laravel::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    StoredFile::query()
        .filter(StoredFile::project_id.eq(project_id) & StoredFile::id.is_in(ids))
        .update()
        .check_after(Timestamp::from(laravel::now()))
        .await?;

    Ok(())
}

/// Give back the space of content that is gone.
pub(super) async fn release(file: &StoredFile) -> laravel::Result<()> {
    let project_id = file.project_id;
    db::transaction(async |_| {
        let gone = StoredFile::query().filter(StoredFile::id.eq(file.id)).delete().await?;
        // Someone else may have done it...
        if gone == 0 {
            return Ok(());
        }
        let size = file.size;
        db::query!("UPDATE storage_totals SET bytes = bytes - {size} WHERE project_id = {project_id}")
            .update()
            .await?;

        Ok(())
    })
    .await?;

    // So that the team hears about it when it fills up again...
    limits::warn([project_id]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_short_and_never_rounded_up() {
        for (bytes, words) in [
            (0, "0 bytes"),
            (999, "999 bytes"),
            (1000, "1 KB"),
            (1_250_000, "1.2 MB"),
            (999_999_999, "999.9 MB"),
            (1_000_000_000, "1 GB"),
        ] {
            assert_eq!(in_words(bytes), words);
        }
    }
}
