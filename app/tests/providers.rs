//! Signing in with Google, Apple and other services, and who else could get into an account that way.

mod support;

use std::sync::{Arc, Mutex};

use app::models::{Deploy, DeployStatus, Project, Team, User};
use app::services::projects::set_schema_version;
use app::services::secrets;
use app::services::secrets::Use;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::jwk::Jwk;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use laravel::http::client::{self, HttpFake};
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::people::{PASSWORD, Shop, emails_to, refused, text};
use support::{Server, openapi};

const ADA: &str = "ada@gmail.com";
const BEN: &str = "ben@example.com";
const GOOGLE: &str = "1234.apps.googleusercontent.com";
const PHONE: &str = "5678.apps.googleusercontent.com";
const WELCOME: &str = "https://app.example.com/welcome?tab=1";
const VERIFIER: &str = "a-verifier-that-only-the-app-knows-0123456789";
const SUPABASE: &str = "https://abcd.supabase.co/auth/v1";
const SUPABASE_KEYS: &str = "https://abcd.supabase.co/auth/v1/.well-known/jwks.json";

/// A server that signs tokens, such as Google.
struct Signer {
    name: String,
    algorithm: Algorithm,
    key: EncodingKey,
    public: Value,
}

impl Signer {
    fn new(name: &str, algorithm: Algorithm) -> Self {
        let der = match algorithm {
            Algorithm::ES256 => {
                let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
                pair.to_pkcs8v1().unwrap().as_ref().to_vec()
            }
            _ => {
                let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
                let der: Pkcs8V1Der = pair.as_der().unwrap();
                der.as_ref().to_vec()
            }
        };
        let pem = pem(&der);
        let key = match algorithm {
            Algorithm::ES256 => EncodingKey::from_ec_pem(pem.as_bytes()),
            _ => EncodingKey::from_rsa_pem(pem.as_bytes()),
        }
        .unwrap();
        let mut jwk = Jwk::from_encoding_key(&key, algorithm).unwrap();
        jwk.common.key_id = Some(name.into());

        Self {
            name: name.into(),
            algorithm,
            key,
            public: serde_json::to_value(jwk).unwrap(),
        }
    }

    fn sign(&self, claims: &Value) -> String {
        let header = Header {
            kid: Some(self.name.clone()),
            ..Header::new(self.algorithm)
        };
        jsonwebtoken::encode(&header, claims, &self.key).unwrap()
    }

    fn keys(&self) -> Value {
        json!({ "keys": [self.public] })
    }
}

fn pem(der: &[u8]) -> String {
    let content = BASE64_STANDARD.encode(der);
    let lines: Vec<_> = content
        .as_bytes()
        .chunks(64)
        .map(|line| str::from_utf8(line).unwrap())
        .collect();
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        lines.join("\n")
    )
}

fn now() -> i64 {
    laravel::now().timestamp().as_second()
}

fn google(subject: &str, email: &str) -> Value {
    json!({
        "iss": "https://accounts.google.com", "aud": GOOGLE, "sub": subject, "email": email,
        "email_verified": true, "iat": now(), "exp": now() + 3600,
    })
}

fn apple(subject: &str, email: &str) -> Value {
    json!({
        "iss": "https://appleid.apple.com", "aud": "com.example.app", "sub": subject, "email": email,
        "email_verified": "true", "iat": now(), "exp": now() + 600,
    })
}

fn with(mut claims: Value, name: &str, value: Value) -> Value {
    claims[name] = value;
    claims
}

/// Google's and Apple's keys, and nothing else.
fn providers(google: &Signer, apple: &Signer) -> HttpFake {
    client::fake()
        .with(
            "https://www.googleapis.com/oauth2/v3/certs",
            client::response().json(google.keys()),
        )
        .with(
            "https://appleid.apple.com/auth/keys",
            client::response().json(apple.keys()),
        )
        .prevent_stray_requests()
}

async fn deploy(shop: &Shop<'_>, auth: Value) -> Value {
    let body = json!({ "files": { "auth": auth } });
    let answer = shop.ask("post", "/deploys", &shop.secret, None, body).await;
    answer.assert_ok();
    answer.json()
}

fn settings() -> Value {
    json!({
        "google": [GOOGLE, PHONE], "apple": ["com.example.web", "com.example.app"],
        "apple_team": "TEAM123456", "apple_key": "KEY1234567", "redirect_urls": [WELCOME, "bistro://welcome"],
    })
}

async fn with_token(shop: &Shop<'_>, provider: &str, token: &str) -> TestResponse {
    shop.post("sign-in/token", json!({ "provider": provider, "id_token": token }))
        .await
}

#[laravel::test]
async fn an_id_token_signs_someone_in(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let (g, a) = (Signer::new("g1", Algorithm::RS256), Signer::new("a1", Algorithm::RS256));
    let http = providers(&g, &a);
    let _mail = mail::fake();
    // Not before the project says so...
    refused(
        &with_token(&shop, "google", &g.sign(&google("1", ADA))).await,
        403,
        "permission_denied",
    );
    deploy(&shop, settings()).await;

    let first = with_token(&shop, "google", &g.sign(&google("1", "Ada@gmail.com"))).await;
    first.assert_ok().assert_header("cache-control", "no-store");
    let first = first.json();
    assert_eq!(first["user"]["email"], json!(ADA));
    assert_eq!(first["user"]["providers"], json!(["google"]));
    assert_eq!(first["user"]["has_password"], json!(false));
    let row = json!({ "body": "mine" });
    let token = Some(text(&first, "access_token"));
    shop.ask("post", "/data/notes", &shop.public, token, row)
        .await
        .assert_created();

    // The same person later, with an address that Google changed, and with the app's other client ID...
    let claims = with(google("1", "ada.new@gmail.com"), "aud", json!(PHONE));
    let again = with_token(&shop, "google", &g.sign(&claims)).await;
    again.assert_ok();
    assert_eq!(again.json()["user"], first["user"]);
    // Someone else at Apple may have the same ID there...
    let other = with_token(&shop, "apple", &a.sign(&apple("1", "x1@privaterelay.appleid.com"))).await;
    other.assert_ok();
    assert_ne!(other.json()["user"]["id"], first["user"]["id"]);

    // Everything that isn't Google's word about this app's user right now...
    let fake = Signer::new("g1", Algorithm::RS256);
    let good = google("1", ADA);
    let signed = g.sign(&good);
    let parts: Vec<&str> = signed.split('.').collect();
    let encode = |value: Value| BASE64_URL_SAFE_NO_PAD.encode(value.to_string());
    let secret = EncodingKey::from_secret(g.public["n"].as_str().unwrap().as_bytes()).unwrap();
    let mut symmetric = Header::new(Algorithm::HS256);
    symmetric.kid = Some("g1".into());
    let mut without_end = good.clone();
    without_end.as_object_mut().unwrap().remove("exp");
    let forged = [
        ("signed by someone else", fake.sign(&good)),
        ("unknown key", Signer::new("g2", Algorithm::RS256).sign(&good)),
        ("Apple's", a.sign(&apple("1", ADA))),
        ("Apple's key", a.sign(&good)),
        (
            "no signature",
            format!("{}.{}.", encode(json!({ "alg": "none", "kid": "g1" })), parts[1]),
        ),
        (
            "other content",
            format!("{}.{}.{}", parts[0], encode(google("2", ADA)), parts[2]),
        ),
        (
            "public key as a secret",
            jsonwebtoken::encode(&symmetric, &good, &secret).unwrap(),
        ),
        (
            "other issuer",
            g.sign(&with(
                good.clone(),
                "iss",
                json!("https://accounts.google.com.evil.example"),
            )),
        ),
        (
            "other app",
            g.sign(&with(good.clone(), "aud", json!("9.apps.googleusercontent.com"))),
        ),
        ("expired", g.sign(&with(good.clone(), "exp", json!(now() - 61)))),
        ("no end", g.sign(&without_end)),
        ("nobody", g.sign(&with(good.clone(), "sub", json!("")))),
        ("not a token", "x".into()),
        ("our own", text(&first, "access_token").to_owned()),
    ];
    for (index, (what, token)) in forged.iter().enumerate() {
        if index % 4 == 0 {
            app.travel(61.seconds());
        }
        let answer = with_token(&shop, "google", token).await;
        answer.assert_status(400);
        assert_eq!(openapi::error(&answer).0, "sign_in_failed", "{what}");
    }
    // Someone new needs an address that is surely theirs...
    app.travel(61.seconds());
    for claims in [
        with(google("3", "eve@gmail.com"), "email_verified", json!(false)),
        with(google("3", ""), "email", Value::Null),
    ] {
        refused(
            &with_token(&shop, "google", &g.sign(&claims)).await,
            400,
            "sign_in_failed",
        );
    }
    assert_eq!(shop.text("SELECT count(*)::text FROM auth.users").await?, "2");

    // Apple's token belongs to the sign-in that asked for it...
    let nonce = "one-time";
    let hashed = hex::encode(Sha256::digest(nonce));
    let token = a.sign(&with(apple("1", ""), "nonce", json!(hashed)));
    refused(&with_token(&shop, "apple", &token).await, 400, "sign_in_failed");
    for (sent, status) in [("other", 400), (nonce, 200)] {
        let body = json!({ "provider": "apple", "id_token": token, "nonce": sent });
        shop.post("sign-in/token", body).await.assert_status(status);
    }

    // Keys are kept, and asked for again when someone uses a new one, but not for each made-up name...
    let asked = |http: &HttpFake| {
        http.sent()
            .iter()
            .filter(|request| request.url().ends_with("/v3/certs"))
            .count()
    };
    let before = asked(&http);
    app.travel(61.seconds());
    let unknown = Signer::new("g3", Algorithm::RS256);
    for _ in 0..3 {
        with_token(&shop, "google", &unknown.sign(&google("9", "new@gmail.com"))).await;
    }
    assert_eq!(asked(&http), before + 1);

    server.remove().await
}

#[laravel::test]
async fn a_provider_joins_an_account_only_when_it_is_surely_the_same_person(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let (g, a) = (Signer::new("g1", Algorithm::RS256), Signer::new("a1", Algorithm::RS256));
    let _http = providers(&g, &a);
    let mail = mail::fake();
    deploy(&shop, settings()).await;
    let ada = shop.join(&mail, ADA).await;
    let ben = shop.join(&mail, BEN).await;
    let id = |session: &Value| session["user"]["id"].clone();

    // Google runs this address, so it's hers...
    let linked = with_token(&shop, "google", &g.sign(&google("1", ADA))).await;
    linked.assert_ok();
    assert_eq!(id(&linked.json()), id(&ada));
    assert_eq!(linked.json()["user"]["has_password"], json!(true));
    let title = "Google was added to your account for Shop";
    assert_eq!(emails_to(&mail, ADA).pop().unwrap(), (title.into(), None));
    let count = emails_to(&mail, ADA).len();
    with_token(&shop, "google", &g.sign(&google("1", ADA)))
        .await
        .assert_ok();
    assert_eq!(emails_to(&mail, ADA).len(), count);
    shop.sign_in(ADA, PASSWORD).await.assert_ok();
    // Another Google account with her address isn't added next to the first one...
    refused(
        &with_token(&shop, "google", &g.sign(&google("2", ADA))).await,
        409,
        "already_exists",
    );

    // Google checked this one once, but someone else could have it by now...
    app.travel(61.seconds());
    let bens = g.sign(&google("3", BEN));
    refused(&with_token(&shop, "google", &bens).await, 409, "already_exists");
    // ...so Ben adds it himself, for which nobody gets away without the password.
    let add = |token: &str, password: Value| json!({ "provider": "google", "id_token": token, "password": password });
    for wrong in [Value::Null, json!("wrong password")] {
        let answer = shop.act("post", "/providers", &ben, add(&bens, wrong)).await;
        refused(&answer, 400, "sign_in_failed");
    }
    let added = shop.act("post", "/providers", &ben, add(&bens, json!(PASSWORD))).await;
    added.assert_ok();
    assert_eq!(added.json()["providers"], json!(["google"]));
    assert_eq!(emails_to(&mail, BEN).pop().unwrap().0, title);
    let signed_in = with_token(&shop, "google", &bens).await;
    assert_eq!(id(&signed_in.json()), id(&ben));
    // Nobody takes over an account at Google that someone else uses here...
    let adas = g.sign(&google("1", ADA));
    app.travel(61.seconds());
    refused(
        &shop.act("post", "/providers", &ben, add(&adas, json!(PASSWORD))).await,
        409,
        "already_exists",
    );
    // A company's address in Google Workspace is as good as one of Gmail, and Apple always checks...
    let cat = shop.join(&mail, "cat@company.example").await;
    let claims = with(google("4", "cat@company.example"), "hd", json!("company.example"));
    let by_google = with_token(&shop, "google", &g.sign(&claims)).await.json();
    let by_apple = with_token(&shop, "apple", &a.sign(&apple("4", "cat@company.example")))
        .await
        .json();
    assert_eq!((id(&by_google), id(&by_apple)), (id(&cat), id(&cat)));
    assert_eq!(by_apple["user"]["providers"], json!(["apple", "google"]));

    // Removing needs the password, too...
    app.travel(61.seconds());
    let password = json!({ "password": PASSWORD });
    let gone = shop.act("delete", "/providers/google", &cat, json!({})).await;
    refused(&gone, 400, "sign_in_failed");
    let gone = shop.act("delete", "/providers/google", &cat, password.clone()).await;
    assert_eq!(gone.json()["providers"], json!(["apple"]));
    let twice = shop.act("delete", "/providers/google", &cat, password).await;
    refused(&twice, 404, "not_found");

    // Neither a blocked user nor a closed door is passed this way...
    app.travel(61.seconds());
    let ada_id = text(&ada["user"], "id").to_owned();
    shop.manage("patch", &format!("/{ada_id}"), json!({ "blocked": true }))
        .await
        .assert_ok();
    refused(&with_token(&shop, "google", &adas).await, 403, "permission_denied");
    let mut closed = settings();
    closed["sign_up"] = json!(false);
    deploy(&shop, closed).await;
    let new = with_token(&shop, "google", &g.sign(&google("5", "new@gmail.com"))).await;
    refused(&new, 403, "permission_denied");
    with_token(&shop, "google", &bens).await.assert_ok();
    assert_eq!(shop.text("SELECT count(*)::text FROM auth.users").await?, "3");

    server.remove().await
}

#[laravel::test]
async fn someone_without_a_password_signs_in_again_before_changes(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let (g, a) = (Signer::new("g1", Algorithm::RS256), Signer::new("a1", Algorithm::RS256));
    let _http = providers(&g, &a);
    let mail = mail::fake();
    deploy(&shop, settings()).await;
    let token = g.sign(&google("1", ADA));
    let old = with_token(&shop, "google", &token).await.json();
    // Refreshing doesn't make a sign-in new...
    shop.sql("UPDATE auth.sessions SET created_at = now() - interval '11 minutes'")
        .await?;
    let old = shop.refresh(text(&old, "refresh_token")).await.json();
    let new_password = json!({ "password": "a password at last" });
    let by_apple = json!({ "provider": "apple", "id_token": a.sign(&apple("1", ADA)) });
    for (method, path, body) in [
        ("post", "/password", new_password.clone()),
        ("post", "/email", json!({ "email": "eve@example.com" })),
        ("post", "/providers", by_apple.clone()),
        ("delete", "/providers/google", json!({})),
        ("delete", "", json!({ "password": "a guess" })),
    ] {
        let answer = shop.act(method, path, &old, body).await;
        refused(&answer, 403, "recent_sign_in_required");
    }

    app.travel(61.seconds());
    let new = with_token(&shop, "google", &token).await.json();
    let only = shop.act("delete", "/providers/google", &new, json!({})).await;
    refused(&only, 403, "permission_denied");
    assert_eq!(
        shop.act("post", "/providers", &new, by_apple).await.json()["providers"],
        json!(["apple", "google"])
    );
    let gone = shop.act("delete", "/providers/google", &new, json!({})).await;
    assert_eq!(gone.json()["providers"], json!(["apple"]));
    // The first password ends the older session, and from then on it's asked for...
    app.travel(61.seconds());
    let set = shop.act("post", "/password", &new, new_password).await;
    assert_eq!(set.json(), json!({ "sessions_ended": 1 }));
    refused(&shop.user(&old).await, 401, "token_invalid");
    assert_eq!(shop.user(&new).await.json()["has_password"], json!(true));
    let last = shop.act("delete", "/providers/apple", &new, json!({})).await;
    refused(&last, 400, "sign_in_failed");
    shop.sign_in(ADA, "a password at last").await.assert_ok();
    assert_eq!(
        emails_to(&mail, ADA).pop().unwrap().0,
        "Your password for Shop was changed"
    );

    // Deleting an account frees the one at Google...
    app.travel(61.seconds());
    let other = with_token(&shop, "google", &g.sign(&google("7", "eve@gmail.com")))
        .await
        .json();
    shop.act("delete", "", &other, json!({})).await.assert_ok();
    assert_eq!(
        shop.text("SELECT count(*)::text FROM auth.identities WHERE subject = '7'")
            .await?,
        "0"
    );

    server.remove().await
}

/// The part of an address after `name=`.
fn part(url: &str, name: &str) -> String {
    let query = url.split_once('?').unwrap().1;
    form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == name)
        .unwrap_or_else(|| panic!("{name} in {url}"))
        .1
        .into_owned()
}

async fn start(shop: &Shop<'_>, provider: &str, back: &str, verifier: &str) -> TestResponse {
    let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
    let body = json!({ "provider": provider, "redirect_url": back, "code_challenge": challenge });
    shop.post("sign-in/web", body).await
}

async fn come_back(app: &Application, provider: &str, state: &str, rest: &str) -> TestResponse {
    app.get(format!("/api/v1/auth/callback/{provider}?state={state}&{rest}"))
        .await
}

fn location(response: &TestResponse) -> String {
    response.assert_status(303).assert_header("cache-control", "no-store");
    response.header("location").unwrap().to_owned()
}

async fn finish(shop: &Shop<'_>, code: &str, verifier: &str) -> TestResponse {
    shop.post("sign-in/code", json!({ "code": code, "code_verifier": verifier }))
        .await
}

#[laravel::test]
async fn a_browser_comes_back_with_a_code_for_whoever_began(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let (g, a) = (Signer::new("g1", Algorithm::RS256), Signer::new("a1", Algorithm::RS256));
    // What Google and Apple answer for a code...
    let answer = Arc::new(Mutex::new(json!({})));
    let said = |value: Value| *answer.lock().unwrap() = value;
    let reply = || {
        let answer = Arc::clone(&answer);
        move |_: &client::Request| {
            let answer = answer.lock().unwrap().clone();
            let status = if answer.get("id_token").is_some() { 200 } else { 400 };
            client::response().status(status).json(answer)
        }
    };
    let http = providers(&g, &a)
        .with("https://oauth2.googleapis.com/token", reply())
        .with("https://appleid.apple.com/auth/token", reply());
    let mail = mail::fake();

    let mut waiting = deploy(&shop, settings()).await["plan"]["notes"].to_string();
    for part in [
        "GOOGLE_CLIENT_SECRET",
        "APPLE_PRIVATE_KEY",
        "/api/v1/auth/callback/apple",
    ] {
        assert!(waiting.contains(part), "{waiting}");
    }
    deploy(&other, settings()).await;
    refused(
        &start(&shop, "google", WELCOME, VERIFIER).await,
        403,
        "permission_denied",
    );
    let apples = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
    let apples = pem(apples.to_pkcs8v1().unwrap().as_ref());
    assert!(
        secrets::set(&shop.project, "APPLE_PRIVATE_KEY", "nonsense", Use::Name)
            .await
            .is_err()
    );
    for project in [&shop.project, &other.project] {
        secrets::set(project, "GOOGLE_CLIENT_SECRET", "google-secret-1", Use::Name).await?;
        secrets::set(project, "APPLE_PRIVATE_KEY", &apples, Use::Name).await?;
    }
    waiting = deploy(&shop, settings()).await["plan"]["notes"].to_string();
    assert!(!waiting.contains("GOOGLE") && !waiting.contains("APPLE"), "{waiting}");

    // Only to addresses of this app, and only with a secret of its own...
    app.travel(61.seconds());
    for back in [
        "https://evil.example/",
        "https://app.example.com/welcome",
        "https://app.example.com/welcome?tab=1&next=https://evil.example",
        "",
    ] {
        refused(&start(&shop, "google", back, VERIFIER).await, 400, "invalid_body");
    }
    let body = json!({ "provider": "google", "redirect_url": WELCOME, "code_challenge": "short" });
    refused(&shop.post("sign-in/web", body).await, 400, "invalid_body");

    // The whole way with Google...
    let begin = async |provider: &str, back: &str| -> (String, String, String) {
        app.travel(61.seconds());
        let started = start(&shop, provider, back, VERIFIER).await;
        started.assert_ok();
        let url = text(&started.json(), "url").to_owned();
        (part(&url, "state"), part(&url, "nonce"), url)
    };
    let (state, nonce, url) = begin("google", WELCOME).await;
    assert!(
        url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"),
        "{url}"
    );
    assert_eq!(part(&url, "client_id"), GOOGLE);
    assert!(part(&url, "redirect_uri").ends_with("/api/v1/auth/callback/google"));
    said(json!({ "id_token": g.sign(&with(google("1", ADA), "nonce", json!(nonce))) }));
    let back = location(&come_back(&app, "google", &state, "code=from-google").await);
    assert!(back.starts_with(&format!("{WELCOME}&code=")), "{back}");
    let code = part(&back, "code");
    let sent = http.sent();
    let request = sent.iter().find(|request| request.url().ends_with("/token")).unwrap();
    let form = String::from_utf8_lossy(request.body()).into_owned();
    for part in [
        "code=from-google",
        "client_secret=google-secret-1",
        "grant_type=authorization_code",
    ] {
        assert!(form.contains(part), "{form}");
    }
    // Nobody is there until the app proves that it began this, and the database knows neither secret...
    assert_eq!(shop.text("SELECT count(*)::text FROM auth.users").await?, "0");
    let saved = shop
        .text("SELECT string_agg(w::text, ' ') FROM auth.web_sign_ins w")
        .await?;
    assert!(
        !saved.contains(&code) && !saved.contains(&state) && saved.contains(ADA),
        "{saved}"
    );
    refused(&finish(&other, &code, VERIFIER).await, 400, "code_invalid");
    let session = finish(&shop, &code, VERIFIER).await;
    session.assert_ok();
    assert_eq!(session.json()["user"]["email"], json!(ADA));
    refused(&finish(&shop, &code, VERIFIER).await, 400, "code_invalid");

    // Whoever has only the code gets nothing, and it can't be tried again...
    let good = |nonce: &str| json!({ "id_token": g.sign(&with(google("1", ADA), "nonce", json!(nonce))) });
    let (state, nonce, _) = begin("google", "bistro://welcome").await;
    said(good(&nonce));
    let back = location(&come_back(&app, "google", &state, "code=x").await);
    assert!(back.starts_with("bistro://welcome?code="), "{back}");
    let code = part(&back, "code");
    let wrong = "another-verifier-that-is-long-enough-0123456789";
    refused(&finish(&shop, &code, wrong).await, 400, "code_invalid");
    refused(&finish(&shop, &code, VERIFIER).await, 400, "code_invalid");

    // A code from someone else's sign-in can't be added to an account that an attacker shows them...
    let eve = shop.join(&mail, "eve@example.com").await;
    let (state, nonce, _) = begin("google", WELCOME).await;
    said(good(&nonce));
    let code = part(&location(&come_back(&app, "google", &state, "code=x").await), "code");
    let theirs = json!({ "code": code, "code_verifier": wrong, "password": PASSWORD });
    refused(&shop.act("post", "/providers", &eve, theirs).await, 400, "code_invalid");
    // With their own, they can add it...
    let (state, nonce, _) = begin("google", WELCOME).await;
    let claims = with(google("8", "eve@gmail.com"), "nonce", json!(nonce));
    said(json!({ "id_token": g.sign(&claims) }));
    let code = part(&location(&come_back(&app, "google", &state, "code=x").await), "code");
    let own = json!({ "code": code, "code_verifier": VERIFIER, "password": PASSWORD });
    let added = shop.act("post", "/providers", &eve, own).await;
    assert_eq!(added.json()["providers"], json!(["google"]));

    // A sign-in can be answered once, in time, by whom it was sent to...
    let nobody = async |provider: &str, state: &str| {
        let answer = come_back(&app, provider, state, "code=x").await;
        answer.assert_status(400);
        assert!(answer.text().contains("try again"), "{}", answer.text());
        assert!(answer.header("location").is_none());
    };
    nobody("google", &state).await;
    let (state, nonce, _) = begin("google", WELCOME).await;
    said(good(&nonce));
    let secret = state.split_once('.').unwrap().1;
    nobody("apple", &state).await;
    nobody("facebook", &state).await;
    nobody("google", &format!("{}.{secret}", other.project.reference)).await;
    nobody("google", &format!("p_nowhere.{secret}")).await;
    nobody("google", secret).await;
    app.get("/api/v1/auth/callback/google").await.assert_status(400);
    shop.sql("UPDATE auth.web_sign_ins SET expires_at = now() - interval '1 second'")
        .await?;
    nobody("google", &state).await;
    let (state, nonce, _) = begin("google", WELCOME).await;
    said(good(&nonce));
    let code = part(&location(&come_back(&app, "google", &state, "code=x").await), "code");
    // The code isn't a state, although both are in the same table...
    nobody("google", &format!("{}.{code}", shop.project.reference)).await;
    shop.sql("UPDATE auth.web_sign_ins SET expires_at = now() - interval '1 second'")
        .await?;
    refused(&finish(&shop, &code, VERIFIER).await, 400, "code_invalid");

    // The app hears about everything that goes wrong at Google...
    for (rest, token, error) in [
        ("error=access_denied", json!({}), "access_denied"),
        ("error=weird%0Athing", json!({}), "sign_in_failed"),
        (
            "code=x",
            json!({ "error": "invalid_client", "error_description": "for google-secret-1" }),
            "sign_in_failed",
        ),
        ("code=x", good("another nonce"), "sign_in_failed"),
        (
            "code=x",
            json!({ "id_token": g.sign(&google("1", ADA)) }),
            "sign_in_failed",
        ),
    ] {
        let (state, _, _) = begin("google", WELCOME).await;
        said(token);
        let back = location(&come_back(&app, "google", &state, rest).await);
        assert_eq!(part(&back, "error"), error, "{back}");
        assert!(!part(&back, "error_description").contains("google-secret-1"), "{back}");
        assert!(!back.contains("code="), "{back}");
    }

    // Apple comes with a form, and gets a signed token instead of a secret...
    let (state, nonce, url) = begin("apple", WELCOME).await;
    assert_eq!(part(&url, "response_mode"), "form_post");
    let claims = with(
        apple("1", "x1@privaterelay.appleid.com"),
        "aud",
        json!("com.example.web"),
    );
    said(json!({ "id_token": a.sign(&with(claims, "nonce", json!(nonce))) }));
    let back = app
        .post("/api/v1/auth/callback/apple")
        .form(json!({ "state": state, "code": "from-apple", "user": "{\"name\":{}}" }))
        .await;
    let code = part(&location(&back), "code");
    let session = finish(&shop, &code, VERIFIER).await;
    assert_eq!(session.json()["user"]["providers"], json!(["apple"]));
    let sent = http.sent();
    let request = sent
        .iter()
        .find(|request| request.url() == "https://appleid.apple.com/auth/token")
        .unwrap();
    let signed = part(
        &format!("?{}", String::from_utf8_lossy(request.body())),
        "client_secret",
    );
    let key = Jwk::from_encoding_key(&EncodingKey::from_ec_pem(apples.as_bytes()).unwrap(), Algorithm::ES256).unwrap();
    let mut rules = Validation::new(Algorithm::ES256);
    rules.set_audience(&["https://appleid.apple.com"]);
    rules.validate_exp = false;
    let signed = jsonwebtoken::decode::<Value>(&signed, &DecodingKey::from_jwk(&key).unwrap(), &rules).unwrap();
    assert_eq!(signed.header.kid.as_deref(), Some("KEY1234567"));
    assert_eq!(signed.claims["iss"], json!("TEAM123456"));
    assert_eq!(signed.claims["sub"], json!("com.example.web"));

    server.remove().await
}

/// Approve or reject what waits, as the project's owner.
async fn decide(app: &Application, project: &Project, decision: &str) -> laravel::Result<()> {
    let deploy = Deploy::query()
        .filter(Deploy::project_id.eq(project.id))
        .filter(Deploy::status.eq(DeployStatus::Waiting))
        .first_or_fail()
        .await?;
    let team = Team::find_or_fail(project.team_id).await?;
    let owner = User::find_or_fail(team.memberships().first_or_fail().await?.user_id).await?;
    app.post(format!(
        "/teams/{}/projects/{}/deploys/{}/{decision}",
        team.slug, project.reference, deploy.id
    ))
    .acting_as(&owner)
    .await
    .assert_redirect();

    Ok(())
}

#[laravel::test]
async fn tokens_of_another_service_need_approval(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let other = Shop::new(&app, &mut server, "Other").await?;
    let s = Signer::new("s1", Algorithm::ES256);
    let http = client::fake()
        .with(SUPABASE_KEYS, client::response().json(s.keys()))
        .with("https://down.example/*", client::response().status(500).json(json!({})))
        .prevent_stray_requests();
    let mail = mail::fake();
    let ada = shop.join(&mail, ADA).await;
    let ada_id = text(&ada["user"], "id").to_owned();
    let moved = "00000000-0000-4000-8000-00000000000A";
    let claims = |subject: &str| {
        json!({
            "iss": SUPABASE, "aud": "authenticated", "sub": subject, "exp": now() + 3600,
            "role": "service_role", "user_role": "admin", "email": ADA,
        })
    };
    let read = async |shop: &Shop<'_>, path: &str, token: &str| {
        shop.ask("get", path, &shop.public, Some(token), Value::Null).await
    };
    let token = s.sign(&claims(moved));
    refused(&read(&shop, "/data/posts", &token).await, 401, "token_invalid");

    // A person decides, and until then nothing changes...
    let issuers = json!({ "issuers": [{ "url": SUPABASE, "audience": "authenticated" }] });
    let waiting = deploy(&shop, issuers.clone()).await;
    assert_eq!(waiting["status"], "waiting");
    let asked = waiting["plan"]["needs_approval"][0].as_str().unwrap();
    assert!(asked.contains(SUPABASE) && asked.contains("as any user"), "{asked}");
    refused(&read(&shop, "/data/posts", &token).await, 401, "token_invalid");
    decide(&app, &shop.project, "reject").await?;
    refused(&read(&shop, "/data/posts", &token).await, 401, "token_invalid");
    deploy(&shop, issuers.clone()).await;
    decide(&app, &shop.project, "approve").await?;
    read(&shop, "/data/posts", &token).await.assert_ok();
    assert_eq!(deploy(&shop, issuers.clone()).await["status"], "applied");
    // ...and only for this project.
    refused(&read(&other, "/data/posts", &token).await, 401, "token_invalid");

    // They're a user like any other, whatever the token says about their role, with either key...
    for key in [&shop.public, &shop.secret] {
        shop.ask("post", "/data/posts", key, Some(&token), json!({ "body": "hi" }))
            .await
            .assert_created();
    }
    let mine =
        json!([{ "body": "hi", "owner": moved, "role": "user" }, { "body": "hi", "owner": moved, "role": "user" }]);
    assert_eq!(read(&shop, "/data/posts", &token).await.json()["data"], mine);
    let legacy = s.sign(&claims("auth0|1234"));
    assert_eq!(read(&shop, "/data/posts", &legacy).await.json()["data"], json!([]));
    assert_eq!(read(&shop, "/data/notes", &legacy).await.json()["data"], json!([]));
    // Their account isn't here...
    refused(&read(&shop, "/auth/user", &token).await, 403, "permission_denied");
    let provider = json!({ "provider": "google", "id_token": "x" });
    let answer = shop
        .ask("post", "/auth/user/providers", &shop.public, Some(&token), provider)
        .await;
    refused(&answer, 403, "permission_denied");
    // ...until it's moved, with the same ID. Then its role and block count.
    let hers = s.sign(&claims(&ada_id));
    shop.manage("patch", &format!("/{ada_id}"), json!({ "role": "editor" }))
        .await
        .assert_ok();
    let post = json!({ "body": "hers" });
    shop.ask("post", "/data/posts", &shop.public, Some(&hers), post)
        .await
        .assert_created();
    assert_eq!(
        read(&shop, "/data/posts", &hers).await.json()["data"][0]["role"],
        "editor"
    );
    shop.manage("patch", &format!("/{ada_id}"), json!({ "blocked": true }))
        .await
        .assert_ok();
    refused(&read(&shop, "/data/posts", &hers).await, 401, "token_invalid");

    // What Supabase didn't sign for this app...
    let good = claims(moved);
    let shared = EncodingKey::from_secret(b"a secret that both sides know").unwrap();
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some("s1".into());
    for (what, wrong) in [
        ("someone else's key", Signer::new("s1", Algorithm::ES256).sign(&good)),
        ("shared secret", jsonwebtoken::encode(&header, &good, &shared).unwrap()),
        ("other audience", s.sign(&with(good.clone(), "aud", json!("anon")))),
        ("no audience", s.sign(&with(good.clone(), "aud", Value::Null))),
        ("expired", s.sign(&with(good.clone(), "exp", json!(now() - 61)))),
        ("no user", s.sign(&with(good.clone(), "sub", Value::Null))),
        ("a number as user", s.sign(&with(good.clone(), "sub", json!(5)))),
        (
            "another path",
            s.sign(&with(good.clone(), "iss", json!("https://abcd.supabase.co/auth/v1/"))),
        ),
        (
            "our name",
            s.sign(&with(
                good.clone(),
                "iss",
                json!(app::services::tokens::issuer(&shop.project)),
            )),
        ),
    ] {
        let answer = read(&shop, "/data/posts", &wrong).await;
        assert_eq!(openapi::error(&answer).0, "token_invalid", "{what}");
    }

    // The keys were asked for once in all this. They outlast a short failure, but not a long one...
    let asked = |http: &HttpFake| {
        http.sent()
            .iter()
            .filter(|request| request.url() == SUPABASE_KEYS)
            .count()
    };
    assert_eq!(asked(&http), 1);
    let http = client::fake()
        .with(SUPABASE_KEYS, client::response().status(502).json(json!({})))
        .prevent_stray_requests();
    app.travel(11.minutes());
    let token = s.sign(&claims(moved));
    for _ in 0..3 {
        read(&shop, "/data/posts", &token).await.assert_ok();
    }
    assert_eq!(asked(&http), 1);
    app.travel(24.hours());
    let answer = read(&shop, "/data/posts", &s.sign(&claims(moved))).await;
    refused(&answer, 503, "provider_unreachable");

    // Other keys or another audience are another decision, and removing one isn't...
    for changed in [
        json!({ "url": SUPABASE, "audience": "authenticated", "keys": "https://evil.example/keys" }),
        json!({ "url": SUPABASE }),
    ] {
        assert_eq!(
            deploy(&shop, json!({ "issuers": [changed] })).await["status"],
            "waiting"
        );
    }
    for inside in [
        "http://abcd.supabase.co",
        "https://127.0.0.1/",
        "https://169.254.169.254/latest",
    ] {
        let body = json!({ "files": { "auth": { "issuers": [{ "url": inside }] } } });
        refused(
            &shop.ask("post", "/deploys", &shop.secret, None, body).await,
            400,
            "invalid_files",
        );
    }
    assert_eq!(deploy(&shop, json!({})).await["status"], "applied");
    let answer = read(&shop, "/data/posts", &s.sign(&claims(moved))).await;
    refused(&answer, 401, "token_invalid");

    server.remove().await
}

#[laravel::test]
async fn projects_from_before_get_the_new_tables(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let g = Signer::new("g1", Algorithm::RS256);
    let _http = providers(&g, &g);
    let mail = mail::fake();
    let ada = shop.join(&mail, ADA).await;
    deploy(&shop, settings()).await;
    shop.sql("DROP TABLE auth.identities, auth.web_sign_ins; DROP FUNCTION auth.outside_role(uuid)")
        .await?;
    set_schema_version(shop.project.id, 3).await?;
    let token = g.sign(&google("1", ADA));
    refused(&with_token(&shop, "google", &token).await, 409, "project_not_ready");

    app.command("projects:upgrade").await.assert_successful();
    app.command("projects:upgrade").await.assert_successful();
    let linked = with_token(&shop, "google", &token).await;
    linked.assert_ok();
    assert_eq!(linked.json()["user"]["id"], ada["user"]["id"]);

    // The project's own programs don't get to these tables, whatever key they use...
    for (table, kind) in [
        ("identities", "secret"),
        ("web_sign_ins", "secret"),
        ("identities", "public"),
    ] {
        let body = json!({ "sql": format!("SELECT * FROM auth.{table}"), "as": kind });
        let answer = shop.ask("post", "/sql", &shop.secret, None, body).await;
        refused(&answer, 403, "permission_denied");
    }

    server.remove().await
}
