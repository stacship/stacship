# Agents

An agent is an async function in Rust, in the project's `agents/` folder. `stacship deploy` compiles all of them to one WebAssembly file and puts it live. Then one request [starts it](#starting-one).

## The folder

`stacship init` adds it. A folder named `agents/` that has something else in it stays as it is.

| File | What it is |
| --- | --- |
| `agents/Cargo.toml` | A normal Rust package. Other crates can be added, if they need no clock, randomness, files or network |
| `agents/lib.rs` | Lists the files: `mod menu_editor;` |
| `agents/menu_editor.rs` | One agent, by convention |
| `agents/Cargo.lock` | The exact versions, to be committed |
| `agents/.stacship/` | The `stacship` crate, written by the command so that it always fits. Git ignores it |

After a fresh `git clone`, run `stacship agents build` once. Until then, editors and `cargo check` don't find the crate.

## What an agent can do

The example is in [04-architecture.md](04-architecture.md#agent-functions), and is compiled and run by the tests (`examples/proof-agent/src/menu_editor.rs`).

| Code | What it does |
| --- | --- |
| `#[stacship::agent]` | Makes the function an agent with its name. The doc comment is its description. `(signed_in)` lets the app's [signed-in users](#for-signed-in-users) start it, `(public)` anyone with a public key, and `(skip_policies)` lets it use every row and file, whoever starts it. `skip_policies` together with one of the others needs a person's approval |
| `run.step("name", work).await?` | Does the work once and saves its output. `work` is any of the calls below, or an `async` block |
| `run.sleep(duration).await?` | Pauses, also for days, without using memory |
| `run.approval("name", &details).await?` | Waits for a person. A rejection is an error |
| `run.db().table("menus")` | Rows of a table. Narrow them down with `eq`, `neq`, `lt`, `lte`, `gt`, `gte`, `like`, `ilike`, `is_in`, `is_not_in`, `is_null`, `is_not_null`, and use `select`, `order`, `order_desc`, `limit`, `offset` |
| `.all()`, `.one()`, `.first()`, `.count()` | Read them |
| `.insert(&rows)`, `.update(&row)`, `.delete()` | Change them. The answer is how many, or the rows with `.returning()` |
| `run.ai("claude-sonnet-5-6").prompt("…")` | Asks a model. Add `.instructions("…")`, `.tool(…)`, and `.output()` for an answer in your own type |
| `run.storage().bucket("notes").file("a.txt")` | Reads, writes, finds or deletes a file, see [below](#files) |
| `run.user_id().await?` | The signed-in user who started the run, or `None` |
| `run.http().get("https://…")` | Sends a request, see [below](#requests-to-other-servers) |
| `run.start("name", input)` | Starts another agent or a [job](13-jobs.md), see [below](#starting-something-from-an-agent) |
| `run.secret("STRIPE_KEY")` | A secret to send with it. The agent never sees its text |
| `Tool::new("price", "…", \|run, args: Args\| async move { … })` | Something the model may call. The arguments' type is its schema |

`run.log("…")` writes a line for whoever [watches the run](#watching-one), anywhere in the agent. Outside a step it's kept once, although that code runs again. A run can log 1,000 lines of up to 5,000 characters.

## Models and what they cost

`claude-…` goes to Anthropic, `gpt-…` and `o…` such as `o3` to OpenAI, and `gemini-…` to Google. Each needs the project's own key, saved as the [secret](#secrets) `ANTHROPIC_API_KEY`, `OPENAI_API_KEY` or `GEMINI_API_KEY`.

- **Usage** is on the project's Agents page and at `GET /projects/{project}/usage`: answers, tokens and cost for each model this month, in UTC. A prompt with tools asks the model several times, and each answer counts.
- **Costs are calculated** with the providers' list prices, from a list in StacShip that says when it was checked. Your provider's bill is what counts. Discounts, taxes and prices for regions aren't included. A model that isn't in the list shows "unknown".
- **A monthly limit** is set by an owner or admin on that page. It's checked before each answer. Then a run fails and says why, and can be continued with `retry` once the limit is raised. Answers that are already on their way can go a little over it. While there is a limit, models with an unknown price are refused.
- **After a crash**, answers that were saved are neither asked nor counted again. One that was on its way is lost: the provider charges for it, but StacShip can't count it.

## Requests to other servers

```rust
let charge = run
    .http()
    .post("https://api.stripe.com/v1/charges")
    .bearer(run.secret("STRIPE_KEY"))
    .form("amount", 2000)
    .json();
let payment: Value = run.step("charge", charge).await?;
```

- **Methods:** `get`, `post`, `put`, `patch`, `delete`, with `query`, `header`, `bearer`, `basic_auth`, and one of `body` (JSON), `form` or `text` for what is sent. `json()` reads the answer into your own type.
- **An answer outside 200 to 299 is an error.** 408, 425, 429 and 5xx are tried again. `any_status()` returns every answer instead.
- **Only public `https://` addresses.** Up to 5 redirects are followed.
- **A project can have a limit for each second**, see [limits](20-limits.md). More than that wait a moment.
- **`Idempotency-Key`** goes with everything but `GET`, and stays the same when a step is repeated. Servers that know it, such as Stripe, then don't do the same thing twice. For others, a crash at the wrong moment can repeat a request.
- **Answers** must be text, with at most 5 MB and in 30 seconds.

## Starting something from an agent

```rust
run.step("invoice", run.start("send-invoice", json!({ "order": 42 }))).await?;
let tomorrow = Duration::from_secs(24 * 60 * 60);
run.step("remind", run.start("reminder", json!({ "order": 42 })).after(tomorrow)).await?;
```

- **The name** is another agent, or a [job](13-jobs.md) from `stacship.toml`. The agent doesn't wait for it. The answer has the job's `id`.
- **Later:** `.after(duration)`, or `.at("2027-03-01T08:00:00Z")` with a time from the input or the database. Up to a year.
- **Once:** a step that runs again doesn't start it again.
- **An agent gets the permissions that this run has.** It may be one that only servers can start. One with `skip_policies` is refused, unless whoever started this run could start it too, or this run skips policies itself.

## Files

```rust
let notes = run.storage().bucket("notes");
let text = run.step("load", notes.file("a/draft.txt").text()).await?;
let saved = run.step("save", notes.file("a/final.txt").write("text/plain", text)).await?;
let files = run.step("list", notes.list("a/")).await?.files;
```

- **[Policies](12-files.md) apply** as for the run's rows. A file that a user's agent writes belongs to that user. One written by an agent with `skip_policies` or for a server has no owner.
- **Reading** takes files up to 2 MB: `text()`, `json()` or `bytes()`. `find()` has the size and a `url` for larger ones. What a step returns can still only have 1 MB.
- **Writing** takes up to 1 MB. A path that is taken gives an error, unless you add `.replace()`. The bucket's limits and the project's space count as for uploads.
- **A write happens once**, also when a crash repeats its step.

These files go through StacShip's worker, unlike the ones that apps upload. That's why the limits are low.

## Secrets

```
stacship secrets set ANTHROPIC_API_KEY --env-file .env
stacship secrets set STRIPE_KEY --env-file .env --host api.stripe.com
```

A person writes the secret into the file. Owners and admins can save and remove secrets, and nobody can read one again.

- **One host for each.** Agents can only send it there. Models' keys have none, and only work with `run.ai()`.
- **For [webhooks](15-webhooks.md)** save it with `--webhook` instead of a host. Then agents can't send it at all.
- **Where it can go:** a header, the address, a form field or basic authentication. Not into `body` or `text`, and not into a prompt.
- **If the server repeats it**, the answer has `[secret STRIPE_KEY]` instead. That covers the usual ways of writing it, but not a server that changes it, for example by encrypting it.

## Rules

- **Code between steps must do the same every time.** After a sleep, an approval or a crash the function runs again from the top, and finished steps return what they saved.
- **Each step needs its own name** in a run. In a loop, use `format!("send {id}")`.
- **An error fails its step at once.** `?` and `Error::new` mean that trying again won't help. `Error::temporary` tries again after 10 seconds and after a minute. Calls to StacShip do so by themselves when the problem can pass, such as a locked table.
- **`all()` never cuts a list off.** More than 1000 rows are an error, unless you set a `limit`.
- **A change can hit 0 rows without an error**, when whoever started the run may not change them. Check the number if it matters.
- **`update` and `delete` need a filter**, as in the [Data API](08-data-api.md).

## Deploying

`stacship deploy` compiles the agents, sends the file if StacShip doesn't have it, and waits until it's checked. Then it applies migrations and policies, and at the end the new agents become active. If anything fails before that, the old agents stay.

- **The plan** (`deploy --plan`) lists agents that are new, gone or changed, and points out each one that anyone can now start, because its runs use your model budget. It uploads the file, but changes nothing.
- **Approval:** an agent that has `skip_policies` and is `public` or `signed_in` waits for an owner or admin, once. New code for the same agent doesn't ask again.
- **Versions** count from 1. Runs that already started stay on theirs.
- **Going back:** `stacship agents rollback` returns to the version before, and `rollback 3` to version 3. Tables and policies stay as they are, so an old agent may miss a column that's gone. The next `stacship deploy` puts the agents in the folder live again.
- **Removing:** without any `#[stacship::agent]` in `agents/`, a deploy removes the active ones.

A file that was never deployed is deleted after five newer ones, unless a deploy waits for approval with it. Of the deployed versions, the newest 10 are kept, and any that a run still uses.

Two more codes can come from the server's check:

| Code | Meaning |
| --- | --- |
| `agents_refused` | StacShip can't run the file. The message says why |
| `agents_not_checked` | No worker has looked at it for a minute. On a server of your own, start one with `queue:work --queue=agents,runs --concurrency=12` |

## Starting one

While you write it, start it from the terminal and watch what it does. [09-cli-mcp.md](09-cli-mcp.md#watching-a-run-or-a-job) has the details:

```sh
stacship agents run menu_editor --input '{"menu_id": 1}' --watch
```

Your app's server does it with a request:

```sh
curl https://your-stacship/api/v1/agents/menu_editor/runs \
  -H "Authorization: Bearer $STACSHIP_SECRET_KEY" -H "Content-Type: application/json" \
  -d '{"input": {"menu_id": 1}}'
```

The answer has the run's `id` and its page in the dashboard as `url`, and the agent works in the background. `input` is what the agent function takes.

| Request | Does | Scope |
| --- | --- | --- |
| `POST /agents/{name}/runs` | Starts an agent | `agents:run` |
| `GET /runs/{id}` | Status, output, error, steps and approvals | `agents:run` |
| `GET /runs/{id}/events` | What happened in it, also [live](#watching-one) | `agents:run`, secret key |
| `GET /runs` | The newest runs, with `agent`, `status`, `before` and `limit` | `agents:run`, secret key |
| `POST /runs/{id}/cancel` | Stops it. A step that is running finishes first | `agents:run` |
| `POST /runs/{id}/retry` | Continues a failed run with the step that failed | `agents:run`, secret key |
| `POST /runs/{id}/approvals/{name}` | `{"approved": true}`, or `{"approved": false, "reason": "…"}` | `agents:approve`, secret key |

- **Starting it once:** send an `Idempotency-Key`, and repeat the request with the same one when you don't know whether it arrived. The answer is then the run that's already there, with status 200. With another agent or input it's `already_exists`. Users have their own keys. With only a public key, it needs at least 16 random characters.
- **Later, or again when it can't start:** queue it as a [job](13-jobs.md). At certain times: with a [schedule](14-schedules.md). When another service calls: with a [webhook](15-webhooks.md). When a row or file changes: with a [change](16-changes.md).
- **Status:** `pending`, `running`, `waiting`, `completed`, `failed` or `cancelled`. A run waits while it sleeps, needs approval, is in line, or tries a step again later.
- **Permissions:** started with a secret key, a run can use every row. With a public key, policies apply as for the [Data API](08-data-api.md). A server can ask for the same with `"as": "public"`. With a user's token, the run is [that user](#for-signed-in-users). An agent with `skip_policies` can always use every row.
- **Public keys** only start agents marked `public`. They can read and cancel a run started with public permissions if they know its ID, and see its status and output, but not why it failed.
- **Approvals:** ask a person in your own app, then send their decision from your server. The first decision counts. A key with `agents:approve` is only made in the dashboard, so a coding agent can't approve what its own agent asks. Owners and admins can also decide in the dashboard, on the run's page. Viewers only see it. Whose decision it was is saved.
- **After a crash** a run goes on by itself, about a minute later. Finished steps aren't repeated, and a change to the database is never made twice.
- **Retrying** uses the version that the run started with. If the code was wrong, deploy the correction and start a new run.
- **After 30 days** the details of a finished run are deleted, or sooner when the project's runs and jobs take [too much space](20-limits.md#what-happens-at-a-limit).

## For signed-in users

An app sends its public key and the [user's access token](11-sign-in.md):

```sh
curl https://your-stacship/api/v1/agents/diary/runs \
  -H "apikey: $STACSHIP_PUBLIC_KEY" -H "Authorization: Bearer $ACCESS_TOKEN" \
  -H "Content-Type: application/json" -d '{"input": {"month": "2026-12"}}'
```

- **Which agents:** those marked `signed_in` or `public`. That also counts when a server sends the token with its secret key, because then it asks as the user.
- **The run is that user**, for as long as it takes. `auth.uid()` in policies is theirs, and their role is looked up each time. Signing out doesn't stop it.
- **Blocking or deleting the user stops it.** Unfinished runs are cancelled. A step that is running finishes, but its next call to the database or storage is refused.
- **Their own runs:** users list, read and cancel the runs they started, with `GET /runs`, `GET /runs/{id}` and `POST /runs/{id}/cancel`. Anyone else's give 404. They see status and output, but not why a run failed. Events, retrying and approving stay with secret keys.
- **20 unfinished runs for each user.** After that, starting one gives `rate_limited`.
- **Users of [another service](11-sign-in.md)** work the same. Their runs stop at the next step once the project no longer accepts that service.

## Watching one

In the dashboard, "Runs" lists them with those that wait for approval on top. A run's page shows its steps, logs and the model's text while they happen, with its tokens and cost. `stacship logs <id> --watch` shows the same in a terminal.

The same is in the API, for your own server:

```sh
curl -N https://your-stacship/api/v1/runs/$RUN/events \
  -H "Authorization: Bearer $STACSHIP_SECRET_KEY" -H "Accept: text/event-stream"
```

```
event: log
id: 7
data: {"id":7,"kind":"log","data":{"message":"Improving menu 1."},"at":"2026-12-27T10:00:00Z"}
```

- **Without the `Accept` header** the answer is a list, with `after`, `kind` and `limit`. `?kind=log` gives only the logs.
- **Kinds:** `step_started`, `step_finished`, `step_failed`, `text`, `model_answered`, `log`, `sleeping`, `approval_asked`, `approval_decided` and `ended`. `status` comes only while watching. `openapi.json` says what each has in `data`.
- **It starts with everything so far** and closes after `ended`. After five minutes it closes too. Connect again with the last ID, in `Last-Event-ID` or `after`. Browsers do that by themselves.
- **After a crash** a step starts again with a higher `try`. Text since the last `model_answered` then no longer counts, because the model writes it again.
- **Only for secret keys**, because events show how an agent works. To show progress in your app, watch from your server and pass on what your users may see.

| Limit | |
| --- | --- |
| Active runs | As many as the [project may](20-limits.md), 5 unless the server says otherwise. Up to 100 can be active or in line, and those that sleep or wait for a person don't count |
| Starting and retrying | 120 times a minute for each key |
| Input, output, and the output of a step | 1 MB each |
| Computing | A server can set [hours for a month](20-limits.md). After that, runs wait before their next step until next month |
| Memory | 64 MB |
| One step | 5 minutes |
| Steps, sleeps and approvals | 1,000 in a run |
| Model turns | 20 in one prompt |
| Sleep | 366 days |

## When it doesn't compile

`stacship agents build` answers with the compiler's errors and a fix. Its own codes:

| Code | Meaning |
| --- | --- |
| `no_agents` | There is no `agents/Cargo.toml`, or no function with `#[stacship::agent]` |
| `rust_missing`, `wasm_target_missing` | Rust or its WebAssembly part isn't installed. The fix has the exact command |
| `compile_failed` | The code has errors |
| `cargo_failed` | Cargo failed before compiling, such as for a crate that doesn't exist |
| `agent_left_out` | A file has an agent, but no `mod` names it. It would be missing without a word |
| `imports_not_allowed` | A crate wants a clock, randomness, files or the network |
| `no_wasm`, `invalid_wasm` | The package doesn't become a WebAssembly file, or the file is broken |
| `agents_too_large` | More than 10 MB |
