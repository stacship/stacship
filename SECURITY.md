# Security

**Please don't open an issue for a security problem.** Report it privately: [Report a vulnerability](https://github.com/stacship/stacship/security/advisories/new). Only you and those who maintain StacShip can read it there.

What helps: the version or commit, what someone could reach or do, and the steps to repeat it. Try it on a StacShip of your own, never on someone else's server or data.

You get a first answer within a week. When there is a fix, it's published together with a description, with your name if you like. There is no payment for reports.

## Which versions get fixes

Only the newest one, until 1.0.

## What we most want to hear about

- One project reaching the data, files, runs, jobs or keys of another
- A user of an app getting more than its policies allow
- An agent leaving its sandbox, or reaching secrets or private addresses
- Someone acting as another person in the dashboard or the API
- SQL of a customer that reaches more than its own database
- Secrets in logs, errors or answers

How StacShip protects these is in [docs/04-architecture.md](docs/04-architecture.md) and [docs/21-abuse.md](docs/21-abuse.md).

**Not a security problem:** that whoever runs a server can read what is stored on it, and that a policy which allows everything allows everything.
