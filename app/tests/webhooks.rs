//! Webhooks: who may send, what an event starts, duplicates, questions about the address, and what a deploy does to them.
//! The formats are tested in `services/webhook_formats.rs`. Run `scripts/build-example-agent.sh` first.

mod support;

use app::models::{KeyKind, Project, ProjectStatus, Scope};
use app::services::secrets::{self, Use};
use app::services::work_settings::Jobs;
use aws_lc_rs::hmac;
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use support::shop::{Shop, key};
use support::{Server, openapi};

const SCOPES: [Scope; 4] = [Scope::Deploy, Scope::ReadJobs, Scope::QueueJobs, Scope::DoJobs];
const SECRET: &str = "whsec_only-for-tests";
const EVENT: &str = r#"{"id": "evt_1", "type": "invoice.paid", "data": {"object": {"amount": 4200}}}"#;

fn sign(secret: &str, content: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());

    hex::encode(hmac::sign(&key, content.as_bytes()))
}

/// The header that Stripe sends now.
fn stripe(secret: &str, body: &str) -> String {
    let time = laravel::now().timestamp().as_second();

    format!("t={time},v1={}", sign(secret, &format!("{time}.{body}")))
}

/// What a service sends, with these headers.
async fn send(
    app: &Application,
    project: &Project,
    webhook: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> TestResponse {
    let mut request = app.post(format!("/hooks/{}/{webhook}", project.reference));
    for (name, value) in headers {
        request = request.header(name, *value);
    }

    request.body(body.to_owned()).await
}

/// An event of Stripe with the right signature, or that of another secret.
async fn pay(app: &Application, project: &Project, secret: &str, body: &str) -> TestResponse {
    let signature = stripe(secret, body);
    let response = send(app, project, "stripe", &[("stripe-signature", &signature)], body).await;
    openapi::check(&response, "post", "/hooks/{project}/{webhook}");
    response
}

async fn deploy(app: &Application, key: &str, plan: bool, files: Value) -> TestResponse {
    let mut body = json!({ "plan": plan, "files": { "migrations": {}, "policies": {} } });
    for (name, part) in files.as_object().unwrap() {
        body["files"][name] = part.clone();
    }
    let response = app.post("/api/v1/deploys").token(key).json(body).await;
    openapi::check(&response, "post", "/deploys");
    response
}

async fn webhooks(app: &Application, key: &str) -> Vec<Value> {
    let response = app.get("/api/v1/webhooks").token(key).await;
    openapi::check(&response, "get", "/webhooks");
    response.assert_ok();
    response.json()["webhooks"].as_array().unwrap().clone()
}

async fn jobs(app: &Application, key: &str) -> Vec<Value> {
    let response = app.get("/api/v1/jobs").token(key).await;
    openapi::check(&response, "get", "/jobs");
    response.json()["jobs"].as_array().unwrap().clone()
}

async fn input(app: &Application, key: &str, answer: &TestResponse) -> Value {
    answer.assert_ok();
    let id = answer.json()["job"].as_str().unwrap().to_owned();
    let job = app.get(format!("/api/v1/jobs/{id}")).token(key).await;
    openapi::check(&job, "get", "/jobs/{job}");

    job.json()["input"].clone()
}

/// A webhook for projects whose database is only said to exist, so that nothing can be deployed.
async fn add(project: &Project, name: &str, settings: Value) -> laravel::Result<()> {
    Project::query()
        .filter(Project::id.eq(project.id))
        .update()
        .job_settings(serde_json::from_value::<Jobs>(json!({ "pay": {} }))?)
        .await?;
    let settings = settings.to_string();
    db::query!("INSERT INTO project_webhooks (project_id, name, settings) VALUES ({project.id}, {name}, {settings})")
        .insert()
        .await?;

    Ok(())
}

fn for_stripe() -> Value {
    json!({ "verify": "stripe", "secret": "STRIPE_WEBHOOK", "starts": "pay" })
}

#[laravel::test]
async fn an_event_starts_one_job_however_often_it_comes(app: Application) -> laravel::Result<()> {
    let (_, shop) = support::ready_project("Shop").await?;
    let secret = key(&shop, KeyKind::Secret, &SCOPES).await?;
    add(&shop, "stripe", for_stripe()).await?;

    // Nothing is accepted before there is something to check it with...
    let early = pay(&app, &shop, SECRET, EVENT).await;
    early.assert_status(409);
    assert!(early.text().contains("STRIPE_WEBHOOK"), "{}", early.text());
    assert_eq!(
        webhooks(&app, &secret).await[0]["missing_secrets"],
        json!(["STRIPE_WEBHOOK"])
    );
    secrets::set(&shop, "STRIPE_WEBHOOK", SECRET, Use::Webhook).await?;

    let first = pay(&app, &shop, SECRET, EVENT).await;
    assert_eq!(
        input(&app, &secret, &first).await,
        json!({
            "webhook": "stripe", "id": "evt_1", "event": "invoice.paid", "body": serde_json::from_str::<Value>(EVENT)?,
        })
    );
    // Stripe signs it again each time, and the content may even differ. The event is the same...
    app.travel(1.hours());
    for body in [EVENT, r#"{"id": "evt_1", "type": "invoice.paid"}"#] {
        assert_eq!(pay(&app, &shop, SECRET, body).await.json(), first.json());
    }
    let all = jobs(&app, &secret).await;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["started_by"], json!({ "kind": "webhook", "name": "stripe" }));
    let second = pay(&app, &shop, SECRET, &EVENT.replace("evt_1", "evt_2")).await;
    assert_ne!(second.json(), first.json());

    let shown = &webhooks(&app, &secret).await[0];
    assert_eq!(shown["last_job"], second.json()["job"]);
    assert!(
        shown["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/hooks/{}/stripe", shop.reference))
    );
    assert_eq!(shown["missing_secrets"], json!([]));

    // Another webhook of the project has events of its own, also with the same ID...
    let mut hmac = for_stripe();
    hmac["verify"] = "hmac".into();
    hmac["hmac"] = json!({ "header": "x-signature", "id_field": "id" });
    add(&shop, "other", hmac).await?;
    let signature = sign(SECRET, EVENT);
    let other = send(&app, &shop, "other", &[("x-signature", &signature)], EVENT).await;
    other.assert_ok();
    assert_eq!(jobs(&app, &secret).await.len(), 3);

    Ok(())
}

#[laravel::test]
async fn a_test_event_starts_a_job_like_a_real_one(app: Application) -> laravel::Result<()> {
    let (_, shop) = support::ready_project("Shop").await?;
    let (_, other) = support::ready_project("Other").await?;
    let secret = key(&shop, KeyKind::Secret, &SCOPES).await?;
    let stranger = key(&other, KeyKind::Secret, &SCOPES).await?;
    let reader = key(&shop, KeyKind::Secret, &[Scope::ReadJobs]).await?;
    add(&shop, "stripe", for_stripe()).await?;
    let test = async |key: &str, body: Value| {
        let sent = app.post("/api/v1/webhooks/stripe/test").token(key).json(body).await;
        openapi::check(&sent, "post", "/webhooks/{webhook}/test");
        sent
    };
    let early = test(&secret, json!({})).await;
    early.assert_status(409);
    assert!(early.text().contains("secrets set STRIPE_WEBHOOK"), "{}", early.text());
    secrets::set(&shop, "STRIPE_WEBHOOK", SECRET, Use::Webhook).await?;

    let body: Value = serde_json::from_str(EVENT)?;
    let mut started = Vec::new();
    for _ in 0..2 {
        let sent = test(&secret, json!({ "body": body })).await;
        sent.assert_created();
        assert!(!sent.text().contains(SECRET));
        let job = sent.json();
        assert_eq!(
            job["input"],
            json!({ "webhook": "stripe", "id": "evt_1", "event": "invoice.paid", "body": body, "test": true })
        );
        assert_eq!(job["started_by"], json!({ "kind": "webhook", "name": "stripe" }));
        started.push(job["id"].clone());
    }
    assert_ne!(started[0], started[1]);
    let small = test(&secret, json!({ "event": "charge.refunded" })).await.json();
    assert_eq!(small["input"]["event"], "charge.refunded");

    // It says nothing about the service, whose own event with this ID is still a new one...
    assert!(webhooks(&app, &secret).await[0]["last_at"].is_null());
    let real = pay(&app, &shop, SECRET, EVENT).await.json()["job"].clone();
    assert!(!started.contains(&real));

    test(&stranger, json!({})).await.assert_not_found();
    test(&reader, json!({})).await.assert_forbidden();
    assert!(jobs(&app, &stranger).await.is_empty());
    assert_eq!(jobs(&app, &secret).await.len(), 4);

    Ok(())
}

#[laravel::test]
async fn whatever_isnt_signed_right_is_refused_and_not_kept(app: Application) -> laravel::Result<()> {
    let (_, shop) = support::ready_project("Shop").await?;
    let secret = key(&shop, KeyKind::Secret, &SCOPES).await?;
    add(&shop, "stripe", for_stripe()).await?;
    secrets::set(&shop, "STRIPE_WEBHOOK", SECRET, Use::Webhook).await?;
    let right = stripe(SECRET, EVENT);

    let changed = EVENT.replace("4200", "1");
    let marked = EVENT.replace("evt_1", "left-behind");
    for (headers, body) in [
        (vec![("stripe-signature", right.as_str())], changed.as_str()),
        (vec![("stripe-signature", "t=1,v1=00")], &marked),
        (vec![], EVENT),
        // A key of the project is no signature...
        (vec![("apikey", &secret)], EVENT),
    ] {
        let refused = send(&app, &shop, "stripe", &headers, body).await;
        openapi::check(&refused, "post", "/hooks/{project}/{webhook}");
        refused.assert_unauthorized();
        assert_eq!(openapi::error(&refused).0, "signature_invalid");
        assert!(!refused.text().contains(SECRET));
    }
    app.travel(6.minutes());
    let old = send(&app, &shop, "stripe", &[("stripe-signature", &right)], EVENT).await;
    old.assert_unauthorized();
    assert!(old.text().contains("5 minutes"), "{}", old.text());

    assert!(jobs(&app, &secret).await.is_empty());
    let shown = &webhooks(&app, &secret).await[0];
    assert!(shown["last_at"].is_null() && shown["refused_at"].is_string());
    assert!(shown["refused_why"].as_str().unwrap().contains("5 minutes"), "{shown}");
    assert!(!shown.to_string().contains("left-behind"));

    // Too much is refused as well, and neither is kept...
    let large = format!(r#"{{"id": "evt_3", "text": "{}"}}"#, "x".repeat(1_100_000));
    pay(&app, &shop, SECRET, &large).await.assert_status(413);
    let large = format!(r#"{{"id": "evt_3", "text": "{}"}}"#, "x".repeat(900_000));
    pay(&app, &shop, SECRET, &large).await.assert_ok();
    assert_eq!(jobs(&app, &secret).await.len(), 1);

    // The old secret counts as long as it's named...
    secrets::set(&shop, "NEW_WEBHOOK", "whsec_the-next-one", Use::Webhook).await?;
    let mut both = for_stripe();
    (both["secret"], both["old_secret"]) = ("NEW_WEBHOOK".into(), "STRIPE_WEBHOOK".into());
    let both = both.to_string();
    db::query!("UPDATE project_webhooks SET settings = {both}")
        .update()
        .await?;
    pay(&app, &shop, SECRET, EVENT).await.assert_ok();
    pay(&app, &shop, "whsec_the-next-one", &EVENT.replace("evt_1", "evt_4"))
        .await
        .assert_ok();

    Ok(())
}

#[laravel::test]
async fn meta_and_slack_learn_that_the_address_is_right(app: Application) -> laravel::Result<()> {
    let (_, shop) = support::ready_project("Chat").await?;
    let secret = key(&shop, KeyKind::Secret, &SCOPES).await?;
    let meta = json!({ "verify": "meta", "secret": "META_APP", "verify_token": "META_TOKEN", "starts": "pay" });
    add(&shop, "whatsapp", meta).await?;
    add(
        &shop,
        "slack",
        json!({ "verify": "slack", "secret": "SLACK", "starts": "pay" }),
    )
    .await?;
    for (name, value) in [
        ("META_APP", "meta-app-secret"),
        ("META_TOKEN", "a text & more"),
        ("SLACK", "slack-secret"),
    ] {
        secrets::set(&shop, name, value, Use::Webhook).await?;
    }
    let ask = async |webhook: &str, query: &str| app.get(format!("/hooks/{}/{webhook}?{query}", shop.reference)).await;

    let right = "hub.mode=subscribe&hub.challenge=%3Cb%3E1158&hub.verify_token=a+text+%26+more";
    let answer = ask("whatsapp", right).await;
    answer
        .assert_ok()
        .assert_header("content-type", "text/plain; charset=utf-8")
        .assert_header("x-content-type-options", "nosniff");
    assert_eq!(answer.text(), "<b>1158");
    for wrong in [
        "hub.mode=subscribe&hub.challenge=1&hub.verify_token=wrong",
        "hub.mode=subscribe&hub.challenge=1&hub.verify_token=",
        "hub.mode=subscribe&hub.challenge=1",
        "hub.mode=subscribe&hub.verify_token=a+text+%26+more",
        "hub.challenge=1&hub.verify_token=a+text+%26+more",
        "",
    ] {
        let refused = ask("whatsapp", wrong).await;
        openapi::check(&refused, "get", "/hooks/{project}/{webhook}");
        refused.assert_unauthorized();
    }
    let slack = ask("slack", right).await;
    openapi::check(&slack, "get", "/hooks/{project}/{webhook}");
    slack.assert_status(405);

    let say = async |secret: &str, body: &str| {
        let time = laravel::now().timestamp().as_second().to_string();
        let signature = format!("v0={}", sign(secret, &format!("v0:{time}:{body}")));
        let headers = [
            ("x-slack-request-timestamp", time.as_str()),
            ("x-slack-signature", &signature),
        ];
        send(&app, &shop, "slack", &headers, body).await
    };
    let question = r#"{"type": "url_verification", "challenge": "3eZbrw1aB"}"#;
    assert_eq!(say("slack-secret", question).await.assert_ok().text(), "3eZbrw1aB");
    say("another-secret", question).await.assert_unauthorized();
    assert!(jobs(&app, &secret).await.is_empty());

    // Slack would show an answer to whoever typed the command...
    let event = r#"{"type": "event_callback", "event_id": "Ev1", "event": {"type": "message"}}"#;
    assert_eq!(say("slack-secret", event).await.assert_ok().text(), "");
    // Meta has no ID for its events, so the same body is the same event...
    for (body, count) in [
        (r#"{"entry": [1]}"#, 2),
        (r#"{"entry": [1]}"#, 2),
        (r#"{"entry": [2]}"#, 3),
    ] {
        let signature = format!("sha256={}", sign("meta-app-secret", body));
        let headers = [("x-hub-signature-256", signature.as_str())];
        send(&app, &shop, "whatsapp", &headers, body).await.assert_ok();
        assert_eq!(jobs(&app, &secret).await.len(), count, "{body}");
    }

    Ok(())
}

#[laravel::test]
async fn an_address_only_reaches_its_own_project(app: Application) -> laravel::Result<()> {
    let (_, one) = support::ready_project("One").await?;
    let (_, two) = support::ready_project("Two").await?;
    let (mine, other) = (
        key(&one, KeyKind::Secret, &SCOPES).await?,
        key(&two, KeyKind::Secret, &SCOPES).await?,
    );
    for (project, secret) in [(&one, SECRET), (&two, "whsec_of-the-other")] {
        add(project, "stripe", for_stripe()).await?;
        secrets::set(project, "STRIPE_WEBHOOK", secret, Use::Webhook).await?;
    }
    add(&one, "hidden", for_stripe()).await?;

    // The secret of one doesn't open the other, and the same event is one for each...
    pay(&app, &two, SECRET, EVENT).await.assert_unauthorized();
    let first = pay(&app, &one, SECRET, EVENT).await;
    let second = pay(&app, &two, "whsec_of-the-other", EVENT).await;
    assert_ne!(first.assert_ok().json(), second.assert_ok().json());
    assert_eq!((jobs(&app, &mine).await.len(), jobs(&app, &other).await.len()), (1, 1));
    assert_eq!(webhooks(&app, &other).await.len(), 1);

    // Nobody learns which projects and webhooks exist...
    let none = pay_at(&app, &two, "hidden").await;
    none.assert_not_found();
    let ghost = app.post("/hooks/p_nothing/stripe").body(EVENT.to_owned()).await;
    assert_eq!(none.json(), ghost.json());
    pay_at(&app, &two, "%00").await.assert_not_found();

    // Only with the scope, and never with a public key...
    let writer = key(&one, KeyKind::Secret, &[Scope::QueueJobs]).await?;
    app.get("/api/v1/webhooks").token(&writer).await.assert_forbidden();
    let public = key(&one, KeyKind::Public, &[Scope::DataRead]).await?;
    app.get("/api/v1/webhooks").token(&public).await.assert_forbidden();

    // Nothing is accepted while a project is being deleted...
    Project::query()
        .filter(Project::id.eq(one.id))
        .update()
        .status(ProjectStatus::Deleting)
        .await?;
    pay(&app, &one, SECRET, &EVENT.replace("evt_1", "evt_2"))
        .await
        .assert_status(409);
    let count = db::query!("SELECT count(*) FROM project_jobs").scalar::<i64>().await?;
    assert_eq!(count, Some(2));

    Ok(())
}

async fn pay_at(app: &Application, project: &Project, webhook: &str) -> TestResponse {
    let signature = stripe(SECRET, EVENT);
    send(app, project, webhook, &[("stripe-signature", &signature)], EVENT).await
}

#[laravel::test]
async fn only_secrets_for_webhooks_can_check_them(app: Application) -> laravel::Result<()> {
    let (_, shop) = support::ready_project("Shop").await?;
    let secret = key(&shop, KeyKind::Secret, &SCOPES).await?;
    // Otherwise answers would say whether a guess of another secret is right...
    for (name, used) in [
        ("STRIPE_KEY", Use::Host("api.stripe.com")),
        ("ANTHROPIC_API_KEY", Use::Name),
    ] {
        secrets::set(&shop, name, SECRET, used).await?;
        let mut settings = for_stripe();
        settings["secret"] = name.into();
        db::query!("DELETE FROM project_webhooks").delete().await?;
        add(&shop, "stripe", settings).await?;
        pay(&app, &shop, SECRET, EVENT).await.assert_status(409);
        assert_eq!(webhooks(&app, &secret).await[0]["missing_secrets"], json!([name]));
    }
    for name in [
        "OPENAI_API_KEY",
        "RESEND_API_KEY",
        "GOOGLE_CLIENT_SECRET",
        "APPLE_PRIVATE_KEY",
    ] {
        assert!(secrets::set(&shop, name, SECRET, Use::Webhook).await.is_err(), "{name}");
    }
    assert!(Use::of(Some("api.stripe.com"), true).is_err());

    // When too many jobs wait, the service has to try again later...
    secrets::set(&shop, "STRIPE_WEBHOOK", SECRET, Use::Webhook).await?;
    add(&shop, "second", for_stripe()).await?;
    db::query!(
        "INSERT INTO project_jobs (id, project_id, name, input, caller, source, source_name, status, priority, due,
             run_at, created_at)
         SELECT gen_random_uuid(), {shop.id}, 'pay', '1', '1', 'key', 'x', 'queued', 0, true, now(), now()
         FROM generate_series(1, 10000)"
    )
    .insert()
    .await?;
    pay_at(&app, &shop, "second").await.assert_status(429);
    db::query!("DELETE FROM project_jobs").delete().await?;
    pay_at(&app, &shop, "second").await.assert_ok();

    Ok(())
}

#[laravel::test]
async fn a_deploy_sets_up_webhooks_and_refuses_mistakes(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Hooks").await?;
    let secret = key(&shop.project, KeyKind::Secret, &SCOPES).await?;
    let one = |settings: Value| json!({ "webhooks": { "a": settings } });
    for (wrong, says) in [
        (json!({ "verify": "paypal", "secret": "A", "starts": "starter" }), ""),
        (
            json!({ "verify": "stripe", "secret": "whsec_x", "starts": "starter" }),
            "never belongs",
        ),
        (
            json!({ "verify": "meta", "secret": "A", "starts": "starter" }),
            "verify_token",
        ),
        (json!({ "verify": "hmac", "secret": "A", "starts": "starter" }), "hmac"),
        (
            json!({ "verify": "stripe", "secret": "A", "starts": "nobody" }),
            "`nobody`",
        ),
    ] {
        let response = deploy(&app, &secret, true, one(wrong.clone())).await;
        assert!(response.status().is_client_error(), "{wrong}");
        assert!(response.text().contains(says), "{wrong}: {}", response.text());
    }
    let many: serde_json::Map<_, _> = (0..51).map(|n| (format!("w{n}"), for_stripe())).collect();
    let many = deploy(&app, &secret, true, json!({ "jobs": { "pay": {} }, "webhooks": many })).await;
    assert!(many.text().contains("50 webhooks"), "{}", many.text());

    let files = json!({ "jobs": { "pay": {} }, "webhooks": { "stripe": for_stripe() } });
    let plan = deploy(&app, &secret, true, files.clone()).await.json()["plan"].clone();
    let address = format!("/hooks/{}/stripe", shop.project.reference);
    let changes = plan["changes"].to_string();
    assert!(
        changes.contains("Adds webhook stripe, which starts pay with what Stripe sends to ")
            && changes.contains(&address),
        "{changes}"
    );
    assert!(
        plan["notes"].to_string().contains("--env-file .env --webhook"),
        "{plan}"
    );
    assert!(webhooks(&app, &secret).await.is_empty());
    deploy(&app, &secret, false, files.clone()).await.assert_ok();
    secrets::set(&shop.project, "STRIPE_WEBHOOK", SECRET, Use::Webhook).await?;
    pay(&app, &shop.project, SECRET, EVENT).await.assert_ok();

    // The same again changes nothing, and what it starts can't be taken away from it...
    let same = deploy(&app, &secret, false, files.clone()).await.json();
    assert_eq!(
        (&same["plan"]["changes"], &same["plan"]["notes"]),
        (&json!([]), &json!([]))
    );
    let less = deploy(&app, &secret, false, json!({ "jobs": null })).await;
    assert!(less.text().contains("which doesn't exist"), "{}", less.text());
    let mut other = files;
    other["webhooks"]["stripe"]["starts"] = "starter".into();
    let changed = deploy(&app, &secret, false, other).await.json();
    assert!(
        changed["plan"]["changes"]
            .to_string()
            .contains("Webhook stripe now starts starter")
    );
    let shown = &webhooks(&app, &secret).await[0];
    assert!(shown["last_at"].is_string() && shown["starts"] == "starter", "{shown}");

    let gone = deploy(&app, &secret, false, json!({ "webhooks": null })).await.json();
    assert!(gone["plan"]["changes"].to_string().contains("Removes webhook stripe"));
    pay(&app, &shop.project, SECRET, EVENT).await.assert_not_found();

    server.remove().await
}
