# Architecture

[06-findings.md](06-findings.md) has what was measured and what the tests showed.

One Laravel Rust app (one binary) that runs as web server, queue worker and scheduler.

- **Control database:** accounts, teams, projects, keys, agents, runs, usage, audit log.
- **Project databases:** customer tables plus an `auth` schema for that project's end users.
- **Creating a project:** the `ProvisionProject` workflow makes its roles, database and base schema, then logs in to check them. `services/provisioning.rs` is the only code that uses the Postgres superuser, and it never enters a project's database once the project is ready, except for `projects:upgrade`, which runs only our own SQL. `PROJECT_SERVER_URL` can put projects on a Postgres server of their own.
- **API keys:** every `/api/v1` route goes through the `ApiKeys` guard (`app/src/http/guards.rs`), which looks up the key's hash on each request, so revoking works at once. The key decides the project; a request never names one. Routes that touch data add `require_scope(Scope::...)`.
- **Users of customers' apps:** a request can also carry a user's access token, with the key in `apikey` and the token in `Authorization`. The same guard checks both, and `guards::caller(&key, &request)` says whose permissions the request has. A token only ever takes permissions away: with a secret key it's still only that user. Groups of routes for keys have `refuse_users`, so a new route is closed to users until someone decides otherwise. A test goes through all of them.
- **Access tokens:** JWTs signed with ES256, valid for 15 minutes (`app/src/services/tokens.rs`). They say who it is and which session. The user's role comes from the database: `Caller::SignedIn` makes `run_as` ask `auth.session_role()` first, in the same transaction as the query, so signing out, blocking and a new role work at once.
- **Signing keys:** each project has its own, encrypted in the control database (`app/src/services/signing_keys.rs`). `signing-keys:rotate <project>`, or "Replace key" on the page with the sign-in settings, makes the next one, which is public for an hour before it signs. With `--at-once` all tokens of the old key stop working, for a key that someone else may know. The public parts are at `/api/v1/auth/{project}/.well-known/jwks.json`.
- **Signing up and in:** described in [11-sign-in.md](11-sign-in.md). `services/accounts.rs` has what an app can ask for, with `passwords.rs`, `email_codes.rs`, `sessions.rs`, `sign_in_limits.rs` and `emails.rs` below it. These routes use the guard `ApiKeysAlone`, which ignores a user's token. Codes and passwords are only compared, never logged or repeated in an error. A code is saved as HMAC with `APP_KEY`, because six digits could be found by trying from a plain hash, and a refresh token as SHA-256.
- **Google and Apple:** `services/provider_accounts.rs` has the two ways to sign in and which account someone gets, `identity_providers.rs` what differs between the two. A browser's way back carries `<project>.<random>` as state, so one callback address serves all projects. The state and the code after it are saved as SHA-256 in `auth.web_sign_ins`, and `auth.identities` has who is who.
- **Tokens that others signed:** `services/outside_tokens.rs` checks those of Google, Apple and a project's issuers, only with signatures that need a private key. It keeps their public keys in the process for 10 minutes, asks at most every 30 seconds, and uses old ones for up to a day when a server doesn't answer. An issuer's address is chosen by a customer, so it's only fetched over HTTPS and from public addresses. `STACSHIP_GOOGLE_URL` and `STACSHIP_APPLE_URL` replace those two in tests.
- **Users of another service:** `Caller::Outside`. In each transaction `auth.outside_role()` says their role, or that they're blocked, like `auth.session_role()` does for our own.
- **Emails to users:** the job `emails.account` looks up the account and makes the code in the default worker. Without a sender of its own, a project uses StacShip's mailer. With one, `emails::OwnTransport` sends through the project's mail server (`SMTP_URL`) or through Resend with its key. `STACSHIP_RESEND_URL` replaces the address of Resend in tests.
- **Users in the project's database:** `auth.users`, `auth.sessions`, `auth.codes`, `auth.identities` and `auth.web_sign_ins`. Password hashes and everything outside `auth.users` are only readable by the login `<project>_auth`, which never runs customers' code. Customers' SQL can read the other columns and point foreign keys to `auth.users (id)`. Policies use `auth.uid()` and `auth.user_role()`.
- **Upgrading projects:** `projects.schema_version` says what a project's database contains. After an update of StacShip, run `migrate` and then `projects:upgrade`, which brings the older ones to `provisioning::SCHEMA_VERSION`. Each version is a part of its own in `provisioning.rs` that must be safe to repeat, and doesn't touch what customers may have changed since. One project that fails stays as it was and doesn't stop the others.
- **Project request path:** API key or end-user JWT → find project → `ProjectConnections` → open a transaction → `SET LOCAL ROLE` and JWT claims → query. Postgres row-level security does the enforcing.
- **Data API:** `/api/v1/data/{table}`, described in [08-data-api.md](08-data-api.md). `services/data_query.rs` reads the query string and `services/data_api.rs` makes the SQL. Every name is looked up in the project's schema and quoted, every value is bound. Rows pass through as JSON text that Postgres reads and writes, so nothing is rounded and we don't build each row in memory. Reads run in a read-only transaction. A query may take 10 seconds, an answer may be 10 MB, and Postgres stops a query when its caller leaves.
- **API errors:** `ApiError::build(code, message, fix)` in `errors.rs` makes every error, and the code decides the status. Errors that the framework makes under `/api` get the same shape there. The dashboard shows the same text on a page. The codes are listed in [08-data-api.md](08-data-api.md).
- **API description:** `app/openapi.json` is written by hand and is part of the binary. Tests fail when a route or error code is missing from it, or when an answer in the API tests doesn't match it.
- **Customers' own SQL:** migrations, policies and the SQL editor run as the role that owns the project's tables (`run_as_owner`), so policies don't apply but nothing outside the project's database is reachable. Postgres runs each statement through `EXECUTE` (`app/src/services/sql.rs`), which refuses `COMMIT`: the SQL can't leave our transaction. It may run for 2 minutes, and wait 5 seconds for a lock. Its connection is closed afterwards, never reused.
- **SQL from the CLI and MCP:** `POST /api/v1/sql` takes a secret key and runs as the `service` role, read-only unless the request says `write`. With `"as": "public"` it runs as `anon` instead, and with a user's ID as `authenticated` with that user's claims, to test policies. It logs in as `<project>_sql`, which is a member of only those three roles, so `SET ROLE` and `RESET ROLE` never lead to the owner of the tables. The connection is closed afterwards, never reused.
- **Command line sign-in:** `POST /api/v1/login` gives the terminal a secret and the person a code. After the person approves the code at `/cli`, the secret can be exchanged once for a token that works 90 days (`app/src/services/cli_logins.rs`). The token opens only the person routes: projects and keys, by the person's role in the team. It doesn't open the dashboard, and a password reset ends it.
- **Who did what:** `services/audit.rs`, described in [19-accounts-and-activity.md](19-accounts-and-activity.md). A service that changes something writes its entry in the same transaction, and a test goes through all routes to find one that doesn't.
- **Backups:** described in [22-backups.md](22-backups.md). `services/backups.rs` copies each changed project once a day with a role that can only read, encrypted and in parts, so neither the disk nor the memory holds a whole one. The workflow `RestoreProject` fills a new database next to the old one and switches by renaming both. `services/deleted_projects.rs` keeps a deleted project for 7 days. pgBackRest saves the whole server.
- **Protected by default:** a trigger in each project's database turns on row-level security for new tables in `public`, and gives new views `security_invoker = true`, so they follow the policies of their tables. The project can't change the trigger.
- **Deploys:** `POST /api/v1/deploys` takes all files and applies them in one transaction (`app/src/services/deploys.rs`). Migrations run once, in name order, and can't change afterwards. Policies made by files are replaced whenever something changes; policies made elsewhere stay. Policies of two tables that look into each other are refused, because Postgres would refuse every request that needs them: the deploy has Postgres prepare a read, insert, update and delete on each table with policies, as a user and without running them. The history is in the `stacship` schema of the project's own database, so it's saved or undone together with the changes.
- **Approval:** after running the files, the deploy compares the tables and agents with how they were. If a table or column with data is gone, rows were deleted, a table was emptied or fully rewritten, row-level security is off, or public keys can use a view or start an agent that skips policies, everything is undone and the files are saved in the control database until an owner or admin decides. Approving runs them again, and stops if that would now do more than the person saw. The SQL editor needs no approval, because only owners and admins can use it.
- **Files:** described in [12-files.md](12-files.md). `services/files.rs` signs an address for one upload, checks what arrived, copies it to its final place and then saves the row in the project's `storage.files` as the caller. That row decides: committing it adds, replaces or deletes the file. Its `version` names the content, so a path never becomes part of a storage key. To know whether an upload is allowed, StacShip saves the row and undoes it.
- **What is stored:** `stored_files` in the control database lists all content, also of unfinished uploads, and `storage_totals` its size for each project. Both change in one transaction (`services/storage_space.rs`). They can be behind the project's rows after a crash. `check_after` says when to look again, and `services/file_cleaning.rs` does. Deleting a project removes its folder, and once more a day later, because an upload could still arrive.
- **Connections to projects:** `app/src/services/project_connections.rs` opens them on first use, shares a fixed number between all projects and closes them when idle. Get a database with `ProjectConnections::open(&project)`; it holds no connection between calls, so a sleeping agent may keep it. When there's no room for 5 s, the caller gets a 503 with `Retry-After`. The web server and both queue workers each have their own limit (`PROJECT_MAX_CONNECTIONS`), so all three together must fit in Postgres's `max_connections`. That's 20 each, plus 10 to the control database, of Postgres's usual 100.
- **Watchdog:** `app/src/services/watchdog.rs`, in the worker of the queue `default`, looks up to ten times a second at what runs in projects' databases, and ends what takes too much space, time or locks. See [21-abuse.md](21-abuse.md#the-database).
- **Signs of life:** each process touches its file in `SERVER_STATE` every 15 seconds. `server:check` looks at them, the disk, Postgres and the backups each minute, and writes to whoever runs the server. See [23-running-a-server.md](23-running-a-server.md#when-something-is-wrong).
- **Agent permissions:** an agent's database calls use the same path as the caller, so it can never read more than the user who started it. Service-level access must be turned on per agent, with `#[stacship::agent(skip_policies)]`. `app/src/services/agent_functions.rs` has these calls.
- **Runs of users:** a run keeps who the user is, not their session, so it goes on after they sign out (`Caller::Account`, or `Caller::Outside` for another service). Each transaction checks that the user exists and isn't blocked, and takes their current role. The same check runs before each step, also for agents that skip policies. The run routes check the session first, so someone who signed out reaches nothing with an old token.

## Agent functions

```rust
use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Input { menu_id: i64 }

#[derive(Serialize, Deserialize, JsonSchema)]
struct Edit { title: String, description: String }

/// Improves the texts of a menu.
#[stacship::agent]
async fn menu_editor(run: &Run, input: Input) -> Result<Edit> {
    let menu = run.db().table("menus").eq("id", input.menu_id);
    let current: Value = run.step("load", menu.clone().one()).await?;
    let edit: Edit = run
        .step("edit", run.ai("claude-sonnet-5-6").prompt(format!("Improve this menu: {current}")).output())
        .await?;
    run.approval("publish", &edit).await?;
    run.step("save", menu.update(&edit)).await?;
    Ok(edit)
}
```

[10-agents.md](10-agents.md) explains how to write one.

- **Sandbox:** each run gets its own WebAssembly instance (wasmtime) with memory and CPU limits. It has no files or network of its own, only the functions we provide: `db`, `ai`, `http`, `storage`, `secrets`, `log`, `step`, `sleep`, `approval`.
- **Long runs:** a run is a Laravel workflow. Each step's result is saved. While it sleeps or waits for approval, nothing is running. On resume, the code replays from the top and finished steps return their saved results. A run can therefore last days, and code outside steps must give the same result on every replay.
- **Runs:** `POST /api/v1/agents/{name}/runs` saves a run and answers at once (`app/src/services/runs.rs`). The workflow has its status, input and output, and the table `runs` says whose it is, so every lookup goes by project.
- **At-least-once steps:** a crash between a step's work and saving its result repeats that step. Each call in it has a key made of the run, the step and the call's position.
- **No repeated writes:** a change to the project's database and its answer, under that key, are saved in one transaction (`begin_change` and `finish_change` in `app/src/services/project_database.rs`). A repeat gets the saved answer. The table `stacship.agent_writes` is only open to the project's login role, so neither agents nor users can change it. Answers go after 31 days. Files work the same (`app/src/services/agent_files.rs`): the content is stored first, and its row and the answer are saved in one transaction. Content without a row goes with the clean-up.
- **Trying again:** `app/src/services/failures.rs` decides whether an error can pass. A busy or locked database, a slow query and a model that is overloaded are tried three times. Mistakes fail at once. Problems of StacShip itself are logged, and the run only says that there was one.
- **Prompts continue after a crash:** each of the model's turns, and what its tools got from the platform, is saved as it comes (`app/src/services/step_answers.rs`). The next try is answered from there.
- **Models:** the start of a model's name decides the provider (`app/src/services/model_providers.rs`), and the project's own key pays. There is no key of the server's to fall back to.
- **Secrets:** encrypted with `APP_KEY` in the table `secrets` (`app/src/services/secrets.rs`). An agent holds a name, and the worker puts the secret into a header, the address or a form when it sends the request. It can't be part of a JSON or text body, because agents build those themselves.
- **Requests to other servers** (`app/src/services/outside_requests.rs`): only `https://`, and only public addresses. The address is checked after the name lookup, on the connection that is used, so a name can't change its address in between. Up to 5 redirects are followed, with the same checks. Another host gets no secrets, `Authorization` or cookies. Requests that change something carry an `Idempotency-Key`, the same one when a step is repeated.
- **Tokens and cost:** a model's turn and what it used are saved in one transaction, by project, day and model (`app/src/services/usage.rs`). Costs come from `app/resources/model-prices.json`, which has the date it was checked and prices that change on a day. Models that aren't in it are "unknown".
- **Watching a run:** steps, logs and text are rows in `run_events`, written about four times a second and read as often while someone watches (`app/src/services/run_events.rs`), or once a second when nothing has happened for five. They work across processes, and nothing runs when nobody watches. A `step_started` event with a higher `try` means that the step was interrupted, and that its text since the last `model_answered` no longer counts. The agent's code outside steps runs again after every pause, so what it logs there is saved in a step of StacShip's own.
- **Fair shares:** a worker has 8 active runs, at most 5 of one project, and keeps 2 for projects that have none (`app/src/services/run_slots.rs`). A run that finds no free place sleeps for 2 to 10 s before anything is loaded. A project can have 100 runs that are active or waiting for a place; then starting one answers 429.
- **One file for all agents:** `#[stacship::agent]` exports each agent under its own name, with its description and input format (`crates/stacship-macros`).
- **Versions:** a version is one compiled file, which never changes, saved in the control database (`app/src/services/agent_versions.rs`). At most one is active. A run finishes on the version it started with, and rollback is one command.
- **Deploying agents:** the command compiles, uploads the file under its SHA-256 and names that in the deploy. A job on the queue `agents` checks the file, because the web server never loads customers' code. The new version becomes active after the project's transaction is saved. If the server stops between the two, the tables are new and the agents old, and deploying again finishes it.
- **Loading agents:** a worker loads a version when a run needs it, always by project and version, and keeps the 20 it used last (`app/src/services/agents.rs`). It compiles one at a time, because that takes most of the memory.
- **Triggers:** an API call, [jobs](#jobs), schedules, webhooks, changes to rows and files, `run.start()` and `stacship.start()`.
- **Limits:** 64 MB for a run, 1 MB for its input and for each output, 5 minutes for a step, 1,000 steps in a run, 20 model turns in a prompt and 2 MB for one message between agent and platform. They're in `app/src/services/agents.rs`. An answer from another server can have 5 MB and take 30 s, but what a step returns still has to fit in its output. A file can have 2 MB to read and 1 MB to write.
- **Clean-up:** every day `workflow:prune` removes runs that ended 30 days ago, and `runs:prune` what belonged to them and versions older than the newest 10, unless one is active or a run still uses it. A project that has almost used up its space for them loses the oldest sooner (`runs:make-room`). Usage totals stay. Deleting a project first cancels its runs and then removes all of this, its secrets and its usage.
- **Isolation:** agents run in a separate worker process from the web server: `queue:work --queue=agents,runs --concurrency=12`, next to `queue:work --queue=default`. The spare places are for checks and for runs that only wait. `http` calls to private network addresses are blocked.

What the framework gives us and what we build:

| Laravel Rust provides | We build |
| --- | --- |
| Dashboard login, 2FA, social login, policies | Per-project end-user auth (JWT, refresh tokens, JWKS) |
| Queues, workflows, scheduler | WebAssembly agent runtime, customer-facing jobs and schedules API |
| AI SDK: providers, `Tool::dynamic`, approvals, streaming, token counts | `stacship` guest crate and CLI, deploys and versions, cost tracking and limits |
| Query builder, migrations, runtime connections | Provisioning, table editor, data API, RLS policies |
| S3 client | Buckets, policies on files, signed uploads with their size, space per project, clean-up |
| WebSocket broadcasting | Project realtime channels |

## Jobs

How to use them is in [13-jobs.md](13-jobs.md).

- **The queue** is the table `project_jobs` in the control database, with a line in `job_attempts` for each attempt (`app/src/services/project_jobs.rs`). The framework's own queue has a table `jobs`, which has nothing to do with it.
- **Delivering:** the worker of the queue `default` looks for due jobs four times a second, and right away when one ends (`app/src/services/job_delivery.rs`). It has 32 places. A project gets 10 at most, and 4 are kept for projects that have no job running. One worker chooses at a time, under a lock, so the limits also hold with several.
- **Attempts are numbered,** and a result only counts with the number of the attempt that is running and before its lease ends. So a server that was thought to be gone can't overwrite what another did.
- **Settings aren't copied into the job.** `projects.job_settings` has `[jobs]` as it was deployed last, and a job without an entry there is an agent (`app/src/services/work_settings.rs`). A corrected address counts for jobs that already wait.
- **Agents:** the run is saved and the job marked as done in one transaction, so a crash can't start it twice or lose it.
- **[Schedules](14-schedules.md)** are rows of `project_schedules` that know when they're due next (`app/src/services/schedules.rs`). The same worker looks once a second. The job and the next time are saved in one transaction with the row locked, so several workers never start the same time twice. The next time is counted from now, not from the last one, so what was missed runs once.
- **[Webhooks](15-webhooks.md)** are rows of `project_webhooks`, and `POST /hooks/{project}/{webhook}` is a route without a session or key (`app/src/services/webhooks.rs`). It checks the signature over the exact bytes of the body (`webhook_formats.rs`), then saves the job, and only then answers. The event's ID, or the hash of the body, becomes the job's key for doing it once. A unique index holds that also when the same event comes several times at once. The project's database isn't opened.
- **[Changes](16-changes.md)** start in the project's database and end as jobs in the control database, so no single transaction covers both. A trigger writes a line to `stacship_work.outbox` in the transaction of the change. All access goes through `run_as` in `app/src/services/project_database.rs`, which asks before saving whether the transaction left lines. If so it leaves a row in `change_notes`, with who made the change, saves, and turns the lines into jobs (`app/src/services/row_changes.rs`). A line's ID is the job's key for doing it once, so repeating any part is safe.
- **If a server stops in between,** the worker finds the note, once a second. It first asks Postgres whether the transaction has ended, and reads the lines in a second transaction. In one query it could learn "ended" and still miss lines that were saved meanwhile. Nothing looks through the projects, so idle ones need no connection.
- **What a project's SQL can't do:** the schema `stacship_work` belongs to the server's superuser. Only the project's login role reads and removes lines, and customers' SQL can only add some through our two functions. Whose permissions a job gets comes from the note, never from a line. `stacship.start()` is a wrapper without permissions in the schema `stacship`, which belongs to the project.
- **`[changes]`** is kept in `projects.change_settings` (`app/src/services/change_settings.rs`). A deploy removes our triggers before the migrations and makes them again afterwards, in the same transaction, but only when a migration is pending or the settings differ. Otherwise it would wait for everyone who uses these tables.
- **Deleted files** leave a line too, with the ID of their content. The worker then looks at that content within about 2 seconds, and removes it unless a file still uses it. An ID of another project has no effect.

### Live updates

What the [guide](17-live.md) describes, from the inside. Nothing here runs while nobody watches.

- **What changed** goes the same way as `[changes]`: a trigger for each statement writes one line with the table and the keys of the changed rows, never their contents. Instead of a job it becomes a row of `live_changes` in the control database, which is removed after a minute (`app/src/services/live_feed.rs`). So it reaches every server, and nothing is lost when one stops.
- **One task for each server** reads `live_changes` four times a second for all who are connected to it, and asks once for all runs and jobs that someone follows (`app/src/services/live.rs`). Numbers are given out before a row is saved, so a smaller one can appear later. The task remembers skipped numbers for 10 seconds.
- **Policies decide each time.** The changed rows are read again as each person. People with the same rights and the same query share the answer. A project's people use two of its four connections at most, so other requests always find one.
- **Joining comes before the first list,** so no change falls between them. A change that's in both arrives twice, which does no harm.
- **`gone`:** a connection remembers the rows it has sent, as hashes with 8 bytes each. A key that isn't among them is never mentioned.
- **Ending:** every 10 seconds the server asks whether keys still exist, and each project whether its watching users are still signed in with the same role. Someone who reads too slowly is cut off at 64 waiting messages or 2 MB. A query that fails ends the connections that asked it.
- **`[live]`** is kept in `projects.live_settings` (`app/src/services/live_settings.rs`). Like for `[changes]`, a deploy removes the triggers before migrations and makes them again afterwards. Then everyone reads everything again.
- **Calls** go through the same client as agents' requests, which only reaches public addresses, and are signed with the project's secret (`app/src/services/job_secrets.rs`). It's encrypted with `APP_KEY`, and the old one also signs for a day after a change.

## Built for coding agents

- **A StacShip project is a folder in the customer's repo:** `stacship.toml`, `migrations/*.sql`, `policies/*.sql`, `agents/*.rs`. An agent edits files, and `stacship deploy` applies them.
- **`stacship init`** also writes `AGENTS.md` and skills that match the installed version.
- **CLI and MCP server cover the same actions**, with `--json` output and no interactive prompts required.
- **Errors say what to fix:** a stable code, the cause and a suggested next step.
- **Safe by default:** agents get scoped, expiring keys. `stacship deploy --plan` shows the changes first, and destructive changes to production need a person's approval in the dashboard.

## Cheap to run

The budgets. [06-findings.md](06-findings.md) has what was measured:

| What | Budget |
| --- | --- |
| StacShip binary, idle | under 100 MB RAM for each process |
| Idle project | no process and no open database connections |
| Sleeping or waiting agent run | no memory, only database rows |
| Active agent run | 64 MB memory limit by default |
| Agents worker, 8 runs at their limit | under 600 MB. Measured: 471 MB |
| Whole platform | runs on a 2 vCPU / 4 GB server, Postgres included |

Compiled agents are cached so that repeat starts are fast. The runtime counts how much a run computes, and `services/metering.rs` saves it for each project and day, for the [limits](20-limits.md).

## Repo layout

```
CLAUDE.md, docs/
app/                     Laravel Rust application
  src/services/          projects, provisioning, data_api, agents, accounts, files, jobs, watchdog
  src/workflows/         ProvisionProject, RunAgent, RestoreProject, DeleteProject
  src/http/, src/routes/ dashboard (web.rs), public API under /api/v1 (api.rs)
  resources/js/          Vue pages
crates/runtime           wasmtime host: sandbox, limits, functions given to agents
crates/stacship          crate customers use to write agents
crates/stacship-macros   its `#[stacship::agent]`
crates/cli               `stacship` command and MCP server
sdk/typescript, sdk/dart
examples/
```

`app/src/edition/` and a few small files next to it answer what the hosted version of StacShip does differently, such as plans. Here they say "none of that". The rest of the code never asks which one it is in.
