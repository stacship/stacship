# The SDK

An app reads rows, signs people in, uploads files, starts agents and shows live lists with the SDK. It renews sessions, repeats what failed on the way, and knows the project's tables. Never write such requests yourself.

```bash
stacship sdk typescript src/stacship   # websites, Bun and other servers with fetch
stacship sdk dart lib/stacship         # Flutter and Dart. Then: dart pub add http crypto
stacship sdk                           # updates all of them. After each deploy that changed tables
```

Commit the files and never edit them: the next `stacship sdk` replaces them. The key needs a scope for each thing that the app does:

```bash
stacship keys create Website --public --scopes data:read,data:write,storage:read,storage:write,agents:run
```

The examples have a table `recipes` with `id`, `title`, `published`, `photo`, `owner` and `created_at`.

## TypeScript

```ts
// src/backend.ts: one client for the whole app
import { createClient } from "./stacship/client.js";
import type { Tables } from "./stacship/tables";

export type Recipe = Tables["recipes"]["Row"]; // also "Insert" and "Update"
export const app = createClient<Tables>({ url: "https://api.example.com", key: "stacship_public_..." });
```

`url` is in `stacship.toml`. The public key may be in the code or in a variable of the build, such as `VITE_STACSHIP_KEY`.

### Rows

```ts
const recipes = app.from("recipes");

const { rows, has_more } = await recipes.select("id", "title").eq("published", true).order("created_at", "desc").limit(20);
const recipe = await recipes.eq("id", id).first(); // or null
const { total } = await recipes.ilike("title", "*soup*").count();

await recipes.insert({ title: "Soup" }); // how many were added. `owner` comes from its default
const { id: added } = await recipes.insert({ title: "Soup" }, ["id"]); // columns of the new row. Needs a policy to read it
await recipes.eq("id", added).update({ published: true });
await recipes.eq("id", added).delete();
```

- Filters: `eq neq gt gte lt lte like ilike in notIn`. `eq("photo", null)` finds empty ones. There is no `or` and no join: make a view for that.
- `limit` is 100 without it and 1,000 at most.
- `update` and `delete` need a filter, and return how many rows they changed. 0 means that no row matched or a policy hid it, which is no error.

### Signing in

```ts
await app.auth.signUp({ email }); // sends a code with 6 digits
await app.auth.verify({ email, code, password }); // makes the account and signs in
await app.auth.signIn({ email, password });
await app.auth.forgotPassword({ email }); // then resetPassword({ email, code, password })
await app.auth.signOut();

const stop = app.auth.onChange((user) => show(user)); // now and whenever it changes. null for nobody
```

- The SDK keeps the session, also after a reload. Decide what to show with `onChange`, never with a copy of your own.
- The password goes with the code, so ask for both on the second screen.
- Also there: `changePassword`, `changeEmail`, `confirmEmail`, `addProvider`, `removeProvider`, `deleteAccount`, and `load` for the newest role.
- Google and Apple: `await app.auth.signInWith("google", location.origin + "/welcome")` leaves the page, and `await app.auth.finishSignIn()` on `/welcome` signs in. Read "Google and Apple" in [SKILL.md](SKILL.md) first.

### Files

```ts
const photos = app.files("photos");

const path = `${app.auth.user!.id}/${crypto.randomUUID()}.jpg`;
const photo = await photos.upload(path, file, { onProgress: (share) => show(share) });
await app.from("recipes").eq("id", id).update({ photo: photo.id });
const address = await photos.url(path); // for <img src>. Works for 10 minutes, so never save it
const { files } = await photos.list({ prefix: "trips/" });
```

### Agents

```ts
const { id: started } = await app.agents.start("menu_editor", { menu_id: 1 });
const run = await app.agents.wait(started);
if (run.status !== "completed") throw new Error(run.error ?? run.status);
show(run.output);
```

`app.live.run(started, show)` shows how far it is. Users see and cancel only their own runs.

### Errors

```ts
import { StacShipError } from "./stacship/client.js";

try {
  await app.from("recipes").insert({ title: "Soup" });
} catch (error) {
  if (!(error instanceof StacShipError)) throw error;
  if (error.code === "token_invalid") show("Please sign in again.");
  else show(error.message); // `error.fix` is for whoever writes the app
}
```

Reading is repeated by itself. After `no_connection`, a change may have been done, so look before you do it again.

### On a server

```ts
const server = createClient<Tables>({ url, key: SECRET_KEY }); // sees every row
const asUser = createClient<Tables>({ url, key: SECRET_KEY, token }); // as the user whose app sent this token
```

Get the token in the app with `await app.auth.token()`. Make `asUser` for each request, and never sign users in with a client that several requests share. The SDK refuses a secret key in a browser and in a Flutter app. `server.users` manages users with the scope `auth:users`, and `server.jobs` is in [background-work.md](background-work.md).

## Dart and Flutter

The same calls with the same meaning. What looks different:

```dart
// lib/backend.dart
import 'stacship/stacship.dart';
import 'stacship/tables.dart';

final app = StacShip(url: 'https://api.example.com', key: 'stacship_public_...', store: const SecureStore());
final recipes = app.from(RecipesTable.rows);

Future<void> examples(String id) async {
  final page = await recipes.where(RecipesTable.published.eq(true)).order(RecipesTable.createdAt, desc: true).limit(20).get();
  print(page.rows.map((recipe) => recipe.title)); // each one is a RecipesRow
  final recipe = await recipes.where(RecipesTable.id.eq(id)).first(); // or null
  final some = await recipes.select([RecipesTable.id, RecipesTable.title]).get(); // maps

  await recipes.insert(RecipesTable.row(title: 'Soup'));
  final added = await recipes.returning().insert(RecipesTable.row(title: 'Soup'));
  await recipes.where(RecipesTable.id.eq(added.id)).update([RecipesTable.published.to(true), RecipesTable.photo.to(null)]);
  await recipes.where(RecipesTable.id.eq(added.id)).delete();
}
```

- Filters belong to the column: `eq neq gt gte lt lte like ilike isIn notIn`.
- Names are in `camelCase` (`hasMore`, `createdAt`), and errors have `ErrorCode.tokenInvalid` and so on.

Without a `store`, people sign in again at every start. Keep the session in the phone's secure storage, with the package `flutter_secure_storage`:

```dart
import 'package:flutter/material.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

final class SecureStore implements SessionStore {
  const SecureStore();
  static const _storage = FlutterSecureStorage();
  @override
  Future<String?> read(String name) => _storage.read(key: name);
  @override
  Future<void> write(String name, String? value) => _storage.write(key: name, value: value);
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await app.ready; // now app.auth.user is known
  runApp(const MyApp());
}
```

```dart
await app.auth.signIn(email: email, password: password);
final photo = await app.files('photos').upload('${app.auth.user!.id}/beach.jpg', bytes, type: 'image/jpeg');
await recipes.where(RecipesTable.id.eq(id)).update([RecipesTable.photo.to(photo.id)]);
final run = await app.agents.start('menu_editor', input: {'menu_id': 1});
final ended = await app.agents.wait(run.id);
```

- `app.auth.changes` is a stream that starts with who is signed in. Use it to choose between the sign-in screen and the app.
- Google and Apple on phones: get an ID token from their own package, then `app.auth.signInWithToken(SignInProvider.google, idToken: token)`. With Apple, always use a nonce: give Apple its SHA-256 hash, and `nonce:` the text itself.
- A phone needs an address of the server that it can reach. `localhost` is the computer only in the iOS simulator.

## Trying it

The TypeScript SDK runs in Bun too, so test policies in a file of a few lines before there is a screen: sign in as two users that `stacship users create` made, and look what each one gets. Delete them and the file afterwards.

Another language has no SDK. `{url}/api/v1/openapi.json` describes the API.
