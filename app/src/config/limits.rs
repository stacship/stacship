use laravel::config::Section;

/// What each project may use on this server. A number here counts for everyone, whatever plan their team has. Without
/// one, it comes from the plan, and on a server without plans most things have no limit.
#[derive(Clone, Debug, Section)]
pub struct Limits {
    /// Projects in one team.
    #[env("LIMIT_PROJECTS")]
    pub projects: Option<i64>,
    #[env("LIMIT_DATABASE_MB")]
    pub database_mb: Option<i64>,
    #[env("LIMIT_FILES_MB")]
    pub files_mb: Option<i64>,
    /// In a second.
    #[env("LIMIT_REQUESTS")]
    pub requests: Option<u32>,
    /// What agents may compute in a month.
    #[env("LIMIT_COMPUTING_MINUTES")]
    pub computing_minutes: Option<i64>,
    /// At the same time.
    #[env("LIMIT_RUNS")]
    pub runs: Option<usize>,
    #[env("LIMIT_WATCHERS")]
    pub watchers: Option<usize>,
    /// For each process.
    #[env("LIMIT_CONNECTIONS")]
    pub connections: Option<usize>,
    /// How long queries may take together, in seconds of each second, for each process.
    #[env("LIMIT_DATABASE_TIME")]
    pub database_time: Option<f64>,
    /// What changes may write to Postgres's log in a day.
    #[env("LIMIT_WRITTEN_MB")]
    pub written_mb: Option<i64>,
    /// What the runs, jobs and agents of a project may take in StacShip's own database.
    #[env("LIMIT_KEPT_MB")]
    pub kept_mb: Option<i64>,
    /// Requests to other servers in a second, by agents and for jobs.
    #[env("LIMIT_OUTSIDE_REQUESTS")]
    pub outside_requests: Option<u32>,
    /// To the app's users in a day, from StacShip's address.
    #[env("LIMIT_EMAILS")]
    pub emails: Option<u32>,
    #[env("LIMIT_ACTIVITY_DAYS")]
    pub activity_days: Option<i64>,
    /// For how many days back a project's database can be restored.
    #[env("LIMIT_BACKUP_DAYS")]
    pub backup_days: Option<i64>,
}
