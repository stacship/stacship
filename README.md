# StacShip

A backend as a service that also runs your agents, in one Rust program. You get a Postgres database with an API and policies, sign-in, file storage, background work and live updates, like with Supabase. Agents are functions in the same project: they call models, wait for days, ask a person for approval, and go on after a crash.

It follows two principles:

1. **Cheap to run.** One program, and nothing runs while a project or an agent is idle. The web server and both workers take about 80 MB together while nobody uses them.
2. **Built for coding agents.** Everything works from files, the command line or MCP. The dashboard is where people review, approve and watch.

> **Version 0.1.0, beta.** Everything below works and is tested, but few people have used it, and it's built on [Laravel Rust](https://laravel.com/rust), which is a beta too.

## What it does

| | |
| --- | --- |
| [Database](docs/08-data-api.md) | A Postgres database for each project, an API for its tables, and row-level security that decides who sees what |
| [Sign-in](docs/11-sign-in.md) | Email and password, codes, Google, Apple, and users of other services |
| [Files](docs/12-files.md) | Buckets with policies, in any S3 storage |
| [Agents](docs/10-agents.md) | Written in Rust, compiled to WebAssembly and run in a sandbox. Each finished step is saved |
| [Jobs](docs/13-jobs.md), [schedules](docs/14-schedules.md), [webhooks](docs/15-webhooks.md), [changes](docs/16-changes.md) | Work that starts later, regularly, from another service, or when a row changes |
| [Live updates](docs/17-live.md) | Apps see changes to rows, files, runs and jobs at once, within what policies allow |
| [SDKs](docs/18-sdks.md) | TypeScript and Dart, with the types of your own tables |
| [Command line and MCP](docs/09-cli-mcp.md) | The same actions for you and for your coding agent |

An agent looks like this:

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
    run.approval("publish", &edit).await?; // waits for a person, for days if needed
    run.step("save", menu.update(&edit)).await?;
    Ok(edit)
}
```

This one needs a key of the model's provider, which you save as a secret of the project. Agents that call no model need none.

## Try it on your computer

With [Docker](https://docs.docker.com/get-started/get-docker/), in a new folder:

```bash
curl -fLO https://github.com/stacship/stacship/releases/latest/download/compose.yml
docker compose up -d --wait
docker compose exec web stacship-server accounts:invite ada@example.com
```

The last one prints a link for your account. StacShip is then at `http://localhost:8080`, with Postgres and a storage for files. This is for trying it, see [StacShip in Docker](docs/28-docker.md).

Then install the command, on a Mac or on Linux, and use a project from your app's folder:

```bash
curl -fsSL https://github.com/stacship/stacship/releases/latest/download/cli.sh | sh
stacship login http://localhost:8080         # open the link and approve the code, in the dashboard
stacship init                                # a project for this folder, and a guide for your coding agent
```

**`stacship init` writes everything a coding agent needs to know into the folder**, about tables, policies, sign-in, files, schedules and agents. So go on with a sentence such as "Build the backend for our running club with StacShip". By hand, tables go into `migrations/`, who sees what into `policies/`, agents into `agents/`, and `stacship deploy` applies them. [The command line](docs/09-cli-mcp.md) has the rest.

Without a terminal that someone watches, `stacship login` ends after it printed the link. Run it again after approving. Agents are compiled on your computer. For them you need [Rust](https://rustup.rs) 1.99 or newer, and `rustup target add wasm32-unknown-unknown`.

[`examples/shared-lists`](examples/shared-lists/) is a whole app with a website, a phone app and an agent.

## Run it on a server

You need an empty server with Ubuntu 24.04 or newer, 4 GB of memory and 5 GB of free disk, and a domain that points to it. Write your domain and your own address in place of these:

```bash
curl -fsSL https://github.com/stacship/stacship/releases/latest/download/install.sh | sudo bash -s -- stacship.example.com ada@example.com
```

It may ask where files should go, and ends with a link for your account. Then:

1. **Save `APP_KEY`** from `/etc/stacship/stacship.env` in your password manager. Without it, nobody can open the copies of your projects, or their secrets.
2. **Set up a mail server** with `MAIL_MAILER=smtp` and the `SMTP_` settings in the same file, then run `stacship-server restart`. Until then nobody can sign up in your apps with an address, because the code reaches nobody.
3. On your own computer, install the command as above, and run `stacship login stacship.example.com`.

`stacship-server update` brings a new version later, without a pause for your apps. [Running a server](docs/23-running-a-server.md) has the rest: emails, inviting people, who can open the dashboard, backups and alerts.

## Run it from the source

To change StacShip itself, you need [Rust](https://rustup.rs) 1.99 or newer, [Bun](https://bun.sh) and Postgres 18. Node.js isn't needed. On a Mac, `brew install postgresql@18` installs Postgres. Elsewhere, set `PG_BIN` to the folder with `initdb` and `pg_ctl`, such as `/usr/lib/postgresql/18/bin`.

```bash
git clone https://github.com/stacship/stacship.git && cd stacship
rustup target add wasm32-unknown-unknown
scripts/dev-db.sh start                      # a Postgres of its own, on port 54318
cd app                                       # everything below runs in this folder
cp .env.example .env
cargo run -- key:generate
cargo run -- migrate
bun install && bun --bun run build
bun --bun run dev                            # http://localhost:8000
```

Create an account at `http://localhost:8000`. No email is sent on your computer: the link that confirms your address is in the output of the last command.

Files need an S3 storage. `brew install garage` and `scripts/dev-storage.sh start` run a small one, and `scripts/dev-storage.sh env` prints the settings for `app/.env`. Then run `cargo run -- storage:prepare` in `app/` once.

`cargo install --path crates/cli` installs the command from the source. It uses `http://localhost:8000` when nothing says otherwise.

## Documentation

[docs/README.md](docs/README.md) lists everything, from the first table to restoring a server.

## Take part

Questions, problems and ideas are welcome in the [issues](https://github.com/stacship/stacship/issues). [CONTRIBUTING.md](CONTRIBUTING.md) says how to send a change. Please report security problems [privately](SECURITY.md).

## Licences

StacShip has the [AGPL-3.0](LICENSE). You can use it for everything, also for a business. If you change it and let others use your version over a network, you have to offer them its source. `SOURCE_URL` in the settings is the address that the dashboard shows for that.

What becomes part of your own app has the MIT licence, so it comes without such conditions:

- both SDKs in [`sdk/`](sdk/LICENSE)
- the crate for agents and what it needs: [`crates/stacship`](crates/stacship/LICENSE), [`crates/stacship-macros`](crates/stacship-macros/LICENSE) and [`crates/protocol`](crates/protocol/LICENSE)
- what `stacship init` writes into your folder: [`crates/cli/src/guide`](crates/cli/src/guide/LICENSE) and [`crates/cli/src/agents`](crates/cli/src/agents/LICENSE)
- the [examples](examples/LICENSE)

`vendor/tokio-postgres` is a copy of someone else's work, with its own [licences](vendor/tokio-postgres/README.md).

Copyright (c) 2026 Zubair Naeem
