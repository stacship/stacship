# Roadmap

What works, what comes next, and what is left out for now.

## Works today

- **Projects and database:** each project has its own Postgres database, migrations and policies from files, an API for rows, a table browser and an SQL editor
- **Agents** in Rust, with models, secrets, approvals, files and runs that survive a crash
- **Sign-in and files** for the users of your app
- **Jobs, schedules, webhooks, changes and live updates**
- **SDKs** for TypeScript and Dart, the command `stacship`, an MCP server and guides for coding agents
- **Running a server:** installing and updating with one command, accounts by a link, emails through any mail server, a setting for who opens the dashboard, updates without a pause, limits, a watchdog, backups, a tested restore, checks and metrics
- **[Docker](28-docker.md)** to try it on a computer, and an installer for the command on macOS and Linux

[06-findings.md](06-findings.md) says how each was tested. **Not tried yet, because it needs an account at someone else:** a call to a real model, Resend, sign-in with the real Google and Apple, and storage at Cloudflare R2 or Amazon S3. Tests use stand-ins for them.

## Next: 0.2

- **Export and import:** a project moves from one StacShip to another, with its rows, users, files, agents and settings

## Ideas

Nobody works on these yet. If one matters to you, say so in an issue.

- Import from Supabase
- "Or" between filters, rows of related tables in one request, and upserts, see [the API for rows](08-data-api.md#not-there-yet)
- Presence and messages between people who are online
- Several servers for one StacShip

## The hosted version

Zubair Naeem, who owns StacShip, is preparing a hosted version. It's this project with a website, plans and protection against strangers in files of its own. It isn't open yet.

Shared work happens here first. Where the hosted version needs another answer, this project asks `app/src/edition/`, and its answer here is "none of that".
