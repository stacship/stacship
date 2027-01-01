use laravel::config::Section;

/// Copies of projects' databases.
#[derive(Clone, Debug, Section)]
pub struct Backups {
    /// Another bucket than the one for files, with the same keys. It can keep copies when that one is lost.
    #[env("BACKUP_BUCKET")]
    pub bucket: Option<String>,

    /// The folder with `pg_dump` and `pg_restore`, which must be at least as new as the server. Without it, they are
    /// looked for where Ubuntu and Homebrew put version 18, and then in the `PATH`.
    #[env("POSTGRES_TOOLS")]
    pub tools: Option<String>,
}
