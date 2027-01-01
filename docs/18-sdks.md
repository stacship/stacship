# SDKs

An app uses StacShip in a few lines, and its editor knows the project's tables. There is one for [TypeScript](#typescript-sdk) and one for [Dart and Flutter](#dart-sdk).

## Adding one to an app

```
stacship sdk typescript src/stacship     # client.js, client.d.ts and tables.ts
stacship sdk dart lib/stacship           # stacship.dart, tables.dart and what they need
stacship sdk                             # updates all of them
```

- **The folder** is one of your app, for the SDK alone, seen from where you are. A coding agent does the same with the tool `sdk`, whose folders start at the project's folder.
- **Commit the files,** so that a build server needs neither the command nor a key. Don't edit them, because they're replaced. A file with the same name that isn't from this command never is: then nothing is written.
- **Update after a deploy that changed tables,** and after a new version of the command. `stacship deploy` says when an SDK is old. When a person had to approve the deploy, it says so the next time you run it.
- **`stacship sdk` finds them** in the project's folder and all folders in it, by the first line of `tables.ts` or `tables.dart`. It doesn't look into hidden folders, `node_modules`, `target`, `build`, `dist`, `vendor`, `Pods`, and folders with a `stacship.toml` of their own. For an app somewhere else, always say language and folder.
- **Dart needs the packages** `http` and `crypto`. The command says so when the app's `pubspec.yaml` doesn't have them.

Both are also public, under the MIT licence: [stacship-js](https://github.com/stacship/stacship-js) and [stacship-dart](https://github.com/stacship/stacship-dart). They can be installed from there, without the types of your tables. Nothing is on npm or pub.dev yet.

A whole app with both SDKs on one project is in [examples/shared-lists](../examples/shared-lists/README.md): a website with Vue and a Flutter app.

## TypeScript SDK

One file of 8 KB compressed, without other packages. It works in browsers, Bun and other servers with `fetch`, with Vite or in a page without a build step.

```ts
import { createClient } from "./stacship/client.js";
import type { Tables } from "./stacship/tables";

export const app = createClient<Tables>({ url: "https://api.example.com", key: "stacship_public_..." });
```

Make one client and use it everywhere in the app. Names that come from the API stay as they are (`has_more`, `created_at`), and the SDK's own options are in `camelCase`.

### Rows

```ts
const orders = app.from("orders");

const { rows, has_more } = await orders.select("id", "title").eq("status", "open").order("price", "desc").limit(20);
const order = await orders.eq("id", 5).first();                  // or null
const { total } = await orders.eq("status", "open").count();

await orders.insert({ title: "Lunch", price: 9 });               // how many were added
const { id } = await orders.insert({ title: "Lunch" }, ["id"]);  // these columns of the new row
await orders.eq("id", id).update({ status: "done" });
await orders.eq("id", id).delete();
```

- **Filters:** `eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `in`, `notIn`. `eq("note", null)` finds empty ones.
- **Queries can be kept:** each step makes a new one and leaves the old one as it was. Reading starts with `await`. `insert`, `update` and `delete` start at once, even without `await`.
- **`"*"`** instead of a list of columns returns all of them.
- `update` and `delete` need a filter. An `order`, `limit` or `offset` before them is an error.

### Signing in

```ts
await app.auth.signUp({ email });                       // sends a code
await app.auth.verify({ email, code, password });       // makes the account and signs in
await app.auth.signIn({ email, password });
await app.auth.signInWith("google", "https://app.example.com/welcome");  // leaves the page
await app.auth.finishSignIn();                          // on /welcome
await app.auth.signOut();

const stop = app.auth.onChange((user) => show(user));   // now, and whenever it changes. null for nobody
```

- **The session** is kept in `localStorage` and shared by all tabs. It's renewed by itself. Another place can be given as `store`.
- **When a session is over**, because it was ended elsewhere or the person was blocked, the call throws `token_invalid` and `onChange` says `null`. The SDK never goes on as a guest, because a change would then belong to nobody.
- **When someone else signs in** while a request waits, it throws `signed_out` and isn't sent.
- `signInWith` needs HTTPS or `localhost`. Apps with their own sign-in of Google or Apple use `signInWithToken`.
- Also there: `forgotPassword`, `resetPassword`, `changePassword`, `changeEmail`, `confirmEmail`, `addProvider`, `removeProvider`, `deleteAccount` and `load`.

### Files

```ts
const photos = app.files("photos");

await photos.upload("trips/beach.jpg", file, { onProgress: (share) => (bar.value = share), signal });
image.src = await photos.url("trips/beach.jpg");
const { files } = await photos.list({ prefix: "trips/" });
```

`url` keeps an address and asks for a new one shortly before it ends. A file that is there is only replaced with `{ replace: true }`. Progress has steps in browsers, and only the start and the end elsewhere.

### Agents and jobs

```ts
const { id } = await app.agents.start("tag-photo", { photo });
const run = await app.agents.wait(id);                  // its status, output or error
```

`start` and `jobs.add` always send an `Idempotency-Key`, so a lost answer doesn't start it twice. Give your own `idempotencyKey` if the app itself may ask twice. `wait` returns a failed run as well, so look at `status`.

Jobs need a secret key, so they are for servers:

```ts
await server.jobs.work({ render: async ({ input }) => render(input) }, { atOnce: 4, signal });

// For a job that has a `url`, on the server at that address:
const job = await readJob(request, process.env.STACSHIP_JOB_SECRET);
```

### Live updates

```ts
const stop = app.live.rows(app.from("orders").eq("status", "open").order("created_at"), (rows) => show(rows));
```

`show` gets the whole list, sorted, now and after each change. `live.files`, `live.run` and `live.job` do the same. The table has to be in [`[live]`](17-live.md). All lists of a page share a connection, which comes back by itself and then has everything that was missed. When the person signs out, lists get empty first.

In Vue:

```ts
const rows = shallowRef([]);
onUnmounted(app.live.rows(app.from("orders"), (found) => (rows.value = found)));
```

`failed`, a third function, is only called when trying again wouldn't help, for example with a wrong column.

### Errors

Every call returns its result or throws a `StacShipError` with `code`, `message`, `fix` and `status`, [as the API sends them](08-data-api.md#errors).

| The SDK's own codes | Meaning |
| --- | --- |
| `no_connection` | No answer, also after trying again. A change may have been done |
| `signed_out` | Someone else signed in, or the person signed out, before the request was sent |
| `secret_key_in_app` | A secret key in a browser |
| `not_possible_here` | This needs a browser with HTTPS |
| `server_error` | An answer that isn't from StacShip, for example from a proxy |

Reading is tried up to four times. A change is only sent again when the server surely didn't do it, as after `rate_limited` and `project_busy`. If a limit asks to wait more than 10 seconds, the error comes at once with `retryAfter`. Reading, uploads and waiting can be cancelled: queries with `.signal(signal)`, the others with the option `signal`. They then throw the signal's own reason.

### On a server

```ts
const asUser = createClient({ url, key: SECRET_KEY, token });   // the token that the user's app sent
```

This acts as that user for one request, and policies apply. **Never sign users in with a client that several requests share**, because then all of them act as the last one.

A secret key without `token` sees every row. The SDK refuses one in a browser. `app.users` manages the app's users, with the scope `auth:users`.

### Known limits

- **Sorting of live lists.** The SDK sorts text by its characters, like the databases StacShip makes. With an enum or another collation it can't, so it asks the server again when a row is new or moves.
- **A live list with a `limit`** asks again when a row leaves it, because only the server knows the next one.
- **A page without HTTPS** can't make tabs wait for each other. Renewing still works, because the token before stays valid for a minute.
- **React Native** isn't supported. Its `fetch` can't read a live stream.

## Dart SDK

For Flutter on phones and the web, and for Dart on servers. It does the same as the TypeScript SDK, and the same [test cases](#for-work-on-the-sdks) prove it. This part shows how it looks in Dart. What sessions, limits and live lists do is described above.

It needs Dart 3.4 and two packages of the Dart team: `dart pub add http crypto`. In an app that should also keep people signed in, add `flutter_secure_storage`.

```dart
import 'stacship/stacship.dart';
import 'stacship/tables.dart';

final class SecureStore implements SessionStore {
  const SecureStore();
  static const _storage = FlutterSecureStorage();
  @override
  Future<String?> read(String name) => _storage.read(key: name);
  @override
  Future<void> write(String name, String? value) => _storage.write(key: name, value: value);
}

final app = StacShip(url: 'https://api.example.com', key: 'stacship_public_...', store: const SecureStore());

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await app.ready;                       // now it knows who is signed in
  runApp(const MyApp());
}
```

Without a `store`, people sign in again each time the app starts.

### Rows in Dart

```dart
final orders = app.from(OrdersTable.rows);

final page = await orders.where(OrdersTable.status.eq(OrderStatus.open)).order(OrdersTable.price, desc: true).limit(20).get();
page.rows.first.title;                                          // an OrdersRow
final order = await orders.where(OrdersTable.id.eq(5)).first(); // or null

await orders.insert(OrdersTable.row(title: 'Lunch', price: 9)); // how many were added
final added = await orders.returning().insert(OrdersTable.row(title: 'Lunch', price: 9));
await orders.where(OrdersTable.id.eq(added.id)).update([OrdersTable.note.to(null)]);
await orders.where(OrdersTable.id.eq(added.id)).delete();
```

- **Filters belong to the column:** `eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `isIn`, `notIn`. This way the editor refuses a value of the wrong type and a column of another table.
- **`select([OrdersTable.id])`** reads only these columns and gives maps, because an `OrdersRow` needs all of them.
- **Without `tables.dart`,** `DbTable.named('orders')` reads any table as maps, with `.column<String>('title')` for filters.

### Signing in with Dart

`signUp`, `verify`, `signIn`, `signOut` and the others have the names from above. `app.auth.changes` is a stream that starts with who is signed in now.

Google and Apple in an app: get the ID token from their own package and give it to `signInWithToken(SignInProvider.google, idToken: token)`. Or go through the browser. Then an address of the app itself has to be in [`redirect_urls`](11-sign-in.md):

```dart
final address = await app.auth.signInWith(SignInProvider.google, redirectUrl: 'com.example.shop:/welcome');
// Open `address` in the browser. When the phone opens the app with the link:
await app.auth.finishSignIn(link);
```

### Live updates in Flutter

```dart
class _OrdersState extends State<Orders> {
  final _orders = app.from(OrdersTable.rows).order(OrdersTable.id).live();   // not in build

  @override
  Widget build(BuildContext context) => StreamBuilder(
    stream: _orders,
    builder: (_, now) => ListView(children: [for (final order in now.data ?? <OrdersRow>[]) Text(order.title)]),
  );
}
```

Keep the stream in the state. One made in `build` starts again with each rebuild. `files('photos').live()`, `agents.live(run)` and `jobs.live(job)` work alike. A stream only has an error when trying again wouldn't help.

When the phone puts the app to sleep, the lists stop, and after waking up they catch up by themselves. If the connection is dead without anyone having said so, that takes up to 45 seconds.

### Files, agents and jobs in Dart

```dart
final photos = app.files('photos');
final photo = await photos.upload('trips/beach.jpg', bytes, type: 'image/jpeg', onProgress: (share) => print(share));
await photos.uploadFrom('trips/film.mp4', file.openRead, size: await file.length());  // piece by piece
Image.network(await photos.url('trips/beach.jpg'));

final run = await app.agents.start('tag-photo', input: {'photo': photo.id});
final ended = await app.agents.wait(run.id);

// On a server, with a secret key:
await server.jobs.work({'render': (job, lost) => render(job.input)}, atOnce: 4);
final job = readJob(headers: headers, body: body, secret: secret);  // from an address of your server
```

Whatever takes long can be stopped with `cancel`, a `Future` that ends when it should stop. The call then throws `cancelled`.

### Different from TypeScript

- **A secret key is refused in every Flutter app,** also while developing, and in browsers. For Dart on servers it works.
- **Upload progress** has steps on phones and servers. In browsers only the start and the end, because Dart's `http` package doesn't know more there.
- **Several tabs of a Flutter website** share the session if the store does, but don't hear at once when another tab signs out. They notice at the next renewal, within 15 minutes.
- **A command or server that is done** calls `app.close()`. Otherwise Dart waits for its connections.

## Types of tables

They are in `tables.ts` and `tables.dart`, and come from `GET /api/v1/tables`. It needs a secret key with the scope `deploy`, which the key of `stacship init` has. It lists the tables and views in `public` that a secret key can read, with their comments. Policies aren't in it: a type says what a row looks like, not who may see it.

### TypeScript

```ts
import type { Tables } from "./stacship/tables";

type Order = Tables["orders"]["Row"];       // what you read
type NewOrder = Tables["orders"]["Insert"]; // what a new row needs
type Change = Tables["orders"]["Update"];   // what can be changed
```

### Dart

Without the SDK they need Dart 3.3. `OrdersTable` has the columns, and `OrdersRow` is one row.

```dart
final order = OrdersTable.rows.read(json);                    // an OrdersRow
final row = OrdersTable.row(title: 'Lunch', amount: 1);       // JSON for a new row
final change = Map.fromEntries([OrdersTable.note.to(null)]);  // {'note': null}
```

Names become `camelCase`. One that Dart doesn't allow gets a `_` at the end, one that starts with a digit an `x` in front, and one without any Latin letter or digit is `column9`, after its place. The JSON always has the real name.

Enums are texts with names, not a Dart `enum`. Apps on phones stay old for a long time, and one that meets a value from a later deploy goes on working: `switch` needs a case for other values.

### What becomes what

| Postgres | TypeScript | Dart |
| --- | --- | --- |
| `text`, `uuid`, `date`, `time`, `timestamp`, `bytea`, `interval` and all others | `string` | `String` |
| `boolean` | `boolean` | `bool` |
| `smallint`, `integer` | `number` | `int` |
| `bigint` | `number`, rounded above 9,007,199,254,740,991 | `int`, rounded in Flutter for the web |
| `numeric` | `number` | `num` |
| `real`, `double precision` | `number` | `double` |
| `timestamptz` | `string` | `DateTime` |
| Enums | The values, as `"open" \| "done"` | A type with the values |
| `json`, `jsonb`, composite types, lists of lists | `Json` | `Object?` |
| Lists | `T[]` | `List<T>` |
| Domains | As the type below | As the type below |

Use `uuid` or `text` for IDs from other systems, because they can be larger than JavaScript's numbers.

- A new row may leave out what can be empty or has a default. A column that only a trigger fills counts as needed, so give it a default as well.
- Generated columns and `GENERATED ALWAYS AS IDENTITY` can be read, not written.
- All columns of a view can be empty, because Postgres doesn't know better. A view that can't be changed has no `Insert`, `Update` or `row`.
- Dart's `row` can't tell "leave it out" from "empty", so `null` for a column with a default gives the default.

**Known limits.** Types can't express these, so reading such a row in Dart fails, and TypeScript says something wrong: a list with an empty item, `NaN` or `Infinity` in a number, and `infinity` as a time.

## For work on the SDKs

**The public repositories** are copies. Work happens here, where the server is. `scripts/publish-sdks.sh <folder>` makes both from `sdk/` in a folder with their clones, and runs their tests. Then look at `git diff` there, commit and push. READMEs, version and what else only they have are in `sdk/publish/`. Commit with GitHub's private address, because everyone can see it. A pull request there is taken over here by hand.

**The SDK itself.** `sdk/typescript/src/` is written by hand, except `api.ts`. `scripts/sdk-build.sh` writes that one from `app/openapi.json` and makes the two files in `dist/`. `scripts/sdk-test.sh` fails when they're old or larger than 12 KB. In `sdk/dart/lib/`, only `api.dart` is generated, by the same script.

**`sdk/cases.json`** has what both SDKs must do in the same way: addresses of queries, live lists, which answers are tried again, and the names of the tests on a real server. `scripts/sdk-test.sh` runs those without a server, and `scripts/sdk-server-test.sh` the others, with a database, users, an agent and files for each language. Both run at the same time, which takes about 30 seconds. Add `typescript` or `dart` for one.

**Types of tables.** `sdk/example/tables.sql` has tables that are hard to write types for. A test compares what the server says about them with `sdk/example/`, another compares what the command writes with `sdk/*/test/written/`, and `scripts/sdk-test.sh` gives those files to `tsc` and `dart`, with code that has to be refused too. After a change, `scripts/sdk-test.sh --write` writes all of them again.

**The command** has all files of the SDKs built in (`crates/cli/src/sdk.rs`), so build it again after changing them. A test fails when a new Dart file is missing there.

**The example** in `examples/shared-lists/` has a copy of both SDKs, like any app. `scripts/example-test.sh` sets it up as its README says, uses it as three people, builds the website and checks the Flutter app. It fails when the copies are old, and `--write` updates them. With a command such as `sleep 3600`, the server stays for trying the apps by hand.

**The guides for coding agents** in `crates/cli/src/guide/` show the SDK, not requests. `scripts/sdk-server-test.sh` takes their TypeScript and Dart out, adds the SDKs with the command, and gives it all to the compilers with the tables of `sdk/example/guide.sql`. Only the examples with Flutter's widgets aren't in that check.
