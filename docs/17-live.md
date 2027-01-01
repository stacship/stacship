# Live updates

An app can watch rows, files, runs and jobs. It gets what matches now, and then every change, usually within a quarter of a second. Everyone only gets what policies let them see.

```toml
# stacship.toml
[live]
tables = ["orders", "messages"]     # and "storage.files" for files
```

`stacship deploy` sets it up, and `--plan` shows it first. A project can have 50 such tables. Without `[live]`, a deploy removes them all. Other tables can't be watched, and cost nothing.

A table needs a primary key without a `timestamptz` or `timetz` in it, because the same moment is written differently in each time zone. Other columns can have any type. Views and partitioned tables can't be watched.

## Watching

```
POST /api/v1/live
apikey: <key>
Authorization: Bearer <the user's token>

{"rows": {"open": "orders?status=eq.open&order=created_at"}, "runs": ["0197f3a0-…"]}
```

| Field | What it takes | Needs |
| --- | --- | --- |
| `rows` | Queries of the [Data API](08-data-api.md), each with a name you choose. `select`, filters, `order` and `limit` work, `offset` and `count` don't. `select` has to include the primary key | `data:read` |
| `files` | Buckets, each with a name you choose, such as `photos?prefix=trips/`. `limit` works too | `storage:read` |
| `runs` | IDs of runs. A user can only watch their own | `agents:run` |
| `jobs` | IDs of jobs | `jobs:read`, a secret key and no user |

The answer is a stream of server-sent events (SSE) that stays open:

```
event: rows
data: {"query":"open","key":["id"],"rows":[{"id":1,"status":"open"}],"has_more":false}

event: row
data: {"query":"open","row":{"id":2,"status":"open"}}

event: gone
data: {"query":"open","key":{"id":1}}
```

| Event | Means | What the app does |
| --- | --- | --- |
| `rows` | Everything that matches now, and in `key` the columns that tell rows apart. It comes first, and again after a deploy or when more than 1,000 rows changed at once | Replace the whole list |
| `row` | A row is new or has changed | Add it, or replace the one with the same key |
| `gone` | A row was deleted, doesn't match any more, or isn't visible to this person any more | Remove the one with this key |
| `run` | A run's `id`, `agent`, `status`, `created_at` and `finished_at`: first as it is now, then whenever that changes | Read the result with `GET /runs/{id}` |
| `job` | The same for a job, with `name`, `attempts`, `error` and `run` | Read the result with `GET /jobs/{id}` |

- **`limit` is only for the first list** (100 without it, 1,000 at most). After it, every changed row that matches arrives, wherever it would be in the list. `has_more` says that there were more. The app sorts by itself.
- **The same row can arrive twice**, and several quick changes can arrive as one. The last one is always right.
- **`gone` only comes for rows that this connection has sent before.** So nobody learns the key of a row that they couldn't see.
- **Files** have `id`, `path`, `owner`, `size`, `type`, `created_at` and `updated_at`. Ask for the [address](12-files.md) when you need it, because it's only valid for a short time.

## When it ends

The stream ends after 5 minutes at the latest. It ends within about 10 seconds when the user signs out, is blocked, is deleted or gets another role, or when the key is revoked. It also ends when the server restarts or the app reads too slowly.

**It ends without saying why. Send the same request again after a moment:** the answer begins with a complete list, so nothing is missed, or it's an error that says what's wrong. For `token_invalid`, get a new token with the refresh token. For `rate_limited`, wait as long as `Retry-After` says.

## In an app

The browser's `EventSource` can't send our headers, so use `fetch`. This keeps a list up to date:

```js
// watch.js: calls show(rows) with everything that matches, now and after each change
export async function watch(url, headers, query, show, signal) {
  while (!signal.aborted) {
    try {
      const body = JSON.stringify({ rows: { list: query } });
      const options = { method: "POST", headers: { ...headers(), "Content-Type": "application/json" }, body, signal };
      const answer = await fetch(`${url}/api/v1/live`, options);
      if (answer.status >= 400 && answer.status < 500 && answer.status !== 429) throw await answer.json();
      if (answer.ok) {
        let rows = new Map(), text = "";
        for await (const part of answer.body.pipeThrough(new TextDecoderStream())) {
          const events = (text + part).split("\n\n");
          text = events.pop();
          for (const event of events) {
            const found = event.match(/^event: (\w+)\ndata: (.*)$/);
            if (!found) continue; // only keeps the connection open
            const data = JSON.parse(found[2]);
            if (found[1] === "rows") rows = new Map(data.rows.map((row) => [row.id, row]));
            if (found[1] === "row") rows.set(data.row.id, data.row);
            if (found[1] === "gone") rows.delete(data.key.id);
          }
          show([...rows.values()]);
        }
      }
    } catch (error) {
      if (error.error) throw error; // ours: sign in again, or correct the query
    }
    await new Promise((done) => setTimeout(done, 1000 + Math.random() * 2000));
  }
}
```

```js
const page = new AbortController();
const headers = () => ({ apikey: PUBLIC_KEY, Authorization: `Bearer ${session.access_token}` });
watch(URL, headers, "messages?order=created_at.desc&limit=50", (rows) => render(rows), page.signal);
// When the page closes: page.abort()
```

Not every browser can use `for await` on a stream. Where it fails, call `.getReader()` on it and read in a loop.

**Use one connection for everything on a screen**, with several names in `rows`. A browser only opens 6 connections to one address at a time with HTTP/1.1, and a project has 200.

## What isn't noticed

**A row that becomes visible because something else changed.** If a policy looks into the table `shares`, a new row in `shares` changes who may see a recipe, but not the recipe itself. The app notices when it connects again, after 5 minutes at most. To notice it at once, watch `shares` too and connect again when it changes. The same goes for a row that isn't visible any more for such a reason: the app keeps what it already has until then.

Changes made past StacShip, by someone who opens the database directly as an administrator, only arrive with the next change that StacShip makes in the project.

## Policies make it fast or slow

After a change, StacShip looks up the changed rows once for each different person and query. So write `owner = (SELECT auth.uid())` instead of `owner = auth.uid()`, and add an index on `owner`.

## Limits

| What | Limit |
| --- | --- |
| Connections of a project at the same time | 500 unless the [server says otherwise](20-limits.md), for each web server. After that 429 |
| Requests to connect with one key | 1,200 a minute |
| Queries of `rows` and `files` in one connection | 10 |
| Runs, and jobs, in one connection | 50 each |
| Rows of the first list | 100, or up to 1,000 with `limit` |
| Size of one answer from the database | 2 MB. Choose columns with `select`, or a smaller `limit` |
| Rows that one connection knows for each query | 10,000. Then it ends and starts anew |

## For whoever runs the server

Projects from before this need `projects:upgrade` once, after `migrate`. Until then they work as before, and a deploy with `[live]` says so. A proxy in front of the server must not collect answers before it sends them, and has to allow requests of 5 minutes.

**It mustn't compress them either.** Streams say `Cache-Control: no-transform`, which Caddy follows. Otherwise some clients, such as Bun, get the first list only together with the first change, and the proxy needs more memory for each person who watches.

## Not there yet

- Messages between users that aren't stored, such as "is typing", and who is online
