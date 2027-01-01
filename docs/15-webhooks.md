# Webhooks

A webhook is an address that another service calls when something happens there, such as a payment at Stripe. Each event starts an [agent](10-agents.md) or a [job](13-jobs.md), exactly once.

```toml
# stacship.toml
[webhooks.stripe]
verify = "stripe"
secret = "STRIPE_WEBHOOK"
starts = "handle-payment"
```

1. `stacship deploy` sets it up and shows its address: `https://<server>/hooks/<project>/stripe`.
2. Enter that address at the service. It shows a signing secret.
3. A person writes the secret to a file that git ignores, as `STRIPE_WEBHOOK=…`, and saves it: `stacship secrets set STRIPE_WEBHOOK --env-file .env --webhook`. The dashboard can do the same under Secrets.

Until the secret is there, everything is refused.

| Setting | Means |
| --- | --- |
| `verify` | Who calls, see [below](#services) |
| `secret` | The **name** of the secret, never the secret itself |
| `starts` | An agent, or one of `[jobs]` |
| `old_secret` | The name of the one before, which also counts. For the time in which a service changes to a new one |
| `verify_token` | Only for Meta, which needs it |
| `hmac` | Only for `verify = "hmac"` |

A project can have 50 webhooks. Without `[webhooks]`, a deploy removes them all. One that starts something that doesn't exist is refused.

## What it gets

```json
{
  "webhook": "stripe",
  "id": "evt_1Nx…",
  "event": "invoice.paid",
  "body": { "id": "evt_1Nx…", "type": "invoice.paid", "data": {} }
}
```

`id` and `event` are null when the service has none. `headers` is only there for GitHub, Shopify and `hmac`. A form arrives as an object of its fields, and other text as text.

```rust
#[derive(Deserialize, JsonSchema)]
struct Payment {
    event: Option<String>,
    body: Value,
}

#[stacship::agent]
async fn handle_payment(run: &Run, payment: Payment) -> Result<()> {
    if payment.event.as_deref() == Some("invoice.paid") {
        // …
    }
    Ok(())
}
```

It runs with the permissions of a secret key, so policies don't limit it. The signature proves who sent the event, not that every text in it is harmless: a customer's name or a message may be written by anyone.

Events can arrive late or in another order. When that matters, ask the service for the current state.

## Services

| `verify` | For | The secret is | Finds duplicates by | `event` |
| --- | --- | --- | --- | --- |
| `stripe` | Stripe | The endpoint's signing secret, `whsec_…` | The event's `id` | `type` |
| `github` | GitHub | The secret that you entered there | `X-GitHub-Delivery` | `X-GitHub-Event` |
| `meta` | WhatsApp, Messenger, Instagram | The app secret | The body | `object` |
| `slack` | Slack: events, commands and buttons | The app's signing secret | `event_id`, otherwise the body | The event's `type`, or the command |
| `shopify` | Shopify | The app's client secret | `X-Shopify-Webhook-Id` | `X-Shopify-Topic` |
| `standard` | Whoever follows [Standard Webhooks](https://www.standardwebhooks.com), also with the headers of Svix | `whsec_…` | `webhook-id` or `svix-id` | `type` |
| `hmac` | Any other service that signs with a shared secret | What it shows | [Your settings](#other-services) | `type` |

Where the time is signed (Stripe, Slack, Standard Webhooks, and `hmac` with `timestamp_header`), a request older than 5 minutes is refused. GitHub, Meta and Shopify sign no time and no headers.

**Meta** asks whether the address is yours before it sends anything. Think of a text of your own, save it as a second secret for webhooks, and enter the same text as "Verify token" in the app's settings:

```toml
[webhooks.whatsapp]
verify = "meta"
secret = "META_APP_SECRET"
verify_token = "META_VERIFY_TOKEN"
starts = "answer-message"
```

One request of Meta can have several messages, so go through all of `entry`.

**Slack** asks too, and gets its answer without a setting. Slack's commands get an empty answer. To reply, send something to `response_url`.

**GitHub's** `ping` is accepted and starts nothing.

### Other services

```toml
[webhooks.shop]
verify = "hmac"
secret = "SHOP_WEBHOOK"
starts = "sync-order"

[webhooks.shop.hmac]
header = "x-signature"
prefix = "sha256="
signed = "{timestamp}.{body}"
timestamp_header = "x-timestamp"
id_header = "x-event-id"
```

| Setting | Means | Without it |
| --- | --- | --- |
| `header` | The header with the signature | Needed |
| `prefix` | What is before the signature | Nothing |
| `algorithm` | `sha256`, `sha512` or `sha1` | `sha256` |
| `encoding` | `hex` or `base64` | `hex` |
| `signed` | What is signed: `{body}`, also with `{timestamp}` and `{id}` | `{body}` |
| `timestamp_header` | The header with the time, in seconds or milliseconds since 1970 | Old requests aren't noticed |
| `id_header` or `id_field` | The header, or the field of the body, with the event's ID | The same body is the same event |
| `headers` | Up to 10 other headers to pass on | None |

Set the ID if the service has one. Otherwise two events with exactly the same body count as one.

## Answers

| Status | When |
| --- | --- |
| 200 | The event is saved together with its job, or was before. Then `job` is the same |
| 401 | `signature_invalid`: wrong, missing or too old. Nothing is kept |
| 404 | There is no such webhook |
| 403 | `project_suspended`: the project's [team is suspended](21-abuse.md#suspending-a-team) |
| 409 | `project_not_ready`: its secret is missing, or the project is being deleted |
| 413 | It's larger than 1 MB |
| 429 | 10,000 jobs of the project are waiting, more than 3,000 requests a minute came from one address, or more in a second than the [plan](20-limits.md) has |

Services send an event again when they get no 2xx, so nothing is lost while StacShip or a secret is missing for a short time. How often and how long depends on the service. GitHub's documentation only mentions redelivering by hand.

The same event is recognized for as long as its job is kept: 30 days after it ended, and at least 3 in a project that has [too many](20-limits.md#what-happens-at-a-limit). To do it again, [retry the job](13-jobs.md).

## When nothing arrives

`GET /api/v1/webhooks` with a key that has `jobs:read` lists the webhooks:

| Field | Says |
| --- | --- |
| `url` | What the service has to call |
| `missing_secrets` | What still has to be saved |
| `last_at`, `last_job` | The last event that was accepted |
| `refused_at`, `refused_why` | The last request that wasn't, and why |

The services also show our answer in their own log. If the signature never matches, the usual reasons are the secret of another webhook or of the test mode, and the wrong `verify`.

## Sending a test event

```bash
stacship webhooks test stripe --body-file event.json --watch
```

StacShip signs an event with the webhook's secret, as the service would, and takes it like a real one. There's also a button for it on the project's Jobs page, and `POST /webhooks/{name}/test` with a key that has `jobs:write`. Without a body it sends a small example, and `--event` names what happened.

- **What the webhook starts really starts**, with `"test": true` in its input. Use a row of your own in the event.
- **Each test is a new job**, also with the same event ID.
- **It shows that everything after the service works**, not that the service has the right address and secret. `last_at` and `last_job` stay as they are, so they still tell you that.
- Without the secret it's refused with 409.

## Secrets

A secret for webhooks only checks signatures. It has no host, and `run.http()` can't send it. The other way round, a webhook can't use a secret for something else. If you need the same one for both, save it twice under two names.

To replace a secret, save the new one under a new name, set `secret` to it and `old_secret` to the one before, and deploy. Then change it at the service. Remove `old_secret` once the service only uses the new one. Stripe signs with both for a while, so there it's enough to replace the text.

## Where the rules come from

Read on 27 December 2026: [Stripe](https://docs.stripe.com/webhooks) and [its library](https://github.com/stripe/stripe-python/blob/master/stripe/_webhook.py), [GitHub](https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries), [WhatsApp](https://developers.facebook.com/documentation/business-messaging/whatsapp/webhooks/create-webhook-endpoint) and [Messenger](https://developers.facebook.com/docs/messenger-platform/webhooks), [Slack](https://docs.slack.dev/authentication/verifying-requests-from-slack), [Shopify](https://shopify.dev/docs/apps/build/webhooks/verify-deliveries), [Standard Webhooks](https://github.com/standard-webhooks/standard-webhooks/blob/main/spec/standard-webhooks.md) and [Svix](https://docs.svix.com/receiving/verifying-payloads/how-manual).

## Not there yet

- Signatures with a public key: `v1a` and `v2a` of Standard Webhooks
- Bodies larger than 1 MB. WhatsApp's can have up to 3 MB and GitHub's up to 25 MB
