use laravel::config::Section;

use super::database::DEFAULT_URL;

/// Where customer projects' databases are created.
#[derive(Clone, Section)]
pub struct Projects {
    /// A superuser on the Postgres server for projects. Without it, they share the control database's server.
    #[env("PROJECT_SERVER_URL")]
    pub server_url: Option<String>,

    #[env("DATABASE_URL", default = DEFAULT_URL.to_owned())]
    pub control_url: String,

    /// Connections to all projects together, for each process. Three processes and their own connections to the
    /// control database (10 each) must fit in Postgres's `max_connections`, which is 100 unless changed.
    #[env("PROJECT_MAX_CONNECTIONS", default = 20)]
    pub max_connections: usize,

    /// How many statements of all projects may compute for longer than a second at the same time. With more, those of
    /// the project that computed most are stopped. Without a number, it's 3 with plans, which two processors can carry,
    /// and there is no limit without them.
    #[env("PROJECT_LONG_STATEMENTS")]
    pub long_statements: Option<usize>,
}
