# Sign-in for an app's users

The people who use a customer's app sign up and in with email and password, Google or Apple. They're saved in the project's own database, so tables can point to them and policies decide what each person sees. A project can also accept the users of another service, such as Supabase Auth.

All addresses start with `/api/v1/auth`. Send a project key in `apikey`; no scope is needed. Every request and answer is also in `/api/v1/openapi.json`.

## Signing up and in

| Request | Body | Answer |
| --- | --- | --- |
| `POST /sign-up` | `email` | 202. An email with a code is on its way |
| `POST /verify` | `email`, `code`, `password` | A session. Now the account exists |
| `POST /sign-in` | `email`, `password` | A session |
| `POST /refresh` | `refresh_token` | The same session with new tokens |
| `POST /sign-out` | `refresh_token`, `everywhere` (false) | `sessions_ended` |
| `POST /forgot-password` | `email` | 202 |
| `POST /reset-password` | `email`, `code`, `password` | A session. All others end |

A session is `{access_token, expires_in, refresh_token, user}`, and a user is `{id, email, role, blocked, has_password, providers, created_at}`.

- **The password goes with the code**, not with the address. If it were saved before, someone could sign up with another person's address, wait until that person enters the code, and then know the password of their account.
- **Codes** have six digits and work once, for 10 minutes and 5 tries. A new one replaces the one before.
- **The access token** works for 15 minutes. Send it as `Authorization: Bearer`, next to the key, as in the [Data API](08-data-api.md).
- **The refresh token** changes with each use. The one before still works for a minute, and gives every tab the same new one. Later, or if it's older than that, the session ends, because someone may have copied it. A session also ends after 60 days without use.
- These routes ignore an access token in `Authorization`, so an app can refresh with one that has expired.

## Google and Apple

There are two ways, because phones and browsers work differently. Both end with a session.

| Request | Body | Answer |
| --- | --- | --- |
| `POST /sign-in/token` | `provider`, `id_token`, `nonce` | A session. For phones, where Google's or Apple's own kit gives the app an ID token |
| `POST /sign-in/web` | `provider`, `redirect_url`, `code_challenge` | `url`, where the website sends the browser |
| `POST /sign-in/code` | `code`, `code_verifier` | A session. For the `code` that the browser brings to `redirect_url` |

**On a website** it goes like this:

1. The website makes a random `code_verifier`, keeps it, and sends its SHA-256 hash to `/sign-in/web` (PKCE).
2. The browser goes to `url`, the person signs in, and Google or Apple sends the browser to `/api/v1/auth/callback/google` or `/apple` on our server.
3. We exchange what it brought, check the ID token, and send the browser to `redirect_url` with a `code`, which works once and for 2 minutes. When something went wrong, it has `error` and `error_description` instead. `access_denied` means that the person changed their mind.
4. The website sends the code with its `code_verifier`.

The [SDKs](18-sdks.md) do all of this with `signInWith` and `finishSignIn`. Without them:

```js
const encode = (bytes) => btoa(String.fromCharCode(...bytes)).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');

// The button
const verifier = encode(crypto.getRandomValues(new Uint8Array(32)));
sessionStorage.setItem('verifier', verifier);
const hash = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier));
const { url } = await auth('sign-in/web', { // sends a POST to /auth/... and returns the JSON
    provider: 'google',
    redirect_url: `${location.origin}/welcome`,
    code_challenge: encode(new Uint8Array(hash)),
});
location.assign(url);

// The page /welcome
const query = new URLSearchParams(location.search);
history.replaceState(null, '', '/welcome');
if (query.has('code')) {
    const code_verifier = sessionStorage.getItem('verifier');
    const session = await auth('sign-in/code', { code: query.get('code'), code_verifier });
} else {
    // query.get('error') is `access_denied` when the person changed their mind
}
```

No account is made or changed before step 4. Whoever only has the code, or gets another person to finish a sign-in that they began, gets nothing.

**Nonce.** It ties an ID token to one sign-in. Give the kit a random text, or its SHA-256 hash for Apple, and send us the text itself. If Apple's token has a nonce, we need it. Google's kit for iPhones adds one that the app can't read, so a Google token with a nonce is accepted without it.

**Which account someone gets:**

1. The one that already has this Google or Apple account, also if the address there has changed since.
2. Otherwise, the one with the same address, if the provider can say for sure that it's the same person now. Apple always can. [Google can](https://developers.google.com/identity/gsi/web/guides/verify-google-id-token) for Gmail and Google Workspace addresses. The person gets an email about it.
3. For another address with Google, such as `ada@example.com`, the answer is `already_exists`. Google checked that address once, but it may belong to someone else by now. The person signs in as before and adds Google with `/user/providers`.
4. If there is no account, a new one, unless `sign_up` is off.

An address that the provider hasn't verified never counts.

### Setting it up

```toml
[auth]
redirect_urls = ["https://app.example.com/welcome", "bistro://welcome"]
google = ["1234.apps.googleusercontent.com", "5678.apps.googleusercontent.com"]  # the website's client ID first
apple = ["com.example.web", "com.example.app"]                                    # the Services ID first
apple_team = "ABCDE12345"
apple_key = "XYZ1234567"
```

| | Phones | Websites |
| --- | --- | --- |
| Google | The client IDs of the apps | Also the client ID of type "Web application" as the first one, and its secret as `GOOGLE_CLIENT_SECRET` |
| Apple | The bundle IDs of the apps | Also a Services ID as the first one, `apple_team`, `apple_key`, and the key's `.p8` file as the secret `APPLE_PRIVATE_KEY` |

- `stacship deploy` says what is still missing for websites, and which callback address to enter at Google and Apple. Apple only accepts one with HTTPS and a real domain, so its website sign-in can't be tried on `localhost`.
- `redirect_urls` are compared exactly, without wildcards. They need HTTPS, except `http://localhost` and an app's own scheme.
- In a file for `stacship secrets set`, the `.p8` file has to be on one line. Line breaks can be left out or written as `\n`.

**Not there:** names and pictures from Google and Apple aren't saved. When a user deletes their account, StacShip doesn't revoke Apple's tokens, which Apple asks of apps in its App Store.

## Tokens of another service

A project whose users are at Supabase Auth, Auth0, Clerk or Firebase can keep them there:

```toml
[[auth.issuers]]
url = "https://abcd.supabase.co/auth/v1"
audience = "authenticated"
```

| Setting | Means |
| --- | --- |
| `url` | What the tokens have as `iss`, exactly |
| `audience` | What they have as `aud`. Without it, only tokens that have none are accepted |
| `keys` | Where the public keys are, if not at `/.well-known/jwks.json` below `url` |

- **An owner or admin approves it in the dashboard**, because whoever controls that service can sign in as any user of the app. Another audience or other keys need approval again. Removing one doesn't.
- The app sends that service's access token as `Authorization: Bearer`, next to our key in `apikey`. `auth.uid()` is the user's ID there if it's a UUID, and `auth.user_id()` is it in any case.
- **What the token says about roles doesn't count.** Someone has the role `user`, unless `auth.users` has a user with the same ID. Then that one's role counts, and blocking them works.
- These users aren't in `auth.users`, so a column that references it refuses their rows. `/user` and the routes below it refuse them, too.
- The service must sign with a key pair, such as ES256 or RS256. Supabase calls them JWT signing keys. A shared secret (HS256) isn't accepted.
- Signing out there counts here only once the token has expired, because we can't ask that service about sessions.
- `stacship sql --as <id>` also takes IDs that aren't in `auth.users` when the project has an issuer.

Public keys are kept for 10 minutes. If that service can't be reached, they work for up to a day, and after that the answer is `provider_unreachable`.

## The signed-in user

These need the user's access token as well.

| Request | Body | Does |
| --- | --- | --- |
| `GET /user` | | Who is signed in, with their current role |
| `DELETE /user` | `password` | Deletes the account, and the rows that point to it with `ON DELETE CASCADE` |
| `POST /user/password` | `current_password`, `password` | Changes the password and ends all other sessions |
| `POST /user/email` | `email`, `password` | Sends a code to the new address |
| `POST /user/email/confirm` | `code` | Uses the new address |
| `POST /user/providers` | as for `/sign-in/token` or `/sign-in/code`, with `password` | Adds Google or Apple, whatever address the person has there |
| `DELETE /user/providers/{provider}` | `password` | Removes it, unless it's the only way to sign in |

**Someone without a password**, who only uses Google or Apple, leaves `password` and `current_password` out. They must have signed in during the last 10 minutes instead, or get `recent_sign_in_required`. `POST /user/password` gives them a password.

A changed password or address and an added provider are also told to the person by email, at the old address.

## Managing users

A secret key with the scope `auth:users` can do this. The key from `stacship init` has the scope.

| Request | Does |
| --- | --- |
| `GET /users?search=&email=&limit=&offset=` | Lists users, the newest first. `search` finds a part of the address or an ID, and `email` only the whole address |
| `POST /users` | Adds one with `email`, and with `password` and `role` if wanted. No email is sent. Someone without a password chooses one with `forgot-password` |
| `GET /users/{id}` | Shows one |
| `PATCH /users/{id}` | Changes `role` or `blocked`. Blocking ends all their sessions and stops their agent runs |
| `DELETE /users/{id}` | Deletes one |

Each user has one role, `user` at first. Policies read it with `auth.user_role()`, and a new one counts from the next request. Users can't change it.

`stacship users` does the same from the command line, see [09-cli-mcp.md](09-cli-mcp.md).

### In the dashboard

- **Users** lists, finds and adds users, changes roles, and blocks or deletes. Owners and admins can change something, viewers only look. Nobody on the team sets or sees a password: someone who is added chooses one with "forgotten password" in the app.
- **Sign-in settings**, a button on that page, shows the settings below, the addresses that Google, Apple and other servers need, and what doesn't work yet. `GET /api/v1/auth/settings` answers the same to a secret key with `auth:users`.
- **Replace key** on the same page makes the next [signing key](04-architecture.md). Usually it takes over within an hour and nobody notices. "Replace now" is for a key that someone else may have: all access tokens stop working and apps refresh them. Servers that check tokens themselves can refuse the new ones for up to 10 minutes.

## Settings

```toml
# stacship.toml
[auth]
name = "Bistro"                             # what emails call the app, instead of the project's name
sender = "Bistro <hello@bistro.example>"
sign_up = true                              # false: only a secret key adds users
```

`stacship deploy --plan` shows what would change, and `deploy` applies it after the tables. Without `[auth]`, everything is as at first.

## Emails

Without a sender, emails come from StacShip's address, at most 30 an hour for each project, and as many a day as its [limit](20-limits.md) says. That's enough to build and test. **On a server of your own, StacShip needs a [mail server](23-running-a-server.md#emails) for this.** Until then, codes only end up in its log and nobody can sign up with an address, which each deploy and the page "Sign-in" say. For real users:

1. Choose who sends them, and save it as a secret, in the dashboard or with `stacship secrets set SMTP_URL --env-file .env`:

   | Through | Secret |
   | --- | --- |
   | Any mail server | `SMTP_URL`, such as `smtps://name:password@smtp.example.com:465`, or `smtp://` with port 587 for STARTTLS. In the name and the password, write `@` as `%40`, `:` as `%3A` and `/` as `%2F` |
   | Resend | `RESEND_API_KEY`, with a domain that is verified there |

2. Set `sender` and deploy.

With both secrets, the mail server counts. When an email is refused, the next `deploy` or `deploy --plan` says why.

**The mail server has to be public and encrypted.** The ports 465, 587, 2465, 2525 and 2587 are possible. If all projects on a StacShip are your own, `STACSHIP_LOCAL_SMTP=true` in its settings also allows private addresses and other ports.

**StacShip's own sender** is set up on the server with `MAIL_MAILER=smtp` or `resend`, see [running a server](23-running-a-server.md#emails). With `MAIL_MAILER=log`, as during development, the emails are in the log of the default worker, with their codes. Never use that in production.

## Limits

| What | Limit |
| --- | --- |
| Password | 8 to 200 characters |
| Wrong passwords or codes for one person | 5 a minute from one address, 50 an hour from everywhere |
| Tries from one address | 30 a minute, 300 an hour |
| Refreshing and signing out from one address | 300 a minute |
| Emails to one address | 1 a minute, 5 an hour |
| Emails asked for from one address | 30 an hour |

They count for each project separately. A request with a secret key comes from the customer's server, which speaks for many people, so only the limits for one person apply to it. Every 429 says in `Retry-After` how long to wait.

## Errors that only happen here

| Code | Means |
| --- | --- |
| `sign_in_failed` (400) | The address or the password is wrong. It doesn't say which. Or the ID token isn't valid for this app |
| `code_invalid` (400) | The code is wrong, used, or too old, or the `code_verifier` doesn't belong to it |
| `already_exists` (409) | There is an account with this address, and Google can't say that it's the same person. Or the Google or Apple account belongs to another user |
| `recent_sign_in_required` (403) | Someone without a password signed in more than 10 minutes ago |
| `provider_unreachable` (503) | Google, Apple or the other service doesn't answer |
| `token_invalid` (401) | From `refresh`: the session is over, so the person has to sign in |
| `permission_denied` (403) | The user is blocked, which only someone with the right password sees, or sign-up is closed |

Whether an address has an account can't be found out from an answer or its time. The owner of an address that signs up again gets an email that says they already have an account.
