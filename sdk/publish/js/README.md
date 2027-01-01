# StacShip SDK for TypeScript

[StacShip](https://github.com/stacship) is a backend that also runs your agents: a Postgres database for each project, sign-in, files, jobs, live updates, and agents in Rust. This is how a website or a server uses it.

8 KB compressed, without other packages. For browsers, Bun, Node.js and other servers with `fetch`.

> **An early version.** Things may still change, and StacShip itself isn't open to everyone yet.

## Install

```bash
npm install github:stacship/stacship-js
```

It isn't on npm yet.

```ts
import { createClient } from "@stacship/sdk";

export const app = createClient({ url: "https://api.example.com", key: "stacship_public_..." });
```

Make one client and use it everywhere in the app.

If you use the command `stacship`, `stacship sdk typescript src/stacship` puts this SDK into your app together with the types of your tables. Then you don't need this package. With the types, the editor knows each table and column:

```ts
import type { Tables } from "./stacship/tables";

const app = createClient<Tables>({ url, key });
```

## Rows

```ts
const orders = app.from("orders");

const { rows, has_more } = await orders.select("id", "title").eq("status", "open").order("price", "desc").limit(20);
const order = await orders.eq("id", 5).first(); // or null

const { id } = await orders.insert({ title: "Lunch", price: 9 }, ["id"]); // these columns of the new row
await orders.eq("id", id).update({ status: "done" });
await orders.eq("id", id).delete();
```

Filters: `eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `in` and `notIn`. `update` and `delete` need one.

## Signing in

```ts
await app.auth.signUp({ email }); // sends a code
await app.auth.verify({ email, code, password }); // makes the account and signs in
await app.auth.signIn({ email, password });
await app.auth.signInWith("google", "https://app.example.com/welcome"); // leaves the page
await app.auth.finishSignIn(); // on /welcome
await app.auth.signOut();

const stop = app.auth.onChange((user) => show(user)); // now, and whenever it changes
```

The session is kept in `localStorage`, shared by all tabs, and renewed by itself.

## Files

```ts
const photos = app.files("photos");

await photos.upload("trips/beach.jpg", file, { onProgress: (share) => (bar.value = share) });
image.src = await photos.url("trips/beach.jpg");
const { files } = await photos.list({ prefix: "trips/" });
```

## Agents

```ts
const { id } = await app.agents.start("tag-photo", { photo });
const run = await app.agents.wait(id); // its status, output or error
```

## Live updates

```ts
const open = app.from("orders").eq("status", "open").order("created_at");
const stop = app.live.rows(open, (rows) => show(rows));
```

`show` gets the whole list, sorted, now and after each change. After a lost connection it has everything that was missed.

## Jobs, on a server

```ts
await server.jobs.work({ render: async ({ input }) => render(input) }, { atOnce: 4 });
```

## Errors

Every call returns its result or throws a `StacShipError` with `code`, `message`, `fix` and `status`. `fix` says what to do.

Reading is tried up to four times. A change is only sent again when the server surely didn't do it.

## Keys

- **A public key** belongs into the app. It gets what the project's policies allow.
- **A secret key** sees every row, so it belongs on servers only. The SDK refuses one in a browser.
- **On a server that acts for users,** make a client for each request: `createClient({ url, key, token })`. Never sign users in with a client that several requests share.

## Not supported

React Native, because its `fetch` can't read a live stream.

## Work on it

```bash
bun install
```

```bash
bun run build && bun run check
```

`src/` is written by hand, except `api.ts`. Commit `dist/` too. The SDK is developed and tested with the server in StacShip's main repository, so an accepted pull request is taken over there and comes back with the next version.

Found a security problem? Please don't open an issue. Use "Report a vulnerability" on the page "Security" of this repository.

## Licence

[MIT](LICENSE)
