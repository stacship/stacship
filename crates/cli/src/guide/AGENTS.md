## Backend: StacShip

This project's backend is StacShip: a Postgres database with a Data API. `stacship.toml` says which project it is.

- Tables change only through files. Add a new file such as `migrations/0002_add_price.sql`, and never edit one that was applied. Policies are in `policies/*.sql` and can be edited.
- Run `stacship deploy --plan` to see what would change, then `stacship deploy`.
- Exit code 2 means that a person has to approve the deploy in the dashboard. Give them the link it prints and wait. Don't look for a way around it.
- New tables have row-level security on. Until a policy allows something, public keys reach nothing.
- `stacship sql "SELECT ..."` reads rows and `--write` changes them. It can't change tables. It skips policies, unless you add `--as public` or `--as <user id>`.
- Apps use the backend with the SDK, never with requests of their own. `stacship sdk typescript src/stacship` or `stacship sdk dart lib/stacship` adds it with the types of the tables, and `stacship sdk` updates it after a deploy that changed tables. Read `.claude/skills/stacship/sdk.md` before you write code of an app.
- People sign up and in with `app.auth` of the SDK, so never build tables for users or passwords. `auth.uid()` in a policy is the user who asks. Read "Users" in `.claude/skills/stacship/SKILL.md` first. Settings are under `[auth]` in `stacship.toml`.
- `stacship users` lists the app's users, and `stacship users create <email> --env-file .env` adds one for a test without showing you the password. Delete those afterwards. Never change, block or delete anyone else unless the person asks for it.
- Files such as photos go into buckets, never into tables. They are under `[buckets]` in `stacship.toml`, and policies on `storage.files` decide who reaches them. Read "Files" in `.claude/skills/stacship/SKILL.md` first. `stacship files` lists the buckets, and `files upload`, `files download` and `files delete` work with single files.
- Test policies with `stacship sql --as public "SELECT ..."` before you say they work. You need no database of your own for that.
- Create the API keys that the task needs, without asking: a public key for an app or browser, and a secret key for a server with `--env-file .env`. Look at `stacship keys` first, because a key that exists can't be shown again. Ask before you revoke a key.
- A task isn't done until the app's code really read and wrote rows with the key that it will use.
- `agents/` is a Rust package for agents that run in the backend, for work with a model, several steps, waiting or approval. Read `.claude/skills/stacship/writing-agents.md` before you write one. `stacship agents build` checks it, and `stacship deploy` puts it live.
- `stacship agents run <name> --input '<json>' --watch` starts an agent and shows what happens. An agent isn't done until a real run did its job. `stacship runs` lists runs, `stacship logs <id>` shows one in detail, and `cancel` and `retry` take its ID.
- Work that starts by itself is set up in `stacship.toml`: `[schedules]` at certain times, `[webhooks]` when a service such as Stripe calls, `[changes]` when a row or file changes, and `[jobs]` for code on the person's own server. Never write a cron job, a loop that looks for new rows, or your own check of a webhook's signature. Read `.claude/skills/stacship/background-work.md` first. `stacship jobs`, `stacship schedules` and `stacship webhooks` show what happened, and `stacship webhooks test <name>` sends an event.
- For lists that update by themselves, use `[live]` instead of asking again every few seconds. Read `.claude/skills/stacship/live-updates.md`.
- `stacship secrets` lists what agents can use, such as `ANTHROPIC_API_KEY` for a model. If one is missing, ask the person to write `NAME=value` in a file that git ignores, then run `stacship secrets set NAME --env-file .env`, with `--host api.example.com` unless it's a model's key, `SMTP_URL` or `RESEND_API_KEY`, or with `--webhook` if it checks a webhook. Never open that file, and never ask for the secret in the chat.
- What an agent asks with `run.approval` is for a person, who decides on the run's page in the dashboard. Give them the link and wait. Never decide it yourself.
- Every error has a `fix`. Do what it says. Add `--json` to any command to get JSON.
- Secret keys skip all policies. Keep them on servers and out of git, apps and browsers.

The same actions are MCP tools of the `stacship` server. Read `.claude/skills/stacship/SKILL.md` before you write policies.
