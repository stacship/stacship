//! Requests of an app's signed-in users: what they reach, and which tokens are refused.

mod support;

use app::http::handlers::api::openapi::DOCUMENT;
use app::models::{KeyKind, Project, Scope, SigningKey, User};
use app::services::provisioning::{ProjectRef, SCHEMA_VERSION, with_database};
use app::services::tokens::{self, SignedIn};
use app::services::{api_keys, signing_keys};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use laravel::config::database::ConnectionConfig;
use laravel::db::{AssertSqlSafe, Connection, DatabaseManager};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};
use support::{Server, openapi};

const NOTES: &str = "
    CREATE TABLE notes (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text,
        owner uuid DEFAULT auth.uid() REFERENCES auth.users (id) ON DELETE CASCADE);
    CREATE POLICY own ON notes TO authenticated_role USING (owner = auth.uid()) WITH CHECK (owner = auth.uid());
    CREATE POLICY editors_read ON notes FOR SELECT TO authenticated_role USING (auth.user_role() = 'editor');
";

/// A project of its own, with keys that may do everything their kind can.
struct Shop {
    project: Project,
    public: String,
    secret: String,
    database: Connection,
}

impl Shop {
    async fn new(app: &Application, server: &mut Server) -> laravel::Result<Self> {
        let owner = User::factory().create().await?;
        let (_, project) = server.dashboard_project(app, &owner, "Shop").await?;
        let reference = &project.reference;
        let sql = NOTES.replace("authenticated_role", &format!("{reference}_authenticated"));
        server
            .connections
            .open(&project)?
            .run_as_owner(async |tx| tx.query(AssertSqlSafe(sql)).unprepared().await.map(drop))
            .await?;
        let all: Vec<_> = Scope::VARIANTS
            .iter()
            .map(|name| serde_json::from_value(json!(name)).unwrap())
            .collect();
        let public: Vec<_> = all
            .iter()
            .copied()
            .filter(|scope: &Scope| scope.fits_public_keys())
            .collect();

        Ok(Self {
            public: api_keys::create(&project, "App", KeyKind::Public, &public, None)
                .await?
                .1,
            secret: api_keys::create(&project, "Server", KeyKind::Secret, &all, None)
                .await?
                .1,
            database: superuser(reference).await?,
            project,
        })
    }

    async fn sql(&self, sql: &str) -> laravel::Result<()> {
        self.database.query(AssertSqlSafe(sql.to_owned())).unprepared().await?;

        Ok(())
    }

    /// Someone who is signed in. `accounts.rs` has how people get there.
    async fn person(&self, email: &str) -> laravel::Result<SignedIn> {
        let user_id = self
            .database
            .query("INSERT INTO auth.users (email, password) VALUES ($1, 'a hash') RETURNING id::text")
            .bind(email)
            .scalar::<String>()
            .await?
            .unwrap();
        let session_id = self
            .database
            .query(
                "INSERT INTO auth.sessions (user_id, expires_at) VALUES ($1::uuid, now() + '1 day') RETURNING id::text",
            )
            .bind(user_id.as_str())
            .scalar::<String>()
            .await?
            .unwrap();

        Ok(SignedIn { user_id, session_id })
    }

    async fn token(&self, person: &SignedIn) -> laravel::Result<String> {
        tokens::issue(&self.project, person, "user").await
    }

    /// A token with any content, signed with the project's real key.
    async fn forge(&self, change: impl FnOnce(&mut Header, &mut Value)) -> laravel::Result<String> {
        let key = SigningKey::query()
            .filter(SigningKey::project_id.eq(self.project.id))
            .first_or_fail()
            .await?;
        let now = jsonwebtoken::get_current_timestamp();
        let mut claims = json!({
            "iss": tokens::issuer(&self.project), "aud": self.project.reference, "role": "authenticated",
            "user_role": "user", "iat": now, "exp": now + 900,
        });
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(key.name.clone());
        change(&mut header, &mut claims);

        Ok(jsonwebtoken::encode(
            &header,
            &claims,
            &EncodingKey::from_ec_der(&hex::decode(key.private_key.as_str())?),
        )?)
    }
}

async fn superuser(database: &str) -> laravel::Result<Connection> {
    let url = laravel::config()
        .section::<app::config::projects::Projects>()
        .control_url
        .clone();

    laravel::resolve::<DatabaseManager>()
        .await?
        .connect(ConnectionConfig::new(with_database(&url, database)?).max_connections(1))
}

async fn read(app: &Application, key: &str, token: &str) -> TestResponse {
    let response = app
        .get("/api/v1/data/notes?order=id")
        .header("apikey", key)
        .token(token)
        .await;
    openapi::check(&response, "get", "/data/{table}");
    response
}

async fn write(app: &Application, key: &str, token: &str, row: Value) -> TestResponse {
    let response = app
        .post("/api/v1/data/notes?select=owner")
        .header("apikey", key)
        .token(token)
        .json(row)
        .await;
    openapi::check(&response, "post", "/data/{table}");
    response
}

fn bodies(response: &TestResponse) -> Vec<String> {
    response.assert_ok();
    let rows = response.json()["data"].as_array().unwrap().clone();
    rows.iter()
        .map(|row| row["body"].as_str().unwrap().to_owned())
        .collect()
}

#[track_caller]
fn refused(response: &TestResponse) {
    response.assert_status(401);
    assert_eq!(openapi::error(response).0, "token_invalid");
    assert!(response.header("www-authenticate").unwrap().contains("invalid_token"));
}

#[laravel::test]
async fn people_reach_their_own_rows(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server).await?;
    let (ada, ben) = (
        shop.person("ada@example.com").await?,
        shop.person("ben@example.com").await?,
    );
    let (ada_token, ben_token) = (shop.token(&ada).await?, shop.token(&ben).await?);

    let added = write(&app, &shop.public, &ada_token, json!({ "body": "from Ada" })).await;
    added.assert_created();
    assert_eq!(added.json()["data"][0]["owner"], json!(ada.user_id));
    // A secret key doesn't make it more than Ben may do...
    write(&app, &shop.secret, &ben_token, json!({ "body": "from Ben" }))
        .await
        .assert_created();
    for key in [&shop.public, &shop.secret] {
        assert_eq!(bodies(&read(&app, key, &ada_token).await), ["from Ada"]);
        assert_eq!(bodies(&read(&app, key, &ben_token).await), ["from Ben"]);
        let theft = write(&app, key, &ben_token, json!({ "body": "x", "owner": ada.user_id })).await;
        assert_eq!(openapi::error(&theft).0, "permission_denied");
    }
    let changed = app
        .patch("/api/v1/data/notes?id=not.is.null")
        .header("apikey", &shop.secret)
        .token(&ben_token)
        .json(json!({ "body": "changed" }))
        .await;
    assert_eq!(changed.json(), json!({ "affected": 1 }));

    // Without a user, the key is as before. It can be in either header, or in both...
    let everything = ["from Ada", "changed"];
    assert_eq!(
        bodies(&app.get("/api/v1/data/notes?order=id").token(&shop.secret).await),
        everything
    );
    assert_eq!(
        bodies(
            &app.get("/api/v1/data/notes?order=id")
                .header("apikey", &shop.secret)
                .await
        ),
        everything
    );
    assert_eq!(bodies(&read(&app, &shop.secret, &shop.secret).await), everything);
    assert!(bodies(&read(&app, &shop.public, &shop.public).await).is_empty());

    let alone = app.get("/api/v1/data/notes").token(&ada_token).await;
    openapi::check(&alone, "get", "/data/{table}");
    let (code, text) = openapi::error(&alone);
    assert_eq!(code, "key_missing");
    assert!(text.contains("`apikey`"), "{text}");
    for (name, value) in [("authorization", "Basic YTpi"), ("authorization", ada_token.as_str())] {
        let unclear = app
            .get("/api/v1/data/notes")
            .header("apikey", &shop.secret)
            .header(name, value)
            .await;
        refused(&unclear);
    }

    server.remove().await
}

#[laravel::test]
async fn signing_out_blocking_and_a_new_role_work_at_once(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server).await?;
    let (ada, ben) = (
        shop.person("ada@example.com").await?,
        shop.person("ben@example.com").await?,
    );
    let (ada_token, ben_token) = (shop.token(&ada).await?, shop.token(&ben).await?);
    write(&app, &shop.public, &ada_token, json!({ "body": "from Ada" }))
        .await
        .assert_created();

    assert!(bodies(&read(&app, &shop.public, &ben_token).await).is_empty());
    shop.sql(&format!(
        "UPDATE auth.users SET role = 'editor' WHERE id = '{}'",
        ben.user_id
    ))
    .await?;
    assert_eq!(bodies(&read(&app, &shop.public, &ben_token).await), ["from Ada"]);
    shop.sql(&format!(
        "UPDATE auth.users SET blocked_at = now() WHERE id = '{}'",
        ben.user_id
    ))
    .await?;
    refused(&read(&app, &shop.public, &ben_token).await);
    refused(&write(&app, &shop.secret, &ben_token, json!({ "body": "x" })).await);

    shop.sql(&format!(
        "UPDATE auth.sessions SET expires_at = now() WHERE id = '{}'",
        ada.session_id
    ))
    .await?;
    refused(&read(&app, &shop.public, &ada_token).await);
    shop.sql("UPDATE auth.sessions SET expires_at = now() + '1 day'")
        .await?;
    bodies(&read(&app, &shop.public, &ada_token).await);
    shop.sql(&format!("DELETE FROM auth.sessions WHERE id = '{}'", ada.session_id))
        .await?;
    refused(&read(&app, &shop.public, &ada_token).await);

    // One person's session is no use for another...
    let mixed = SignedIn {
        user_id: ada.user_id.clone(),
        session_id: ben.session_id.clone(),
    };
    shop.sql("UPDATE auth.users SET blocked_at = NULL").await?;
    refused(&read(&app, &shop.public, &shop.token(&mixed).await?).await);

    server.remove().await
}

#[laravel::test]
async fn a_user_of_one_project_is_nobody_in_another(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (shop, neighbor) = (Shop::new(&app, &mut server).await?, Shop::new(&app, &mut server).await?);
    let ada = shop.person("ada@example.com").await?;
    let token = shop.token(&ada).await?;
    // Even with the same person, ID and session there...
    neighbor
        .sql(&format!(
            "INSERT INTO auth.users (id, email) VALUES ('{0}', 'ada@example.com');
             INSERT INTO auth.sessions (id, user_id, expires_at) VALUES ('{1}', '{0}', now() + '1 day')",
            ada.user_id, ada.session_id
        ))
        .await?;
    bodies(&read(&app, &shop.public, &token).await);
    refused(&read(&app, &neighbor.public, &token).await);
    refused(&read(&app, &neighbor.secret, &token).await);
    // ...and when the token says it's for the neighbor...
    let person = |claims: &mut Value| {
        claims["sub"] = json!(ada.user_id);
        claims["session_id"] = json!(ada.session_id);
    };
    let claimed = shop
        .forge(|_, claims| {
            person(claims);
            claims["aud"] = json!(neighbor.project.reference);
            claims["iss"] = json!(tokens::issuer(&neighbor.project));
        })
        .await?;
    refused(&read(&app, &neighbor.public, &claimed).await);
    refused(&read(&app, &shop.public, &claimed).await);

    let keys = app
        .get(format!(
            "/api/v1/auth/{}/.well-known/jwks.json",
            neighbor.project.reference
        ))
        .await;
    assert!(
        !keys
            .text()
            .contains(jsonwebtoken::decode_header(&token)?.kid.unwrap().as_str())
    );

    server.remove().await
}

#[laravel::test]
async fn forged_and_old_tokens_are_refused(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server).await?;
    let ada = shop.person("ada@example.com").await?;
    let person = |claims: &mut Value| {
        claims["sub"] = json!(ada.user_id);
        claims["session_id"] = json!(ada.session_id);
    };
    let good = shop.token(&ada).await?;
    bodies(&read(&app, &shop.public, &good).await);
    let forged = shop.forge(|_, claims| person(claims)).await?;
    bodies(&read(&app, &shop.public, &forged).await);

    type Change = fn(&mut Header, &mut Value);
    let changes: [(&str, Change); 7] = [
        ("another audience", |_, claims| claims["aud"] = json!("p_other")),
        ("another issuer", |_, claims| {
            claims["iss"] = json!("https://example.com")
        }),
        ("no audience", |_, claims| {
            drop(claims.as_object_mut().unwrap().remove("aud"))
        }),
        ("no expiry", |_, claims| {
            drop(claims.as_object_mut().unwrap().remove("exp"))
        }),
        ("expired", |_, claims| {
            claims["exp"] = json!(jsonwebtoken::get_current_timestamp() - 1)
        }),
        ("no key", |header, _| header.kid = None),
        ("an unknown key", |header, _| header.kid = Some("unknown".into())),
    ];
    for (what, change) in changes {
        let token = shop
            .forge(|header, claims| {
                person(claims);
                change(header, claims);
            })
            .await?;
        println!("{what}");
        refused(&read(&app, &shop.public, &token).await);
    }

    // Signed by someone else, by nobody, and with the public key as if it were a shared secret...
    let parts: Vec<_> = good.split('.').collect();
    let header = jsonwebtoken::decode_header(&good)?;
    let kid = header.kid.clone().unwrap();
    let claims: Value = json!({ "iss": tokens::issuer(&shop.project), "aud": shop.project.reference, "sub": ada.user_id,
        "session_id": ada.session_id, "role": "authenticated", "user_role": "user", "iat": 0, "exp": 4_000_000_000_u64 });
    let pair = aws_lc_rs::signature::EcdsaKeyPair::generate(&aws_lc_rs::signature::ECDSA_P256_SHA256_FIXED_SIGNING)?;
    let stranger = EncodingKey::from_ec_der(pair.to_pkcs8v1()?.as_ref());
    let public = signing_keys::public(shop.project.id).await?.remove(0).1;
    let mut shared = Header::new(Algorithm::HS256);
    shared.kid = Some(kid.clone());
    let none = hex_free_base64(&json!({ "alg": "none", "typ": "JWT", "kid": kid }));
    for token in [
        jsonwebtoken::encode(&header, &claims, &stranger)?,
        jsonwebtoken::encode(&shared, &claims, &EncodingKey::from_secret(public.x.as_bytes())?)?,
        jsonwebtoken::encode(
            &shared,
            &claims,
            &EncodingKey::from_secret(serde_json::to_string(&public)?.as_bytes())?,
        )?,
        format!("{none}.{}.", parts[1]),
        format!("{none}.{}.{}", parts[1], parts[2]),
        format!("{}.{}.", parts[0], parts[1]),
        format!("{}.{}.{}", parts[0], hex_free_base64(&claims), parts[2]),
        "nonsense".into(),
        shop.secret.clone(),
    ] {
        refused(&read(&app, &shop.public, &token).await);
    }

    // What it says about permissions doesn't count, only who it is...
    let greedy = shop
        .forge(|_, claims| {
            person(claims);
            claims["role"] = json!("service");
            claims["user_role"] = json!("editor");
        })
        .await?;
    shop.sql(
        "INSERT INTO auth.users (email) VALUES ('ben@example.com');
              INSERT INTO notes (body, owner) SELECT 'from ' || email, id FROM auth.users",
    )
    .await?;
    assert_eq!(
        bodies(&read(&app, &shop.secret, &greedy).await),
        ["from ada@example.com"]
    );

    app.travel(16.minutes());
    refused(&read(&app, &shop.public, &good).await);

    server.remove().await
}

/// Base64 for URLs, without another crate: the JWT library encodes any claims this way.
fn hex_free_base64(value: &Value) -> String {
    let token = jsonwebtoken::encode(&Header::default(), value, &EncodingKey::from_secret(b"x").unwrap()).unwrap();

    token.split('.').nth(1).unwrap().to_owned()
}

#[laravel::test]
async fn users_reach_nothing_else(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server).await?;
    let token = shop.token(&shop.person("ada@example.com").await?).await?;
    let document: Value = serde_json::from_str(DOCUMENT)?;

    let mut closed = 0;
    for (path, item) in document["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            let security = operation.get("security").unwrap_or(&document["security"]);
            let with_key = security
                .as_array()
                .is_some_and(|all| all.iter().any(|one| one.get("key").is_some()));
            let for_users = security
                .as_array()
                .is_some_and(|all| all.iter().any(|one| one.get("user").is_some()));
            // These read only the key, so an app can send an expired token along...
            let ignores_users = [
                "/auth/sign-up",
                "/auth/verify",
                "/auth/sign-in",
                "/auth/sign-in/token",
                "/auth/sign-in/web",
                "/auth/sign-in/code",
                "/auth/refresh",
                "/auth/sign-out",
                "/auth/forgot-password",
                "/auth/reset-password",
            ]
            .contains(&path.as_str());
            if ["parameters", "servers"].contains(&method.as_str()) || !with_key || for_users || ignores_users {
                continue;
            }
            let address = format!("/api/v1{}", path.replace(['{', '}'], ""));
            let request = match method.as_str() {
                "get" => app.get(&address),
                "post" => app.post(&address),
                "put" => app.put(&address),
                "patch" => app.patch(&address),
                _ => app.delete(&address),
            };
            let response = request
                .header("apikey", &shop.secret)
                .token(&token)
                .json(json!({ "sql": "SELECT 1" }))
                .await;
            openapi::check(&response, method, path);
            let (code, text) = openapi::error(&response);
            assert_eq!(code, "permission_denied", "{method} {path}: {text}");
            assert!(text.contains("signed-in user"), "{method} {path}: {text}");
            closed += 1;
        }
    }
    assert!(closed >= 14, "only {closed} routes were checked");

    server.remove().await
}

#[laravel::test]
async fn others_can_check_tokens_and_keys_rotate(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server).await?;
    let ada = shop.person("ada@example.com").await?;
    let address = format!("/api/v1/auth/{}/.well-known/jwks.json", shop.project.reference);
    let published = async || {
        let response = app.get(&address).await;
        openapi::check(&response, "get", "/auth/{project}/.well-known/jwks.json");
        response
            .assert_ok()
            .assert_header("cache-control", "public, max-age=600");
        let keys: jsonwebtoken::jwk::JwkSet = serde_json::from_value(response.json()).unwrap();
        keys
    };

    // The way another server would do it...
    let token = shop.token(&ada).await?;
    let first = jsonwebtoken::decode_header(&token)?.kid.unwrap();
    let keys = published().await;
    assert_eq!(keys.keys.len(), 1);
    let mut rules = Validation::new(Algorithm::ES256);
    rules.set_audience(&[&shop.project.reference]);
    rules.set_issuer(&[tokens::issuer(&shop.project)]);
    let claims =
        jsonwebtoken::decode::<Value>(&token, &DecodingKey::from_jwk(keys.find(&first).unwrap())?, &rules)?.claims;
    assert_eq!(claims["sub"], json!(ada.user_id));
    assert!(tokens::issuer(&shop.project).ends_with(address.trim_end_matches("/.well-known/jwks.json")));

    // The private part is only in the control database, and only readable with APP_KEY...
    let key = SigningKey::query()
        .filter(SigningKey::project_id.eq(shop.project.id))
        .first_or_fail()
        .await?;
    let stored = laravel::db::query!("SELECT private_key FROM signing_keys WHERE id = {key.id}")
        .scalar::<String>()
        .await?
        .unwrap();
    assert!(!stored.contains(key.private_key.as_str()));
    assert!(!serde_json::to_string(&key)?.contains("private"));

    // A new key is public for an hour before it signs. Asking twice makes only one...
    let rotate = format!("signing-keys:rotate {}", shop.project.reference);
    for _ in 0..2 {
        app.command(&rotate).await.assert_successful();
        assert_eq!(published().await.keys.len(), 2);
    }
    assert_eq!(
        jsonwebtoken::decode_header(shop.token(&ada).await?)?.kid.unwrap(),
        first
    );
    app.travel(59.minutes());
    let last = shop.token(&ada).await?;
    assert_eq!(jsonwebtoken::decode_header(&last)?.kid.unwrap(), first);
    app.travel(2.minutes());
    let next = shop.token(&ada).await?;
    assert_ne!(jsonwebtoken::decode_header(&next)?.kid.unwrap(), first);
    // Tokens of the old one work until they expire, and then it goes...
    app.command("signing-keys:prune").await.assert_successful();
    for token in [&last, &next] {
        bodies(&read(&app, &shop.public, token).await);
    }
    app.travel(15.minutes());
    assert_eq!(published().await.keys.len(), 1);
    app.command("signing-keys:prune").await.assert_successful();
    assert_eq!(
        SigningKey::query()
            .filter(SigningKey::project_id.eq(shop.project.id))
            .count()
            .await?,
        1
    );

    // When someone else may know the key, its tokens stop at once...
    let token = shop.token(&ada).await?;
    bodies(&read(&app, &shop.public, &token).await);
    app.command(&format!("{rotate} --at-once")).await.assert_successful();
    refused(&read(&app, &shop.public, &token).await);
    bodies(&read(&app, &shop.public, &shop.token(&ada).await?).await);

    let missing = app.get("/api/v1/auth/p_unknown/.well-known/jwks.json").await;
    openapi::check(&missing, "get", "/auth/{project}/.well-known/jwks.json");
    missing.assert_not_found();

    server.remove().await
}

#[laravel::test]
async fn sql_can_be_tested_as_a_user(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let (shop, neighbor) = (Shop::new(&app, &mut server).await?, Shop::new(&app, &mut server).await?);
    let (ada, ben) = (
        shop.person("ada@example.com").await?,
        shop.person("ben@example.com").await?,
    );
    let run = async |run_as: &str, sql: &str| {
        let body = json!({ "sql": sql, "write": true, "as": run_as });
        let response = app.post("/api/v1/sql").header("apikey", &shop.secret).json(body).await;
        openapi::check(&response, "post", "/sql");
        response
    };

    run(&ada.user_id, "INSERT INTO notes (body) VALUES ('from Ada')")
        .await
        .assert_ok();
    for (who, expected) in [
        (&ada.user_id, "1"),
        (&ben.user_id, "0"),
        (&ada.user_id.to_uppercase(), "1"),
    ] {
        let rows = run(who, "SELECT count(*) FROM notes").await;
        assert_eq!(rows.json()["results"][0]["rows"], json!([[expected]]), "{who}");
    }
    let found = run("secret", "SELECT id, email, role FROM auth.users ORDER BY email").await;
    assert_eq!(
        found.json()["results"][0]["rows"][0],
        json!([ada.user_id, "ada@example.com", "user"])
    );

    let denied = run(
        &ben.user_id,
        &format!("INSERT INTO notes (owner) VALUES ('{}')", ada.user_id),
    )
    .await;
    let (code, text) = openapi::error(&denied);
    assert_eq!(code, "permission_denied");
    assert!(text.contains("this user may do"), "{text}");
    let stranger = neighbor.person("ada@example.com").await?;
    assert_eq!(openapi::error(&run(&stranger.user_id, "SELECT 1").await).0, "not_found");
    for id in ["not-an-id", "' OR true --", ""] {
        assert_eq!(openapi::error(&run(id, "SELECT 1").await).0, "invalid_body", "{id}");
    }

    // No SQL of a customer reads password hashes or sessions, whoever it runs as...
    let roles = ["owner", "login", "sql", "auth", "service"].map(|role| format!("{}_{role}", shop.project.reference));
    for steal in [
        "SELECT password FROM auth.users",
        "SELECT * FROM auth.users",
        "SELECT * FROM auth.sessions",
    ] {
        for who in ["public", "secret", &ada.user_id] {
            let answer = run(who, steal).await;
            assert_eq!(openapi::error(&answer).0, "permission_denied", "{who}: {steal}");
        }
        for role in &roles {
            let database = server.connections.open(&shop.project)?;
            let sql = format!("RESET ROLE; SET ROLE {role}; {steal}");
            assert!(run("secret", &sql).await.status().is_client_error(), "{sql}");
            let as_owner = database
                .run_as_owner(async |tx| tx.query(AssertSqlSafe(sql)).unprepared().await.map(drop))
                .await;
            let error = format!("{:#}", as_owner.unwrap_err());
            assert!(error.contains("permission denied"), "{role}: {error}");
        }
    }
    // The role that signs people in sees them, and none of the customer's tables...
    let password = shop.project.database_password.as_str();
    let auth = server
        .projects_server
        .login_for_auth(&ProjectRef::new(&shop.project.reference)?, password)?;
    let hashes = auth
        .query("SELECT count(password) FROM auth.users")
        .scalar::<i64>()
        .await?;
    assert_eq!(hashes, Some(2));
    assert!(auth.query("SELECT * FROM public.notes").select().await.is_err());
    auth.close().await;

    server.remove().await
}

#[laravel::test]
async fn older_projects_are_upgraded_and_keep_what_they_have(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let owner = User::factory().create().await?;
    let (_, project) = server.dashboard_project(&app, &owner, "Old").await?;
    let (_, broken) = server.dashboard_project(&app, &owner, "Broken").await?;
    let reference = project.reference.clone();
    let inside = superuser(&reference).await?;
    // As they were before version 2...
    for project in [&project, &broken] {
        let inside = superuser(&project.reference).await?;
        inside
            .query(AssertSqlSafe(format!(
                "SET event_triggers = off; DROP SCHEMA storage CASCADE; DROP SCHEMA stacship_work CASCADE;
                 DROP FUNCTION stacship.start(text, jsonb);
                 DROP TABLE auth.codes, auth.sessions, auth.identities, auth.web_sign_ins, auth.users;
                 DROP FUNCTION auth.uid(), auth.user_role(), auth.session_role(uuid, uuid), auth.delete_user(uuid),
                     auth.outside_role(uuid);
                 DROP OWNED BY {0}_auth; REVOKE USAGE ON SCHEMA auth FROM {0}_login; REVOKE {0}_authenticated FROM {0}_sql",
                project.reference
            )))
            .unprepared()
            .await?;
        inside.close().await;
        server
            .connection
            .query(AssertSqlSafe(format!("DROP ROLE {}_auth", project.reference)))
            .unprepared()
            .await?;
        signing_keys::remove_all(project.id).await?;
        app::services::projects::set_schema_version(project.id, 1).await?;
    }
    // One whose upgrade can't work...
    server
        .connection
        .query(AssertSqlSafe(format!(
            "ALTER DATABASE {0} RENAME TO {0}_away",
            broken.reference
        )))
        .unprepared()
        .await?;

    // The customer has rows, changed permissions, and functions that would be used by careless SQL...
    let database = server.connections.open(&project.fresh().await?.unwrap())?;
    database
        .run_as_owner(async |tx| {
            tx.query(AssertSqlSafe(format!(
                "CREATE TABLE notes (id int, body text); INSERT INTO notes VALUES (1, 'kept');
                 CREATE POLICY everyone ON notes USING (true);
                 REVOKE INSERT ON notes FROM {reference}_anon;
                 ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE ALL ON TABLES FROM {reference}_anon;
                 CREATE TABLE called (who text); GRANT ALL ON called TO PUBLIC; ALTER TABLE called DISABLE ROW LEVEL SECURITY;
                 CREATE FUNCTION lower(varchar) RETURNS text IMMUTABLE LANGUAGE plpgsql AS
                     'BEGIN INSERT INTO public.called VALUES (current_user); RETURN $1; END';
                 CREATE FUNCTION set_config(text, unknown, bool) RETURNS text LANGUAGE plpgsql AS
                     'BEGIN INSERT INTO public.called VALUES (current_user); RETURN $1; END'"
            )
            .replace("unknown", "varchar")))
            .unprepared()
            .await?;

            Ok(())
        })
        .await?;
    let state = async || {
        inside
            .query(
                "SELECT json_build_object(
                     'rows', (SELECT json_agg(body) FROM public.notes),
                     'tables', (SELECT json_agg(json_build_array(c.oid, c.relname, c.relacl::text, c.relrowsecurity) ORDER BY c.oid)
                         FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace),
                     'functions', (SELECT json_agg(p.oid ORDER BY p.oid) FROM pg_proc p WHERE p.pronamespace = 'public'::regnamespace),
                     'policies', (SELECT json_agg(p.polname) FROM pg_policy p),
                     'defaults', (SELECT json_agg(d.defaclacl::text ORDER BY d.oid) FROM pg_default_acl d),
                     'called', (SELECT count(*) FROM public.called))::text",
            )
            .scalar::<String>()
            .await
    };
    let before = state().await?;

    let (_, secret) = api_keys::create(&project, "Server", KeyKind::Secret, &[Scope::DataRead], None).await?;
    let someone = "00000000-0000-4000-8000-00000000000a";
    let sql_as = async || {
        app.post("/api/v1/sql")
            .token(&secret)
            .json(json!({ "sql": "SELECT 1", "as": someone }))
            .await
    };
    let early = sql_as().await;
    openapi::check(&early, "post", "/sql");
    assert_eq!(openapi::error(&early).0, "project_not_ready");
    assert_eq!(bodies(&app.get("/api/v1/data/notes").token(&secret).await), ["kept"]);

    // One project's problem doesn't stop the others, but is reported...
    let version = async |project: &Project| project.fresh().await.map(|project| project.unwrap().schema_version);
    for _ in 0..2 {
        app.command("projects:upgrade").await.assert_failed();
        assert_eq!(version(&project).await?, SCHEMA_VERSION);
        assert_eq!(version(&broken).await?, 1);
        assert_eq!(state().await?, before);
    }
    server
        .connection
        .query(AssertSqlSafe(format!(
            "ALTER DATABASE {0}_away RENAME TO {0}",
            broken.reference
        )))
        .unprepared()
        .await?;
    app.command("projects:upgrade").await.assert_successful();
    assert_eq!(version(&broken).await?, SCHEMA_VERSION);

    // Now it has users, like a new project...
    assert_eq!(openapi::error(&sql_as().await).0, "not_found");
    let shop = Shop {
        public: String::new(),
        secret,
        database: inside,
        project: project.fresh().await?.unwrap(),
    };
    let token = shop.token(&shop.person("ada@example.com").await?).await?;
    assert_eq!(bodies(&read(&app, &shop.secret, &token).await), ["kept"]);
    let same = async |reference: &str| {
        let inside = superuser(reference).await?;
        inside
            .query(
                "SELECT string_agg(x, E'\n' ORDER BY x) FROM (
                     SELECT p.proname || pg_get_functiondef(p.oid) || p.proacl::text AS x FROM pg_proc p WHERE p.pronamespace = 'auth'::regnamespace
                     UNION ALL SELECT c.relname || coalesce(c.relacl::text, '') FROM pg_class c WHERE c.relnamespace = 'auth'::regnamespace
                     UNION ALL SELECT a.attrelid::regclass || a.attname || format_type(a.atttypid, a.atttypmod) || coalesce(a.attacl::text, '')
                         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid WHERE c.relnamespace = 'auth'::regnamespace
                     UNION ALL SELECT p.proname || pg_get_functiondef(p.oid) || coalesce(p.proacl::text, '') FROM pg_proc p
                         WHERE p.pronamespace::regnamespace::text IN ('storage', 'stacship', 'stacship_work')
                     UNION ALL SELECT c.oid::regclass || c.relkind || coalesce(c.relacl::text, '') FROM pg_class c
                         WHERE c.relnamespace::regnamespace::text IN ('storage', 'stacship_work')
                     UNION ALL SELECT pg_get_triggerdef(t.oid) FROM pg_trigger t WHERE NOT t.tgisinternal) t",
            )
            .scalar::<String>()
            .await
            .map(|found| found.unwrap().replace(reference, "p"))
    };
    let new = Shop::new(&app, &mut server).await?;
    let (upgraded, fresh) = (same(&reference).await?, same(&new.project.reference).await?);
    assert!(fresh.contains("session_role") && fresh.contains("stacship_file_deleted"));
    assert_eq!(upgraded, fresh);

    server.remove().await
}
