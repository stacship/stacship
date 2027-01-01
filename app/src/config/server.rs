use std::path::PathBuf;

use laravel::config::Section;

/// Watching this server, for whoever runs it.
#[derive(Clone, Debug, Section)]
pub struct Server {
    /// Who gets an email when something is wrong. Several with commas.
    #[env("SERVER_EMAIL", separator = ",", default = Vec::new())]
    pub emails: Vec<String>,

    /// An address of an outside service, such as Healthchecks.io, that is asked every minute while all is well. The
    /// service writes to you when it hears nothing, so you also know when the whole server is gone.
    #[env("SERVER_PING_URL")]
    pub ping_url: Option<String>,

    /// Whoever reads `/metrics` sends it as a bearer token. Without one, there is no such page.
    #[env("METRICS_TOKEN")]
    pub metrics_token: Option<String>,

    /// Where the processes of this server leave a sign that they are alive.
    #[env("SERVER_STATE", default = PathBuf::from("storage/framework/server"))]
    pub state: PathBuf,

    /// A file that is touched after each nightly copy of the whole server. `deploy/backup/setup.sh` sets it.
    #[env("SERVER_BACKUP_SIGN")]
    pub backup_sign: Option<PathBuf>,
}
