# StacShip: agent-native backend as a service

StacShip is a backend that also runs your agents. Everything here follows two principles:

1. **Cheap to run.** Rust everywhere, one binary, nothing running while a project or agent is idle. Check changes against the memory budgets in `docs/04-architecture.md`.
2. **Built for coding agents.** Every action works from files, the CLI or MCP. The dashboard is where people review, approve and watch.

This is the open source project. The hosted version adds a website and plans in files of its own, see [the end of the roadmap](docs/05-roadmap.md#the-hosted-version).

## Stack

- Laravel Rust (https://laravel.com/rust/docs), in beta. This is Laravel written in Rust, **not PHP**. The version is pinned; do not upgrade it as a side effect. `app/AGENTS.md` says where its docs are and how the app is laid out.
- PostgreSQL 18: one control database, plus one database and role per customer project
- Vue + Inertia + Tailwind for the dashboard, with Bun as the frontend toolchain. There is no Node.js here.
- Agent functions: customers' Rust compiled to WebAssembly, run in wasmtime

## Commands

- `scripts/dev-db.sh start`: private Postgres 18 on port 54318. Don't use another one that runs on this computer.
- `scripts/dev-storage.sh start`: small S3 server for files. `tests/files.rs`, `tests/agent_files.rs`, `tests/backups.rs`, `tests/activity.rs`, `cli-test.sh` and `crash-test.sh` need it. Stop it when you're done.
- `scripts/build-example-agent.sh`: build the agents the tests run. Run it again after changing `crates/stacship`, `stacship-macros` or `protocol`.
- `cd app && bun --bun run dev`: server, both workers and Vite
- `cargo run -p app -- migrate`, then `projects:upgrade`: after changing what a project's database contains. Raise `SCHEMA_VERSION` in `provisioning.rs` and add a part, never edit one that projects already have.
- `cargo run -p stacship-cli -- --help`: the `stacship` command. Also an MCP server (`mcp`).
- `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`
- `cd crates/stacship && cargo test`: the crate customers use, and the examples in its docs. It isn't in the workspace.

These scripts try StacShip as a whole. Run the ones that fit your change:

| After changing | Run | Takes |
| --- | --- | --- |
| Agents, jobs, webhooks, files, backups, restoring | `cargo build -p app --example proof_worker && scripts/crash-test.sh`. Add `agent`, `jobs`, `files` or another part's name for one part | 90 s |
| The CLI, MCP server or sign-in | `cargo build -p app -p stacship-cli --bins && scripts/cli-test.sh` | 60 s |
| The watchdog, limits or `project_database.rs` | the same build, then `scripts/attack-test.sh` | 80 s |
| `sdk/typescript/src` or `app/openapi.json` | `scripts/sdk-build.sh`, which writes `src/api.ts`, `dist/` and Dart's `api.dart`. Don't edit those by hand | 2 s |
| `sdk/`, `crates/cli/src/sdk` or what `GET /tables` says | `scripts/sdk-test.sh`, with `--write` to write the types of the example tables again. Needs Dart | 10 s |
| The SDKs, or code in `crates/cli/src/guide/` | the same build, then `scripts/sdk-server-test.sh` | 30 s |
| `examples/shared-lists/` | the same build, then `scripts/example-test.sh`, with `--write` to give it the newest SDKs. Needs Flutter | 30 s |
| `deploy/` | `scripts/server-test.sh` and `scripts/server-backup-test.sh`, in a Linux machine | 2 min each |
| `deploy/install.sh`, `setup.sh` or `release.sh` | `scripts/install-test.sh`, which makes a new Linux machine and deletes it | 3 min |
| `deploy/docker/` | `cargo build --release -p stacship-cli`, and the server for Linux (its first lines say how), then `scripts/docker-test.sh`, in a Linux machine | 85 s |
| `deploy/cli.sh` | the command for this computer and for Linux, then `scripts/cli-install-test.sh` | 10 s |
| Something that could cost memory or speed | a release build, then `scripts/measure-users.sh` and `scripts/measure-live.sh`. Compare with `docs/06-findings.md` | 75 s |

## Docs

Read the relevant one before designing or writing code. Index: [docs/README.md](docs/README.md).

## Rules

- Record decisions in `docs/02-vision.md`, with the reason. Keep decided and proposed separate.
- Keep logic in `app/src/services/`. Handlers, jobs and workflows stay thin.
- Project data is only reached through the project request path (role + claims in a transaction). Never query a customer database as a superuser.
- Every change to project access needs a test that one project cannot reach another.
- What a person changes leaves an entry in the activity (`services/audit.rs`), in the same transaction and without secrets or SQL.
- A new or changed API route goes into `app/openapi.json` too. API errors come from `ApiError::build`, with a fix.
- UI follows [docs/07-design.md](docs/07-design.md). The accent `#d4f51e` is for primary buttons and very small touches, never text.
- `app/src/edition/`, `app/resources/js/edition/`, `app/tests/support/edition.rs` and `scripts/edition.sh` answer what the hosted version does differently. Keep their names, and put nothing about plans or prices anywhere else.
- `vendor/tokio-postgres` is a copy with one change, see its `README.md`. Take the change along when the version changes.
- A migration of the control database only adds. Old and new versions run at the same time during an update.
- What customers' apps contain has the MIT licence, the rest AGPL-3.0, see [README.md](README.md#licences). Don't copy code from the second into the first.
- Never commit `.env` or keys.
