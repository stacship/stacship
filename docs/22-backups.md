# Backups

How StacShip gets data back: one project after a mistake, a deleted project, or the whole server after it broke. What the tests showed is in [06-findings.md](06-findings.md).

| What happened | The way back | Lost at most |
| --- | --- | --- |
| Someone deleted or changed the wrong rows, tables or users | [Restore the project's backup](#one-project) | What changed since the last copy, up to a day |
| Someone deleted the project | [Bring it back](#a-deleted-project), for 7 days | Nothing |
| The server is gone | [Rebuild it from the storage](#the-whole-server) | About a minute |

## One project

StacShip copies each project's database once a day, when something changed. The copies are kept for 30 days, or as long as `LIMIT_BACKUP_DAYS` says. If nothing changes, the last one stays, however old it is.

**In the dashboard**, on the project's page "Backups". Or on the command line:

```bash
stacship backups
```

```bash
stacship backups restore 12 --confirm p_4va7wghroboo15zz
```

What happens:

1. The backup is put into a new database next to the project's own. The project goes on meanwhile.
2. The project stops for some seconds, and requests get 503 `project_busy` with `Retry-After`. The SDKs try again by themselves.
3. What's there at that moment is copied, too, and kept for 7 days. **So a restore can be undone**, by restoring that copy.
4. The new database takes the place of the old one, the project goes on, and the owners get an email.

If something goes wrong before the last step, nothing changes, and the page says why.

**What comes back:** tables, rows, policies, functions, triggers, large objects, the app's users with their passwords and how they sign in, and the `[changes]` and `[live]` that belong to these tables.

**What doesn't:**

- **Files.** They aren't in the copies, so a file that was deleted since stays gone. The restore says how many are missing. Content of files that only the state before the restore knew is kept for 7 days, for undoing it.
- **Sessions.** The app's users have to sign in again.
- **Work that wasn't handed over yet** from `[changes]` and `stacship.start()`. Otherwise it could happen twice.
- **What isn't in the database:** agents, secrets, API keys, jobs, runs and schedules stay as they are now. An agent that is newer than the tables may need another deploy.

**Who can do it:** owners and admins, in the dashboard or with their login on the command line. API keys can't even list backups. The MCP server has only `backups_list`: a coding agent can say which backup would help, and a person restores it.

## A deleted project

Deleting asks for the password. Then keys, agents, jobs, webhooks and sign-in stop at once, and requests get 410 `project_deleted`. **Everything is kept for 7 days**, and the owners get an email.

- **Bring it back:** an owner or admin, on the project's page. Everything goes on as before.
- **Remove for good** earlier: on the same page, with the password.
- It counts towards the limit of projects until it's removed.
- After 7 days its database, files and all its backups are removed. The entries in the activity stay.

No API or command can do either. That is left to a person in the dashboard.

## The whole server

pgBackRest sends everything that Postgres does to a storage elsewhere, at least once a minute, encrypted before it leaves the server. Every night it makes a copy, a full one on Sundays, and keeps the last two weeks. This covers StacShip's own database and all projects, but **not the files of customers**, which are in the file storage.

**Setting it up** on Ubuntu with Postgres 18 and pgBackRest:

1. Make a bucket at **another provider** than the server's, with a key for only this bucket.
2. Copy [`deploy/backup/settings.example`](../deploy/backup/settings.example) to `/etc/stacship/backup.env` on the server, and fill it in there.
3. **Save that file and `APP_KEY` in your password manager.** Without the first, nobody can read the backup. Without `APP_KEY`, nobody can open the secrets and database passwords in it. If they only lie on the server, they're lost with it.
4. Run it as root. It restarts Postgres once, makes the first copy and sets the times. Running it again does no harm:

```bash
sudo deploy/backup/setup.sh
```

**After losing a server:** set up a new one with the same settings, make sure the old one is off for good, and run:

```bash
sudo deploy/backup/restore.sh
```

- `--until "2027-03-01 09:30:00+00"` goes back to that second instead, for a mistake that hit everyone. All projects go back.
- It refuses a Postgres that already has databases. `--replace` moves them aside, and never deletes them.

If the storage can't be reached, up to 20 GB wait on the server's disk. After that pgBackRest gives up on what waits, so that the server itself goes on. The next nightly copy closes the gap.

## For whoever runs a server

| Command | When | What it does |
| --- | --- | --- |
| `backups:run` | Every hour, by itself | Copies each project whose last look was a day ago and that changed since, and removes copies that are too old |
| `backups:test [project]` | Every week, by itself | Restores one backup into a database of its own, copies that again and compares every line. Each week another project. It fails with a report when something differs |
| `projects:recover` | Every 5 minutes, by itself | Removes projects 7 days after they were deleted, and goes on with restores that a crash stopped |

| Setting | |
| --- | --- |
| `BACKUP_BUCKET` | Another bucket for the daily copies, with the same keys. Without it, they are next to the files |
| `POSTGRES_TOOLS` | The folder with `pg_dump` and `pg_restore` of Postgres 18, if they aren't in the usual place |
| `LIMIT_BACKUP_DAYS` | How long daily copies are kept, 30 days without it |

Without a file storage there are no daily copies.

## For whoever changes StacShip

- **The role for copying** is `<control database>_backup`. It isn't a superuser, can read every project but write to none, and may only connect to a database when that is copied. Its password is made from `APP_KEY`.
- **A copy** is made by `pg_dump`, compressed, cut into parts of 8 MB and encrypted with a key of its own (AES-256-GCM). It never lies on the disk unencrypted, and never whole in memory. The key is in `project_backups`, encrypted with `APP_KEY`.
- **Restoring never runs customers' SQL as superuser.** A backup has their functions, and one of them could make its owner a superuser. `services/backup_contents.rs` cuts the backup's list into parts, and each goes in as the project's own role that may do that and nothing else. Our own objects are made new by `provisioning.rs`. **When a table of ours gets rows that must come back, name it there.** Otherwise they're left out without a word, and `backups:test` doesn't notice.
- **`workflows/restore_project.rs`** has the steps. Each can be repeated after a crash, and the switch is one transaction with two renames.
- **`services/deleted_projects.rs`** has the 7 days.
- Tests: `app/tests/backups.rs`, `app/tests/deleted_projects.rs`, `scripts/crash-test.sh backups` and `restores`, and `scripts/server-backup-test.sh` for the whole server, on a Linux machine.

## What to know

- **A `CHECK` that reads another table can make a backup impossible to restore**, because the other rows may not be there yet. Postgres has the same problem everywhere. The weekly test finds it, and the restore says what Postgres refused.
- **While a large project is copied, a deploy that changes its tables may have to wait** and get `table_locked`. Trying again helps.
- **A restore stops when the new database grows beyond three times the original plus 1 GB.** Otherwise a function in a backup could fill the disk for everyone.
- **After many changes, Postgres tidies up later,** which can look like a change and cause one more copy.

The [check of the server](23-running-a-server.md#when-something-is-wrong) writes to whoever runs it when a copy is missing or can't be restored. For the whole server, it looks at the file `/var/lib/stacship-backup/last`, which each nightly copy touches.

## Not yet

- **A real storage at another provider isn't tried.**
- Proposed, not decided: a copy right before a deploy that loses data, and a button "Back up now".
- Restoring a single table, or one project to an exact minute.
