//! Removes content that no project uses: uploads that nobody finished, versions that were replaced, and what a project's
//! own SQL deleted, which `row_changes` says.
//!
//! [`StoredFile::check_after`] says when to look. Only the project's `storage.files` says whether something is used.

use std::collections::{BTreeMap, HashMap, HashSet};

use laravel::container::Inject;
use laravel::str::Uuid;
use laravel::time::{Timestamp, ToSpan};

use super::file_storage::{self, Folder, Place};
use super::project_connections::ProjectConnections;
use super::project_database::Caller;
use super::{files, storage_space};
use crate::jobs::RemoveLateUploads;
use crate::models::{Project, ProjectStatus, StoredFile};

/// How many files one round looks at, and how many a project is asked about at once.
const BATCH: u64 = 1000;
const SOME: u64 = 100;
/// When to look again after a project or the storage didn't answer.
const AGAIN_MINUTES: i64 = 30;
/// Longer than the slowest upload that an address was given for.
const LATE_HOURS: i64 = 24;

/// Remove content now that its file was deleted.
pub(super) async fn discard(project: &Project, version: Uuid) -> laravel::Result<()> {
    storage_space::check_after(&[version], 0).await?;
    if let Some(stored) = storage_space::find(project.id, version).await? {
        remove(&Folder::of(&project.reference).await?, &stored).await?;
    }

    Ok(())
}

async fn remove(folder: &Folder, stored: &StoredFile) -> laravel::Result<()> {
    folder.remove(Place::Upload, stored.id).await?;
    folder.remove(Place::File, stored.id).await?;

    storage_space::release(stored).await
}

/// Remove what was deleted a moment ago. Runs all the time, so only a few at once: the worker may have to stop.
pub async fn clean_some(connections: Inject<ProjectConnections>) -> laravel::Result<()> {
    clean_first(&connections, SOME).await.map(drop)
}

/// Look at everything whose time has come. Returns how many files were removed.
pub async fn clean(connections: &ProjectConnections) -> laravel::Result<usize> {
    clean_first(connections, BATCH).await
}

async fn clean_first(connections: &ProjectConnections, most: u64) -> laravel::Result<usize> {
    let due = StoredFile::query()
        .filter(StoredFile::check_after.lt(Timestamp::from(laravel::now())))
        .order_by(StoredFile::check_after)
        .limit(most)
        .get()
        .await?;
    let mut projects = BTreeMap::<_, Vec<_>>::new();
    for stored in due {
        projects.entry(stored.project_id).or_default().push(stored);
    }

    let mut removed = 0;
    for (project_id, due) in projects {
        let ids: Vec<_> = due.iter().map(|stored| stored.id).collect();
        match clean_project(connections, project_id, due).await {
            Ok(count) => removed += count,
            // One project's trouble mustn't keep the others waiting...
            Err(error) => {
                laravel::report(error);
                storage_space::check_after(&ids, AGAIN_MINUTES).await?;
            }
        }
    }

    Ok(removed)
}

async fn clean_project(
    connections: &ProjectConnections,
    project_id: u64,
    due: Vec<StoredFile>,
) -> laravel::Result<usize> {
    let project = Project::find_or_fail(project_id).await?;
    let used = used(connections, &project, due.iter().map(|stored| stored.id)).await?;
    let folder = Folder::of(&project.reference).await?;
    let mut removed = 0;
    for stored in due {
        if used.contains(&stored.id) {
            // The server stopped between saving the file and telling us...
            storage_space::settle(stored.id, None).await?;
            folder.remove(Place::Upload, stored.id).await?;
        } else {
            remove(&folder, &stored).await?;
            removed += 1;
        }
    }

    Ok(removed)
}

/// Which of these the project's files point to.
async fn used(
    connections: &ProjectConnections,
    project: &Project,
    ids: impl Iterator<Item = Uuid>,
) -> laravel::Result<HashSet<Uuid>> {
    let ids = serde_json::to_string(&ids.map(|id| id.to_string()).collect::<Vec<_>>())?;

    files::open(connections, project)?
        .read(&Caller::Service, async |tx| {
            tx.query(
                "SELECT version::text AS version FROM storage.files
                 WHERE version IN (SELECT json_array_elements_text($1::json)::uuid)",
            )
            .bind(ids)
            .select()
            .await?
            .iter()
            .map(|row| Ok(row.try_get::<String>("version")?.parse()?))
            .collect()
        })
        .await
}

/// What [`compare`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Differences {
    /// Files that the project deleted with SQL. [`clean`] removes them next.
    pub unused: usize,
    /// Things in the storage that nobody knows. They are removed.
    pub strays: usize,
    /// Files that should be in the storage and aren't.
    pub lost: usize,
}

/// Compare what every project uses, what we know, and what's in the storage.
pub async fn compare(connections: &ProjectConnections) -> laravel::Result<Differences> {
    let mut all = Differences::default();
    if !file_storage::is_configured() {
        return Ok(all);
    }
    let projects = laravel::db::query!("SELECT project_id FROM storage_totals ORDER BY project_id")
        .select()
        .await?;
    for row in projects {
        match compare_project(connections, row.try_get("project_id")?).await {
            Ok(found) => {
                all.unused += found.unused;
                all.strays += found.strays;
                all.lost += found.lost;
            }
            Err(error) => laravel::report(error),
        }
    }

    Ok(all)
}

async fn compare_project(connections: &ProjectConnections, project_id: u64) -> laravel::Result<Differences> {
    let mut found = Differences::default();
    let project = Project::find_or_fail(project_id).await?;
    if project.status != ProjectStatus::Ready {
        return Ok(found);
    }
    let folder = Folder::of(&project.reference).await?;

    let mut here = HashSet::new();
    let mut after = None;
    loop {
        // First what's there and then what we know, so a new upload is never one that nobody knows...
        let (objects, next) = folder.list(after).await?;
        let ids = objects.iter().map(|object| object.id).collect();
        let known: HashMap<_, _> = storage_space::find_all(project_id, ids)
            .await?
            .into_iter()
            .map(|stored| (stored.id, stored.check_after.is_some()))
            .collect();
        for object in objects {
            let belongs = match (object.place, known.get(&object.id)) {
                (Place::File, Some(_)) | (Place::Upload, Some(true)) => true,
                // Someone used the address again after the upload was done...
                (Place::Upload, Some(false)) | (_, None) => false,
            };
            if !belongs {
                folder.remove(object.place, object.id).await?;
                found.strays += 1;
            } else if object.place == Place::File {
                here.insert(object.id);
            }
        }
        match next {
            Some(next) => after = Some(next),
            None => break,
        }
    }

    // Only those from before this began, because the list above can't have newer ones...
    let before = Timestamp::from(laravel::now() - 1.hours());
    let mut last = None;
    loop {
        let mut settled = StoredFile::query()
            .filter(StoredFile::project_id.eq(project_id) & StoredFile::check_after.is_null())
            .filter(StoredFile::created_at.lt(before));
        if let Some(last) = last {
            settled = settled.filter(StoredFile::id.gt(last));
        }
        let settled = settled.order_by(StoredFile::id).limit(BATCH).get().await?;
        let used = used(connections, &project, settled.iter().map(|stored| stored.id)).await?;
        let unused: Vec<_> = settled
            .iter()
            .map(|stored| stored.id)
            .filter(|id| !used.contains(id))
            .collect();
        storage_space::check_after(&unused, 0).await?;
        found.unused += unused.len();
        for id in used.iter().filter(|id| !here.contains(id)) {
            found.lost += 1;
            laravel::report(laravel::Error::msg(format!(
                "the content `{id}` of project `{}` is not in the storage",
                project.reference
            )));
        }
        match settled.last() {
            Some(stored) if settled.len() as u64 == BATCH => last = Some(stored.id),
            _ => return Ok(found),
        }
    }
}

/// Remove all of a project's files, because the project is being deleted.
pub async fn remove_all(project_id: u64, reference: &str) -> laravel::Result<()> {
    let has_any = laravel::db::query!("SELECT 1 AS found FROM storage_totals WHERE project_id = {project_id}")
        .select_one()
        .await?
        .is_some();
    // Most projects have none, and then this works without a storage...
    if !has_any {
        return Ok(());
    }
    Folder::of(reference).await?.clear().await?;
    laravel::db::transaction(async |_| {
        StoredFile::query()
            .filter(StoredFile::project_id.eq(project_id))
            .delete()
            .await?;
        laravel::db::query!("DELETE FROM storage_totals WHERE project_id = {project_id}")
            .delete()
            .await?;
        // Addresses that were just given out still work for a while...
        RemoveLateUploads {
            reference: reference.into(),
        }
        .dispatch()
        .delay(LATE_HOURS.hours())
        .await?;

        Ok(())
    })
    .await
}

/// Remove what arrived after a project was deleted.
pub async fn remove_late(reference: &str) -> laravel::Result<()> {
    let still_there = Project::query()
        .filter(
            Project::reference.eq(reference)
                & Project::status.is_in([
                    ProjectStatus::Ready,
                    ProjectStatus::Suspended,
                    ProjectStatus::Restoring,
                    ProjectStatus::Deleted,
                ]),
        )
        .exists()
        .await?;
    if still_there {
        return Ok(());
    }

    Folder::of(reference).await?.clear().await
}
