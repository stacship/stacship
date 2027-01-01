use laravel::config::Section;

/// Any mail server, for `MAIL_MAILER=smtp`.
#[derive(Clone, Debug, Section)]
pub struct Smtp {
    #[env("SMTP_HOST", default = String::new())]
    pub host: String,
    /// 465 for `tls`, 587 for `starttls` and 25 for `none` when it's empty.
    #[env("SMTP_PORT")]
    pub port: Option<u16>,
    /// `tls` from the start, `starttls`, or `none` for a server on the same machine.
    #[env("SMTP_ENCRYPTION", default = String::from("starttls"))]
    pub encryption: String,
    #[env("SMTP_USERNAME", default = String::new())]
    pub username: String,
    #[env("SMTP_PASSWORD", default = String::new())]
    pub password: String,
    /// A file with the certificate of whoever signed the server's own, if that isn't a public authority. It also counts
    /// for the servers of projects.
    #[env("SMTP_AUTHORITY", default = String::new())]
    pub authority: String,
    /// Whether projects can use mail servers with private addresses. Only for a StacShip whose projects are all your own:
    /// others could find out what else runs in your network.
    #[env("STACSHIP_LOCAL_SMTP", default = false)]
    pub local_for_projects: bool,
}
