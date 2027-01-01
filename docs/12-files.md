# Files

An app's files, such as photos, are in buckets. Policies in Postgres decide who may read, add, replace and delete them, like rows. The content goes straight between the app and the storage, never through StacShip's server.

## Setting up

Buckets are in `stacship.toml`, and `stacship deploy` applies them:

```toml
[buckets.photos]
max_size = "10 MB"
types = ["image/*"]
```

| Setting | Without it |
| --- | --- |
| `max_size`, up to `"5 GB"` | 50 MB |
| `types`, up to 50, such as `image/png` or `image/*` | Any type |
| `public` | `false`. With `true`, everyone can read every file in the bucket. A person has to approve that |

A project can have 50 buckets. A bucket that is removed takes no new files, but the ones it has stay, and can still be read and deleted.

Each file is a row of `storage.files`, so its policies are like any other:

```sql
-- policies/photos.sql
CREATE POLICY own_photos ON storage.files
    USING (bucket = 'photos' AND owner = (SELECT auth.uid()))
    WITH CHECK (bucket = 'photos' AND owner = (SELECT auth.uid()));
```

| Column | What it is |
| --- | --- |
| `id` | Stays the same when the file is replaced. Your tables can point to it: `REFERENCES storage.files (id) ON DELETE SET NULL` |
| `bucket`, `path` | Together they name one file. A path has up to 500 bytes, such as `trips/2026/beach.jpg`. No part of it can be empty, `.` or `..` |
| `owner` | The user who uploaded it, or null for a key without a user |
| `size`, `type` | In bytes, and as the app named it |
| `version` | Changes when the file is replaced |
| `created_at`, `updated_at` | |

Without a policy, only secret keys reach files. A policy that doesn't check `bucket` counts for all buckets. You can change policies on this table and delete its rows, but not change its columns or add triggers.

Keys need the scopes `storage:read` and `storage:write`. Existing keys don't get them. Run `stacship init` again for the one it made.

## Uploading

1. `POST /api/v1/storage/{bucket}` with `{"path", "size", "type"}`. StacShip checks the bucket, the policies and the space, and answers `{id, method, url, headers, expires_at}`.
2. Send the file to `url` with that method and those headers, within 10 minutes. Don't add your key.
3. `POST /api/v1/uploads/{id}`. StacShip checks what arrived, and answers the file. Only now does it exist. Doing it again answers the same.

If the path already has a file, step 1 answers `already_exists`, unless you send `"replace": true`. Replacing also needs a policy that lets the caller read and update the file.

Only whoever started an upload can finish it.

## Reading and deleting

| Request | Answer |
| --- | --- |
| `GET /api/v1/storage/{bucket}/{path}` | The file, with a `url` that works for 10 minutes without a key |
| `GET /api/v1/storage/{bucket}?prefix=trips/&limit=20` | `{files, next}`, in the order of their paths, 100 without `limit` and 1,000 at most. Send `next` as `after` for the following ones |
| `DELETE /api/v1/storage/{bucket}/{path}` | `{"deleted": id}` |

Encode each part of a path in an address. A file that a policy hides looks as if it doesn't exist.

Files in a public bucket also have an address that lasts, for everyone: `/api/v1/public/{project}/{bucket}/{path}`. It leads on to the storage. After the file is replaced, it can take a minute until everyone gets the new one.

`GET /api/v1/storage` lists the buckets with their limits and how much is in them, and the project's space. Only for secret keys, because apps know their own buckets.

### In the dashboard

**Files** shows the buckets, their files by path and the space. The team sees every file, as a secret key does. Opening one goes through an address that is made at that moment, so the page itself has none. Owners and admins can delete files. Uploading is left to the app and to [`stacship files`](09-cli-mcp.md).

A bucket that was removed from `stacship.toml` still shows here while it has files.

## Space

A project can have a [limit](20-limits.md) for its files. Uploads that aren't finished count too, so many at once can't take more. At 80% the dashboard shows a warning and the team's owners get an email, and another at 100%. When it's full, new uploads get `storage_full`, and everything else goes on.

An upload that nobody finishes gives its space back after 25 minutes, or later for a large file. A replaced file still counts for some minutes, because whoever is reading it can finish.

## Errors

| Status | Code |
| --- | --- |
| 400 | `file_too_large`, `file_type_refused` |
| 404 | `bucket_not_found` |
| 409 | `already_exists`, `storage_full`, `upload_incomplete` |
| 503 | `storage_unreachable` |

## Good to know

- **The type is what the app says.** StacShip doesn't look into files. An SVG or HTML file can contain scripts. They run on the storage's domain, not on yours.
- **`already_exists` tells the caller that a path is taken**, also when a policy hides that file. Start paths with the user's ID, or with something random.
- **An upload can start something**, such as an agent that describes a photo, see [16-changes.md](16-changes.md).
- **Agents use files, too**, with `run.storage()` and the same policies, see [10-agents.md](10-agents.md#files). Their limits are lower.
- **Deleting a user leaves their files.** Delete them first, or later with SQL: `DELETE FROM storage.files WHERE owner = '…'`. A trigger can do that whenever a row that points to a file is deleted, as the guide of `stacship init` shows.
- **Deleting with SQL or a trigger hides a file at once.** Its content and space are freed within a few seconds.
- **Someone who may upload can also hold space** with uploads they never finish. There are no limits for each user yet.

## For whoever runs the server

StacShip needs one bucket in an S3 storage, such as Cloudflare R2, for all projects. Set `AWS_ENDPOINT`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_DEFAULT_REGION` and `AWS_BUCKET` in `app/.env`. Keep the bucket private. Without these, everything but files works.

| Command | When |
| --- | --- |
| `storage:prepare` | Once, after setting this up. It lets browsers upload from other websites |
| `storage:clean` | Runs by itself every 2 seconds in the worker, and removes what was deleted, replaced or never finished |
| `storage:compare` | Runs by itself every day. It compares each project's files with the storage, removes what nobody uses, and reports files whose content is gone |

For development, `scripts/dev-storage.sh start` runs a small S3 server on this computer, and `scripts/dev-storage.sh env` prints its settings.
