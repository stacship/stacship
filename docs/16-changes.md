# Changes to rows and files

When a row or a file is added, changed or deleted, that can start an [agent](10-agents.md) or a [job](13-jobs.md). Each change starts it exactly once, and only if the change was really saved.

```toml
# stacship.toml
[changes.tag-photos]
table = "photos"
on = ["insert"]
when = "NEW.status = 'ready'"
starts = "tag-photo"
```

| Setting | Means |
| --- | --- |
| `table` | One of your tables, or `storage.files` for [files](12-files.md) |
| `on` | One or more of `insert`, `update` and `delete` |
| `when` | A condition in SQL, up to 1,000 characters. `NEW` is the row after an insert or update, `OLD` the one before an update or delete. Without it, every such change counts |
| `starts` | An agent, or one of `[jobs]` |

`stacship deploy` sets it up, and `--plan` shows it first. A project can have 50. Without `[changes]`, a deploy removes them all. One that starts something that doesn't exist, or whose table doesn't exist, is refused.

The table needs a primary key. Views and partitioned tables can't be used. A condition with `OLD` can't be used for `insert`, nor one with `NEW` for `delete`, so make two changes for that.

To start only when a value really changed: `on = ["update"]` with `when = "NEW.status IS DISTINCT FROM OLD.status"`.

## What it gets

```json
{ "change": "tag-photos", "table": "photos", "event": "insert", "key": { "id": 42 } }
```

It gets the row's key and not the row, so it reads the row itself, as it is by then and with its own permissions:

```rust
#[derive(Deserialize, JsonSchema)]
struct Change {
    key: Key,
}

#[derive(Deserialize, JsonSchema)]
struct Key {
    id: i64,
}

#[stacship::agent]
async fn tag_photo(run: &Run, change: Change) -> Result<()> {
    let photo: Value = run.step("load", run.db().table("photos").eq("id", change.key.id).one()).await?;
    // …
    Ok(())
}
```

- For files, `key` is `{"bucket": "…", "path": "…"}`. An upload is an `insert` once it's finished, and replacing a file is an `update`.
- A deleted row can't be read any more. If you need what was in it, use [`stacship.start()`](#from-your-own-sql) in a trigger, which can send it.
- Your own server gets the same as `input` of the [job](13-jobs.md), and asks the API for the row.

## Whose permissions

**The agent acts as whoever made the change.** If a user adds a photo, the agent can only read and change what that user may. This also holds after they signed out. Changes by a secret key, in the dashboard or by a migration's `stacship.start()` run with the permissions of a secret key.

**An agent with `skip_policies` needs a person's approval first**, because then everyone who may add a row can start something that sees everything. The deploy waits in the dashboard. It asks again when anything in the change differs, or when an agent that followed policies skips them from now on. A new version of its code alone needs no approval. What it does with the row is still up to the agent: texts in a row can be written by anyone.

The approval is for that change only. `stacship.start()` can't start such an agent for a user, nor can a trigger that uses the change's name for another table.

`when` decides what's worth starting something for. It isn't a wall against a key that may deploy: such a key owns the tables.

## From your own SQL

```sql
SELECT stacship.start('send-invoice', '{"order": 42}');
```

This works in triggers, functions, migrations and the SQL editor. It starts an agent or a job by name, with JSON of up to 256 KB. It only counts if the transaction is saved: when it's undone, nothing starts.

```sql
CREATE FUNCTION tell_warehouse() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  PERFORM stacship.start('cancel-parcel', jsonb_build_object('order', OLD.id, 'address', OLD.address));
  RETURN NULL;
END $$;
CREATE TRIGGER tell_warehouse AFTER DELETE ON orders FOR EACH ROW EXECUTE FUNCTION tell_warehouse();
```

What you send can be read by whoever may read jobs. A name that doesn't exist can't be noticed at that moment. It shows up as a job that failed.

## So that it ends

- **An agent isn't started by its own changes** through `[changes]`. It can write to the table that starts it.
- **At most 8 in a row.** If A's change starts B, whose change starts A, and so on, the ninth job is saved as `dead` and says why. This also counts for `stacship.start()` and `run.start()`.
- **Your own server isn't recognized**, because it writes with a key like anyone else. If a job for it changes the same table, use `when` so that it doesn't start again.

To show changes in an app, use [live updates](17-live.md).

## Good to know

- **Each row counts by itself.** A statement that changes 1,000 rows starts 1,000 jobs, and changing one row twice starts two, also in one transaction.
- **Order:** jobs of one transaction begin in the order of its changes, but several can run at once. Read the row's current state instead of relying on the order.
- **Migrations and policies start nothing** through `[changes]`, so filling a new column is safe. `stacship.start()` in a migration does count.
- **`TRUNCATE` isn't noticed.**
- **When 10,000 jobs of the project are waiting,** changes are still saved. What they start waits too, and goes on when there is room.
- **Usually it starts right after the change.** If the server stops at that moment, a worker finishes it after about 10 seconds.
- `started_by` of a job is `{"kind": "change", "name": "tag-photos"}`, or `{"kind": "sql", "name": "stacship.start"}`.

## For whoever runs the server

Projects from before this need `projects:upgrade` once, after `migrate`. Until then they work as before, and a deploy with `[changes]` says so. The worker of the queue `default` finishes what a stopped server left.
