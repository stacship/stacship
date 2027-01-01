# Live updates

An app can watch rows, files, runs and jobs. It gets what matches now, and then every change, usually within a quarter of a second. Policies decide for each person what they get. Use this instead of asking again every few seconds.

```toml
[live]
tables = ["messages"]   # and "storage.files" for files
```

`stacship deploy` sets it up. Only these tables can be watched, and they need a primary key.

## In TypeScript

```ts
const newest = app.from("messages").order("created_at", "desc").limit(50);
const stop = app.live.rows(newest, (messages) => show(messages));
// When the page or component goes away: stop()
```

`show` gets the whole list, sorted, now and after each change. In Vue:

```ts
import { onUnmounted, shallowRef } from "vue";
import type { Tables } from "./stacship/tables";

const messages = shallowRef<Tables["messages"]["Row"][]>([]);
onUnmounted(app.live.rows(app.from("messages").order("id"), (found) => (messages.value = found)));
```

With a helper for all lists of an app, `const messages = useRows(app.from("messages").order("id"))`:

```ts
import { onUnmounted, shallowRef } from "vue";
import type { Query, TableTypes } from "./stacship/client.js";

export function useRows<Types extends TableTypes, Row>(query: Query<Types, Row>) {
  const rows = shallowRef<Row[]>(); // undefined until they have come
  onUnmounted(app.live.rows(query, (found) => (rows.value = found)));
  return rows;
}
```

In React, return the function: `useEffect(() => app.live.rows(app.from("messages"), setMessages), [])`.

`app.live.files("photos", show, { prefix: "trips/" })`, `app.live.run(id, show)` and `server.live.job(id, show)` do the same.

## In Flutter

```dart
import 'package:flutter/material.dart';

class _MessagesState extends State<Messages> {
  // Here and not in build, where it would start again each time
  final _messages = app.from(MessagesTable.rows).order(MessagesTable.id).live();

  @override
  Widget build(BuildContext context) => StreamBuilder(
    stream: _messages,
    builder: (_, now) => ListView(children: [for (final message in now.data ?? <MessagesRow>[]) Text(message.body)]),
  );
}
```

`app.files('photos').live()`, `app.agents.live(id)` and `server.jobs.live(id)` do the same.

## Good to know

- All lists of a screen share one connection. It comes back by itself after a lost network or a sleeping phone, and then has everything that was missed.
- When the person signs out, the lists get empty. When someone signs in, they fill again.
- The function `failed` (or an error of the stream) only comes when trying again wouldn't help, such as for a wrong column.
- Don't change the list yourself after an `insert`: the change arrives, also for whoever made it.
- The key needs `data:read`, `storage:read` for files and `agents:run` for runs.
- `select` has to include the primary key.
- Rows that become visible because something else changed, such as a new membership, only come after watching again. Watch that table too, then call `stop()` and watch again when it changes. Or let a trigger on the memberships change the row that they open, such as its `updated_at`.
- After each change, policies are checked for every person who watches. Write `owner = (SELECT auth.uid())` and add an index on `owner`, or it gets slow.

Test it with two users: a change by one must not reach the other unless a policy allows it.
