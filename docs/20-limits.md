# Usage and limits

What each project may use, what happens at a limit, and where to see it.

## Setting limits

On your own server, projects, sizes, requests and computing have no limit unless you set one. What protects the server's memory has a number of its own. Set these in the server's settings. They count for all projects:

| Setting | What it limits | Without it |
| --- | --- | --- |
| `LIMIT_PROJECTS` | Projects in each team | None |
| `LIMIT_DATABASE_MB` | The database of a project | None |
| `LIMIT_FILES_MB` | Its files | None |
| `LIMIT_REQUESTS` | API requests a second | None |
| `LIMIT_COMPUTING_MINUTES` | Agents computing, each month | None |
| `LIMIT_RUNS` | Agent runs at the same time | 5 |
| `LIMIT_WATCHERS` | Connections that watch live | 500 |
| `LIMIT_CONNECTIONS` | Connections to the database at once | 4 |
| `LIMIT_DATABASE_TIME` | Seconds of the database's time in each second | None |
| `LIMIT_WRITTEN_MB` | Written to the database each day | None |
| `LIMIT_KEPT_MB` | Runs, jobs and agents in StacShip's own database | None |
| `LIMIT_OUTSIDE_REQUESTS` | Requests to other servers a second | None |
| `LIMIT_EMAILS` | Emails through StacShip's sender each day | None |
| `LIMIT_ACTIVITY_DAYS` | How long the activity is kept | 365 |
| `LIMIT_BACKUP_DAYS` | How long daily [backups](22-backups.md) are kept | 30 |

## What happens at a limit

| Limit | What happens |
| --- | --- |
| Projects | A new one is refused with `limit_reached` |
| Database | Whoever adds or changes a row gets `database_full`: apps, SQL, agents and deploys. Reading and deleting still work, and so does signing in. New users are refused |
| Files | New uploads get `storage_full`, see [12-files.md](12-files.md#space) |
| Requests | `rate_limited` with `Retry-After`. The SDKs wait and try again |
| Computing | Runs wait before their next step, and say so in their log. They go on by themselves next month, or up to 30 minutes after the limit was raised. None is lost |
| Runs at the same time | The others wait in line |
| People watching | One more gets `rate_limited` |
| Connections | Requests wait for up to 5 seconds, then get `project_busy` |
| Time and writing of the database | `rate_limited` with `Retry-After`. See [21-abuse.md](21-abuse.md#the-database) |
| Runs, jobs and agents | From 80% on, the oldest that ended go sooner than after 30 days, but not before 3 days. When that isn't enough, new ones get `limit_reached`, also webhooks, whose senders try again. What `[changes]` starts waits, and a run that would save more fails and can be tried again |
| Requests to other servers | They wait, and jobs go back in line |
| Emails | No more go out through the shared sender. Your own sender has no limit |

The team's owners get an email when the database, the files or the computing time reach 80%, and another at 100%. They hear about the same thing again only after it went down in between, below 70% or below 95%.

**Getting space back in a full database:** delete rows, or drop a table or an index with a deploy. Postgres keeps the space of deleted rows for itself, so StacShip cleans up such tables afterwards, usually within a few seconds. While it does, the table can't be used for a moment.

## How it's counted

- **Projects:** a deleted project counts until it's removed for good, see [22-backups.md](22-backups.md#a-deleted-project).
- **Database:** the size that Postgres reports, with tables, indexes, big objects and about 9 MB that every database has. It's looked at once a second at most, and by the [watchdog](21-abuse.md#the-database) ten times a second while someone writes. So a project that writes very fast can go over the limit for a moment.
- **Requests:** those with a key. Public files and webhooks have as many of their own, so that a stranger can't use up those of the app. The dashboard doesn't count. A project can send as many as it has for one second at once, and they come back evenly.
- **Computing:** the instructions that an agent's own code runs, not time. 3 billion are one second, which is about what a processor needs. Waiting for a model, a step, a row or a person costs nothing. When a run goes on after a wait, StacShip runs its code again up to that place, and that counts too.
- **Runs, jobs and agents:** what goes in and comes out of them, steps, logs and the agents' files. It's counted when it's saved, and measured on the disk once a day or when a project is near the limit. The usage pages don't show it yet.
- **A month** starts on the first, in UTC.

Each process counts in memory and saves every 5 seconds, because saving with every request would cost more than most requests do. A process that's killed loses what it counted since then.

## Where to see it

- **Dashboard:** "Usage" of a project, with the last 30 days, and "Usage" of a team, with all its projects.
- **Command line and MCP:** `stacship usage` and the tool `usage`.
- **API:** `GET /api/v1/projects/{project}/usage`, with a person's login. The keys of an app can't read it.

## For whoever changes StacShip

- Every limit is read through `app/src/services/plans.rs`. A setting comes first, then what `app/src/edition/` says.
- `metering.rs` counts and saves (`project_days`), `limits.rs` compares and writes the emails (`limit_warnings`), and `database_space.rs` refuses writes to a full database and cleans up (`table_cleanups`).
- **A full database is checked at the end of the transaction**, with what Postgres counted for it. So it doesn't matter how the SQL is written. A transaction that only deletes passes. One where a deletion changes other rows, such as with `ON DELETE SET NULL`, counts as a change and is refused.
- Runs and connections are counted in each process, not over all of them.
