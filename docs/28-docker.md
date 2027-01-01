# StacShip in Docker

For trying StacShip on your own computer: web server, workers, Postgres and a storage for files, with one command. **For real use, [install it on a server](23-running-a-server.md).** The Docker version has no HTTPS, only answers your own computer, and has no backup outside of it.

## Starting it

You need Docker with Compose 2.24 or newer (`docker compose version`), and about 1 GB of space. In a new folder:

```bash
curl -fLO https://github.com/stacship/stacship/releases/latest/download/compose.yml
docker compose up -d --wait
docker compose exec web stacship-server accounts:invite ada@example.com
```

The first start builds an image from the finished programs of the release, and compares them with its checksums. The last command prints a link for your account. Nobody can sign up without a link, and no email is needed.

StacShip is then at `http://localhost:8080`. Use that address and not `127.0.0.1`, which gets "Bad request.". To work on a project, [install the command](09-cli-mcp.md#installing-it) and run `stacship login http://localhost:8080`.

## Every day

| | |
| --- | --- |
| `docker compose stop` and `docker compose start` | Pauses and continues. Everything is kept |
| `docker compose logs -f web jobs agents` | What happens in it. Emails need a [mail server](#settings) |
| `docker compose exec web stacship-server` | Any [command of the server](23-running-a-server.md), such as `accounts:invite` |
| Load `compose.yml` again, then `docker compose up -d --wait` | Updates it, and the projects' databases with it |
| `docker compose down` | Removes the containers. The data stays |
| `docker compose down -v` | **Deletes everything:** accounts, databases, files and keys. Nothing brings them back |

It starts again with Docker, also after a crash.

## Settings

Write them into a file `stacship.env` next to `compose.yml`, for example `SMTP_HOST` and what belongs to it for [emails](23-running-a-server.md#emails), then run `docker compose up -d --wait` again.

Ports are different, because Docker itself needs them. When 8080 or 3900 is taken, write other ones into a file `.env` in the same folder:

```
STACSHIP_PORT=8090
STACSHIP_FILES_PORT=3910
```

## What it can't do

- **Phones and other computers don't reach it**, and neither do webhooks from the internet. The ports are only open for this computer.
- **The backups of projects lie in the same place as the projects.** They help against a mistake, not against a broken disk.
- **`stacship-server update` and `restart` are for real servers.** Here, Docker does that.

## For work on it

- Everything is in `deploy/docker/`: `compose.yml`, which has the few lines for the image in it, and `start.sh`, which comes with the programs of the release. So one file is enough to start, and no registry for images is needed.
- **All parts share one network** (`network_mode: service:base`). The address of a file is signed, so it has to be the same for StacShip and for your browser, and `localhost` is the only one that works for both.
- The image is built on Postgres's own, because backups need `pg_dump` of the same version.
- `STACSHIP_RELEASES` takes the programs from another address, such as your own changed version.
- `scripts/docker-test.sh` starts it, builds an app on it, lets the storage and all of Docker crash, and updates it.
