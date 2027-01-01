use laravel::config::Section;

/// Who runs this server, for people who use it.
#[derive(Clone, Debug, Section)]
pub struct Contact {
    /// Answers to emails go there, and what the server says about itself.
    #[env("CONTACT_EMAIL", default = String::new())]
    pub email: String,

    /// Where the source of this StacShip is, which its license asks to show. Whoever changes StacShip and lets others
    /// use it enters the address of their own version.
    #[env("SOURCE_URL")]
    pub source: Option<String>,
}

pub fn source() -> String {
    let source = laravel::config().section::<Contact>().source.clone();

    source.unwrap_or_else(|| "https://github.com/stacship/stacship".into())
}

/// Where answers to our emails go. They come from an address that nobody reads.
pub fn reply_to() -> Vec<String> {
    let email = laravel::config().section::<Contact>().email.trim().to_owned();

    Some(email).filter(|email| !email.is_empty()).into_iter().collect()
}
