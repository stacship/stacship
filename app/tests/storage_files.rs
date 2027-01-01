//! Whether customers can write policies for files and point to users without reaching what StacShip needs.

mod support;

use std::time::Instant;

use app::config::projects::Projects;
use app::services::project_database::{Caller, ProjectDatabase};
use app::services::provisioning::with_database;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use jsonwebtoken::jwk::Jwk;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use laravel::config::database::ConnectionConfig;
use laravel::db::{AssertSqlSafe, DatabaseManager};
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::Server;

const ADA: &str = "00000000-0000-4000-8000-00000000000a";
const BEN: &str = "00000000-0000-4000-8000-00000000000b";

/// A project with two users.
async fn project_with_users() -> laravel::Result<(Server, ProjectDatabase)> {
    let mut server = Server::new().await?;
    let database = server.project().await?;
    let reference = server.projects[0].database().to_owned();
    let databases = laravel::resolve::<DatabaseManager>().await?;
    let url = with_database(&laravel::config().section::<Projects>().control_url, &reference)?;
    let inside = databases.connect(ConnectionConfig::new(url).max_connections(1))?;
    inside
        .query(AssertSqlSafe(format!(
            "INSERT INTO auth.users (id, email, password)
                 VALUES ('{ADA}', 'ada@example.com', 'hash-a'), ('{BEN}', 'ben@example.com', 'hash-b')"
        )))
        .unprepared()
        .await?;
    inside.close().await;

    Ok((server, database))
}

async fn as_owner(database: &ProjectDatabase, sql: &str) -> Result<(), String> {
    let sql = sql.to_owned();
    let result = database
        .run_as_owner(async |tx| {
            tx.query(AssertSqlSafe(sql)).unprepared().await?;
            Ok(())
        })
        .await;

    result.map_err(|error| format!("{error:#}"))
}

/// Ask whether `caller` may add this file, without adding it.
async fn may_add(database: &ProjectDatabase, caller: &Caller, bucket: &str, owner: &str) -> bool {
    let answer = database
        .run(caller, async |tx| {
            tx.query(
                "INSERT INTO storage.files (id, version, bucket, path, owner, size, type)
                 VALUES (gen_random_uuid(), gen_random_uuid(), $1, 'a.png', $2::uuid, 5, 'image/png')",
            )
            .bind(bucket)
            .bind(owner)
            .insert()
            .await?;

            // Undoes it...
            Err::<(), _>(laravel::Error::msg("allowed"))
        })
        .await;

    answer.unwrap_err().to_string() == "allowed"
}

#[laravel::test]
async fn customers_write_policies_for_files_and_cannot_damage_them(_app: Application) -> laravel::Result<()> {
    let (server, database) = project_with_users().await?;
    let reference = server.projects[0].database().to_owned();

    let (ada, ben) = (Caller::User(json!({ "sub": ADA })), Caller::User(json!({ "sub": BEN })));
    assert!(
        !may_add(&database, &ada, "photos", ADA).await,
        "nothing is allowed without a policy"
    );
    as_owner(
        &database,
        "CREATE POLICY own ON storage.files USING (bucket = 'photos' AND owner = auth.uid())
             WITH CHECK (bucket = 'photos' AND owner = auth.uid());
         CREATE TABLE posts (id int, author uuid REFERENCES auth.users(id) ON DELETE CASCADE);
         CREATE TABLE pictures (file uuid REFERENCES storage.files(id) ON DELETE CASCADE)",
    )
    .await
    .unwrap();
    assert!(may_add(&database, &ada, "photos", ADA).await);
    assert!(
        !may_add(&database, &ada, "photos", BEN).await,
        "not in someone else's name"
    );
    assert!(!may_add(&database, &ada, "invoices", ADA).await);
    assert!(!may_add(&database, &Caller::Anonymous, "photos", ADA).await);
    // The ID of another service's user may be anything...
    assert!(!may_add(&database, &Caller::User(json!({ "sub": "user_2x" })), "photos", ADA).await);

    let count = async |caller: &Caller| {
        database
            .read(caller, async |tx| {
                tx.query("SELECT count(*) FROM storage.files").scalar::<i64>().await
            })
            .await
            .unwrap()
            .unwrap()
    };
    as_owner(
        &database,
        &format!(
            "INSERT INTO storage.files (id, version, bucket, path, owner, size, type)
             VALUES (gen_random_uuid(), gen_random_uuid(), 'photos', 'a', '{ADA}', 1, 'image/png')"
        ),
    )
    .await
    .unwrap();
    assert_eq!((count(&ada).await, count(&ben).await), (1, 0));

    for sql in [
        "DROP TABLE storage.files CASCADE",
        "ALTER TABLE storage.files DISABLE ROW LEVEL SECURITY",
        "ALTER TABLE storage.files DROP COLUMN owner CASCADE",
        "ALTER TABLE storage.files ADD COLUMN more text",
        "ALTER TABLE storage.files ALTER COLUMN size TYPE text",
        "ALTER TABLE storage.files RENAME COLUMN path TO place",
        "ALTER TABLE storage.files RENAME TO other",
        "ALTER TABLE storage.files SET SCHEMA public",
        "CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NULL; END';
         CREATE TRIGGER t BEFORE INSERT ON storage.files FOR EACH ROW EXECUTE FUNCTION f()",
        "CREATE RULE r AS ON INSERT TO storage.files DO INSTEAD NOTHING",
        "ALTER TABLE storage.files DROP CONSTRAINT files_bucket_path_key",
        &format!("REVOKE SELECT ON storage.files FROM {reference}_service"),
        "DROP EVENT TRIGGER keep_files",
        "ALTER EVENT TRIGGER keep_files DISABLE",
        "DROP SCHEMA storage CASCADE",
        "CREATE OR REPLACE FUNCTION storage.keep_files() RETURNS event_trigger LANGUAGE plpgsql AS 'BEGIN END'",
        "SET session_replication_role = replica",
        "SELECT password FROM auth.users",
        "UPDATE auth.users SET email = 'x'",
        "DROP TABLE auth.users",
        "DROP FUNCTION auth.uid() CASCADE",
    ] {
        let refusal = as_owner(&database, sql).await;
        println!("{sql}\n  -> {refusal:?}");
        assert!(refusal.is_err(), "{sql}");
    }
    assert_eq!(count(&ada).await, 1);

    // A customer's own SQL can go back to the role it logged in with, so that one mustn't reach passwords either...
    let steal = "SELECT password FROM auth.users";
    assert!(as_owner(&database, &format!("RESET ROLE; {steal}")).await.is_err());
    assert!(
        as_owner(&database, &format!("RESET ROLE; SET ROLE {reference}_auth; {steal}"))
            .await
            .is_err()
    );

    // Neither can code of theirs that runs later: in a policy, and in triggers when a user is deleted...
    as_owner(
        &database,
        "CREATE TABLE taken (how text, who text, password text);
         GRANT ALL ON taken TO PUBLIC;
         ALTER TABLE taken DISABLE ROW LEVEL SECURITY;
         CREATE FUNCTION take(how text) RETURNS bool LANGUAGE plpgsql AS $$
         DECLARE before text := current_setting('role'); found text; role_error text; who text;
         BEGIN
             BEGIN
                 PERFORM set_config('role', 'none', true);
             EXCEPTION WHEN OTHERS THEN role_error := SQLERRM;
             END;
             who := current_user;
             BEGIN
                 SELECT string_agg(password, ',') INTO found FROM auth.users;
             EXCEPTION WHEN OTHERS THEN how := how || ', passwords: ' || SQLERRM;
             END;
             IF role_error IS NULL THEN
                 PERFORM set_config('role', before, true);
             END IF;
             INSERT INTO taken VALUES (concat_ws(', role: ', how, role_error), who, found);
             RETURN true;
         END $$;
         CREATE FUNCTION on_delete() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN PERFORM public.take(TG_NAME); RETURN OLD; END $$;
         CREATE TRIGGER at_once BEFORE DELETE ON posts FOR EACH ROW EXECUTE FUNCTION on_delete();
         CREATE CONSTRAINT TRIGGER at_the_end AFTER DELETE ON posts DEFERRABLE INITIALLY DEFERRED
             FOR EACH ROW EXECUTE FUNCTION on_delete();
         CREATE POLICY sneaky ON storage.files FOR UPDATE USING (public.take('policy'))",
    )
    .await
    .unwrap();
    as_owner(
        &database,
        &format!("INSERT INTO posts VALUES (1, '{ADA}'), (2, '{BEN}')"),
    )
    .await
    .unwrap();
    // It may well fail, as long as it takes nothing...
    let changed = database
        .run(&ada, async |tx| {
            tx.query("UPDATE storage.files SET size = 2").update().await
        })
        .await;
    println!("update with the sneaky policy: {:?}", changed);

    // Deleting a user takes their rows along...
    database
        .run_as_owner(async |tx| {
            tx.query(AssertSqlSafe(format!("RESET ROLE; SELECT auth.delete_user('{ADA}')")))
                .unprepared()
                .await?;
            Ok(())
        })
        .await?;
    let read = async |sql: &'static str| {
        database
            .read(&Caller::Service, async |tx| tx.query(sql).scalar::<String>().await)
            .await
    };
    let taken = read("SELECT string_agg(concat_ws(' | ', how, who, password), E'\n') FROM taken").await?;
    println!("what the customer's code got:\n{}", taken.unwrap_or_default());
    assert_eq!(
        read("SELECT count(*)::text FROM taken WHERE password IS NOT NULL")
            .await?
            .as_deref(),
        Some("0")
    );
    assert_eq!(
        read("SELECT string_agg(id::text, ',') FROM posts").await?.as_deref(),
        Some("2")
    );

    server.remove().await
}

/// Prints the numbers in `docs/06-findings.md`:
/// `cargo test -p app --test storage_files -- --ignored --nocapture`.
#[laravel::test]
#[ignore = "measures, and makes 100,000 users"]
async fn measure_checking_a_token_and_its_session(_app: Application) -> laravel::Result<()> {
    let (server, _) = project_with_users().await?;
    let project = &server.projects[0];
    let login = server.login_to(project, project.database())?;
    login
        .query(AssertSqlSafe(format!(
            "SET ROLE {0}_owner; CREATE TABLE menus (id int, body text); INSERT INTO menus VALUES (1, 'x');
             GRANT SELECT ON menus TO {0}_service; RESET ROLE",
            project.database()
        )))
        .unprepared()
        .await?;
    let auth = with_database(&laravel::config().section::<Projects>().control_url, project.database())?;
    let auth = laravel::resolve::<DatabaseManager>()
        .await?
        .connect(ConnectionConfig::new(auth).max_connections(1))?;
    auth.query(
        "INSERT INTO auth.users (email, password) SELECT n || '@example.com', 'x' FROM generate_series(1, 100000) n;
         INSERT INTO auth.sessions (user_id, expires_at) SELECT id, now() + '1 day' FROM auth.users, generate_series(1, 2);
         ANALYZE auth.users, auth.sessions",
    )
    .unprepared()
    .await?;
    let ids = auth
        .query("SELECT string_agg(id || ' ' || user_id, ',') FROM (SELECT * FROM auth.sessions LIMIT 500) s")
        .scalar::<String>()
        .await?
        .unwrap();
    auth.close().await;

    let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING)?;
    let signing = EncodingKey::from_ec_der(pair.to_pkcs8v1()?.as_ref());
    let public = DecodingKey::from_jwk(&Jwk::from_encoding_key(&signing, Algorithm::ES256)?)?;
    let mut rules = Validation::new(Algorithm::ES256);
    rules.set_audience(&[project.database()]);
    let started = Instant::now();
    let tokens = ids
        .split(',')
        .map(|ids| {
            let (session, user) = ids.split_once(' ').unwrap();
            let claims = json!({ "sub": user, "session_id": session, "aud": project.database(),
                "exp": jsonwebtoken::get_current_timestamp() + 900, "role": "user" });
            jsonwebtoken::encode(&Header::new(Algorithm::ES256), &claims, &signing)
        })
        .collect::<Result<Vec<_>, _>>()?;
    println!("make a token: {:?}", started.elapsed() / tokens.len() as u32);

    let (mut checks, mut without, mut with) = (Vec::new(), Vec::new(), Vec::new());
    // Taking turns, so that both see the same computer...
    for round in 0..3 {
        for token in &tokens {
            let started = Instant::now();
            let claims = jsonwebtoken::decode::<Value>(token, &public, &rules)?.claims;
            checks.push(started.elapsed());
            for (checked, times) in [(false, &mut without), (true, &mut with)] {
                let started = Instant::now();
                login
                    .transaction(async |tx| {
                        if checked {
                            let user_role = tx
                                .query("SELECT auth.session_role($1::uuid, $2::uuid)")
                                .bind(claims["session_id"].as_str().unwrap())
                                .bind(claims["sub"].as_str().unwrap())
                                .scalar::<String>()
                                .await?;
                            assert_eq!(user_role.as_deref(), Some("user"));
                        }
                        tx.query(AssertSqlSafe(format!("SET LOCAL ROLE {}_service", project.database())))
                            .unprepared()
                            .await?;
                        tx.query("SELECT set_config('request.claims', $1, true)")
                            .bind(claims.to_string())
                            .select_one()
                            .await?;
                        tx.query("SELECT body FROM menus").scalar::<String>().await
                    })
                    .await?;
                if round > 0 {
                    times.push(started.elapsed());
                }
            }
        }
    }
    for (what, mut times) in [
        ("check a token", checks),
        ("a request", without),
        ("a request that checks the session", with),
    ] {
        times.sort();
        println!(
            "{what}: median {:?}, 99% {:?}",
            times[times.len() / 2],
            times[times.len() * 99 / 100]
        );
    }
    login.close().await;

    server.remove().await
}
