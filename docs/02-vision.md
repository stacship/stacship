# Vision

A backend as a service, reimagined for agents: a full replacement for Supabase where agents run inside the platform.

## Why now

- RAM and compute are getting expensive.
- Coding agents write most of the code.

It started with an ordinary app. Its data was in Supabase, but its agents needed another language, another host and another set of keys, and nothing connected the two. In StacShip an agent is a function next to the tables it works on, with the permissions of whoever started it.

## Principles

1. **Cheap to run.** Rust everywhere, one binary, nothing running while idle, and memory budgets that are measured.
2. **Built for coding agents.** The main developer using StacShip is an agent such as Claude Code. Files, CLI and MCP can do everything. People use the dashboard to review, approve and watch.

## Decisions

Each was made for a reason, and can change for a better one. Add new ones at the end.

| Decision | Reason |
| --- | --- |
| AGPL-3.0 for StacShip, and MIT for the SDKs and the crate for agents | Whoever offers a changed StacShip as a service has to publish the changes. What becomes part of your own app comes without conditions |
| Whoever sends code agrees to a [contributor agreement](../CLA.md) | The hosted version has parts that aren't public, and AGPL code of others couldn't be used there |
| This project is the base, and the hosted version adds files of its own | Shared work happens here first, and what belongs to the hosted version can't get in by accident |
| Laravel Rust as the framework | Queues, durable workflows, AI SDK, auth and Inertia in one Rust framework |
| Full Supabase replacement from the start | Not a layer beside Supabase |
| Agents deploy like edge functions, written in Rust, and can run for a long time | Low memory, and the compiler checks code written by coding agents |
| Agents compile to WebAssembly on the developer's machine | Compiling customers' source on our servers would need its own sandbox |
| Vue + Inertia for the dashboard, Bun as frontend toolchain | No separate API or frontend server |
| One Postgres database and role per project | Isolation |
| Only owners can delete a team or make someone an owner. Owners and admins manage projects and everyone else. Viewers change nothing | Rules are on `Role` in `app/src/models/membership.rs` |
| A team always has an owner, and can only be deleted once it has no projects | A project will own a database, which must be removed first |
| People join a team through a signed link that works once, for 7 days, and only for the invited email | The link proves they can read that email, so nothing secret is stored |
| Project references are random (`p_` and 16 characters) | Other projects on the same server can see them |
| Each project has one login role, limited to 10 connections. Its password is encrypted with `APP_KEY`, and Postgres only ever receives a hash | A copy of the control database or the Postgres logs doesn't open any project |
| A project can't be deleted while its database is being created | The two workflows would undo each other's work |
| Public keys act as the project's `anon` role, so row-level security applies. Secret keys act as `service` and skip it | Same split as Supabase, so it is familiar |
| Only a key's SHA-256 hash and last 4 characters are stored, and the key is shown once | A copy of the control database opens nothing. Keys are 40 random characters, so a slow or salted hash adds no safety |
| Key scopes are `data:read`, `data:write` and `deploy`, `agents:run` and `agents:approve`, `auth:users`, `storage:read` and `storage:write`, `jobs:read`, `jobs:write` and `jobs:work`. New scopes are never added to existing keys | An old key must not gain power when StacShip gains features |
| Owners and admins create and revoke keys. Viewers see the list, never a key | Same rule as the rest of a project |
| A key can expire after 1 to 365 days, or never | Coding agents should get keys that expire |
| Connections are counted across all projects: 30 for each process, at most 4 of them for one project, closed after 60 s unused | A pool for each project would let 30 busy projects ask Postgres for 300 connections, and it allows 100 |
| When all connections are open, a project that has none takes over the one unused for longest. A project that has one waits for it first | Opening takes many times longer than waiting |
| A connection that ran the customer's own SQL as owner is never reused | That SQL can change settings that outlast its transaction |
| A deploy sends all files and is one transaction. An applied migration can't change | Either everything is applied or nothing is, so an agent can fix its files and try again |
| Policy files describe what should be true, and are applied again when something changes | Editing a policy file is simpler than writing a migration for it |
| A deploy that loses data or turns off row-level security waits for an owner or admin. Dropping empty tables doesn't | Agents stay fast until there is something to lose. The check compares the tables before and after, so it doesn't depend on how the SQL is written. It doesn't notice values overwritten by `UPDATE` |
| Deploying needs the new scope `deploy`, only for secret keys | Public keys are in apps, where anyone can copy them |
| Everyone in a team can browse tables. Only owners and admins use the SQL editor | Viewers see everything and change nothing |
| Data API filters use the syntax of PostgREST and Supabase, such as `price=gte.10` | People and coding agents already know it |
| Answers are `{"data": [...], "has_more": ...}`, and the total only on request | Counting reads every matching row |
| Changing and deleting rows needs a filter, and both `data:write` and `data:read` | A forgotten filter would hit every row. A filter also tells the caller what is in a row, so a key that only writes can only insert |
| Errors are `{"error": {"code", "message", "fix"}}`, and mistakes in a request answer 400 | A program reads the code, and a coding agent can act on the fix |
| `openapi.json` is written by hand and checked by tests | Rows differ per project and filters are free-form, so annotations would say little. Tests against real answers catch more |
| `stacship login` waits until a person approves a code in the dashboard | No password or key passes through the terminal or the coding agent |
| No API approves deploys or deletes projects | An agent with a person's login still can't do what is left to people |
| SQL from the CLI and MCP reads only, unless asked to write, and never changes tables | Otherwise it would be a way around approvals |
| The MCP server is part of the `stacship` command and runs on the developer's computer | It needs the project's files, and nothing has to run on our side |
| New views follow the policies of their tables. One that doesn't, such as a materialized view, waits for an owner or admin | In Postgres a plain view skips policies, which few people and agents expect |
| All agents of a project are one Rust package and one version. Rollback moves all of them, never the database | A normal `Cargo.toml` works in every editor, and one file uses less memory than one for each agent |
| Only secret keys can start an agent, unless its code says `public` | A public agent can be started by anyone, and spends the customer's model budget |
| A public agent that skips row-level security needs a person's approval | It would open the data to everyone |
| An approval in a run comes from an owner or admin, or from a secret key with the scope `agents:approve`. `stacship init` doesn't give that scope | The customer's own app can ask its users, but a coding agent can't approve its own agent |
| Customers bring their own keys for Anthropic, OpenAI and Gemini, and an agent names its model | Nobody pays for a model they didn't choose |
| An agent gets a placeholder for a secret, never its value | A secret can't end up in a saved step, a log or a prompt |
| People watch a run through rows in Postgres, not Redis or Reverb | Postgres is the only service we require |
| Only secret keys and the team see a run's events. Public keys see its status and output | Events and logs show how the agent works, and what it was told |
| A page that isn't visible stops watching, and a connection ends after five minutes | Nothing runs for someone who isn't looking, and access is checked again |
| An error in an agent isn't tried again unless the code says it's temporary | Most mistakes repeat, and waiting over a minute for the same error helps nobody |
| The command writes the `stacship` crate into `agents/.stacship/`, which git ignores | The crate isn't on crates.io, and this way it always fits the installed command. The price: after a clone, `stacship agents build` has to run once |
| The agents change after the tables, not in one transaction with them | They are in two databases. New agents may need the new tables, and deploying again finishes a deploy that was cut off |
| An agent skips row-level security only when its code says `skip_policies` | People and coding agents see it where the agent is written, and the deploy sees it too |
| Any key with the scope `deploy` can go back to an earlier version, unless that opens an agent that skips policies to everyone. A person does that in the dashboard | Going back must be quick when something breaks, but isn't a way around approval |
| Compiled agents are saved in Postgres, not in file storage | Postgres is the only service we require, and a file is a few hundred KB |
| Reading more than 1000 rows without a limit is an error in an agent | An agent that works on a list that was cut off makes mistakes nobody sees |
| A key with `agents:approve` is only made in the dashboard, not with the login of the command line | A coding agent uses that login, and could otherwise make itself a key that approves its own agent's steps |
| A public key can read and cancel runs with public permissions if it knows their ID, but not list them. It sees the status and output only | Everyone who uses an app has the same key, so a list would show people each other's runs. IDs can't be guessed. How an agent works and fails is for its developers |
| The answer to an agent's change is saved in the project's database, in the same transaction | It's the only place where both are saved together or not at all, so a crash can't repeat the change |
| Agents run in a worker of their own, apart from the one for StacShip's jobs | An agent that uses a lot can't hold up creating or deleting projects |
| Two of a worker's eight active runs are kept for projects that have none | Two busy projects could otherwise fill the worker |
| Details of finished runs are kept for 30 days, and the newest 10 versions of the agents | Enough to look into a problem or go back, without growing forever |
| Each secret for `run.http()` belongs to one host, and is also hidden in what that host answers | An agent that is tricked by a text can't send it anywhere else, and a server that repeats a secret doesn't put it in a saved step |
| Secrets are saved with a person's login, from a file, and never shown. Agents can't send the keys for models with `run.http()` | The secret doesn't pass through a coding agent's chat, and every use of a model is counted |
| The monthly limit is only changed in the dashboard, by an owner or admin | A coding agent could otherwise raise the budget of its own agent |
| With a monthly limit, a model whose price we don't know is refused. Without one, its cost shows as unknown | A limit that can't count something isn't a limit |
| Watching from a program ends after 100 seconds, or when a person has to decide something. In a terminal it doesn't | Coding agents stop a command after about two minutes and may lose what it said, and they can't do anything while a person decides |
| The guide to writing agents is a file of its own next to the skill | A coding agent that only changes a table doesn't have to read it |
| Emails to users of an app contain a 6-digit code, not a link | The same screen works on phones and the web, mail scanners can't use the code up, and we need no page of our own |
| Emails go out through any mail server (SMTP) or Resend, with the crate `lettre` | The framework has Resend and Amazon SES, but no SMTP |
| While sign-up is closed, a team's link is enough for an account | Everyone on such a server was let in by someone, and emails may not work there. Where strangers can sign up, the link alone isn't enough |
| `DASHBOARD_ACCESS` closes the dashboard, but never the API | Apps come from everywhere. A mistake in the setting closes the dashboard, because it mustn't open anything |
| A release on GitHub stays a draft until a person publishes it | Servers update to what is published there |
| All projects share one storage bucket, each with its own folder | Apps only get addresses for one file and ten minutes, never a storage key, so more buckets wouldn't be safer |
| An app's users are stored in its project's own database, in `auth.users` | Tables can point to them, and a project moves as a whole |
| Accepting tokens from another service needs an owner or admin | Whoever controls that service can sign in as any user |
| Signing up takes only the address. The password comes with the code | Otherwise someone could sign up with another person's address, and that person's code would open an account whose password the other one knows |
| `auth.users` only has people who confirmed their address, or whom a secret key added | A policy or a list never has to ask whether an address is real |
| A job makes the code and sends the email, after the answer | The answer takes as long for an address without an account, so it doesn't say who has one |
| A refresh token that was replaced works for one more minute, and gives everyone the same next one | Two tabs often refresh at once, and an answer can get lost. After that it means that someone copied it |
| A secret key can add users without an email | Coding agents have no mailbox, so they couldn't test an app otherwise |
| A new password or address, and deleting the account, need the current password | A stolen access token isn't enough to take over an account |
| Google joins an existing account by itself only for Gmail and Google Workspace addresses. For others the person signs in first and adds it | Google checks other addresses only once, so someone could have an address there that now belongs to another person |
| After a sign-in in a browser, nothing changes until the app sends the secret that it began with | Otherwise someone could get another person to finish their sign-in, and end up in one account with them |
| Someone without a password must have signed in during the last 10 minutes to change their account | They have nothing else to show, and a stolen access token mustn't be enough |
| What another service's token says about roles doesn't count. The role comes from `auth.users`, or is `user` | Services use the same names for other things, such as Supabase's `role` |
| An app may only write to a place for uploads. StacShip copies the file from there once it's checked | A signed address works until it expires, so it could otherwise change a file after the check |
| Replacing a file has to be asked for with `replace` | Two people who choose the same path would otherwise overwrite each other's files without a word |
| A replaced file can still be read for 10 minutes. A deleted one is gone at once | Someone may be reading it, but who deletes a file wants it gone |
| Files in a public bucket have an address at StacShip that leads on to the storage, and making a bucket public needs a person's approval | The storage stays private, so making the bucket private again works. It opens every file in it to everyone |
| Our own list of stored content decides about the space, not the project's table | The project can change its own rows |
| A run belongs to a user, not to their session, and goes on after they sign out. Blocking or deleting them stops it | Long work shouldn't end because someone closed the app, but a blocked user must not keep an agent |
| A user's token next to a secret key makes it a user's request | Otherwise a server that passes on tokens could give users more than their own |
| `signed_in` with `skip_policies` needs a person's approval, like `public` with it | Everyone can sign up, so it opens every row to an agent that anyone can start |
| A user can have 20 unfinished runs | One user could otherwise take all 100 places of a project |
| The dashboard shows the sign-in settings but can't change them | `stacship.toml` is the one place for them. Two places would undo each other's changes with the next deploy |
| The team never sets or sees a user's password. Test users get one from a file | People use the same password elsewhere, and what a coding agent sees is stored with its conversation |
| Viewers can open every file and see every user's address, but change nothing | They see every row already, in the table browser |
| The dashboard can replace a project's signing key, also at once | Someone whose key may be known shouldn't need whoever runs the server |
| A policy that opens a file because a row points to it also compares their owners | Otherwise knowing the ID of a hidden file is enough to see it. |
| Schedules, webhooks, changed rows and the API all start work by its name, through one queue. A job goes to an agent, the customer's server (push), or a worker of theirs that fetches it (pull) | One set of rules for retries, limits and duplicates, and one place to look. |
| Jobs, schedules and webhooks are only set up in `stacship.toml`. The dashboard can pause a schedule | Two places would undo each other's changes |
| Calls to the customer's server are signed in the format of Standard Webhooks | Libraries for it exist |
| An agent that a changed row starts acts as the person who changed it. With `skip_policies` it needs a person's approval | Otherwise anyone who may add a row could use an agent that sees everything |
| A job from a change has the row's key, not the row | No copy of customers' rows lies in our queue, and the agent sees the row as it is now, with its own permissions |
| Live updates are a streamed answer (SSE), not a WebSocket | The framework's WebSocket server is only for development. SSE works in browsers and Flutter, and runs already use it |
| Four of a worker's 32 places for jobs are kept for projects that have none running | A few projects whose servers answer slowly could otherwise take them all |
| Starting an agent through a job needs `jobs:write`, not `agents:run` as well | Both are for secret keys. Whoever queues a job names what it starts, and that can be either |
| `run.start()` can start every agent, but not one that skips policies when this run doesn't and couldn't be started for it | Otherwise a user could reach every row through an agent that was only approved for servers |
| A job without a signing secret fails, instead of calling the server unsigned | A server that doesn't check who calls is open to everyone, and nobody would notice |
| The settings of a job are read when it's delivered, not when it's queued | A wrong address can be corrected for jobs that already wait |
| With only a public key, an `Idempotency-Key` needs 16 characters | Everyone who uses an app has the same key, and could find someone else's run by trying short ones |
| A schedule's job gets the time it was due as `scheduled_at`, in the schedule's time zone | Agents have no clock, and a daily report has to know its day, also when it runs late |
| A schedule queues no second job while the one before hasn't started | A worker that was off for a night would otherwise find hundreds of the same |
| A pause outlasts a deploy, and pausing needs `jobs:write` | Whoever stops something that does harm must be able to rely on it. The next deploy often comes from someone who doesn't know about it |
| A deploy refuses a schedule that starts something that doesn't exist, also when it only removes the agent | It would fail at night, when nobody is looking |
| What webhooks receive is only saved as a job | The job has the event, the attempts and the result, and finds duplicates for as long as it's kept. A second copy would only take space |
| A secret for webhooks is saved as one (`--webhook`), has no host, and is the only kind that a webhook can use | Agents can't send it, and answers to forged events say nothing about other secrets |
| An event can have 1 MB, although a job's input otherwise has 256 KB | Nobody can make what another service sends smaller |
| A webhook without its secret refuses everything, and the deploy only points it out | The service shows its secret after it got the address, so the address has to exist first |
| The time and reason of the last refused request are kept, but not the request | Whoever sets it up sees why nothing arrives. Forged requests must not fill the database |
| Webhooks are at `/hooks/…`, outside `/api/v1` | They have no key, and the address is entered at other services, where it's hard to change |
| What migrations change starts nothing through `[changes]`. `stacship.start()` in one does | Filling a new column of 100,000 rows would otherwise start 100,000 jobs |
| An approved change only lets an agent skip policies for its own table and events. The server compares each job with what was deployed | A project's SQL can use StacShip's trigger function, so the name in a line proves nothing |
| `stacship.start()` with a name that doesn't exist gives a job that failed, not an error in the SQL | Agents and jobs are in another database, and a customer's write mustn't fail because of them |
| `storage:clean` is a timer of the worker every 2 seconds, not a scheduled command every 5 minutes | Space of files deleted with SQL comes back within seconds, and nothing asks a project's database unless something was deleted there |
| A live connection ends without saying why, and the app asks again | The next answer says what's wrong. Otherwise apps would need two ways to handle each error |
| `limit` and `order` of a live query are only for its first list. Changes to every row that matches arrive | Keeping an exact "first 50" would mean asking for the whole list again after each change, for each person |
| After more than 1,000 changed rows, a `TRUNCATE` or a deploy, everyone gets the whole list again | One question instead of a thousand small events. After a deploy, policies and columns may be others |
| A user with another role has to connect again | The role decides what policies allow, so everything they have could be wrong |
| Jobs can only be watched with a secret key. Users watch their runs | A job's input and errors are for the people who run the app |
| shadcn-vue for controls that are hard to build well, one at a time and copied into the project. The first are the ⌘K menu, the menus in the top bar and the dropdowns in pages. Everything else stays our own | A whole library would weigh more and look like someone else's. A menu that works with a keyboard and a screen reader is hard to get right |
| Light, dark and system in the dashboard, system by default. The choice stays in the browser, not in the account | The server doesn't need to know it, and someone may want dark on one computer only |
| The whole server is saved continuously, and each project once a day | The first is for a broken server, the second for a customer's mistake |
| A deleted project is kept for 7 days.  | People delete the wrong thing |
| The audit log says that someone ran SQL that may write, but not the SQL | It can contain personal data of the customer's users |
| The audit log has everything a person changes, but with a key only what changes the project itself | An app's server changes rows all day, which would bury the rest |
| Only owners and admins see the activity | It has people's addresses and those of their computers |
| Without a confirmed address, no project and no invitation. Everything else works | It stops accounts with made-up addresses where they would cost something |
| Deleting a project asks for the password | An open browser alone shouldn't be enough |
| Computing is counted in instructions, not in time | The same agent costs the same when the server is busy |
| A full database is checked at the end of each transaction, not by taking away rights | It counts for every way to write, and deleting always works |
| Usage is counted in memory and saved every 5 seconds | Saving with each request would cost more than most requests do |
| A project gets a share of the database's time, and the watchdog ends what goes too far, with an error that says why | Postgres can't limit one database, and people can only fix what they are told |
| Suspending stops everything of a team and deletes nothing | It must be quick to use, and a mistake must be easy to undo |
| A copy of `tokio-postgres` in `vendor/` with a limit of 32 MB for a message | The original has none, so a customer's SQL could fill the server's memory |
| A restore brings back the whole database, and the state before it is kept as a backup for 7 days | One way for restoring and undoing. Picking single tables would break what belongs together |
| A restored database has no sessions and no work that wasn't handed over yet | A stolen session could come back to life, and work could happen twice |
| Restoring works with a person's login and has to be confirmed with the project's reference. The MCP server only lists backups | It can be undone, unlike deleting. But a coding agent shouldn't turn back an app by itself |
| Bringing back or removing a deleted project is only in the dashboard | It's the last thing between a mistake and losing everything |
| The daily copy is made by a role that can read all projects and write to none | A fault in copying can't change data, and no superuser touches customers' rows |
| A new version starts beside the old one, and Caddy switches between them without a reload | Holding requests during a restart and reloading Caddy both lost requests in the test |
| Migrations only add. What nobody uses any more goes one version later | Two versions run at the same time for a moment, and the old one may come back |
| Emails about failed jobs and runs go to owners and admins, at most one an hour for each job or agent | A job that fails all night shouldn't fill anyone's mailbox |
| The log has no list of requests and no addresses of visitors | It would be personal data that nobody needs |
| Docker is for trying, with one file and without a registry for images. It takes the programs of the release | One command to start, and nothing more to publish and keep safe. Real use needs HTTPS and backups, which `install.sh` sets up |
| The command for Linux is linked statically | One program runs on every Linux, also on old ones and on Alpine |
| The installer of the command never changes the settings of a shell, it says what to add | They belong to the person, and a script that comes from the internet should touch little |
| `stacship login <address>` is remembered, but a folder's `stacship.toml` comes first | Nobody has to set a variable, and a project never lands on the wrong server |

## Not decided

- One login for several servers, such as one in Asia and one in Europe
- A copy right before a deploy that loses data, and a button "Back up now"
- Importing a project from Supabase
