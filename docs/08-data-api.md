# Data API

The whole API is also described in OpenAPI 3.1 at `/api/v1/openapi.json`, which needs no key.

Read and change the rows of a project's tables at `/api/v1/data/{table}`. Send a project key as `apikey: <key>`. Without a user's token, `Authorization: Bearer <key>` works as well.

A **public** key gets what the project's policies allow to `anon`. A **secret** key skips policies and reaches every row, so it belongs on servers only. Only tables and views in the `public` schema can be reached.

To act as a **signed-in user** of the app, send the key in `apikey` and the user's access token as `Authorization: Bearer <token>`. The request then gets what the policies allow that user, also with a secret key. Policies see who it is with `auth.uid()` and `auth.user_role()`. A token lasts 15 minutes and stops working at once when the user signs out or is blocked. How people get one is in [11-sign-in.md](11-sign-in.md), and also how a project accepts tokens of [another service](11-sign-in.md#tokens-of-another-service).

| Request | Does | Scopes |
| --- | --- | --- |
| `GET /data/menus` | Read rows | `data:read` |
| `POST /data/menus` | Add a row, or a list of them | `data:write`, and `data:read` to get them back |
| `PATCH /data/menus?id=eq.5` | Change all rows that match | `data:write` and `data:read` |
| `DELETE /data/menus?id=eq.5` | Delete all rows that match | `data:write` and `data:read` |

## Reading

`GET /data/menus?select=id,title&price=gte.10&order=price.desc&limit=20&offset=40&count=true`

```json
{ "data": [{ "id": 7, "title": "Dinner" }], "has_more": false, "total": 41 }
```

- **`select`**: columns to return. All of them without it.
- **`order`**: `price.desc,title`. Add `.nullsfirst` or `.nullslast` if needed. The primary key always comes last, so pages don't repeat or skip rows.
- **`limit`** and **`offset`**: 100 rows without a limit, 1,000 at most. `has_more` says whether another page exists.
- **`count=true`**: adds `total`, all rows that match. It reads them all, so leave it out when you don't need it.
- **Anything else is a filter:** `column=operator.value`. All filters must match, and a column can have several.

| Operator | Example |
| --- | --- |
| `eq` `neq` `gt` `gte` `lt` `lte` | `price=gte.10` |
| `like` `ilike` (ignores case), with `*` for any text | `title=ilike.*soup*` |
| `in` | `id=in.(1,2,3)`, `title=in.("a,b",c)` |
| `is` | `deleted_at=is.null`, `published=is.true` |
| `not.` before any of them | `deleted_at=not.is.null` |

Quote a column that has the name of a parameter: `"order"=eq.1`. Encode values as in any URL, so `+` becomes `%2B`.

## Writing

The body is a JSON object with columns and values. A `POST` also takes a list, whose rows must all have the same columns. All of it is written or none of it.

```json
{ "affected": 1 }
```

- Add `select` to get the rows back in `data`, such as `POST /data/menus?select=id`. With a public key this also needs a policy that lets it read them.
- `PATCH` and `DELETE` need a filter. To reach every row, use one that matches them all: `id=not.is.null`.
- Send numbers with more than about 15 digits as text if your language would round them. Postgres keeps every digit either way.

## Errors

Every error of `/api` has the same shape, whichever address you call:

```json
{
  "error": {
    "code": "column_not_found",
    "message": "Table `menus` has no column `titel`.",
    "fix": "Use one of its columns: id, title, price."
  }
}
```

Programs decide on `code`, which never changes its meaning. `message` says what went wrong and `fix` what to do about it. Both are for people and coding agents, and their text can change.

| Status | Codes |
| --- | --- |
| 400 | `invalid_request` `invalid_body` `invalid_query` `invalid_value` `column_not_found` `filter_required`, `answer_too_large` (10 MB), for [files](12-files.md) `file_too_large` `file_type_refused`, `query_timeout` (10 seconds, or 2 minutes for a deploy), `refused_by_database`, for deploys and SQL `invalid_files` `sql_failed` `read_only`, for signing in `sign_in_failed` `code_invalid`, and for the command line's sign-in `login_expired` |
| 401 | `key_missing` `key_invalid`, or `token_invalid` when the user's token has expired, isn't from this project or a service that it accepts, or the user has signed out. For [webhooks](15-webhooks.md) `signature_invalid` |
| 403 | `scope_missing`, or `permission_denied` by a policy or permission, for a blocked user, or while sign-up is closed, `recent_sign_in_required` when someone without a password changes their account, and for the command line `email_not_confirmed` when the person hasn't opened the link in StacShip's email. `project_suspended` when the project's [team is suspended](21-abuse.md#suspending-a-team) |
| 404 | `table_not_found` `bucket_not_found` `not_found` |
| 405 | `method_not_allowed` |
| 409 | `already_exists` `reference_conflict` `write_conflict` `project_not_ready`, and for deploys `migration_changed` `migration_missing` `agents_not_ready`, for runs `run_conflict`, for [jobs](13-jobs.md) `job_conflict`, for files `storage_full` `upload_incomplete`, `database_full` when the project's database has no more space, and for the command line `limit_reached` when the team has as many projects as it may, or `restore_running` while a [backup](22-backups.md) is being restored. See [limits](20-limits.md) |
| 410 | `project_deleted`: it's kept for [7 days](22-backups.md#a-deleted-project), and an owner or admin can bring it back |
| 413 | `body_too_large` (2 MB, 10 MB for a deploy or agents, 256 KB for a job's input or result, 1 MB for a webhook) |
| 429 | `rate_limited`: more requests in one second than the [plan](20-limits.md) has, which is 50 or 200. Also when 100 runs of a project, or 20 of one user, are active or in line, when 10,000 jobs are waiting, after too many wrong passwords or emails, or when the project used more of the [database's time](21-abuse.md#the-database) than its share. Wait as long as `Retry-After` says |
| 500 | `server_error`. Report it with the `x-request-id` header |
| 503 | `project_busy`, also for some seconds while a [backup](22-backups.md) takes the database's place, `table_locked`, or `provider_unreachable` when Google, Apple or a service that signed a token does not answer, or `storage_unreachable` when the file storage doesn't. Try again after `Retry-After` |

A row that a policy hides looks as if it doesn't exist: a `PATCH` to it answers `{"affected": 0}`.

## Not there yet

"Or" between filters, rows of related tables in one request, upserts and calling functions.
