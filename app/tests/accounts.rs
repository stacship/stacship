//! Signing up and in for the users of customers' apps, and what an attacker can learn or do on the way.

mod support;

use std::time::{Duration, Instant};

use app::mail::AccountEmail;
use app::models::Project;
use app::services::auth_settings::AuthSettings;
use app::services::passwords;
use app::services::secrets::Use;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Argon2, Params};
use laravel::db::{AssertSqlSafe, Connection};
use laravel::http::client;
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use support::people::{ADA, PASSWORD, Shop, code_for, emails_to, refused, text};
use support::{Server, openapi};

/// Another code than this one.
fn wrong(code: &str) -> String {
    format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000)
}

#[laravel::test]
async fn people_sign_up_and_in_and_out(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let mail = mail::fake();

    let asked = shop.post("sign-up", json!({ "email": " Ada@Example.com" })).await;
    asked.assert_status(202);
    assert_eq!(asked.json(), json!({ "email": ADA, "expires_in": 600 }));
    // Nobody is there until the code came back...
    assert_eq!(shop.text("SELECT count(*)::text FROM auth.users").await?, "0");
    let code = code_for(&mail, ADA);
    mail.assert_sent_where::<AccountEmail>(|sent| {
        let html = sent.html().unwrap();
        sent.subject() == "Your code for Shop"
            && html.contains(&code)
            && sent.text().unwrap().contains(&code)
            && !html.contains("href")
            && html.contains("sent by StacShip")
    });
    let verify = async |code: &str, password: &str| {
        shop.post("verify", json!({ "email": ADA, "code": code, "password": password }))
            .await
    };
    refused(&verify(&code, "short").await, 400, "invalid_body");
    refused(&verify(&wrong(&code), PASSWORD).await, 400, "code_invalid");
    let first = verify(&code, PASSWORD).await;
    first.assert_ok();
    let first = first.json();
    assert_eq!(first["user"]["email"], json!(ADA));
    assert_eq!(first["user"]["role"], json!("user"));
    refused(&verify(&code, PASSWORD).await, 400, "code_invalid");

    // The token works, and the row belongs to Ada...
    let token = text(&first, "access_token");
    let row = json!({ "body": "mine" });
    shop.ask("post", "/data/notes", &shop.public, Some(token), row)
        .await
        .assert_created();
    assert_eq!(shop.user(&first).await.json(), first["user"]);

    // Spaces belong to a password...
    refused(&shop.sign_in(ADA, PASSWORD.trim()).await, 400, "sign_in_failed");
    let second = shop.sign_in("ADA@example.com", PASSWORD).await;
    second.assert_ok();
    let second = second.json();
    assert_eq!(second["user"], first["user"]);

    // Signing out works at once and only here. With the refresh token, it also works later...
    let out = async |session: &Value, everywhere: bool| {
        let body = json!({ "refresh_token": session["refresh_token"], "everywhere": everywhere });
        let answer = shop.post("sign-out", body).await;
        answer.assert_ok();
        answer.json()["sessions_ended"].as_i64().unwrap()
    };
    assert_eq!(out(&second, false).await, 1);
    assert_eq!(out(&second, false).await, 0);
    refused(&shop.user(&second).await, 401, "token_invalid");
    refused(
        &shop.refresh(text(&second, "refresh_token")).await,
        401,
        "token_invalid",
    );
    shop.user(&first).await.assert_ok();
    let third = shop.sign_in(ADA, PASSWORD).await.json();
    assert_eq!(out(&third, true).await, 2);
    for session in [&first, &third] {
        refused(&shop.user(session).await, 401, "token_invalid");
    }

    // An access token that has expired is no obstacle to a new one...
    let last = shop.sign_in(ADA, PASSWORD).await.json();
    app.travel(16.minutes());
    refused(&shop.user(&last).await, 401, "token_invalid");
    let refreshed = shop
        .ask(
            "post",
            "/auth/refresh",
            &shop.public,
            Some(text(&last, "access_token")),
            json!({ "refresh_token": last["refresh_token"] }),
        )
        .await;
    refreshed.assert_ok();
    shop.user(&refreshed.json()).await.assert_ok();

    server.remove().await
}

#[laravel::test]
async fn a_copied_refresh_token_ends_the_session(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let mail = mail::fake();
    let session = shop.join(&mail, ADA).await;
    let first = text(&session, "refresh_token").to_owned();

    // Tabs that refresh at the same moment all get the same new token...
    let tabs = futures_util::future::join_all((0..5).map(|_| shop.refresh(&first))).await;
    let next: Vec<String> = tabs
        .iter()
        .map(|tab| {
            tab.assert_ok();
            text(&tab.json(), "refresh_token").to_owned()
        })
        .collect();
    assert!(next.iter().all(|token| *token == next[0] && *token != first));
    let second = next[0].clone();
    // ...also a moment later, when the answer got lost...
    let again = shop.refresh(&first).await.json();
    assert_eq!(text(&again, "refresh_token"), second);
    shop.sql("UPDATE auth.sessions SET expires_at = now() + '1 day'")
        .await?;
    let third = shop.refresh(&second).await.json();
    let days = "SELECT round(extract(epoch FROM expires_at - now()) / 86400)::text FROM auth.sessions";
    assert_eq!(shop.text(days).await?, "60");

    // Someone who copied the second token uses it after the app did...
    shop.sql("UPDATE auth.sessions SET refreshed_at = now() - interval '61 seconds'")
        .await?;
    shop.user(&third).await.assert_ok();
    refused(&shop.refresh(&second).await, 401, "token_invalid");
    // ...so neither has a session any more.
    refused(&shop.user(&third).await, 401, "token_invalid");
    refused(&shop.refresh(text(&third, "refresh_token")).await, 401, "token_invalid");

    // The other way round, the copy was used more than once before the app came back...
    let session = shop.sign_in(ADA, PASSWORD).await.json();
    let stolen = shop.refresh(text(&session, "refresh_token")).await.json();
    let stolen = shop.refresh(text(&stolen, "refresh_token")).await.json();
    refused(
        &shop.refresh(text(&session, "refresh_token")).await,
        401,
        "token_invalid",
    );
    refused(&shop.user(&stolen).await, 401, "token_invalid");

    // Without use, a session ends by itself...
    let session = shop.sign_in(ADA, PASSWORD).await.json();
    shop.sql("UPDATE auth.sessions SET expires_at = now()").await?;
    refused(
        &shop.refresh(text(&session, "refresh_token")).await,
        401,
        "token_invalid",
    );
    for nonsense in ["", "x", "stacship_refresh_x_y", text(&session, "access_token")] {
        refused(&shop.refresh(nonsense).await, 401, "token_invalid");
    }

    server.remove().await
}

#[laravel::test]
async fn nobody_learns_who_has_an_account(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let mail = mail::fake();
    shop.join(&mail, ADA).await;
    let nobody = "nobody@example.com";
    app.travel(2.minutes());

    // The same answers, apart from the address itself...
    let same = async |path: &str, more: Value| {
        let mut answers = Vec::new();
        for email in [ADA, nobody] {
            let mut body = more.clone();
            body["email"] = json!(email);
            let answer = shop.post(path, body).await;
            answers.push((answer.status(), answer.text().replace(email, "")));
        }
        assert_eq!(answers[0], answers[1], "{path}");
        answers[0].0.as_u16()
    };
    assert_eq!(same("sign-up", json!({})).await, 202);
    app.travel(2.minutes());
    assert_eq!(same("forgot-password", json!({})).await, 202);
    let guess = json!({ "code": "000000", "password": "another password" });
    for path in ["verify", "reset-password"] {
        assert_eq!(same(path, guess.clone()).await, 400, "{path}");
    }
    assert_eq!(same("sign-in", json!({ "password": "wrong password" })).await, 400);
    let titles = |email: &str| -> Vec<String> { emails_to(&mail, email).into_iter().map(|(title, _)| title).collect() };
    assert_eq!(
        titles(ADA),
        [
            "Your code for Shop",
            "You already have an account for Shop",
            "Reset your password for Shop"
        ]
    );
    assert_eq!(titles(nobody), ["Your code for Shop"]);

    // A wrong password takes as long as an address that nobody has. The key of a server isn't limited by address...
    let mut times = [Duration::ZERO; 2];
    for round in 0..6 {
        app.travel(2.minutes());
        for (index, email) in [(0, ADA), (1, nobody)] {
            let started = Instant::now();
            let body = json!({ "email": email, "password": format!("wrong password {round}") });
            let answer = shop.ask("post", "/auth/sign-in", &shop.secret, None, body).await;
            refused(&answer, 400, "sign_in_failed");
            // The first ones open connections...
            if round > 0 {
                times[index] += started.elapsed();
            }
        }
    }
    println!(
        "five wrong passwords took {:?}, five unknown addresses {:?}",
        times[0], times[1]
    );
    let ratio = times[0].as_secs_f64() / times[1].as_secs_f64();
    assert!((0.6..1.7).contains(&ratio), "{times:?}");

    server.remove().await
}

#[laravel::test]
async fn codes_and_passwords_cant_be_guessed(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let mail = mail::fake();
    let sign_up = async |email: &str| shop.post("sign-up", json!({ "email": email })).await;
    let verify = async |email: &str, code: &str| {
        let body = json!({ "email": email, "code": code, "password": PASSWORD });
        shop.ask("post", "/auth/verify", &shop.secret, None, body).await
    };

    // Five tries, also when they come at once. After that, the right code is worth nothing...
    sign_up(ADA).await.assert_status(202);
    let code = code_for(&mail, ADA);
    let tries = futures_util::future::join_all((0..5).map(|_| verify(ADA, "x"))).await;
    for answer in &tries {
        refused(answer, 400, "code_invalid");
    }
    app.travel(1.minutes());
    refused(&verify(ADA, &code).await, 400, "code_invalid");
    assert_eq!(
        shop.text("SELECT string_agg(tries::text, ',') FROM auth.codes").await?,
        "5"
    );

    // One email a minute and five an hour for each address, and a new code replaces the one before...
    let ben = "ben@example.com";
    sign_up(ben).await.assert_status(202);
    let limited = sign_up(ben).await;
    refused(&limited, 429, "rate_limited");
    assert!(limited.header("retry-after").is_some());
    let old = code_for(&mail, ben);
    for _ in 0..4 {
        app.travel(61.seconds());
        sign_up(ben).await.assert_status(202);
    }
    app.travel(61.seconds());
    refused(&sign_up(ben).await, 429, "rate_limited");
    let new = code_for(&mail, ben);
    assert_ne!(old, new);
    refused(&verify(ben, &old).await, 400, "code_invalid");
    // A code is for one purpose, one address and ten minutes...
    let reset = json!({ "email": ben, "code": new, "password": PASSWORD });
    refused(&shop.post("reset-password", reset).await, 400, "code_invalid");
    refused(&verify("cy@example.com", &new).await, 400, "code_invalid");
    shop.sql("UPDATE auth.codes SET expires_at = expires_at - interval '10 minutes'")
        .await?;
    refused(&verify(ben, &new).await, 400, "code_invalid");
    shop.sql("UPDATE auth.codes SET expires_at = expires_at + interval '10 minutes'")
        .await?;
    verify(ben, &new).await.assert_ok();

    // Passwords: five wrong ones a minute. Then the right one has to wait, too...
    app.travel(61.seconds());
    for _ in 0..5 {
        refused(&shop.sign_in(ben, "wrong password").await, 400, "sign_in_failed");
    }
    refused(&shop.sign_in(ben, PASSWORD).await, 429, "rate_limited");
    // ...but not for someone else, and an unknown address is limited the same way...
    for _ in 0..5 {
        refused(&shop.sign_in(ADA, "wrong password").await, 400, "sign_in_failed");
    }
    refused(&shop.sign_in(ADA, "wrong password").await, 429, "rate_limited");
    app.travel(61.seconds());
    shop.sign_in(ben, PASSWORD).await.assert_ok();
    // The right one starts the count again...
    for _ in 0..4 {
        refused(&shop.sign_in(ben, "wrong password").await, 400, "sign_in_failed");
    }
    shop.sign_in(ben, PASSWORD).await.assert_ok();
    refused(&shop.sign_in(ben, "wrong password").await, 400, "sign_in_failed");

    // Wherever they come from, one person's wrong passwords add up...
    let mut tries = 0;
    let from_servers = loop {
        app.travel(13.seconds());
        let body = json!({ "email": ben, "password": "wrong password" });
        let answer = shop.ask("post", "/auth/sign-in", &shop.secret, None, body).await;
        tries += 1;
        if answer.status().as_u16() == 429 || tries > 80 {
            break answer;
        }
    };
    refused(&from_servers, 429, "rate_limited");
    assert!((45..75).contains(&tries), "{tries}");

    server.remove().await
}

#[laravel::test]
async fn people_change_their_account(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let mail = mail::fake();
    let here = shop.join(&mail, ADA).await;
    let there = shop.sign_in(ADA, PASSWORD).await.json();
    let new = "a new password";

    // A new password signs everyone else out...
    let body = |current: &str| json!({ "current_password": current, "password": new });
    refused(
        &shop.act("post", "/password", &here, body("wrong password")).await,
        400,
        "sign_in_failed",
    );
    let short = json!({ "current_password": PASSWORD, "password": "short" });
    refused(&shop.act("post", "/password", &here, short).await, 400, "invalid_body");
    let changed = shop.act("post", "/password", &here, body(PASSWORD)).await;
    assert_eq!(changed.json(), json!({ "sessions_ended": 1 }));
    refused(&shop.user(&there).await, 401, "token_invalid");
    shop.user(&here).await.assert_ok();
    refused(&shop.sign_in(ADA, PASSWORD).await, 400, "sign_in_failed");

    // ...and a forgotten one, everyone.
    app.travel(1.minutes());
    shop.post("forgot-password", json!({ "email": ADA }))
        .await
        .assert_status(202);
    let reset = json!({ "email": ADA, "code": code_for(&mail, ADA), "password": PASSWORD });
    let session = shop.post("reset-password", reset.clone()).await;
    session.assert_ok();
    let session = session.json();
    refused(&shop.post("reset-password", reset).await, 400, "code_invalid");
    refused(&shop.user(&here).await, 401, "token_invalid");
    shop.sign_in(ADA, PASSWORD).await.assert_ok();

    // A new address counts once its owner sent the code...
    let next = "ada@new.example.com";
    app.travel(1.minutes());
    let wanted = |password: &str| json!({ "email": next, "password": password });
    refused(
        &shop.act("post", "/email", &session, wanted("wrong password")).await,
        400,
        "sign_in_failed",
    );
    shop.act("post", "/email", &session, wanted(PASSWORD))
        .await
        .assert_status(202);
    assert_eq!(shop.user(&session).await.json()["email"], json!(ADA));
    let code = code_for(&mail, next);
    let confirm = json!({ "code": wrong(&code) });
    refused(
        &shop.act("post", "/email/confirm", &session, confirm).await,
        400,
        "code_invalid",
    );
    let moved = shop
        .act("post", "/email/confirm", &session, json!({ "code": code }))
        .await;
    assert_eq!(moved.json()["email"], json!(next));
    refused(&shop.sign_in(ADA, PASSWORD).await, 400, "sign_in_failed");
    shop.sign_in(next, PASSWORD).await.assert_ok();
    let titles: Vec<_> = emails_to(&mail, ADA).into_iter().map(|(title, _)| title).collect();
    assert_eq!(
        titles[1..],
        [
            "Your password for Shop was changed",
            "Reset your password for Shop",
            "Your password for Shop was changed",
            "Your email address for Shop was changed"
        ]
    );
    // Someone else's address gets a warning and no code...
    let ben = shop.join(&mail, "ben@example.com").await;
    app.travel(1.minutes());
    shop.act("post", "/email", &ben, wanted(PASSWORD))
        .await
        .assert_status(202);
    assert_eq!(
        emails_to(&mail, next).pop().unwrap(),
        ("You already have an account for Shop".into(), None)
    );

    // Deleting needs the password, takes the rows along, and only one's own...
    for session in [&session, &ben] {
        let token = Some(text(session, "access_token"));
        shop.ask("post", "/data/notes", &shop.public, token, json!({ "body": "x" }))
            .await
            .assert_created();
    }
    refused(
        &shop
            .act("delete", "", &session, json!({ "password": "wrong password" }))
            .await,
        400,
        "sign_in_failed",
    );
    let id = text(&session["user"], "id");
    shop.sql(&format!("INSERT INTO receipts VALUES ('{id}')")).await?;
    let held = shop.act("delete", "", &session, json!({ "password": PASSWORD })).await;
    refused(&held, 409, "reference_conflict");
    assert!(openapi::error(&held).1.contains("ON DELETE CASCADE"));
    shop.sql("DELETE FROM receipts").await?;
    let gone = shop.act("delete", "", &session, json!({ "password": PASSWORD })).await;
    assert_eq!(gone.json(), json!({ "deleted": id }));
    refused(&shop.user(&session).await, 401, "token_invalid");
    let left = shop
        .text("SELECT string_agg(u.email || ' ' || n.body, ',') FROM auth.users u LEFT JOIN notes n ON n.owner = u.id")
        .await?;
    assert_eq!(left, "ben@example.com x");
    assert_eq!(shop.text("SELECT count(*)::text FROM notes").await?, "1");

    // What belongs to a person needs a person...
    for (method, path) in [
        ("get", ""),
        ("delete", ""),
        ("post", "/password"),
        ("post", "/email"),
        ("post", "/email/confirm"),
    ] {
        let path = format!("/auth/user{path}");
        for key in [&shop.public, &shop.secret] {
            let answer = shop.ask(method, &path, key, None, json!({})).await;
            refused(&answer, 401, "token_invalid");
        }
    }

    server.remove().await
}

#[laravel::test]
async fn a_server_manages_users(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let mail = mail::fake();

    let new = json!({ "email": "Ada@example.com", "password": PASSWORD, "role": "editor" });
    let ada = shop.manage("post", "", new.clone()).await;
    ada.assert_created();
    let ada = ada.json();
    assert_eq!((text(&ada, "email"), text(&ada, "role")), (ADA, "editor"));
    refused(&shop.manage("post", "", new).await, 409, "already_exists");
    for wrong in [
        json!({ "email": "nobody" }),
        json!({ "email": "a@b.co", "password": "short" }),
        json!({ "email": "a@b.co", "role": "a b" }),
        json!({ "email": "a@b.co", "admin": true }),
        json!({ "email": 5 }),
        json!({}),
    ] {
        refused(&shop.manage("post", "", wrong).await, 400, "invalid_body");
    }
    let session = shop.sign_in(ADA, PASSWORD).await.json();
    assert_eq!(session["user"], ada);

    // Someone who was invited has no password to guess, and chooses one...
    let ben = json!({ "email": "ben@example.com" });
    shop.manage("post", "", ben.clone()).await.assert_created();
    refused(&shop.sign_in("ben@example.com", "").await, 400, "sign_in_failed");
    shop.post("forgot-password", ben).await.assert_status(202);
    let code = code_for(&mail, "ben@example.com");
    let reset = json!({ "email": "ben@example.com", "code": code, "password": PASSWORD });
    shop.post("reset-password", reset).await.assert_ok();

    let list = shop.manage("get", "?limit=1&offset=1", Value::Null).await.json();
    assert_eq!(list, json!({ "users": [ada], "total": 2 }));
    let found = shop.manage("get", "?email=ADA@example.com", Value::Null).await.json();
    assert_eq!(found, json!({ "users": [ada], "total": 1 }));
    for wrong in ["?limit=0", "?limit=101", "?limit=x", "?offset=-1", "?name=ada"] {
        refused(&shop.manage("get", wrong, Value::Null).await, 400, "invalid_query");
    }

    // A new role counts at once, and blocking ends what they are doing...
    let one = format!("/{}", text(&ada, "id"));
    let changed = shop.manage("patch", &one, json!({ "role": "owner" })).await;
    assert_eq!(changed.json()["role"], json!("owner"));
    assert_eq!(shop.user(&session).await.json()["role"], json!("owner"));
    shop.manage("patch", &one, json!({ "blocked": true })).await.assert_ok();
    refused(&shop.user(&session).await, 401, "token_invalid");
    refused(
        &shop.refresh(text(&session, "refresh_token")).await,
        401,
        "token_invalid",
    );
    refused(&shop.sign_in(ADA, PASSWORD).await, 403, "permission_denied");
    refused(&shop.sign_in(ADA, "wrong password").await, 400, "sign_in_failed");
    shop.post("forgot-password", json!({ "email": ADA }))
        .await
        .assert_status(202);
    assert!(emails_to(&mail, ADA).is_empty());
    let back = shop.manage("patch", &one, json!({ "blocked": false })).await.json();
    assert_eq!((&back["blocked"], &back["role"]), (&json!(false), &json!("owner")));
    // The old session doesn't come back with it...
    refused(&shop.user(&session).await, 401, "token_invalid");
    refused(&shop.manage("patch", &one, json!({})).await, 400, "invalid_body");
    refused(
        &shop.manage("patch", &one, json!({ "role": "" })).await,
        400,
        "invalid_body",
    );

    let gone = shop.manage("delete", &one, Value::Null).await;
    assert_eq!(gone.json(), json!({ "deleted": ada["id"] }));
    for id in [one.as_str(), "/nonsense"] {
        for (method, body) in [
            ("get", Value::Null),
            ("patch", json!({ "role": "x" })),
            ("delete", Value::Null),
        ] {
            refused(&shop.manage(method, id, body).await, 404, "not_found");
        }
    }

    // Only a key that was made for it...
    let public = shop.ask("get", "/auth/users", &shop.public, None, Value::Null).await;
    refused(&public, 403, "scope_missing");
    let session = shop.sign_in("ben@example.com", PASSWORD).await.json();
    let token = Some(text(&session, "access_token"));
    let own = format!("/auth/users/{}", text(&session["user"], "id"));
    let raise = shop
        .ask("patch", &own, &shop.secret, token, json!({ "role": "owner" }))
        .await;
    refused(&raise, 403, "permission_denied");

    server.remove().await
}

#[laravel::test]
async fn the_same_person_is_someone_else_in_another_project(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let neighbor = Shop::new(&app, &mut server, "Neighbor").await?;
    let mail = mail::fake();
    let session = shop.join(&mail, ADA).await;
    let refresh_token = text(&session, "refresh_token");

    refused(&neighbor.sign_in(ADA, PASSWORD).await, 400, "sign_in_failed");
    refused(&neighbor.refresh(refresh_token).await, 401, "token_invalid");
    refused(&neighbor.user(&session).await, 401, "token_invalid");
    let out = json!({ "refresh_token": refresh_token, "everywhere": true });
    assert_eq!(neighbor.post("sign-out", out).await.json()["sessions_ended"], json!(0));
    let one = format!("/{}", text(&session["user"], "id"));
    refused(&neighbor.manage("delete", &one, Value::Null).await, 404, "not_found");
    assert_eq!(neighbor.manage("get", "", Value::Null).await.json()["total"], json!(0));

    // A code of one project is nothing in the other, and the limits of one don't count there...
    let ben = json!({ "email": "ben@example.com" });
    shop.post("sign-up", ben.clone()).await.assert_status(202);
    let code = code_for(&mail, "ben@example.com");
    neighbor.post("sign-up", ben).await.assert_status(202);
    let their_code = code_for(&mail, "ben@example.com");
    if code != their_code {
        let body = json!({ "email": "ben@example.com", "code": code, "password": PASSWORD });
        refused(&neighbor.post("verify", body).await, 400, "code_invalid");
    }

    // Also when the neighbor's database has the same rows, as after copying it...
    neighbor
        .sql(&format!(
            "INSERT INTO auth.users (id, email) VALUES ('{0}', 'ada@example.com');
             INSERT INTO auth.sessions (user_id, expires_at) VALUES ('{0}', now() + '1 day')",
            text(&session["user"], "id")
        ))
        .await?;
    refused(&neighbor.user(&session).await, 401, "token_invalid");
    shop.user(&session).await.assert_ok();

    server.remove().await
}

#[laravel::test]
async fn nothing_saved_or_answered_gives_a_secret_away(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let mail = mail::fake();
    let session = shop.join(&mail, ADA).await;
    let refreshed = shop.refresh(text(&session, "refresh_token")).await.json();
    app.travel(1.minutes());
    shop.post("forgot-password", json!({ "email": ADA })).await;
    let code = code_for(&mail, ADA);

    let everything = async |database: &Connection| -> laravel::Result<String> {
        let tables = database
            .query(
                "SELECT format('%I.%I', schemaname, tablename) AS name FROM pg_tables
                 WHERE schemaname NOT IN ('pg_catalog', 'information_schema')",
            )
            .select()
            .await?;
        let mut found = String::new();
        for table in &tables {
            let name: String = table.try_get("name")?;
            let sql = format!("SELECT string_agg(t::text, E'\n') FROM {name} t");
            let rows = database
                .query(AssertSqlSafe(sql))
                .scalar::<Option<String>>()
                .await?
                .flatten();
            found += &format!(
                "{name}
{}
",
                rows.unwrap_or_default()
            );
        }
        Ok(found)
    };
    let project = everything(&shop.database).await?;
    let control = laravel::db::query!("SELECT string_agg(t::text, ' ') FROM projects t")
        .scalar::<String>()
        .await?
        .unwrap()
        + &laravel::db::query!("SELECT string_agg(t::text, ' ') FROM cache t")
            .scalar::<Option<String>>()
            .await?
            .flatten()
            .unwrap_or_default();
    assert!(
        project.contains("$argon2id$") && project.contains("reset_password"),
        "{project}"
    );
    let proof = |session: &Value| text(session, "refresh_token").rsplit_once('_').unwrap().1.to_owned();
    for secret in [PASSWORD.trim(), &proof(&session), &proof(&refreshed)] {
        assert!(!project.contains(secret) && !control.contains(secret), "{secret}");
    }
    assert!(
        !project
            .split(|c: char| !c.is_ascii_digit())
            .any(|digits| digits == code)
    );
    // Without APP_KEY, trying every code doesn't find it either...
    let saved = shop.text("SELECT code FROM auth.codes").await?;
    assert_ne!(saved, sha256(&code));
    assert!(!control.contains(ADA));

    // A mistake doesn't repeat what was sent...
    for body in [
        json!({ "email": ADA, "password": 123_454_321 }),
        json!({ "email": ADA, "password": ["hidden words"] }),
        json!({ "email": ADA, "code": "hidden words", "password": "x" }),
    ] {
        let answer = shop.post("sign-in", body).await;
        refused(&answer, 400, "invalid_body");
        assert!(!answer.text().contains("hidden") && !answer.text().contains("123454321"));
    }
    let found = shop.manage("get", "", Value::Null).await;
    assert!(!found.text().contains("argon2"));

    server.remove().await
}

fn sha256(text: &str) -> String {
    use sha2::Digest;

    hex::encode(sha2::Sha256::digest(text))
}

#[laravel::test]
async fn settings_are_deployed_like_files(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let mail = mail::fake();
    let deploy = async |plan: bool, auth: Value| {
        let body = json!({ "plan": plan, "files": { "auth": auth } });
        shop.ask("post", "/deploys", &shop.secret, None, body).await
    };
    let plan = |answer: &TestResponse, part: &str| -> Vec<String> {
        answer.assert_ok();
        serde_json::from_value(answer.json()["plan"][part].clone()).unwrap()
    };

    let settings = json!({ "name": "Bistro", "sender": "Bistro <hello@bistro.example>", "sign_up": false });
    let planned = deploy(true, settings.clone()).await;
    let changes = [
        "Sets `name` of [auth] to \"Bistro\"",
        "Sets `sender` of [auth] to \"Bistro <hello@bistro.example>\"",
        "Closes sign-up. Only a secret key can add users",
    ];
    assert_eq!(plan(&planned, "changes"), changes);
    assert_eq!(plan(&planned, "files"), ["stacship.toml"]);
    assert!(plan(&planned, "notes")[0].contains("RESEND_API_KEY"));
    // A plan changes nothing...
    shop.post("sign-up", json!({ "email": ADA })).await.assert_status(202);
    assert_eq!(plan(&deploy(false, settings.clone()).await, "changes"), changes);
    let again = deploy(false, settings).await;
    assert!(plan(&again, "changes").is_empty() && plan(&again, "files").is_empty());
    let closed = shop.post("sign-up", json!({ "email": "ben@example.com" })).await;
    refused(&closed, 403, "permission_denied");
    // ...and files from before there were settings leave them alone.
    let without = json!({ "files": { "migrations": {} } });
    shop.ask("post", "/deploys", &shop.secret, None, without)
        .await
        .assert_ok();
    let project = shop.project.fresh().await?.unwrap();
    assert!(!AuthSettings::of(&project).sign_up);

    for wrong in [
        json!({ "redirect": [] }),
        json!({ "sender": "Bistro" }),
        json!({ "name": "a\nBcc: x" }),
        json!({ "sign_up": "no" }),
    ] {
        let answer = deploy(false, wrong).await;
        answer.assert_status(400);
        assert!(["invalid_body", "invalid_files"].contains(&openapi::error(&answer).0.as_str()));
    }
    // A deploy whose tables fail doesn't change them either...
    let body = json!({ "files": { "migrations": { "1.sql": "SELECT nonsense" }, "auth": null } });
    refused(
        &shop.ask("post", "/deploys", &shop.secret, None, body).await,
        400,
        "sql_failed",
    );
    assert!(!AuthSettings::of(&shop.project.fresh().await?.unwrap()).sign_up);

    // Without the section, everything is as at first...
    let reset = plan(&deploy(false, Value::Null).await, "changes");
    assert_eq!(
        reset,
        [
            "Removes `name` of [auth]",
            "Removes `sender` of [auth]",
            "Opens sign-up to everyone"
        ]
    );
    app.travel(1.minutes());
    shop.post("sign-up", json!({ "email": ADA })).await.assert_status(202);
    assert_eq!(emails_to(&mail, ADA).pop().unwrap().0, "Your code for Shop");

    server.remove().await
}

#[laravel::test]
async fn emails_come_from_stacship_until_there_is_a_key(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let sign_up = async |number: usize| {
        // From servers, so the limit of an address isn't what stops it...
        let body = json!({ "email": format!("person{number}@example.com") });
        shop.ask("post", "/auth/sign-up", &shop.secret, None, body).await
    };
    {
        let mail = mail::fake();
        for number in 0..30 {
            sign_up(number).await.assert_status(202);
        }
        let limited = sign_up(30).await;
        refused(&limited, 429, "rate_limited");
        assert!(openapi::error(&limited).1.contains("RESEND_API_KEY"));
        assert!(limited.header("retry-after").is_some());
        assert_eq!(mail.sent::<AccountEmail>().len(), 30);
    }

    // With its own sender and key, the project's emails go out through its own account...
    Project::query()
        .filter(Project::id.eq(shop.project.id))
        .update()
        .auth_settings(AuthSettings {
            name: Some("Bistro".into()),
            sender: Some("Bistro Team <hello@bistro.example>".into()),
            sign_up: true,
            ..AuthSettings::default()
        })
        .await?;
    let secret = "re_the_projects_own_key";
    app::services::secrets::set(&shop.project, "RESEND_API_KEY", secret, Use::Name).await?;
    let http = client::fake().with(
        "api.resend.com/emails",
        client::sequence()
            .push(json!({ "id": "1" }))
            .push(
                client::response()
                    .status(403)
                    .json(json!({ "message": "The domain isn't verified." })),
            )
            .when_empty(json!({ "id": "2" })),
    );
    sign_up(31).await.assert_status(202);
    http.assert_sent(|request| {
        let body: Value = request.json().unwrap();
        request.header("authorization") == Some(&format!("Bearer {secret}"))
            && body["from"] == json!("Bistro Team <hello@bistro.example>")
            && body["to"] == json!(["person31@example.com"])
            && body["subject"] == json!("Your code for Bistro")
            && !body["html"].as_str().unwrap().contains("StacShip")
    });
    // What Resend refuses is told to whoever deploys, and not to the person...
    let problem = async || shop.project.fresh().await.map(|project| project.unwrap().email_problem);
    sign_up(32).await.assert_status(202);
    let found = problem().await?.unwrap();
    assert!(found.contains("The domain isn't verified."), "{found}");
    assert!(!found.contains(secret));
    let files = json!({ "plan": true, "files": { "auth": { "sender": "hello@bistro.example" } } });
    let planned = shop.ask("post", "/deploys", &shop.secret, None, files).await;
    assert!(
        planned.text().contains("The domain isn't verified."),
        "{}",
        planned.text()
    );
    sign_up(33).await.assert_status(202);
    assert_eq!(problem().await?, None);

    server.remove().await
}

#[laravel::test]
async fn hashes_are_the_usual_ones(_app: Application) {
    let ours = passwords::hash("grüne Äpfel 7").await.unwrap();
    assert!(ours.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{ours}");
    assert_ne!(ours, passwords::hash("grüne Äpfel 7").await.unwrap());
    let parsed = PasswordHash::new(&ours).unwrap();
    assert!(
        Argon2::default()
            .verify_password("grüne Äpfel 7".as_bytes(), &parsed)
            .is_ok()
    );

    // Made by others, with other settings, as when users move here...
    let argon = Argon2::new(
        Default::default(),
        Default::default(),
        Params::new(8192, 3, 1, None).unwrap(),
    );
    let theirs = argon.hash_password(b"their password").unwrap().to_string();
    assert!(passwords::verify("their password", Some(&theirs)).await.unwrap());
    assert!(!passwords::verify("their passwort", Some(&theirs)).await.unwrap());
    assert!(!passwords::verify("their password", None).await.unwrap());
    assert!(passwords::verify("their password", Some("nonsense")).await.is_err());
}

#[test]
fn length_counts_characters() {
    assert!(passwords::check_length("ääääääää").is_ok());
    assert!(passwords::check_length("1234567").is_err());
    assert!(passwords::check_length(&"x".repeat(200)).is_ok());
    assert!(passwords::check_length(&"x".repeat(201)).is_err());
}
