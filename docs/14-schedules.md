# Schedules

A schedule starts an [agent](10-agents.md) or a [job](13-jobs.md) at certain times.

```toml
# stacship.toml
[schedules.daily-report]
cron = "0 8 * * 1-5"
timezone = "Europe/Berlin"
starts = "report"
input = { kind = "daily" }
```

`stacship deploy` applies it. `--plan` shows it first, with the next time it's due, which is a good check of `cron`.

| Setting | Means | Without it |
| --- | --- | --- |
| `cron` | When: minute, hour, day of the month, month, weekday | Needed |
| `timezone` | Such as `Europe/Berlin` or `America/New_York` | `UTC` |
| `starts` | An agent, or one of `[jobs]` | Needed |
| `input` | A table that it gets | An empty one |

| `cron` | Means |
| --- | --- |
| `*/15 * * * *` | Every 15 minutes |
| `0 8 * * 1-5` | 08:00 from Monday to Friday, also as `MON-FRI` |
| `30 6,18 * * *` | 06:30 and 18:30 |
| `0 0 1 * *` | The start of each month. `L` instead of `1` is its last day |

If both the day of the month and the weekday are set, either is enough. Once a minute is the most often.

A project can have 50 schedules. Without `[schedules]`, a deploy removes them all. One that starts something that doesn't exist is refused. For a reminder to one user, queue a [job with `run_at`](13-jobs.md#queueing-a-job) instead.

## The time it's for

The input also gets the field `scheduled_at`, in the time zone of the schedule. Agents have no clock, so this is how they know which day it is:

```rust
#[derive(Deserialize, JsonSchema)]
struct Input {
    kind: String,
    scheduled_at: String, // 2027-03-01T08:00:00+01:00
}

#[stacship::agent]
async fn report(run: &Run, input: Input) -> Result<()> {
    let day = &input.scheduled_at[..10]; // 2027-03-01
    // …
}
```

A field with that name in `input` is kept instead. An agent that refuses unknown fields has to list this one. To try the agent without waiting, start it with an input that has a `scheduled_at`:

```sh
stacship agents run report --input '{"kind": "daily", "scheduled_at": "2027-03-01T08:00:00+01:00"}' --watch
```

It runs with the permissions of a secret key, so policies don't limit it.

## When something is in the way

- **StacShip was down:** what was missed runs once as soon as it's back, however often it was due. `scheduled_at` is the first time that was missed.
- **The job before hasn't started yet**, because no worker fetched it or too much else is waiting: there won't be a second one. `last_error` says so.
- **The one before is still running:** the next one starts anyway. `at_once = 1` in `[jobs]` prevents that for your server or worker, but not for agents.
- **10,000 jobs of the project are waiting:** it's tried again every minute.
- **The agent is gone**, after going back to an earlier version: nothing starts, and `last_error` says why. It tries again at the next time.

**When the clocks change**, a time that doesn't exist runs right after the gap, and one that comes twice runs once. That holds for fixed times such as `30 2,14 * * *`. With `*` or `/` in the minute or hour, such as `*/15 * * * *`, the pace stays the same instead.

## Pausing

| Request | Does | Scope |
| --- | --- | --- |
| `GET /schedules` | All of them, with `next_at`, `last_at`, `last_job` and `last_error` | `jobs:read` |
| `POST /schedules/{name}/pause` | Stops it until someone resumes it, also when it's deployed again | `jobs:write` |
| `POST /schedules/{name}/resume` | Goes on with the next time. What was due in between doesn't run | `jobs:write` |

Jobs that are already in the queue go on. Removing a schedule from `stacship.toml` and adding it again also ends a pause.

`stacship schedules`, `schedules pause <name>` and `schedules resume <name>` do the same, and so does the tab "Schedules" on the project's Jobs page.
