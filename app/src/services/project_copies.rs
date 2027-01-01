//! What the Postgres server does for copying and restoring a project's database.
//!
//! - One role copies all projects. It isn't a superuser, can't write, and only this server knows its password.
//! - A copy is restored into a new database next to the project's own, which then takes its name. Until that moment
//!   nothing has happened to the project.
//! - The superuser only makes the new database and runs our own SQL in it. What the customer wrote is restored by
//!   `backups`, as the project's own roles.

use std::collections::HashMap;

use aws_lc_rs::hmac;

use super::data_api::quote;
use super::postgres_tools::Login;
use super::provisioning::{ProjectRef, ProjectServer, SCHEMA_VERSION, run, with_database, with_user};

/// How many copies can be made at once, by all processes.
const CONNECTIONS: u32 = 5;

/// A database of a project next to its own. A project's reference never ends like this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Beside {
    /// Being restored.
    New,
    /// What a restored one took the place of. It's removed right away.
    Old,
    /// To see that a copy works.
    Test,
}

impl Beside {
    const ALL: [Self; 3] = [Self::New, Self::Old, Self::Test];

    pub fn of(self, project: &ProjectRef) -> String {
        let ending = match self {
            Self::New => "new",
            Self::Old => "old",
            Self::Test => "test",
        };

        format!("{}_{ending}", project.database())
    }
}

impl ProjectServer {
    /// How much was ever changed in each database. As long as this stays the same, a new copy would be the same, too.
    pub(super) async fn marks(&self) -> laravel::Result<HashMap<String, String>> {
        let server = self.admin("postgres")?;
        let rows = server
            .query(
                "SELECT datname::text AS name, concat_ws('-', datid, extract(epoch FROM stats_reset), tup_inserted + tup_updated + tup_deleted) AS mark
                 FROM pg_stat_database WHERE datname LIKE 'p\\_%'",
            )
            .select()
            .await?;
        server.close().await;

        rows.iter()
            .map(|row| Ok((row.try_get("name")?, row.try_get("mark")?)))
            .collect()
    }

    /// What `ALTER DATABASE … SET` changed, and the size.
    pub(super) async fn describe(&self, project: &ProjectRef) -> laravel::Result<(Vec<String>, i64)> {
        let server = self.admin("postgres")?;
        let settings = server
            .query(
                "SELECT setting FROM pg_db_role_setting s JOIN pg_database d ON d.oid = s.setdatabase, unnest(s.setconfig) AS setting
                 WHERE s.setrole = 0 AND d.datname = $1 ORDER BY setting",
            )
            .bind(project.database())
            .select()
            .await?
            .iter()
            .map(|row| row.try_get("setting"))
            .collect::<laravel::Result<_>>()?;
        server.close().await;

        Ok((settings, self.size_of(project.database()).await?))
    }

    pub(super) async fn size_of(&self, database: &str) -> laravel::Result<i64> {
        let server = self.admin("postgres")?;
        let size = server
            .query("SELECT pg_database_size(oid) FROM pg_database WHERE datname = $1")
            .bind(database)
            .scalar::<i64>()
            .await?;
        server.close().await;

        size.ok_or_else(|| laravel::Error::msg(format!("there is no database `{database}`")))
    }

    /// Let the role for copies into a database of the project, and say how it logs in.
    pub(super) async fn login_for_copies(&self, database: &str) -> laravel::Result<Login> {
        // Several StacShips can use the same Postgres server...
        let role = format!("{}_backup", self.control_database());
        let password = password_of(&role)?;
        let hash = postgres_protocol::password::scram_sha_256(password.as_bytes());
        let name = quote(&role);
        let text = role.replace('\'', "''");
        let server = self.admin("postgres")?;
        run(
            &server,
            format!(
                "SELECT pg_advisory_xact_lock(7823001);
                 DO $do$ BEGIN
                     IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = '{text}') THEN CREATE ROLE {name}; END IF;
                 END $do$;
                 ALTER ROLE {name} WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION BYPASSRLS
                     CONNECTION LIMIT {CONNECTIONS} PASSWORD '{hash}';
                 GRANT pg_read_all_data TO {name};
                 ALTER ROLE {name} SET default_transaction_read_only = on;
                 ALTER ROLE {name} SET lo_compat_privileges = on;
                 GRANT CONNECT ON DATABASE {} TO {name}",
                quote(database)
            ),
        )
        .await?;
        server.close().await;

        Ok(Login {
            url: with_user(&with_database(self.url(), database)?, &role)?,
            password,
        })
    }

    /// How the project's own roles log in to one of its databases.
    pub(super) fn login_beside(&self, role: &str, password: &str, database: &str) -> laravel::Result<Login> {
        Ok(Login {
            url: with_user(&with_database(self.url(), database)?, role)?,
            password: password.into(),
        })
    }

    /// Make an empty database next to the project's own, with what StacShip keeps in one of this version.
    pub(super) async fn create_beside(
        &self,
        project: &ProjectRef,
        beside: Beside,
        version: i32,
    ) -> laravel::Result<()> {
        let name = beside.of(project);
        self.drop_beside(project, beside).await?;
        let database = quote(&name);
        let server = self.admin("postgres")?;
        run(
            &server,
            format!("CREATE DATABASE {database} OWNER {}", quote(&project.owner())),
        )
        .await?;
        run(
            &server,
            format!(
                "REVOKE ALL ON DATABASE {database} FROM PUBLIC;
                 GRANT CONNECT ON DATABASE {database} TO {}, {}",
                quote(&project.login()),
                quote(&project.auth_login())
            ),
        )
        .await?;
        server.close().await;
        self.change_schema_in(&name, project, 0, version).await?;

        // They would turn on row-level security where the customer turned it off, and refuse a database of this name...
        self.switch_triggers(&name, false).await
    }

    /// Finish a database that was filled: with what this version of StacShip needs, and with its rules.
    pub(super) async fn finish_beside(
        &self,
        project: &ProjectRef,
        beside: Beside,
        version: i32,
    ) -> laravel::Result<()> {
        let name = beside.of(project);
        self.switch_triggers(&name, true).await?;
        if version < SCHEMA_VERSION {
            self.change_schema_in(&name, project, version, SCHEMA_VERSION).await?;
        }
        let server = self.admin("postgres")?;
        run(
            &server,
            format!(
                "GRANT CONNECT ON DATABASE {} TO {}",
                quote(&name),
                quote(&project.sql_login())
            ),
        )
        .await?;
        server.close().await;

        Ok(())
    }

    /// Only a superuser makes event triggers, so these are all ours.
    pub(super) async fn switch_triggers(&self, database: &str, on: bool) -> laravel::Result<()> {
        let state = if on { "ENABLE" } else { "DISABLE" };
        let inside = self.admin(database)?;
        let triggers = inside
            .query("SELECT evtname::text AS name FROM pg_catalog.pg_event_trigger")
            .select()
            .await?;
        for row in &triggers {
            let name: String = row.try_get("name")?;
            run(&inside, format!("ALTER EVENT TRIGGER {} {state}", quote(&name))).await?;
        }
        inside.close().await;

        Ok(())
    }

    /// End every connection to the project's database, and let only copies be made of it.
    pub(super) async fn close(&self, project: &ProjectRef) -> laravel::Result<()> {
        let server = self.admin("postgres")?;
        run(
            &server,
            format!(
                "REVOKE CONNECT ON DATABASE {} FROM {}, {}, {}",
                quote(project.database()),
                quote(&project.login()),
                quote(&project.sql_login()),
                quote(&project.auth_login())
            ),
        )
        .await?;
        server.close().await;

        self.disconnect(std::slice::from_ref(project)).await
    }

    /// Undo [`close`](Self::close).
    pub(super) async fn reopen(&self, project: &ProjectRef) -> laravel::Result<()> {
        let server = self.admin("postgres")?;
        run(
            &server,
            format!("ALTER DATABASE {} ALLOW_CONNECTIONS true", quote(project.database())),
        )
        .await?;
        server.close().await;

        self.let_logins_connect(project).await
    }

    /// Put the new database in the place of the project's own. Does nothing when that has happened.
    pub(super) async fn switch(&self, project: &ProjectRef) -> laravel::Result<()> {
        if !self.has_beside(project, Beside::New).await? {
            return Ok(());
        }
        self.drop_beside(project, Beside::Old).await?;
        let (own, new, old) = (
            quote(project.database()),
            quote(&Beside::New.of(project)),
            quote(&Beside::Old.of(project)),
        );
        let server = self.admin("postgres")?;
        run(&server, format!("ALTER DATABASE {own} ALLOW_CONNECTIONS false")).await?;
        server
            .query("SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE datname IN ($1, $2)")
            .bind(project.database())
            .bind(Beside::New.of(project))
            .select_one()
            .await?;
        // In one transaction, so there is always one with the project's name...
        run(
            &server,
            format!("ALTER DATABASE {own} RENAME TO {old}; ALTER DATABASE {new} RENAME TO {own}"),
        )
        .await?;
        server.close().await;

        Ok(())
    }

    pub(super) async fn has_beside(&self, project: &ProjectRef, beside: Beside) -> laravel::Result<bool> {
        let server = self.admin("postgres")?;
        let exists = server
            .query("SELECT EXISTS (SELECT FROM pg_database WHERE datname = $1)")
            .bind(beside.of(project))
            .scalar::<bool>()
            .await?;
        server.close().await;

        Ok(exists == Some(true))
    }

    pub(super) async fn drop_beside(&self, project: &ProjectRef, beside: Beside) -> laravel::Result<()> {
        let server = self.admin("postgres")?;
        run(
            &server,
            format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", quote(&beside.of(project))),
        )
        .await?;
        server.close().await;

        Ok(())
    }

    /// Whatever a restore that was interrupted left behind.
    pub async fn drop_all_beside(&self, project: &ProjectRef) -> laravel::Result<()> {
        for beside in Beside::ALL {
            self.drop_beside(project, beside).await?;
        }

        Ok(())
    }
}

/// Always the same for this server, so nothing has to keep it.
fn password_of(role: &str) -> laravel::Result<String> {
    let config = laravel::config();
    let secret = config
        .app
        .key
        .as_deref()
        .ok_or_else(|| laravel::Error::msg("`APP_KEY` is missing"))?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());

    Ok(hex::encode(hmac::sign(
        &key,
        format!("the password of {role}").as_bytes(),
    )))
}
