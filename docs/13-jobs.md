# Jobs

A job is work that happens in the background: once, later, or again when it fails. It's started by its name, and done by one of these:

| Who does it | How |
| --- | --- |
| An [agent](10-agents.md) | Nothing to set up. Its name is enough |
| Your own server | StacShip calls it. The job has a `url` in `stacship.toml` |
| A worker of yours | It asks StacShip for jobs. The job has no `url` |

## Setting up

```toml
# stacship.toml
[jobs.send-invoice]
url = "https://app.example.com/jobs/invoice"
timeout = "60s"
attempts = 5
at_once = 3

[jobs.render-video]
timeout = "10m"
```

`stacship deploy` applies it, and `--plan` shows it first. Everything is optional:

| Setting | Means | Without it |
| --- | --- | --- |
| `url` | Your server, public and with `https://` | A worker fetches the job |
| `timeout` | How long an attempt may take, such as `90s`, `5m` or `2h`. Up to `5m` with a `url`, `24h` for a worker | `60s` |
| `attempts` | How often it's tried, up to 20 | 5 |
| `at_once` | How many of them run at the same time, up to 1,000 | No limit of its own. With `url`, the [plan](20-limits.md) also has a limit for each second |

A project can have 50 of them. A job can't have the name of an agent. Without `[jobs]`, a deploy removes them all. Jobs that still wait then fail, unless there is an agent with that name.

Keys need the scopes below, and only secret keys can have them. Existing keys don't get them. Run `stacship init` again for the one it made.

## Queueing a job

```sh
curl https://your-stacship/api/v1/jobs \
  -H "apikey: $STACSHIP_SECRET_KEY" -H "Content-Type: application/json" \
  -H "Idempotency-Key: invoice-42" \
  -d '{"name": "send-invoice", "input": {"order": 42}}'
```

- **`run_at`** starts it later, up to a year from now: `"run_at": "2027-03-01T08:00:00Z"`. That's also how to remind one user of something.
- **`priority`** is a number from -100 to 100. Higher ones go first, within the project.
- **`Idempotency-Key`** makes it safe to repeat the request. The same key gives the same job, with status 200 instead of 201. With another name or input it's `already_exists`. It counts as long as the job is kept.
- **An agent** started this way has the permissions of a secret key.

An agent starts jobs and other agents with [`run.start()`](10-agents.md#starting-something-from-an-agent), and a [schedule](14-schedules.md) does it at certain times.

| Request | Does | Scope |
| --- | --- | --- |
| `POST /jobs` | Queues a job, also for an agent | `jobs:write` |
| `GET /jobs` | The newest jobs, with `name`, `status`, `before` and `limit` | `jobs:read` |
| `GET /jobs/{id}` | One with its input, result and every attempt | `jobs:read` |
| `POST /jobs/{id}/cancel` | Cancels one that waits | `jobs:write` |
| `POST /jobs/{id}/retry` | Tries a dead one again, with all of its attempts | `jobs:write` |
| `POST /jobs/claim` | Gives a worker jobs to do | `jobs:work` |
| `POST /jobs/{id}/heartbeat` | Says that a job is still being done | `jobs:work` |
| `POST /jobs/{id}/complete` | Reports a result or an error | `jobs:work` |

## What happens to a job

| Status | Means |
| --- | --- |
| `queued` | It waits: for its time, for a free place, or to be tried again |
| `running` | Someone does it, until `lease_until` at the latest |
| `succeeded` | Done. `result` has the answer |
| `dead` | All attempts failed. `error` says why the last one did |
| `cancelled` | Cancelled while it waited, or its user was blocked or deleted |

When a job is given up, the owners and admins of the team [get an email](19-accounts-and-activity.md#accounts), at most one an hour for each job.

A failed attempt is tried again after 10 seconds, then 20, 40 and so on, up to an hour, plus up to 20%.

**A job can be done twice.** If a server or worker stops after the work and before saying so, StacShip can't know. Use the job's `id` to notice it, which is the same for every attempt.

## On your server

First make the secret that proves that a call is from StacShip. A person signs in for this once, and the secret isn't shown:

```sh
stacship jobs secret --env-file .env
```

It writes `STACSHIP_JOB_SECRET` to the file. Running it again makes a new one, and calls are signed with both for a day. `--at-once` stops the old one now, for example when someone else has seen it. Without a secret, StacShip never calls your server, and the attempt fails.

StacShip sends a `POST` in the format of [Standard Webhooks](https://www.standardwebhooks.com), which has libraries for many languages:

```ts
import { Webhook } from 'standardwebhooks';

const webhook = new Webhook(process.env.STACSHIP_JOB_SECRET!);

export async function POST(request: Request) {
    const body = await request.text();
    // Throws when the call isn't from StacShip, or is older than 5 minutes...
    webhook.verify(body, Object.fromEntries(request.headers));
    const { id, name, attempt, input } = JSON.parse(body);

    return Response.json({ invoice: await sendInvoice(id, input.order) });
}
```

| Your answer | Means |
| --- | --- |
| 200 to 299 | Done. The body is saved as the result: JSON, or a text. One over 256 KB isn't kept |
| 202 | It takes longer. Report the end with `/complete`, and send a heartbeat before `lease_until` |
| Anything else, or none within `timeout` | Failed. The start of the answer is saved as the error |

Redirects aren't followed, and private addresses aren't called.

## With a worker

A worker is a program of yours that asks for jobs, so it needs no public address:

```ts
while (true) {
    const { jobs } = await stacship('/jobs/claim', { names: ['render-video'], limit: 1 });
    for (const { id, attempt, input } of jobs) {
        try {
            await stacship(`/jobs/${id}/complete`, { attempt, result: await render(input) });
        } catch (error) {
            await stacship(`/jobs/${id}/complete`, { attempt, error: String(error) });
        }
    }
    if (jobs.length === 0) await new Promise((resolve) => setTimeout(resolve, 5000));
}
```

- **Only fetch what can start now**, up to 20. The time of each job starts when it's fetched.
- **The lease** is `timeout` plus 30 seconds. A heartbeat starts it again. Without a report until then, the attempt has failed and the job goes to someone else.
- **`job_conflict` (409)** means that this attempt no longer counts. Stop working on it.

## Limits

| What | Limit |
| --- | --- |
| Waiting jobs of a project | 10,000, then `rate_limited` |
| Input and result | 256 KB each. What a [webhook](15-webhooks.md) received can have 1 MB |
| Jobs that StacShip delivers for a project at the same time | 10. One that was answered with 202 doesn't count |
| Requests with one key | 3,000 a minute |
| How long a job is kept after it ended | 30 days, or at least 3 when the project's runs and jobs take [too much space](20-limits.md#what-happens-at-a-limit) |

While a project has 100 active [runs](10-agents.md#starting-one), jobs for agents wait. That isn't a failed attempt.

## For whoever runs the server

The worker of the queue `default` delivers jobs, so nothing else has to run. `STACSHIP_LOCAL_JOB_URLS=true` also allows `http://` and private addresses, for developing on one computer. Never set it on a server that others have projects on: they could reach everything that it can.

## In the dashboard and the CLI

A project's **Jobs** page has the queue, the [schedules](14-schedules.md), the [webhooks](15-webhooks.md) and the settings. A job's page shows its attempts, input, result and the run it started. Members can look. Owners and admins can also cancel or retry a job, pause a schedule, send a test event and replace the signing secret. The rest is only changed in `stacship.toml`.

`stacship jobs`, `schedules` and `webhooks` do the same from a terminal, and so do the tools in [09-cli-mcp.md](09-cli-mcp.md). The guide that `stacship init` writes teaches coding agents when to use what.
