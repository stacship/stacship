# Shared lists

People sign in, share a list, add photos, and see each other's changes at once. An agent sorts a list into sections with a model. There is a website and a phone app, and both use the same StacShip project. Neither has a server of its own.

| Folder | What it is |
| --- | --- |
| `migrations/`, `policies/`, `stacship.toml` | The tables, who may do what, and the settings |
| `agents/` | The agent that sorts, in Rust |
| `web/` | The website, with Vue and Bun |
| `mobile/` | The app for iPhone and Android, with Flutter |
| `test/` | Three people who use the lists at once |

`web/src/stacship/` and `mobile/lib/stacship/` are the SDKs that `stacship sdk` writes, with the types of these tables.

## Start it

You need the `stacship` command, Rust, Bun, and Flutter for the app. In this folder:

```bash
stacship login
stacship init                  # makes a project and writes its address into stacship.toml
stacship deploy                # the tables, policies and settings, and the agent
stacship keys create Apps --public --scopes data:read,data:write,storage:read,storage:write,agents:run --env-file .env
```

Both apps read the address and the public key from `.env`. A public key may be seen by anyone, because the policies decide what someone gets. Keep secrets out of this file.

The website:

```bash
cd web
bun install
bun run dev
```

The app, in the iPhone simulator:

```bash
cd mobile
flutter run --dart-define-from-file=../.env
```

A real phone and Android's emulator can't reach a server at `localhost`. They need an address of the server that works from there.

## The agent

It uses `claude-haiku-5-5`, so the project needs a key from Anthropic. Write `ANTHROPIC_API_KEY=…` into a file such as `model.env`, which git ignores here:

```bash
stacship secrets set ANTHROPIC_API_KEY --env-file model.env
```

For another provider, change the model in `agents/sort_list.rs` and save that provider's key. Everything else works without a model.

## How it works

- **Sharing** needs no server. The owner adds an address to `members`, and two small functions in `migrations/0001_lists.sql` tell the policies which lists someone is on. An address counts because StacShip has checked it with a code, so someone can be added before they have an account.
- **Photos** have a path that starts with the list, so one policy covers everyone on it. A trigger deletes a photo with its item.
- **Live:** both apps watch `lists`, `members` and `items`, and never load a list again themselves. Sharing a list also changes the list, or the person who was added would only hear of it after a few minutes.
- **The agent runs as the person who started it,** so it can only sort a list that they are on. It checks what the model says: items that the model forgot come last, and made-up ones don't count.

## Known gaps

- Photos keep what the camera wrote into them, such as the place. An app for real users should remove that before it uploads them.
- There is no page for changing a password or deleting an account. The SDK has both.
- The app is tried in the iPhone simulator, not on Android and not on a real phone.
