//! Creates and removes the Postgres database and roles behind a customer project.

use std::future;
use std::sync::Arc;

use laravel::config::Section;
use laravel::config::database::ConnectionConfig;
use laravel::container::{Inject, singleton};
use laravel::db::{AssertSqlSafe, Connection, DatabaseManager};
use laravel::time::ToSpan;

use super::data_api::quote;
use super::project_database::{self, Caller};
use crate::config::projects::Projects;

/// How many connections one project may hold, so it can't use up the server's.
pub const CONNECTION_LIMIT: u32 = 10;

/// What Postgres does for the connections of a project. Its SQL can't change the first three.
///
/// Files for sorting don't count as a database's size. What `RAISE` says would otherwise fill the server's log, where
/// customers' data has no place either. And a query that uses several processors takes them from the others.
const LOGIN_SETTINGS: [&str; 4] = [
    "temp_file_limit = '1GB'",
    "log_min_messages = fatal",
    "log_min_error_statement = panic",
    "max_parallel_workers_per_gather = 0",
];

/// What a new project's database contains. `projects:upgrade` brings older projects to it.
///
/// 1: permissions, policies for new tables and views, and `auth.user_id()`. 2: end users and their sessions. 3: what
/// signing up and in needs. 4: signing in with Google, Apple and other services. 5: files. 6: changes that start something.
/// 7: nobody writes to Postgres's log directly, and `LOGIN_SETTINGS`.
pub const SCHEMA_VERSION: i32 = 7;

/// The name a project's database and roles share, such as `p_k3x9`.
///
/// It goes into SQL that can't use bound values, so only safe characters are accepted.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProjectRef(String);

impl ProjectRef {
    pub fn new(reference: &str) -> laravel::Result<Self> {
        let valid = (3..=40).contains(&reference.len())
            && reference.starts_with("p_")
            && reference
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');

        if valid {
            Ok(Self(reference.into()))
        } else {
            Err(laravel::Error::msg(format!(
                "`{reference}` is not a valid project reference"
            )))
        }
    }

    pub fn database(&self) -> &str {
        &self.0
    }

    /// Owns the project's tables and runs its migrations. Nobody logs in as it.
    pub fn owner(&self) -> String {
        format!("{}_owner", self.0)
    }

    /// Logs in for requests and deploys. It has no permissions until it switches to one of the others.
    pub fn login(&self) -> String {
        format!("{}_login", self.0)
    }

    /// Logs in for SQL that isn't checked by a person. It can switch to every role that requests have, but not to the
    /// owner, so whatever the SQL does, it can't change tables or policies.
    pub fn sql_login(&self) -> String {
        format!("{}_sql", self.0)
    }

    /// Logs in for signing up and in. The only one that can read password hashes, so it must never run anything that a
    /// customer wrote. The others can't switch to it.
    pub fn auth_login(&self) -> String {
        format!("{}_auth", self.0)
    }

    pub fn anon(&self) -> String {
        format!("{}_anon", self.0)
    }

    pub fn authenticated(&self) -> String {
        format!("{}_authenticated", self.0)
    }

    /// Skips row-level security.
    pub fn service(&self) -> String {
        format!("{}_service", self.0)
    }
}

/// The Postgres server that customer projects live on.
///
/// This is the only code that uses its superuser, together with `project_copies`. Once a project has been handed over it
/// only does so to upgrade, restore or remove it, and never runs a customer's SQL. Every step can be repeated after a failure.
pub struct ProjectServer {
    databases: Arc<DatabaseManager>,
    url: String,
    control_database: String,
}

#[singleton]
async fn project_server(
    config: Section<Projects>,
    databases: Inject<DatabaseManager>,
) -> laravel::Result<ProjectServer> {
    let url = config.server_url.as_ref().unwrap_or(&config.control_url);

    ProjectServer::new(databases.into(), url, &config.control_url)
}

impl ProjectServer {
    /// `url` is the address of a superuser, and `control_url` that of StacShip's own database.
    pub fn new(databases: Arc<DatabaseManager>, url: &str, control_url: &str) -> laravel::Result<Self> {
        Ok(Self {
            databases,
            url: with_database(url, "postgres")?,
            control_database: database_of(control_url)?.into(),
        })
    }

    /// Create the project's roles. Only those that log in have a password, and Postgres only gets its hash.
    pub async fn create_roles(&self, project: &ProjectRef, password: &str) -> laravel::Result<()> {
        let Names {
            owner,
            login,
            sql_login,
            auth_login,
            anon,
            authenticated,
            service,
            ..
        } = Names::of(project);
        let hash = postgres_protocol::password::scram_sha_256(password.as_bytes());
        let server = self.admin("postgres")?;
        self.close_to_projects(&server).await?;
        let may_log_in = format!("LOGIN NOINHERIT CONNECTION LIMIT {CONNECTION_LIMIT} PASSWORD '{hash}'");

        for (role, options) in [
            (&owner, "NOLOGIN".to_owned()),
            (&anon, "NOLOGIN".to_owned()),
            (&authenticated, "NOLOGIN".to_owned()),
            (&service, "NOLOGIN BYPASSRLS".to_owned()),
            (&login, may_log_in.clone()),
            (&sql_login, may_log_in.clone()),
            (&auth_login, may_log_in),
        ] {
            let exists = server
                .query("SELECT EXISTS (SELECT FROM pg_roles WHERE rolname = $1)")
                .bind(role.trim_matches('"'))
                .scalar::<bool>()
                .await?
                .unwrap_or(false);
            let verb = if exists { "ALTER" } else { "CREATE" };
            run(&server, format!("{verb} ROLE {role} WITH {options}")).await?;
        }
        for role in [&login, &sql_login, &auth_login] {
            for setting in LOGIN_SETTINGS {
                run(&server, format!("ALTER ROLE {role} SET {setting}")).await?;
            }
        }
        run(
            &server,
            format!(
                "GRANT {owner}, {anon}, {authenticated}, {service} TO {login};
                 GRANT {anon}, {authenticated}, {service} TO {sql_login}"
            ),
        )
        .await?;
        server.close().await;

        Ok(())
    }

    /// Create the project's empty database, which only its login roles may connect to.
    pub async fn create_database(&self, project: &ProjectRef) -> laravel::Result<()> {
        let Names { database, owner, .. } = Names::of(project);
        let server = self.admin("postgres")?;

        let exists = server
            .query("SELECT EXISTS (SELECT FROM pg_database WHERE datname = $1)")
            .bind(project.database())
            .scalar::<bool>()
            .await?
            .unwrap_or(false);
        if !exists {
            run(&server, format!("CREATE DATABASE {database} OWNER {owner}")).await?;
        }
        server.close().await;

        self.let_logins_connect(project).await
    }

    /// Let the project's login roles, and nobody else, connect to its database. Fails when there is none.
    pub async fn let_logins_connect(&self, project: &ProjectRef) -> laravel::Result<()> {
        let Names {
            database,
            login,
            sql_login,
            auth_login,
            ..
        } = Names::of(project);
        let server = self.admin("postgres")?;
        run(
            &server,
            format!(
                "REVOKE ALL ON DATABASE {database} FROM PUBLIC;
                 GRANT CONNECT ON DATABASE {database} TO {login}, {sql_login}, {auth_login}"
            ),
        )
        .await?;
        server.close().await;

        Ok(())
    }

    /// Bring the project's database from one version of the schema to another, or leave it as it was.
    ///
    /// The database can already hold a customer's own tables and functions, so nothing here depends on them.
    pub async fn change_schema(&self, project: &ProjectRef, from: i32, to: i32) -> laravel::Result<()> {
        self.change_schema_in(project.database(), project, from, to).await
    }

    /// Like [`change_schema`](Self::change_schema), for another database of the project.
    pub(super) async fn change_schema_in(
        &self,
        database: &str,
        project: &ProjectRef,
        from: i32,
        to: i32,
    ) -> laravel::Result<()> {
        let names = Names::of(project);
        // Names in our SQL never lead to a customer's function, and theirs can't run with these permissions...
        let mut sql = "SELECT pg_catalog.set_config('search_path', '', true), \
                           pg_catalog.set_config('event_triggers', 'off', true), \
                           pg_catalog.set_config('lock_timeout', '5s', true);"
            .to_owned();
        for (version, part) in [
            (1, first_schema(&names)),
            (2, users_schema(&names)),
            (3, sign_in_schema(&names)),
            (4, providers_schema(&names)),
            (5, files_schema(&names)),
            (6, changes_schema(&names)),
            (7, CLOSED_FUNCTIONS.to_owned()),
        ] {
            if (from + 1..=to).contains(&version) {
                sql.push_str(&part);
            }
        }
        let inside = self.admin(database)?;
        run(&inside, sql).await?;
        inside.close().await;

        Ok(())
    }

    /// Check that the project can be used the way requests will use it.
    pub async fn check(&self, project: &ProjectRef, password: &str) -> laravel::Result<()> {
        self.check_in(project.database(), project, password).await
    }

    pub(super) async fn check_in(&self, database: &str, project: &ProjectRef, password: &str) -> laravel::Result<()> {
        let connection = self.login_to(project, password, database)?;
        project_database::run_on(&connection, project, &Caller::Anonymous, async |tx| {
            tx.query("SELECT auth.claims()").select_one().await?;

            Ok(())
        })
        .await?;
        connection.close().await;

        Ok(())
    }

    /// Stop everything that runs in these projects' databases.
    pub async fn disconnect(&self, projects: &[ProjectRef]) -> laravel::Result<()> {
        let names = projects.iter().map(ProjectRef::database).collect::<Vec<_>>().join(",");
        let server = self.admin("postgres")?;
        server
            .query(
                "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
                 WHERE datname = ANY (string_to_array($1, ','))",
            )
            .bind(names)
            .select_one()
            .await?;
        server.close().await;

        Ok(())
    }

    /// Remove the project's database and all its data, disconnecting anyone still using it.
    pub async fn drop_database(&self, project: &ProjectRef) -> laravel::Result<()> {
        let Names { database, .. } = Names::of(project);
        let server = self.admin("postgres")?;
        run(&server, format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)")).await?;
        server.close().await;

        Ok(())
    }

    /// Remove the project's roles, once its database is gone.
    pub async fn drop_roles(&self, project: &ProjectRef) -> laravel::Result<()> {
        let Names {
            owner,
            login,
            sql_login,
            auth_login,
            anon,
            authenticated,
            service,
            ..
        } = Names::of(project);
        let server = self.admin("postgres")?;
        run(
            &server,
            format!(
                "DROP ROLE IF EXISTS {login}, {sql_login}, {auth_login}, {owner}, {anon}, {authenticated}, {service}"
            ),
        )
        .await?;
        server.close().await;

        Ok(())
    }

    /// Log in to the project's database as its login role. It connects on the first query.
    pub fn login(&self, project: &ProjectRef, password: &str) -> laravel::Result<Connection> {
        self.login_to(project, password, project.database())
    }

    /// Like [`login`](Self::login), for SQL that mustn't change tables.
    pub fn login_for_sql(&self, project: &ProjectRef, password: &str) -> laravel::Result<Connection> {
        self.connect(&project.sql_login(), password, project.database())
    }

    /// Like [`login`](Self::login), for signing people up and in.
    pub fn login_for_auth(&self, project: &ProjectRef, password: &str) -> laravel::Result<Connection> {
        self.connect(&project.auth_login(), password, project.database())
    }

    /// Log in as the project's login role to any database, which only works for the project's own.
    pub fn login_to(&self, project: &ProjectRef, password: &str, database: &str) -> laravel::Result<Connection> {
        self.connect(&project.login(), password, database)
    }

    fn connect(&self, user: &str, password: &str, database: &str) -> laravel::Result<Connection> {
        let url = with_user(&with_database(&self.url, database)?, user)?;
        let password = password.to_owned();

        let mut config = ConnectionConfig::new(url)
            .password_provider(move |_| future::ready(Ok(password.clone())))
            .max_connections(1)
            .acquire_timeout(5.seconds());
        // `ProjectConnections` closes idle ones, so they don't each need a task that does...
        config.idle_timeout = None;
        config.max_lifetime = None;

        self.databases.connect(config)
    }

    /// One connection for Postgres's own statistics, which stays open.
    pub(super) fn statistics(&self) -> laravel::Result<Connection> {
        self.admin("postgres")
    }

    pub(super) fn url(&self) -> &str {
        &self.url
    }

    pub(super) fn control_database(&self) -> &str {
        &self.control_database
    }

    pub(super) fn admin(&self, database: &str) -> laravel::Result<Connection> {
        self.databases
            .connect(ConnectionConfig::new(with_database(&self.url, database)?).max_connections(1))
    }

    /// Stop projects from connecting to the databases StacShip itself uses. Checked before every project's
    /// login role is made, because Postgres lets every role connect to every database unless told otherwise.
    async fn close_to_projects(&self, server: &Connection) -> laravel::Result<()> {
        for database in [self.control_database.as_str(), "postgres", "template1"] {
            // No row when projects have a server of their own, without the control database...
            let open = server
                .query("SELECT has_database_privilege('public', oid, 'CONNECT') FROM pg_database WHERE datname = $1")
                .bind(database)
                .scalar::<bool>()
                .await?
                .unwrap_or(false);
            if open {
                // The lock keeps two projects created together from changing the same row at once...
                run(
                    server,
                    format!(
                        "SELECT pg_advisory_xact_lock(7823001); REVOKE CONNECT ON DATABASE {} FROM PUBLIC",
                        quote(database)
                    ),
                )
                .await?;
            }
        }

        Ok(())
    }
}

/// Point a `postgres://` URL at another database on the same server.
pub fn with_database(url: &str, database: &str) -> laravel::Result<String> {
    let (address, options) = url
        .split_once('?')
        .map_or((url, None), |(address, options)| (address, Some(options)));
    let start = address.find("://").map(|index| index + 3);
    let slash = start.and_then(|start| address[start..].find('/').map(|index| start + index));
    let server = match (start, slash) {
        (Some(_), Some(slash)) => &address[..slash],
        (Some(_), None) => address,
        (None, _) => return Err(laravel::Error::msg("the database URL is not a postgres:// address")),
    };

    Ok(match options {
        Some(options) => format!("{server}/{database}?{options}"),
        None => format!("{server}/{database}"),
    })
}

fn database_of(url: &str) -> laravel::Result<&str> {
    let address = url.split('?').next().unwrap_or(url);

    address
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once('/'))
        .map(|(_, database)| database)
        .filter(|database| !database.is_empty())
        .ok_or_else(|| laravel::Error::msg("the database URL doesn't name a database"))
}

/// Replace the user and password in a `postgres://` URL.
pub(super) fn with_user(url: &str, user: &str) -> laravel::Result<String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| laravel::Error::msg("the database URL is not a postgres:// address"))?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);

    Ok(format!("{scheme}://{user}@{host}/{path}"))
}

/// The project's database and roles, quoted for SQL.
struct Names {
    database: String,
    owner: String,
    login: String,
    sql_login: String,
    auth_login: String,
    anon: String,
    authenticated: String,
    service: String,
}

impl Names {
    fn of(project: &ProjectRef) -> Self {
        Self {
            database: quote(project.database()),
            owner: quote(&project.owner()),
            login: quote(&project.login()),
            sql_login: quote(&project.sql_login()),
            auth_login: quote(&project.auth_login()),
            anon: quote(&project.anon()),
            authenticated: quote(&project.authenticated()),
            service: quote(&project.service()),
        }
    }
}

/// What every project starts with: permissions, the `auth` schema, row-level security on new tables, and policies for
/// new views. Never run again for a project in use, because customers may have changed these permissions.
fn first_schema(names: &Names) -> String {
    let Names {
        owner,
        anon,
        authenticated,
        service,
        ..
    } = names;

    format!(
        r#"
        REVOKE ALL ON SCHEMA public FROM PUBLIC;
        ALTER SCHEMA public OWNER TO {owner};
        GRANT USAGE ON SCHEMA public TO {anon}, {authenticated}, {service};
        ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA public
            GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO {anon}, {authenticated}, {service};
        ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA public
            GRANT USAGE, SELECT ON SEQUENCES TO {anon}, {authenticated}, {service};

        CREATE SCHEMA IF NOT EXISTS auth;
        GRANT USAGE ON SCHEMA auth TO {owner}, {anon}, {authenticated}, {service};
        CREATE OR REPLACE FUNCTION auth.claims() RETURNS jsonb LANGUAGE sql STABLE SET search_path = ''
            AS $$ SELECT coalesce(nullif(current_setting('request.claims', true), ''), '{{}}')::jsonb $$;
        CREATE OR REPLACE FUNCTION auth.user_id() RETURNS text LANGUAGE sql STABLE SET search_path = ''
            AS $$ SELECT auth.claims() ->> 'sub' $$;

        CREATE OR REPLACE FUNCTION auth.secure_new_relation() RETURNS event_trigger LANGUAGE plpgsql
            SET search_path = '' AS $$
        DECLARE created record;
        BEGIN
            FOR created IN SELECT * FROM pg_catalog.pg_event_trigger_ddl_commands()
                WHERE object_type IN ('table', 'view') AND schema_name = 'public'
            LOOP
                IF created.object_type = 'table' THEN
                    EXECUTE pg_catalog.format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', created.object_identity);
                -- A view reads with its owner's permissions, which skip policies, unless it says otherwise.
                -- One that turns this off itself keeps that, and the deploy asks a person...
                ELSIF NOT EXISTS (
                    SELECT FROM pg_catalog.pg_class c, pg_catalog.pg_options_to_table(c.reloptions) o
                    WHERE c.oid = created.objid AND o.option_name = 'security_invoker'
                ) THEN
                    EXECUTE pg_catalog.format('ALTER VIEW %s SET (security_invoker = true)', created.object_identity);
                END IF;
            END LOOP;
        END $$;
        DROP EVENT TRIGGER IF EXISTS secure_new_relation;
        CREATE EVENT TRIGGER secure_new_relation ON ddl_command_end
            WHEN TAG IN ('CREATE TABLE', 'CREATE TABLE AS', 'SELECT INTO', 'CREATE VIEW')
            EXECUTE FUNCTION auth.secure_new_relation();
        "#
    )
}

/// End users and their sessions.
///
/// Customers' tables can point to a user, and their SQL can read who there is. Password hashes and sessions are only
/// for the role that signs people in. Requests ask about their session through a function, which belongs to that role.
fn users_schema(names: &Names) -> String {
    let Names {
        owner,
        login,
        auth_login,
        service,
        ..
    } = names;

    format!(
        r#"
        CREATE OR REPLACE FUNCTION auth.uid() RETURNS uuid LANGUAGE sql STABLE SET search_path = '' AS $$
            SELECT CASE WHEN pg_catalog.pg_input_is_valid(auth.user_id(), 'uuid') THEN auth.user_id()::uuid END $$;
        CREATE OR REPLACE FUNCTION auth.user_role() RETURNS text LANGUAGE sql STABLE SET search_path = ''
            AS $$ SELECT auth.claims() ->> 'user_role' $$;

        CREATE TABLE IF NOT EXISTS auth.users (
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
            email text NOT NULL,
            password text,
            role text NOT NULL DEFAULT 'user' CHECK (role <> ''),
            blocked_at timestamptz,
            created_at timestamptz NOT NULL DEFAULT now(),
            updated_at timestamptz NOT NULL DEFAULT now()
        );
        CREATE UNIQUE INDEX IF NOT EXISTS users_email ON auth.users (lower(email));
        CREATE TABLE IF NOT EXISTS auth.sessions (
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
            user_id uuid NOT NULL REFERENCES auth.users (id) ON DELETE CASCADE,
            created_at timestamptz NOT NULL DEFAULT now(),
            expires_at timestamptz NOT NULL
        );
        CREATE INDEX IF NOT EXISTS sessions_user_id ON auth.sessions (user_id);

        GRANT USAGE ON SCHEMA auth TO {login}, {auth_login};
        GRANT SELECT, INSERT, UPDATE, DELETE ON auth.users, auth.sessions TO {auth_login};
        GRANT SELECT (id, email, role, blocked_at, created_at, updated_at) ON auth.users TO {owner}, {service};
        GRANT REFERENCES (id) ON auth.users TO {owner};

        -- The user's role while the session lasts, and null once it has ended.
        CREATE OR REPLACE FUNCTION auth.session_role(session uuid, who uuid) RETURNS text LANGUAGE sql STABLE
            SECURITY DEFINER SET search_path = '' AS $$
            SELECT u.role FROM auth.sessions s JOIN auth.users u ON u.id = s.user_id
            WHERE s.id = session AND s.user_id = who AND s.expires_at > now() AND u.blocked_at IS NULL $$;
        ALTER FUNCTION auth.session_role(uuid, uuid) OWNER TO {auth_login};
        REVOKE ALL ON FUNCTION auth.session_role(uuid, uuid) FROM PUBLIC;
        GRANT EXECUTE ON FUNCTION auth.session_role(uuid, uuid) TO {login};
        "#
    )
}

/// Codes that were sent by email, refresh tokens, and deleting a user. Only hashes of codes and tokens are kept.
fn sign_in_schema(names: &Names) -> String {
    let Names { login, auth_login, .. } = names;

    format!(
        r#"
        -- The session's refresh token, and the one it replaced.
        ALTER TABLE auth.sessions ADD COLUMN IF NOT EXISTS token text,
            ADD COLUMN IF NOT EXISTS previous_token text,
            ADD COLUMN IF NOT EXISTS refreshed_at timestamptz NOT NULL DEFAULT now();
        CREATE INDEX IF NOT EXISTS sessions_expires_at ON auth.sessions (expires_at);

        -- `subject` is the address, or the user who wants another one. Then `email` is the new address.
        CREATE TABLE IF NOT EXISTS auth.codes (
            purpose text NOT NULL,
            subject text NOT NULL,
            email text NOT NULL,
            code text NOT NULL,
            tries integer NOT NULL DEFAULT 0,
            expires_at timestamptz NOT NULL,
            PRIMARY KEY (purpose, subject)
        );
        GRANT SELECT, INSERT, UPDATE, DELETE ON auth.codes TO {auth_login};

        -- Runs triggers of the customer's tables, so requests call it, and never the role that reads passwords. It has
        -- no search path of its own, because those triggers would get that, too.
        CREATE OR REPLACE FUNCTION auth.delete_user(who uuid) RETURNS boolean LANGUAGE sql SECURITY DEFINER AS $$
            DELETE FROM auth.codes WHERE subject OPERATOR(pg_catalog.=) who::pg_catalog.text;
            WITH gone AS (DELETE FROM auth.users WHERE id OPERATOR(pg_catalog.=) who RETURNING 1)
            SELECT EXISTS (SELECT FROM gone) $$;
        ALTER FUNCTION auth.delete_user(uuid) OWNER TO {auth_login};
        REVOKE ALL ON FUNCTION auth.delete_user(uuid) FROM PUBLIC;
        GRANT EXECUTE ON FUNCTION auth.delete_user(uuid) TO {login};
        "#
    )
}

/// Accounts at Google and Apple that belong to a user, sign-ins that are going on in a browser, and users of other
/// services.
fn providers_schema(names: &Names) -> String {
    let Names { login, auth_login, .. } = names;

    format!(
        r#"
        CREATE TABLE IF NOT EXISTS auth.identities (
            provider text NOT NULL,
            subject text NOT NULL,
            user_id uuid NOT NULL REFERENCES auth.users (id) ON DELETE CASCADE,
            created_at timestamptz NOT NULL DEFAULT now(),
            PRIMARY KEY (provider, subject),
            UNIQUE (user_id, provider)
        );
        -- `key` is a hash: first of the state that the provider gets, and after that of the code that the app gets.
        -- `identity` is what the provider said, so it's there for the second one only.
        CREATE TABLE IF NOT EXISTS auth.web_sign_ins (
            key text PRIMARY KEY,
            provider text NOT NULL,
            redirect_url text NOT NULL,
            challenge text NOT NULL,
            identity text,
            expires_at timestamptz NOT NULL
        );
        CREATE INDEX IF NOT EXISTS web_sign_ins_expires_at ON auth.web_sign_ins (expires_at);
        GRANT SELECT, INSERT, UPDATE, DELETE ON auth.identities, auth.web_sign_ins TO {auth_login};

        -- The role of someone who signed in at another service. Null when they are blocked here.
        CREATE OR REPLACE FUNCTION auth.outside_role(who uuid) RETURNS text LANGUAGE sql STABLE
            SECURITY DEFINER SET search_path = '' AS $$
            SELECT CASE WHEN u.id IS NULL THEN 'user' WHEN u.blocked_at IS NULL THEN u.role END
            FROM (SELECT 1) one LEFT JOIN auth.users u ON u.id = who $$;
        ALTER FUNCTION auth.outside_role(uuid) OWNER TO {auth_login};
        REVOKE ALL ON FUNCTION auth.outside_role(uuid) FROM PUBLIC;
        GRANT EXECUTE ON FUNCTION auth.outside_role(uuid) TO {login};
        "#
    )
}

/// The project's files, without what's in them. Customers write policies for this table, and StacShip decides on the rest.
///
/// It's theirs to read and change, so it's never the place to look up how much a project stores.
fn files_schema(names: &Names) -> String {
    let Names {
        owner,
        anon,
        authenticated,
        service,
        ..
    } = names;

    format!(
        r#"
        CREATE SCHEMA IF NOT EXISTS storage;
        GRANT USAGE ON SCHEMA storage TO {owner}, {anon}, {authenticated}, {service};
        -- `version` is the name of the content in the storage. Replacing a file gives it another one.
        CREATE TABLE IF NOT EXISTS storage.files (
            id uuid PRIMARY KEY,
            bucket text NOT NULL,
            path text COLLATE pg_catalog."C" NOT NULL,
            owner uuid,
            size bigint NOT NULL,
            type text NOT NULL,
            version uuid NOT NULL UNIQUE,
            created_at timestamptz NOT NULL DEFAULT now(),
            updated_at timestamptz NOT NULL DEFAULT now(),
            UNIQUE (bucket, path)
        );
        CREATE INDEX IF NOT EXISTS files_owner ON storage.files (owner);
        ALTER TABLE storage.files ENABLE ROW LEVEL SECURITY;
        -- Only a table's owner can write its policies.
        ALTER TABLE storage.files OWNER TO {owner};
        GRANT SELECT, INSERT, UPDATE, DELETE ON storage.files TO {anon}, {authenticated}, {service};

        -- The owner could do much more than that. This looks at the result, so it doesn't matter which command it was.
        CREATE OR REPLACE FUNCTION storage.keep_files() RETURNS event_trigger LANGUAGE plpgsql SET search_path = '' AS $$
        DECLARE
            files oid := pg_catalog.to_regclass('storage.files');
            role text := pg_catalog.current_database();
            intact bool;
        BEGIN
            SELECT c.relrowsecurity AND c.relkind = 'r' AND pg_catalog.pg_get_userbyid(c.relowner) = role || '_owner'
                AND NOT EXISTS (SELECT FROM pg_catalog.pg_trigger t WHERE t.tgrelid = files AND NOT t.tgisinternal)
                AND NOT EXISTS (SELECT FROM pg_catalog.pg_rewrite r WHERE r.ev_class = files)
                AND 3 = (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.conrelid = files AND k.contype IN ('p', 'u'))
                AND NOT EXISTS (SELECT FROM pg_catalog.unnest(ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE']) need
                    WHERE NOT pg_catalog.has_table_privilege(role || '_service', files, need))
                AND pg_catalog.has_schema_privilege(role || '_service', c.relnamespace, 'USAGE')
                AND 'id uuid,bucket text,path text,owner uuid,size bigint,type text,version uuid,'
                    'created_at timestamp with time zone,updated_at timestamp with time zone' = (
                    SELECT pg_catalog.string_agg(a.attname || ' ' || pg_catalog.format_type(a.atttypid, a.atttypmod), ','
                        ORDER BY a.attnum)
                    FROM pg_catalog.pg_attribute a WHERE a.attrelid = files AND a.attnum > 0 AND NOT a.attisdropped)
            INTO intact FROM pg_catalog.pg_class c WHERE c.oid = files;
            IF intact IS NOT TRUE THEN
                RAISE EXCEPTION 'storage.files belongs to StacShip, so only its policies and rows can be changed'
                    USING ERRCODE = 'insufficient_privilege';
            END IF;
        END $$;
        DROP EVENT TRIGGER IF EXISTS keep_files;
        CREATE EVENT TRIGGER keep_files ON ddl_command_end EXECUTE FUNCTION storage.keep_files();
        "#
    )
}

/// Changes that start something, or that people watch. A trigger writes a line in the same transaction as the change, so
/// there is never one without the other. StacShip turns the lines into jobs, or tells who watches (`row_changes`).
///
/// The lines have a schema of their own, because `stacship` belongs to the customer. Nobody but the login role reads or
/// removes them, and they are only added by these functions.
fn changes_schema(names: &Names) -> String {
    let Names {
        owner,
        login,
        sql_login,
        anon,
        authenticated,
        service,
        ..
    } = names;

    format!(
        r#"
        CREATE SCHEMA IF NOT EXISTS stacship_work;
        REVOKE ALL ON SCHEMA stacship_work FROM PUBLIC;
        GRANT USAGE ON SCHEMA stacship_work TO {owner}, {login}, {sql_login}, {anon}, {authenticated}, {service};
        CREATE TABLE IF NOT EXISTS stacship_work.outbox (
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
            place bigint GENERATED ALWAYS AS IDENTITY,
            -- The transaction that made the change. Only StacShip's server knows who that was.
            xid xid8 NOT NULL DEFAULT pg_current_xact_id(),
            -- One of `[changes]`, or null for `stacship.start()`.
            change text,
            -- Null for people who watch. Then `input` has the table and the keys of its rows that changed.
            starts text,
            input jsonb,
            -- The content of a file that was deleted. Then the others are null.
            version uuid
        );
        CREATE INDEX IF NOT EXISTS outbox_xid ON stacship_work.outbox (xid, place);
        GRANT SELECT, DELETE ON stacship_work.outbox TO {login};

        -- Arguments: the name of the change, what it starts, and the columns of the table's key.
        CREATE OR REPLACE FUNCTION stacship_work.record() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
            SET search_path = '' AS $$
        DECLARE changed jsonb; input jsonb;
        BEGIN
            IF TG_OP = 'DELETE' THEN changed := to_jsonb(OLD); ELSE changed := to_jsonb(NEW); END IF;
            SELECT INTO input jsonb_build_object('change', TG_ARGV[0],
                'table', CASE TG_TABLE_SCHEMA WHEN 'public' THEN '' ELSE TG_TABLE_SCHEMA || '.' END || TG_TABLE_NAME,
                'event', lower(TG_OP), 'key', jsonb_object_agg(name, changed -> name))
            FROM unnest(TG_ARGV) WITH ORDINALITY AS arg (name, place) WHERE place > 2;
            -- Anyone who makes tables can use this, and a line that can't become a job would stay forever.
            IF TG_NARGS < 3 OR TG_ARGV[0] !~ '^[a-z0-9_-]{{1,60}}$' OR TG_ARGV[1] !~ '^[a-z0-9_-]{{1,60}}$'
                OR octet_length(input::text) > 256000 THEN
                RAISE EXCEPTION 'stacship_work.record() is only for [changes] in stacship.toml'
                    USING HINT = 'Call stacship.start() in a trigger of your own.';
            END IF;
            INSERT INTO stacship_work.outbox (change, starts, input) VALUES (TG_ARGV[0], TG_ARGV[1], input);
            RETURN NULL;
        END $$;

        CREATE OR REPLACE FUNCTION stacship_work.record_file() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
            SET search_path = '' AS $$
        BEGIN
            INSERT INTO stacship_work.outbox (version) VALUES (OLD.version);
            RETURN NULL;
        END $$;

        -- For people who watch the table: one line for each statement, however many rows it changed. Arguments: the
        -- columns of the table's key. Without keys, they have to read everything again.
        CREATE OR REPLACE FUNCTION stacship_work.record_live() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
            SET search_path = '' AS $$
        DECLARE names text; found int; keys jsonb;
        BEGIN
            IF TG_OP <> 'TRUNCATE' THEN
                SELECT string_agg(format('%I', name), ', ') INTO names FROM unnest(TG_ARGV) AS name;
                -- An update can change the key, so it's also about the row that isn't there any more...
                names := CASE TG_OP WHEN 'INSERT' THEN 'SELECT ' || names || ' FROM new_rows'
                    WHEN 'DELETE' THEN 'SELECT ' || names || ' FROM old_rows'
                    ELSE 'SELECT ' || names || ' FROM new_rows UNION SELECT ' || names || ' FROM old_rows' END;
                EXECUTE 'SELECT count(*), jsonb_agg(to_jsonb(ARRAY(SELECT value FROM json_each(row_to_json(k)))))
                    FROM (' || names || ' LIMIT 1001) k' INTO found, keys;
                IF found = 0 THEN
                    RETURN NULL;
                ELSIF found > 1000 OR octet_length(keys::text) > 256000 THEN
                    keys := NULL;
                END IF;
            END IF;
            INSERT INTO stacship_work.outbox (input) VALUES (jsonb_build_object('keys', keys,
                'table', CASE TG_TABLE_SCHEMA WHEN 'public' THEN '' ELSE TG_TABLE_SCHEMA || '.' END || TG_TABLE_NAME));
            RETURN NULL;
        END $$;

        -- The current transaction, if it has lines.
        CREATE OR REPLACE FUNCTION stacship_work.changed() RETURNS text LANGUAGE sql STABLE SECURITY DEFINER
            SET search_path = '' AS $$
            SELECT xid::text FROM stacship_work.outbox WHERE xid = pg_current_xact_id_if_assigned() LIMIT 1 $$;

        CREATE OR REPLACE FUNCTION stacship_work.start(what text, input jsonb) RETURNS void LANGUAGE plpgsql
            SECURITY DEFINER SET search_path = '' AS $$
        BEGIN
            IF what IS NULL OR what !~ '^[a-z0-9_-]{{1,60}}$' THEN
                RAISE EXCEPTION '"%" isn''t the name of an agent or a job', what USING ERRCODE = 'invalid_parameter_value';
            ELSIF octet_length($2::text) > 256000 THEN
                RAISE EXCEPTION 'the input for "%" is larger than 256 KB, so save it in a table and send its key', what
                    USING ERRCODE = 'program_limit_exceeded';
            END IF;
            INSERT INTO stacship_work.outbox (starts, input) VALUES (what, coalesce($2, 'null'));
        END $$;
        -- What customers use. It has no permissions of its own, because they can replace what is in this schema.
        CREATE SCHEMA IF NOT EXISTS stacship AUTHORIZATION {owner};
        GRANT USAGE ON SCHEMA stacship TO {anon}, {authenticated}, {service};
        CREATE OR REPLACE FUNCTION stacship.start(name text, input jsonb DEFAULT '{{}}') RETURNS void LANGUAGE sql
            SET search_path = '' AS $$ SELECT stacship_work.start($1, $2) $$;

        -- As in part 5, but with the triggers above. The one for deleted files has to stay.
        CREATE OR REPLACE FUNCTION storage.keep_files() RETURNS event_trigger LANGUAGE plpgsql SET search_path = '' AS $$
        DECLARE
            files oid := pg_catalog.to_regclass('storage.files');
            role text := pg_catalog.current_database();
            intact bool;
        BEGIN
            SELECT c.relrowsecurity AND c.relkind = 'r' AND pg_catalog.pg_get_userbyid(c.relowner) = role || '_owner'
                AND NOT EXISTS (SELECT FROM pg_catalog.pg_trigger t WHERE t.tgrelid = files AND NOT t.tgisinternal
                    AND t.tgfoid <> 'stacship_work.record()'::regprocedure
                    AND t.tgfoid <> 'stacship_work.record_live()'::regprocedure
                    AND t.tgfoid <> 'stacship_work.record_file()'::regprocedure)
                AND EXISTS (SELECT FROM pg_catalog.pg_trigger t WHERE t.tgrelid = files AND t.tgname = 'stacship_file_deleted'
                    AND t.tgfoid = 'stacship_work.record_file()'::regprocedure AND t.tgenabled = 'O')
                AND NOT EXISTS (SELECT FROM pg_catalog.pg_rewrite r WHERE r.ev_class = files)
                AND 3 = (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.conrelid = files AND k.contype IN ('p', 'u'))
                AND NOT EXISTS (SELECT FROM pg_catalog.unnest(ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE']) need
                    WHERE NOT pg_catalog.has_table_privilege(role || '_service', files, need))
                AND pg_catalog.has_schema_privilege(role || '_service', c.relnamespace, 'USAGE')
                AND 'id uuid,bucket text,path text,owner uuid,size bigint,type text,version uuid,'
                    'created_at timestamp with time zone,updated_at timestamp with time zone' = (
                    SELECT pg_catalog.string_agg(a.attname || ' ' || pg_catalog.format_type(a.atttypid, a.atttypmod), ','
                        ORDER BY a.attnum)
                    FROM pg_catalog.pg_attribute a WHERE a.attrelid = files AND a.attnum > 0 AND NOT a.attisdropped)
            INTO intact FROM pg_catalog.pg_class c WHERE c.oid = files;
            IF intact IS NOT TRUE THEN
                RAISE EXCEPTION 'storage.files belongs to StacShip, so only its policies and rows can be changed'
                    USING ERRCODE = 'insufficient_privilege';
            END IF;
        END $$;
        CREATE OR REPLACE TRIGGER stacship_file_deleted AFTER DELETE ON storage.files
            FOR EACH ROW EXECUTE FUNCTION stacship_work.record_file();
        "#
    )
}

/// It writes to Postgres's log without a transaction that anyone could see.
const CLOSED_FUNCTIONS: &str = "
    REVOKE EXECUTE ON FUNCTION pg_catalog.pg_logical_emit_message(boolean, text, text, boolean) FROM PUBLIC;
    REVOKE EXECUTE ON FUNCTION pg_catalog.pg_logical_emit_message(boolean, text, bytea, boolean) FROM PUBLIC;";

pub(super) async fn run(connection: &Connection, sql: String) -> laravel::Result<()> {
    // Statements in one call share a transaction, which CREATE DATABASE can't be in, so callers send it alone...
    connection.query(AssertSqlSafe(sql)).unprepared().await?;

    Ok(())
}
