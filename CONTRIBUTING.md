# Taking part

Reporting a problem, asking a question or suggesting something needs no agreement and no code. Use the [issues](https://github.com/stacship/stacship/issues). Security problems go [another way](SECURITY.md).

Be kind, and talk about the matter instead of the person. Whoever attacks or harasses others is asked to stop, and blocked if they don't.

## Before you write code

For anything larger than a small fix, open an issue first. StacShip leaves things out on purpose, and it would be a pity if your work couldn't be used. [docs/02-vision.md](docs/02-vision.md) has the principles and the decisions with their reasons.

A change has a good chance when it

- keeps an idle project and a sleeping agent free of processes and connections,
- works from files, the command line and MCP, not only in the dashboard,
- comes with a test, and with the docs that describe it.

## Set it up

The [README](README.md#try-it-on-your-computer) says how to start StacShip. For the tests you also need:

```bash
scripts/build-example-agent.sh     # the agents that tests run
scripts/dev-storage.sh start       # needs Garage 2: brew install garage
```

## Check your change

GitHub runs the same for each pull request, and needs no secret for it.

| When you changed | Run |
| --- | --- |
| Rust | `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` |
| The crate for agents, its macros or the protocol | `scripts/build-example-agent.sh`, then `cargo test` in `crates/stacship` |
| The dashboard | in `app/`: `bun --bun run types:check`, `bun --bun run check`, `bun --bun run build` |
| Agents, jobs or anything that has to survive a crash | `cargo build -p app --example proof_worker && scripts/crash-test.sh` |
| The command line, MCP or signing in with it | `cargo build -p app -p stacship-cli --bins && scripts/cli-test.sh` |
| The API, `app/openapi.json` or an SDK | `scripts/sdk-build.sh`, then `scripts/sdk-test.sh` |
| The docs | `scripts/check-docs.py`, which finds links that lead nowhere |

[CLAUDE.md](CLAUDE.md) has more commands and the rules of the code. It's written for coding agents and just as useful for people.

**Code from a coding agent is welcome.** StacShip is built with them too. Read and understand what you send, and say in the pull request what you tested yourself.

## The agreement

You keep the copyright of what you write. So that it can be part of StacShip, you agree to the [contributor agreement](CLA.md) once, by writing this in your first pull request:

> I have read the contributor agreement (CLA.md) and agree to it.

**Why it's needed:** the owner of StacShip also runs a hosted version with parts that aren't public. Under the AGPL alone, your code couldn't be used there. The agreement allows it, and promises that your code stays open source here.

## Releases

StacShip is at version 0.1.0. Until 1.0, a new version may change things that apps use. The API's `/v1` only gets additions.
