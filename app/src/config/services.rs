use laravel::config::Section;

#[derive(Debug, Clone, Section)]
pub struct Sentry {
    #[env("SENTRY_DSN")]
    pub dsn: Option<String>,
}

/// Where the emails of projects with their own key go. Another address is only for tests.
#[derive(Debug, Clone, Section)]
pub struct Resend {
    #[env("STACSHIP_RESEND_URL", default = "https://api.resend.com".to_owned())]
    pub url: String,
}

/// Emails of projects that have no key of their own.
#[derive(Debug, Clone, Section)]
pub struct SharedEmails {
    /// Of all projects together. Not those that StacShip sends to the people who build with it.
    #[env("SHARED_EMAILS_A_DAY")]
    pub a_day: Option<u32>,
}

/// How jobs reach customers' servers.
#[derive(Debug, Clone, Section)]
pub struct Jobs {
    /// Also call `http://` and private addresses. For development, or a server of one's own that only its owner uses:
    /// with customers of others, they could reach everything that this server can.
    #[env("STACSHIP_LOCAL_JOB_URLS", default = false)]
    pub local_urls: bool,
}

/// Where Google and Apple sign people in. Other addresses are only for tests, with `/authorize`, `/token` and `/keys`.
#[derive(Debug, Clone, Section)]
pub struct IdentityProviders {
    #[env("STACSHIP_GOOGLE_URL")]
    pub google: Option<String>,
    #[env("STACSHIP_APPLE_URL")]
    pub apple: Option<String>,
}

/// What stands between visitors and this server.
#[derive(Debug, Clone, Section)]
pub struct Proxies {
    /// The addresses or networks of our own proxy, such as `127.0.0.1` for Caddy on the same machine. Only what comes
    /// from there may say who the visitor is. Without one, nobody may.
    #[env("TRUSTED_PROXIES", separator = ",", default = Vec::new())]
    pub trusted: Vec<String>,
}
