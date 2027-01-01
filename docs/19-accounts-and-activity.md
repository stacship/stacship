# Accounts and activity

How people log in to StacShip itself, and how a team sees who changed what. The users of customers' apps are another matter, see [11-sign-in.md](11-sign-in.md).

## Accounts

- **Confirming the address.** After signing up, a link comes by email. It works for an hour, in a browser where the person is logged in. Until then they can look around, but not create a project or invite someone. A command gets the error `email_not_confirmed`. Accepting an invitation doesn't confirm the address.
- **Second factor.** On the page "Account", with any authenticator app. After the password, the login asks for a code. Eight recovery codes, each good for one login, are shown once. Making new ones and turning it off ask for the password. The address has to be confirmed first, or someone could sign up with another person's address and lock them out for good.
- **Changing the address** needs the password, and counts once the link sent to the new address is opened. The old address is told.
- **Changing the password** logs out every other browser and command line.
- **Deleting the account** needs the password, and removes the teams that only this person is in. It's refused while such a team has projects, or while a team with others would lose its only owner.
- **Deleting a project** needs the password too, and so does removing it for good before its [7 days](22-backups.md#a-deleted-project) are over.

The person gets an email when their password or address changes, and when the second factor is turned off. Pages that ask for the password allow 10 tries a minute.

**Emails about failures.** When a job is given up or a run of an agent fails, owners and admins get an email: at most one an hour for each job or agent, and ten an hour for each project. The next one says how many were left out. Each person can turn them off on the page "Account".

Without the phone and without a recovery code, only [whoever runs the server](23-running-a-server.md#someone-lost-their-second-factor) can turn the second factor off.

## Activity

Shows who did what, to which project, when, from which address, and with which key or command line.

| Where | |
| --- | --- |
| Dashboard | "Activity" of a team, for all of it or one project |
| Command | `stacship activity`, or `--team <slug>` for the whole team |
| MCP | the tool `activity` |
| API | `GET /api/v1/projects/{project}/activity` and `GET /api/v1/teams/{team}/activity`, with the login of a command line |

Only owners and admins see it, because it has the addresses of people and their computers. What happens to an account itself, such as a login, is on that person's page "Account", and only they see it.

**What is in it:** members and invitations, projects, keys, secrets, deploys and approvals, rollbacks, limits, settings, schedules, and everything else that a person changes in the dashboard or the command line. With a key, only what changes the project itself: deploys, rollbacks, approvals, schedules and SQL that may write.

**What isn't:**

- **What an app does all day with a key:** rows, files, users, jobs and runs. It would bury the rest.
- **SQL, secrets, keys and passwords.** An entry says "Ran SQL that may write". The SQL can contain personal data of the customer's users. A key that runs SQL gets one entry every 10 minutes at most.

**How reliable it is:**

- An entry is saved in the same transaction as what it describes. A change inside a project's own database can't share that transaction, so its entry is saved just before. At worst there is an entry for something that then failed, never a change without an entry.
- Postgres refuses to change an entry, and to remove one before it's 30 days old. The command `activity:prune` runs once a day and removes old ones: after a year, or the days in `LIMIT_ACTIVITY_DAYS`. An entry stays as long as the limit said when it was made, and longer if the limit is larger by then. What isn't about a team stays for a year.
- Someone with full rights on the Postgres server could still turn this off. It protects against StacShip and its users, not against whoever runs the server.
- Entries stay when a project, a team or an account is deleted. They keep the names from that time.

## For whoever runs the server

- **Behind a proxy, set `TRUSTED_PROXIES`** to its address, such as `127.0.0.1` for Caddy on the same machine. Without it, every visitor has the proxy's address: in the activity, and for the limits, which would then lock everyone out together. Never add an address that isn't your own proxy, because it may claim any visitor's address.

## In the code

`services/audit.rs` saves and reads entries. A guard remembers who makes a request (`acts_as`, `acts_with`), and a service writes the entry inside its transaction with `on_team`, `on_project`, `on_project_by_person` or `on_account`. **A new route that changes something needs one.** `app/tests/activity.rs` goes through all routes and fails if one leaves no entry and isn't in its list of exceptions, each with a reason. The same test looks for secrets and SQL in the entries.
