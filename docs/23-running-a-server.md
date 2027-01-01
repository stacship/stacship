# Running a server

How to set up a server for StacShip, send new versions to it, and hear about it when something is wrong. What the tests showed is in [06-findings.md](06-findings.md).

One server has everything: Postgres, StacShip's web server, two workers and the scheduler, and Caddy in front for HTTPS. The smallest that was tried has 2 processors and 4 GB.

## Installing it

You need an empty Ubuntu server (24.04 or newer) where you are root, and a domain that points to it. Arm and Intel processors both work. On the server:

```bash
curl -fsSL https://github.com/stacship/stacship/releases/latest/download/install.sh | sudo bash -s -- stacship.example.com ada@example.com
```

The first is your domain, the second your own address. It loads finished programs and compares them with the checksums of the release, installs Postgres and Caddy from their archives, writes the settings, makes the keys, and starts everything. It asks where files go: on this server, or in an S3 storage. **At the end it prints a link for your account**, so no email is needed.

Then:

1. **Save `APP_KEY` from `/etc/stacship/stacship.env` in your password manager.** Without it, nobody can open the projects' secrets, not even with a backup.
2. Set up [emails](#emails).
3. Set up the [backup of the whole server](22-backups.md#the-whole-server).

It refuses a server that already has Postgres, Docker or a website, because it changes all three, and a domain that leads nowhere. `--anyway` goes on. When something fails halfway, run the same command again. Without a terminal, it doesn't ask: `--files here` or `--files s3` says it, and without either, files stay on the server.

**Settings** are in `/etc/stacship/stacship.env`, each with a comment. A value with a space, `#` or `$` needs quotes, such as `'a b'`. After a change:

```bash
stacship-server restart
```

With a mistake in the settings, it says which line is wrong, and StacShip runs on with the old ones.

`stacship-server <command>` runs any command of StacShip on the server. `stacship-server list` shows them.

### Files and backups on the same server

With `--files here`, they go to Garage, a small S3 storage that answers on port 8443 of the same domain. **With one disk, files and backups are gone when that disk breaks,** so this is for trying StacShip or for a server at home, not for customers. A server without it gets it later with this, as root:

```bash
/opt/stacship/current/deploy/storage/setup.sh
```

## People

**Nobody can sign up at first.** There are three ways in:

- **A team invites them**, on its page "Members". They get an email, and the page has the same link to copy. With it they choose a name and a password, and they're in the team. Someone who has an account already logs in with it.
- **You make a link on the server**, for someone who gets a team of their own. It works once, for 7 days:

```bash
stacship-server accounts:invite ada@example.com
```

- **Everyone can sign up** with `SIGN_UPS_A_DAY` at a number, or empty for as many as come. They confirm their address with an email. From then on, a team's link alone isn't enough any more, because nobody knows who made the team: people sign up as everyone does. A new team can only bring in people within that number for its first 7 days.

**Whoever has such a link can use it**, so send it only to the person it's for.

## Emails

Without a mail server, emails end up in StacShip's log, and **this server can't tell you when something is wrong.** Any mail server works. In `/etc/stacship/stacship.env`:

```
MAIL_MAILER=smtp
MAIL_FROM_ADDRESS=stacship@example.com
SMTP_HOST=smtp.example.com
SMTP_USERNAME=…
SMTP_PASSWORD=…
```

Then restart, and try it:

```bash
stacship-server restart
stacship-server emails:test ada@example.com
```

- **`SMTP_ENCRYPTION`** is `starttls` (port 587, as most have it), `tls` (port 465), or `none`, for a mail server on the same machine. To any other, a password never travels without encryption. `SMTP_PORT` is for another port.
- **Many providers close port 25, and some 465 and 587, too.** If the test says that nothing answers, ask your provider, or use port 2525 where your mail service has it.
- `SMTP_AUTHORITY` is a file with the certificate of your own authority, for a mail server inside a company.
- With a key from [Resend](https://resend.com), use `MAIL_MAILER=resend` and `RESEND_API_KEY` instead.

A project can have [a mail server of its own](11-sign-in.md) for the emails to its users.

## Who can open the dashboard

`DASHBOARD_ACCESS` in the settings says from where. **The API for apps and the command `stacship` work from everywhere**, whatever it is.

| | |
| --- | --- |
| `everyone` | From everywhere, with an account |
| `203.0.113.7,10.0.0.0/8` | From these addresses and networks |
| `local` | Only from the server itself, through a tunnel of SSH |
| `off` | From nowhere |

With `local`, run this on your own computer, leave it running, and open `http://localhost:8002`:

```bash
ssh -N -L 8002:localhost:8002 root@stacship.example.com
```

- **Links in emails have your domain.** With `local`, put `http://localhost:8002` in place of `https://stacship.example.com`. `accounts:invite` prints it that way.
- Safari doesn't keep you logged in through the tunnel, because it wants HTTPS for that. Use another browser there.
- `stacship login` asks you to approve it in the dashboard, so that step needs the dashboard, too.
- **A mistake in this setting lets nobody in**, and `server:check` says so.

### Only for your own devices, with Tailscale

A server in a Tailscale network needs no domain and no open port at home. Turn on "HTTPS Certificates" on Tailscale's page "DNS", and use the server's name there as the domain, such as `stacship.tail1234.ts.net`. Caddy gets the certificate from Tailscale. The name appears on the public list of certificates, but only devices in your network reach the server.

**So webhooks from outside and sign-in with Google or Apple don't work there.** Tailscale's own port stays open in the firewall, so that devices reach it directly.

## Updating

```bash
stacship-server update
```

It gets the newest version, compares the checksum, and keeps a copy of your settings in `/var/lib/stacship-backup/settings`. With `--check` it only says whether there is one. Then, in this order:

1. The control database is updated. **Migrations only add things**, so the old version goes on with them and can come back.
2. The new web server starts next to the old one, without visitors. If it doesn't answer, it's removed again.
3. The databases of all projects are updated.
4. The workers are replaced. If the new ones don't run, the old ones come back.
5. Caddy sends new requests to the new web server. The old one finishes those it has, then stops. Whoever watches live connects again by themselves.

So **visitors notice nothing, also when the version is broken.** If you find a mistake later, this goes back to the version before:

```bash
stacship-server update --back
```

The last five versions stay in `/opt/stacship/releases`.

## When something is wrong

Every minute, `server:check` looks at the server and **writes to `SERVER_EMAIL`** when something is wrong for two minutes. The email says what to do. It comes again after a day if it's serious, otherwise after a week, and once more when it's solved.

| It looks at | You hear about it when |
| --- | --- |
| Processes, Postgres and the website | One doesn't run or answer |
| Disk and memory | Less than 15% and 20 GB of the disk or 8% of the memory is free. The disk is serious below 5% |
| Connections to Postgres | 85% are used |
| StacShip's own work | It waits for more than 5 minutes, or failed |
| Backups | A copy of the server or of a project is missing, the storage refuses changes, or no copy could be restored for 15 days |
| Projects | One was stopped 30 times within an hour because its SQL used too much |
| Settings | There is no file storage, emails reach nobody, or `DASHBOARD_ACCESS` has a mistake |
| Ubuntu | An update waits for a restart. Ubuntu's security updates are installed by themselves. **Postgres, pgBackRest and Caddy aren't**: run `apt update && apt upgrade` now and then, at a quiet time |

See it at any time, without an email:

```bash
stacship-server server:check --only-show
```

**A server that is gone can't write an email.** So set `SERVER_PING_URL` to the address of an outside service, such as Healthchecks.io. It's called every minute while nothing serious is wrong, and that service writes to you when the calls stop.

**Numbers over time:** `https://<your domain>/metrics` has them in Prometheus's format, for whoever sends `METRICS_TOKEN` as a bearer token. They have no names of projects or people.

**The log** is JSON, one line for each entry except when a process starts, and kept for 30 days or 1 GB:

```bash
journalctl -u 'stacship-*' -o cat -n 100
```

It has errors, but no addresses of visitors, no keys and no list of requests. Caddy doesn't keep one either.

## What setup.sh changes

| | |
| --- | --- |
| Postgres | `conf.d/stacship.conf`: memory by the size of the server, 1,024 locks for each transaction, no parallel workers, and a small queue for messages. Only reachable on the server itself |
| Memory of one connection | At most 1 GB on top of what all share. A query that wants more fails alone, where Linux would otherwise stop all of Postgres |
| Services | `stacship-web@8000` or `@8001`, `stacship-jobs`, `stacship-agents`, `stacship-scheduler`, and `stacship-check` each minute. They run as the user `stacship`, may write only to `/var/lib/stacship`, and start again when they end |
| HTTPS | Caddy with a certificate from Let's Encrypt or ZeroSSL, which it renews itself. Your own sites go into `/etc/caddy/sites/` |
| Firewall | Only SSH, HTTP and HTTPS can be reached from outside, Tailscale's port if it's there, and those in `FIREWALL_PORTS`. Port 8002 is only for tunnels of SSH and can't be reached. A port of SSH that you change needs `setup.sh` again **before** you log out |

Your own changes to Postgres go into another file in `conf.d` that sorts after `stacship.conf`. `setup.sh` writes its own files again.

## Someone lost their second factor

First make sure that it's really that person, in another way than by email. Then:

```bash
stacship-server accounts:reset-second-factor ada@example.com
```

They get an email about it, and it's in their activity.

## After losing the server

1. Let the domain point to a new, empty server. Put the old `stacship.env` into `/etc/stacship/` there, but not `backup.env` yet, and run the command from [Installing it](#installing-it) with `--prepare` at its end. It starts nothing. If the file is lost, run it all the same, and then put in the old `APP_KEY`.
2. Now add `backup.env`, and run the command that it printed. It brings all databases back.
3. Run the command from the first step again, without `--prepare`.

`scripts/rebuild-test.sh` tries this with `setup.sh` and `ship.sh`: it destroys a server while people use it and rebuilds it on an empty Ubuntu, from the storage and the two files in your password manager. **It takes about a minute and a half**, plus the time for loading a larger backup. Up to a minute of the newest changes is lost, and files, keys, sign-ins, secrets and sleeping agents are as before.

## For whoever changes StacShip

- **Your own version:** `deploy/setup.sh stacship.example.com ada@example.com` prepares a server, and `deploy/ship.sh root@203.0.113.7` builds what is in your folder and sends it there, about 27 MB. `--back` goes back. On a Mac this needs Zig and `cargo-zigbuild`. `stacship-server update` would replace it with the official one, so keep to one way.
- **A release:** a tag such as `v0.2.0` lets GitHub build the programs for Intel and Arm, and the command for macOS and Linux (`.github/workflows/release.yml`). The workflow then installs the draft on Intel and Arm and uses it, and tries the command on both kinds of Mac. The release is a draft until a person publishes it, and servers only find it then. `STACSHIP_RELEASES` lets `install.sh` and `update` use releases from another address.
- `scripts/install-test.sh` installs on an empty Ubuntu in a new machine, and updates it while an app writes.
- **A migration must only add**, because old and new run at the same time for a few seconds, and the old one may come back. Remove a column one version after nothing uses it.
- `services/server_health.rs` looks and says what is wrong, `server_alerts.rs` decides when to write, `heartbeats.rs` has the signs of life, and `server_metrics.rs` the numbers.
- `deploy/server/release.sh` runs on the server and comes with each version. Caddy looks for each request whether `/etc/caddy/stacship/second` exists, and so chooses between the two web servers. **Reloading Caddy instead loses requests**, because it closes the connections that visitors keep open. Restarting one web server while Caddy waits loses them, too.
- `scripts/server-test.sh` tries all of this on a Linux machine, and `scripts/rebuild-test.sh` the rebuilding. `scripts/steady-use.sh` lets people use a server for a day, also a real one over SSH.
- **The worker for agents gives memory back at once** (`MIMALLOC_PURGE_DELAY=0` in its service, and a thread of its own for compiling). Without both, it kept up to 144 MB with the agents of eight projects.
- **No process uses huge pages** (`MIMALLOC_ALLOW_THP=0` in every service). With them, each needs about twice the memory and gets no faster. A server that was prepared earlier gets this by running `setup.sh` again, and then `stacship-server restart`.

## Not yet

- **Docker for a server**, with HTTPS and backups. [Docker](28-docker.md) is only for trying it.
- **No outside service for emails, storage or alerts was tried yet**, only stand-ins for them.
- **Projects on a Postgres of their own** (`PROJECT_SERVER_URL`) aren't measured by the check.
- After a restart of the whole server, StacShip is away until it has started again.
