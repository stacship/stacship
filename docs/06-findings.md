# Findings

What the tests proved, what was measured, and what surprised us. Measured in the last days of December 2026 with an optimized build. "Mac" is a MacBook with an M2 processor and 8 GB, with Postgres and the storage on the same computer. "Linux" is a machine with Ubuntu 26.04, 2 processors and 4 GB, over HTTPS.

## Memory

| | Budget | Mac | Linux, while used |
| --- | --- | --- | --- |
| Web server | 100 MB | 25 MB while idle | 35 MB, and 82 MB with 1,000 devices watching |
| Worker for jobs | 100 MB | 30 MB while idle | 20 MB |
| Worker for agents | 100 MB | 26 MB while idle | 37 MB |
| Scheduler | 100 MB | | 14 MB |
| Worker for agents with 8 runs at their limit of 64 MB each | 600 MB | 471 MB | |
| `stacship mcp`, idle | none set | 2.6 MB | |

- **While used** means eight projects, 40 people with 80 devices that watch, about 17 requests a second, and agents every minute. Postgres took 390 to 530 MB there, and Caddy 73 MB. With 1,000 devices, Caddy needs 175 MB.
- An idle project has no process and no open connection. It needs 8.5 MB on the disk.
- **1,000 projects on one Postgres** need 63 MB of memory after they were made, and 141 MB after each was used once. The disk is the limit, not their number.
- On the Mac, the web server reaches 84 MB during 150 sign-ins, because checking a password needs memory on purpose.

`scripts/measure-users.sh`, `scripts/measure-live.sh` and `scripts/steady-use.sh` repeat these.

## Speed

On the Mac, unless it says something else.

| | Measured |
| --- | --- |
| One row by its ID, one caller | 0.4 ms with a secret key, 0.6 ms as a signed-in user |
| The same with 16 callers | 9,000 and 6,500 requests a second |
| 100 of a user's 2,000 rows through a policy, 16 callers | 3,350 requests a second, 99% within 6 ms |
| One new row | 0.39 ms, 1.21 ms if it starts a job, 1.08 ms if people can watch it |
| A change reaches 1,000 people who watch | All within 0.31 s. On Linux with 1,000 devices, half within 0.19 s and all within 0.47 s |
| 200 apps with the TypeScript SDK while the server restarts | All had the next row 3 to 4.5 s after it answered again |
| Requests on Linux while used | Half within 6 ms, 99% within 22 ms |
| Starting an agent's run | About 0.02 ms, once it's loaded |
| Compiling an agent, once for each worker | 32 to 48 ms |

## What must not go wrong

Each of these has a test that you can run.

| | Checked by |
| --- | --- |
| A run goes on after `kill -9` without repeating finished steps, about a minute later | `scripts/crash-test.sh` |
| The same for creating and restoring a project, prompts, writes, files, jobs, schedules, webhooks, changes and live updates | `scripts/crash-test.sh` |
| One project can't reach another's database, files, runs, jobs, usage or backups | `app/tests/project_database.rs`, and a test for each part |
| Policies count for each caller, and nothing leaks over a connection that is used again | `app/tests/project_database.rs` |
| An agent reads only what the user who started it may read | `app/tests/project_connections.rs`, `app/tests/user_runs.rs` |
| Endless loops, too much memory and unexpected imports in an agent are stopped, and other runs go on | `crates/runtime/tests/sandbox.rs` |
| Functions and names in a backup that try to become a superuser don't get more rights | `app/tests/backups.rs` |
| Every change of a person leaves an entry in the activity, without secrets or SQL | `app/tests/activity.rs` |

## Attacks

`scripts/attack-test.sh` attacks a server from one project while a neighbor asks for a row 20 times a second. **The neighbor lost no request.**

| Attack | What the attacker got | Slowest answer for the neighbor |
| --- | --- | --- |
| A quiet server, to compare | – | 11 ms |
| 8 endless queries, also with the time limit turned off | `project_busy` or stopped, over after 8 to 9 s | 12 ms |
| 10 GB of rows in one statement, in a deploy, and in a temporary table | `database_full` after 0.7 to 3.2 s | 24 ms |
| A sort that needs 5 GB of files | Stopped at 1 GB | 4 ms |
| A value, an error and a notice of 300 MB | The value cut short, or an error | 10 ms |
| All locks of the server | Stopped after 0.2 to 0.8 s | 5 ms |
| 100 people signing up at once | 5 accounts from one network, then 429 | 16 ms |
| 1.5 GB for Postgres's log, without keeping anything | `rate_limited` after 4.1 s | 6 ms |
| Short queries without a pause, from 8 callers | 22 done, 576 refused | 62 ms |

What stays: a project can still take all locks for a fraction of a second, and others may then get `project_busy`, which the SDKs try again.

## Backups and losing a server

| | |
| --- | --- |
| Copying a project of 562 MB with 3 million rows | 5.8 s, 160 MB in the storage |
| Restoring it, with a copy of the state before | 19 s, most of it while the project goes on |
| Rebuilding a small server on an empty Ubuntu, after its power was cut while people used it | 68 to 77 s until it answers |
| What is lost then | The newest 35 s of changes in this test. At most about a minute |

`scripts/rebuild-test.sh` does the last two. A larger backup takes as long as loading it does.

## Installing and updating

`scripts/install-test.sh` on empty machines with 2 processors and 4 GB, with programs for Arm that came from the same computer.

| | Ubuntu 24.04 | Ubuntu 26.04 |
| --- | --- | --- |
| From the command to the link for the first account, with all packages and the storage for files | 62 s | not timed as a whole |
| An update | 4 s | 4 s |
| Rows that an app wrote during an update, going back and updating again | 153, none lost | 150, none lost |

- **Two people got accounts and a team, without a single email.**
- **It changes nothing** when a download isn't what the release says, and when the new version doesn't run.
- With `DASHBOARD_ACCESS=local`, visitors get 403, also when they claim to be the server in a header, while apps go on. The tunnel works for logging in.
- **What the test found:** redirects led out of the tunnel, and with `off` a restart was refused. Both are fixed.
- **Not tried:** Intel processors, a real release on GitHub, a real certificate, and a mail server on the internet.

**Docker** (`scripts/docker-test.sh`, in a Linux machine with 2 processors, 4 GB and an Arm processor):

- It answers 8 to 11 seconds after `docker compose up`, once the images are there. All parts together take 140 MB, Postgres and the storage included. With huge pages it was 208 MB.
- An account, a table, a file and an agent work. They are still there after the storage crashed, after all of Docker crashed, and after an update.
- It refuses programs that aren't what the release says, and other computers in the network reach none of its ports.
- **Not tried:** Docker Desktop on a Mac or on Windows, and Intel processors.

**The command** (`scripts/cli-install-test.sh`): installed and updated on macOS, Ubuntu and Alpine, on Arm. It changes nothing when a download is wrong or missing, or when the folder can't be written to. **Not tried:** Intel processors, and Macs older than version 27.

## Coding agents

Fresh sessions of Claude Code built and repaired apps with nothing but a folder and a few sentences: an app with sign-in and files, one with payments and live updates, a website, and one with a million measurements in a small database. They used the command, the MCP server and the guides that `stacship init` writes. Whenever one got stuck, the guide, an error's `fix` or the command was changed, not the task.

**One got only the README and an empty Ubuntu.** It installed StacShip and the command at the first try, and built the backend of a running club with sign-in, a counter that hides who joins, and an agent that runs every night. A person only opened the link for the account and approved the command. Seventeen attempts to see or change what isn't allowed failed, and everything was there after a restart. What it had to guess is in the README now. It also found that StacShip said emails come from its address on a server that can't send any. Each deploy and the page "Sign-in" say now that emails reach nobody.

## Not tried yet

- A real model, Resend, Google, Apple, Cloudflare R2 or Amazon S3
- The Flutter app on Android and on a real phone
- A server with many gigabytes of data, and more than one web server

## Things to know

- **`curl --retry` on macOS 27 says that all went well when nothing could be loaded**, with exit code 0. So `deploy/cli.sh` doesn't use it. The one on Ubuntu 26.04 is fine.
- **Postgres can evaluate both sides of a `CASE` while planning** when they only depend on parameters, so a cast in it still fails. Check such values before the query.
- **Postgres finishes a statement whose sender was killed**, unless it notices in time. Whatever changes a project's database must therefore be safe to repeat, also when StacShip didn't record that it worked.
- **`now()` in SQL gives the wrong time in the control database** unless Postgres runs in UTC, because the framework's timestamp columns have no time zone. Pass `laravel::now()` instead. Project databases use `timestamptz`, where it's fine.
- **A function made with `SECURITY DEFINER` skips policies for whoever can call it**, also through a view that follows them. Policies sometimes need such functions, so a deploy allows them and doesn't point them out.
- **Recovery takes about a minute.** A crashed worker's run is locked until its 60 s lease ends. A normal shutdown does not wait.
- **A step that was interrupted runs again.** It gets the same key each time, so functions with outside effects must use that key to avoid doing the work twice.
- **A step that stops its worker is given up after three starts.** The framework only counts a try when it ends, so it would repeat such a step forever.
- **The server refuses requests for an address that isn't in `APP_URL`** with 400 "Bad request.", so `127.0.0.1` doesn't work where `APP_URL` says `localhost`.
- **Steps are tried three times**, 10 s and then 1 min apart, if the error can pass. Others, such as "no such column", fail at once.
- **Agents have no clock, randomness or network.** They ask the platform for everything, which is what makes replay reliable.
- **An agent that computes blocks a worker thread** for at most 0.3 s between requests, because of the instruction limit.
- **Postgres lets every role connect to every database by default.** `provisioning.rs` closes StacShip's own databases before it makes any project's login role.
- **Database and role names are visible to all projects** on the same Postgres server, though their data isn't. Project references must therefore not contain customer names.
- **`APP_KEY` opens every project's database password.** Losing it means setting new passwords for all projects. Back it up, and rotate it with `APP_PREVIOUS_KEYS`.
- **Provisioning needs a superuser**, for the event trigger that turns on row-level security and for the role that skips it. Some managed Postgres services don't allow this.
- **Flashing data and then redirecting saves it in the session table** until the next page loads. A new API key is therefore put on the page that answers the form, without a redirect.
- **Opening a project connection is slow** compared with using one, mostly because logging in hashes the password thousands of times. Once more projects are active at the same moment than there are connections, most requests pay for it. Raise `PROJECT_MAX_CONNECTIONS` and Postgres's `max_connections` before that point.
- **Removing someone from a team doesn't revoke keys they copied.** Revoke those keys as well.
- **Approval guards against accidents, not against a key with bad intent.** It doesn't notice values overwritten by `UPDATE`, and a key that may deploy owns the tables. Give that scope only to agents you'd trust with the schema.
- **Adding a column with a random default needs approval** when the table has rows, such as `DEFAULT gen_random_uuid()`. Postgres then writes the whole table again, which looks the same as emptying and refilling it.
- **`CREATE INDEX CONCURRENTLY` doesn't work in migrations**, because they run in a transaction. A normal index blocks writes to the table while it's built.
- **Postgres stops a query within about 2 seconds of its caller leaving**, but only where `client_connection_check_interval` is set. Every project query sets it.
- **The framework sends lists to Postgres as JSON**, not as arrays, so `= ANY($1)` fails. Use `json_array_elements_text($1::json)`.
- **A public key that may add rows often may not read them.** Postgres refuses the whole insert when the row should come back but no policy lets the key read it. So writes only return rows when `select` asks for them.
- **Casting to `varchar(5)` cuts a text off without an error.** Filters therefore convert to the type without its length, and written values go through `json_to_recordset`, which refuses them.
- **`row_to_json(r)` means the column `r` when a table has one.** Write `r.*`.
