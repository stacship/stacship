# Protection against abuse

How StacShip keeps one customer, or a stranger, from harming the others. `scripts/attack-test.sh` attacks it, and [06-findings.md](06-findings.md) has what that found.

## Signing up

- **From one network:** 5 accounts at once and 20 a day. For IPv6, a network is a /64.
- **For the whole server:** `SIGN_UPS_A_DAY` is the number of new accounts in 24 hours. With `0`, nobody can sign up without an invitation. `deploy/setup.sh` starts with that.
- **Invited people** can sign up in spite of it once the team is 7 days old. Otherwise a stranger could make a team and let any number of others in.
- Without a confirmed address there is no project and no invitation, see [19-accounts-and-activity.md](19-accounts-and-activity.md).

## Suspending a team

```bash
cargo run -p app -- teams:suspend my-team --why "Your projects sent spam."
```

```bash
cargo run -p app -- teams:resume my-team
```

All projects of the team stop within 10 seconds: requests get 403 `project_suspended`, and agents, jobs, schedules, webhooks and live updates wait. **All data is kept.** The owners get an email with the reason, the dashboard shows it, and both commands leave an entry in the team's activity. Nobody can change anything in a suspended team, its owners included.

## The database

Postgres can't limit the disk, the processor or the locks of one project. So a watchdog in the worker looks up to ten times a second at what runs in projects' databases, and ends what goes too far. The transaction is undone, and whoever sent it gets an error that says why.

| What | Limit | Error |
| --- | --- | --- |
| Space | `LIMIT_DATABASE_MB`, see [20-limits.md](20-limits.md) | `database_full` |
| Writing | `LIMIT_WRITTEN_MB` a day. It counts what goes into Postgres's log, because the backup saves that too | `rate_limited` |
| Runs, jobs and agents | `LIMIT_KEPT_MB` in StacShip's own database. Without one, jobs of 1 MB can fill the server's disk | `limit_reached` |
| Time of the database | `LIMIT_DATABASE_TIME` seconds for each second. A project can save up one minute | `rate_limited` |
| Long queries | 3 that run longer than a second at the same time, over all projects. The project that computed the most in the last minutes is stopped first | `project_busy` |
| Time of one statement | 10 seconds, or 2 minutes for SQL and deploys. Also when the SQL turns the time limit off | `query_timeout`, or `sql_failed` for SQL |
| Temporary files for sorting | 1 GB for each connection | `refused_by_database` or `sql_failed` |
| Locks | A fifth of those that the server has. Each table, index and advisory lock counts | `refused_by_database` |
| One value, error or notice | 32 MB | `server_error` |

## Requests, agents and emails

- **Requests from agents, jobs and `[http]` to other servers:** `LIMIT_OUTSIDE_REQUESTS` for each project. They wait for up to 10 seconds, and jobs go back in line. So nobody attacks others through your server.
- **Public files and webhooks** have an allowance of their own, as large as the project's requests. A stranger can use that up, but not the one of the app.
- **Emails through StacShip's shared sender:** `LIMIT_EMAILS` a day for each project, 20 a day to the same address over all projects, and `SHARED_EMAILS_A_DAY` for the whole server. A project with its own sender has none of these limits.
- **Invitations to a team:** 50 a day for each team, 5 a day to the same address.
- **Agents that compute without end** are stopped by the runtime, see [10-agents.md](10-agents.md), and `LIMIT_COMPUTING_MINUTES` limits their computing time.

**Limits for a day refill evenly.** With 50 a day, 50 are possible at once, and then one more about every half hour. So the first day can have almost twice as many.

## For whoever runs a server

- **`max_locks_per_transaction = 1024`** in Postgres. With the usual 64, one project can take all locks before the watchdog looks again.
- **Limit the memory of each Postgres process** from outside, such as with `ulimit -v` or systemd. SQL can raise `work_mem` for itself, and Postgres can't forbid it.
- **Keep the worker for the queue `default` running.** The watchdog lives in it. Without it, only the limits at the end of a transaction hold.
- `PROJECT_LONG_STATEMENTS` changes the number of long queries. The others are `LIMIT_DATABASE_TIME`, `LIMIT_WRITTEN_MB`, `LIMIT_KEPT_MB`, `LIMIT_OUTSIDE_REQUESTS` and `LIMIT_EMAILS`. None of these has a limit unless you set one. **When strangers use your server, set all of them.**

[`deploy/setup.sh`](23-running-a-server.md) sets the first two up by itself.

## For whoever changes StacShip

- `app/src/services/watchdog.rs` looks and stops, and saves the reason in `database_stops` for 30 days. **Its queries mustn't need a free lock,** because a project may have just taken them all. So they only use functions, not views such as `pg_stat_activity`, and the watchdog keeps 200 locks to give back.
- `kept_space.rs` counts what runs, jobs and agents save, and makes room every five minutes (`runs:make-room`). **Whatever saves more of a customer's data in the control database has to count it there.**
- `project_database.rs` turns a stop into an error with its reason.
- `sign_ups.rs`, `suspensions.rs` and `outside_requests.rs` have the rest.
- **`vendor/tokio-postgres` is a copy of version 0.7.19 with one change:** it refuses messages over 32 MB. The original keeps the whole message in memory, so SQL with one 300 MB value made the server grow by as much. See its `README.md`.

## Not yet

- **A suspended person can start another team** with the same account. Suspend that one too.
- **Only stopped databases are reported** to whoever runs the server, after 30 stops of one project within an hour. Other attacks are only in the log.
