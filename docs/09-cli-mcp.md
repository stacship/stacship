# CLI and MCP

`stacship` does everything a project needs from a terminal, and `stacship mcp` gives a coding agent the same actions as tools. Both call the functions in `crates/cli/src/actions.rs`, so they can't drift apart.

## Installing it

For macOS 11 or newer, and Linux, on Intel and Arm processors:

```bash
curl -fsSL https://github.com/stacship/stacship/releases/latest/download/cli.sh | sh
```

It goes to `~/.local/bin`, without an administrator. The script compares the program with the checksums of the release, and says what to do when your shell doesn't look in that folder. It changes no settings of your shell. **The same command updates it.** On Windows, use it inside WSL.

`STACSHIP_BIN` in front of `sh` is another folder, `STACSHIP_VERSION` another version, and `STACSHIP_RELEASES` another address with releases. To remove it, delete `~/.local/bin/stacship` and `~/.config/stacship`, where logins and keys are.

## Start

```bash
stacship login stacship.example.com
stacship init
stacship deploy --plan
stacship deploy
stacship sql "SELECT * FROM menus"
```

| Command | Tool | What it does |
| --- | --- | --- |
| `login [address]`, `logout` | `login` | Signs in this computer after a person approves it in the dashboard. The address of the server is remembered, and only used for folders whose `stacship.toml` names none. `init` writes it there |
| `init` | `init` | Creates a project for the folder, or connects to one with `--project` |
| `deploy --plan` | `deploy_plan` | Shows what the files would change |
| `deploy` | `deploy` | Applies them, or waits for approval if data would be lost or exposed. Needs Rust if the project has agents |
| `agents` | `agents_list` | Lists the active [agents](10-agents.md) and the versions to go back to |
| `agents rollback [version]` | `agents_rollback` | Goes back to an earlier version of the agents |
| `agents build` | `agents_build` | Compiles the agents on this computer, without sending them anywhere. Needs Rust, but no sign-in |
| `agents run <name> --input '<json>'` | `agents_run` | Starts an agent. `--input-file` takes the input from a file, and `--as public` gives it the permissions of a public key |
| `runs`, `runs <id>` | `runs_list`, `runs_get` | Lists the newest runs, or shows one. `--agent`, `--status`, `--before` and `--limit` narrow the list down |
| `logs <id>` | `runs_logs` | Shows what happened in a run: steps, logs, errors, the model's text and its cost. `--kind log` shows only the logs |
| `cancel <id>` | `runs_cancel` | Stops a run |
| `retry <id>` | `runs_retry` | Continues a failed run with the step that failed |
| `sql "…"` | `sql` | Reads rows, 200 at most for each statement |
| `sql --as public "…"` | `sql` with `as` | Runs it the way a public key would, to test policies. Also works with `--write` |
| `sql --as <user id> "…"` | `sql` with `as` | The same for a signed-in user. `SELECT id, email FROM auth.users` lists them |
| `sql --write "…"` | `sql_write` | Changes rows |
| `users` | `users_list` | Lists the app's [users](11-sign-in.md), the newest first. `--search` finds them by a part of the address |
| `users <id or email>` | `users_list` with `search` | Shows one |
| `users create <email>` | `users_create` | Adds one without an email, with `--role`. `--env-file` gives them the password on the line `USER_PASSWORD` of that file, which is made up if there is none |
| `users update <id or email>` | `users_update` | Changes `--role`, or whether they can sign in with `--block` and `--unblock` |
| `users delete <id or email>` | `users_delete` | Deletes one |
| `users settings` | `users_settings` | Shows how people sign in, which addresses others need, and what is still missing |
| `files` | `files_list` | Lists the [buckets](12-files.md) and the space that's used |
| `files <bucket>` | `files_list` with `bucket` | Lists its files, with `--prefix`, `--after` and `--limit` |
| `files <bucket>/<path>` | `files_get` | Shows one, with an address of its content |
| `files upload <file> <bucket>/<path>` | `files_upload` | Uploads one. `--type` if the name doesn't say it, and `--replace` |
| `files download <bucket>/<path> [file]` | `files_download` | Saves one on this computer. Never over a file that is there, unless with `--replace` |
| `files delete <bucket>/<path>` | `files_delete` | Deletes one |
| `keys` | `keys_list` | Lists the project's keys |
| `keys create <name> --public` or `--secret` | `keys_create` | Creates a key, with `--scopes`, `--days` and `--env-file`. One with `agents:approve` is only made in the dashboard |
| `keys revoke <id>` | `keys_revoke` | Stops a key at once |
| `secrets` | `secrets_list` | Lists the project's [secrets](10-agents.md#secrets), without their text |
| `secrets set <name> --env-file .env` | `secrets_set` | Saves the line `NAME=…` of a file as a secret. `--host` says where agents may send it, and `--webhook` that it only checks what [webhooks](15-webhooks.md) receive. Those for models, emails and sign-in need none |
| `secrets remove <name>` | `secrets_remove` | Removes one |
| `jobs`, `jobs <id>` | `jobs_list`, `jobs_get` | Lists the newest [jobs](13-jobs.md), or shows one with its attempts. `--name`, `--status`, `--before` and `--limit` narrow the list down |
| `jobs start <name> --input '<json>'` | `jobs_start` | Queues an agent or a job from `stacship.toml`, with `--at` for later and `--priority` |
| `jobs cancel <id>`, `jobs retry <id>` | `jobs_cancel`, `jobs_retry` | Cancels one that waits, or tries a dead one again |
| `jobs secret --env-file .env` | `jobs_secret` | Makes or replaces the secret that signs jobs for your server, and writes it to the file. `--at-once` stops the old one now |
| `schedules` | `schedules_list` | Lists the [schedules](14-schedules.md) with their next and last time |
| `schedules pause <name>`, `schedules resume <name>` | `schedules_pause`, `schedules_resume` | Stops one until it's resumed |
| `webhooks` | `webhooks_list` | Lists the [webhooks](15-webhooks.md) with their address, missing secrets and the last event |
| `webhooks test <name>` | `webhooks_test` | Sends a [test event](15-webhooks.md#sending-a-test-event), which really starts the work. `--event`, and `--body` or `--body-file` |
| `sdk typescript <folder>`, `sdk dart <folder>` | `sdk` with `language` and `folder` | Adds the [SDK](18-sdks.md) and the types of the project's tables to an app |
| `sdk` | `sdk` | Updates every SDK in the project's folder. `deploy` says when one is old |
| `usage` | `usage` | Shows what the project uses next to its [limits](20-limits.md): database, files, requests, computing and models |
| `backups` | `backups_list` | Lists the [backups](22-backups.md) of the project's database, and what was restored |
| `backups restore <id> --confirm <reference>` | – | Puts the database back to one of them, and says how to undo it. For a person's login only |
| `activity` | `activity` | Lists who [changed what](19-accounts-and-activity.md#activity) in the project, for owners and admins. `--team` for a whole team, `--before` and `--limit` for older ones |

`stacship --help` lists every option.

## For programs and coding agents

- **Commands work from any folder inside the project.** They use the closest `stacship.toml` above, or the folder in `--dir`. Only `init` and `mcp` stay in the current folder, so that a new project can be inside another one.
- **`--json`** prints the API's answer. Errors have the API's shape: `{"error": {"code", "message", "fix"}}`.
- **Exit codes:** 0 done, 1 failed, 2 waiting for a person, 3 the watched run or job still goes on.
- **Nothing asks a question.** Without a terminal, `login` prints the address and the code and ends with 2. Run it again once the person approved it.
- **`init` writes** `stacship.toml`, `migrations/`, `policies/`, `agents/`, `AGENTS.md`, a skill in `.claude/skills/stacship/` with guides to the SDK, to writing agents, to work that starts by itself and to live updates, and `.mcp.json`. It only changes its own part of files that exist, so a copied example keeps its settings in `stacship.toml`. Running it again after an update brings them up to the installed version. It also makes a new key when the saved one lacks a scope that the command needs, such as `storage:write` or `jobs:write`. The old key keeps working until you revoke it.

## Watching a run or a job

`--watch` works with `agents run`, `logs` and `retry`, and shows what happens while it happens.

```bash
stacship agents run menu_editor --input '{"menu_id": 1}' --watch
```

- **In a terminal** it goes on until the run ends, also while a person decides something. `Ctrl+C` only stops watching, not the run.
- **For programs** it ends after 100 seconds, or when a person has to decide something, because coding agents stop a command that takes too long. The exit code says which: 0 completed, 1 failed or cancelled, 2 waiting for a person, 3 still going on. `--timeout` changes the seconds.
- **The tools** `agents_run`, `runs_get` and `runs_retry` wait up to 50 seconds (`wait`), and say how to go on when the run hasn't ended.
- **If the connection drops**, it continues after the last event it showed.

`jobs <id>`, `jobs start`, `jobs retry` and `webhooks test` take it too, and wait for the end of the job: 0 done, 1 dead or cancelled, 3 still going on. **An agent's job is done when its run has started**, so go on with `logs <run> --watch`, which the command shows. The tools `jobs_get`, `jobs_start`, `jobs_retry` and `webhooks_test` have `wait` for this.

## Where things are kept

| What | Where |
| --- | --- |
| Project and server address, and the settings for [sign-in](11-sign-in.md#settings), files, [jobs](13-jobs.md), schedules, webhooks, changes and live tables, no secrets | `stacship.toml`, to be committed |
| Login (90 days), the key from `init` (90 days), and the server of the last `login` with an address | `~/.config/stacship/credentials.json`, readable only by the user |

`STACSHIP_KEY` replaces the saved key, for CI. When `stacship.toml` names a server, set `STACSHIP_URL` as well: a folder may not decide where a key from the environment is sent. Keys only go over HTTPS, or to this computer. For a server whose certificate isn't from a public authority, `STACSHIP_CA_FILE` is a file with the certificates to trust **instead of** the public ones. If your files are at a storage with a public certificate, put those into the file as well.

## What it can't do

- **Approve a deploy, or delete a project or bring it back.** A person does that in the dashboard, and deleting asks for their password. No API exists for it.
- **Restore a backup with a tool.** `backups_list` shows the command, and a person runs it.
- **Decide what an agent asks.** A person does that on the run's page, whose address the command shows. The API for it needs a key with `agents:approve`, which only the dashboard makes.
- **Change tables or policies with SQL.** SQL from the CLI logs in to Postgres as its own role, `<project>_sql`, which can't become the owner of the tables. Changing them goes through files and `deploy`, where the approval is.
- **Show a secret key to a model.** The `keys_create` tool only makes one when it can write it to a file.
- **Show a secret again**, or take one from the command itself, which a shell's history and a coding agent's chat would keep.
- **Show the secret that signs jobs.** `jobs secret` and the tool `jobs_secret` only write it to a file.
- **Show the password of a test user.** `users create --env-file` writes it to a file. There's no option for a password in the command.
- **Reach files outside the project's folder with a tool.** `files_upload` and `files_download` refuse such paths, and links that lead out. The commands take any file, because a person types them.
- **Replace the signing key.** An owner or admin does that on the page with the sign-in settings.
- **Change the monthly limit for models.** An owner or admin does that on the project's Agents page.

`sql` reads every row, also those that policies hide from users. Rows and files may contain text written to mislead a model, and the tools tell the model so, but that is advice and not a guarantee. An agent that only builds the schema doesn't need the SQL tools.

## Try it from this repository

```bash
cargo build -p stacship-cli
```

The command is then `target/debug/stacship`. It uses `http://localhost:8000` unless told otherwise.

`scripts/cli-test.sh` runs all of this against a real server, from signing in to a deploy that waits for a person. It also adds and updates the SDKs, takes the example agents and settings out of the guides, deploys, runs and watches them with a stand-in for the model, and goes back to an earlier version. Users and files are managed with commands and with tools. `app/tests/guide.rs` checks that the policies in the guide do what it says.
