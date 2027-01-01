use laravel::config::database::{ConnectionConfig, Database};
use laravel::config::{self, Env};

/// The server that `scripts/dev-db.sh` starts.
pub const DEFAULT_URL: &str = "postgres://postgres@127.0.0.1:54318/stacship";

#[config::section]
fn database(env: &Env) -> Database {
    let mut database = Database::from_env(env);

    database
        .add_connection("postgres", ConnectionConfig::new(DEFAULT_URL))
        .apply_env(env);

    database
}
