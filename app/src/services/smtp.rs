//! Sends emails through any mail server: StacShip's own with `MAIL_MAILER=smtp`, and those of projects with the secret
//! `SMTP_URL`.

use std::net::ToSocketAddrs;
use std::time::Duration;

use laravel::http::client::reqwest::Url;
use laravel::mail::{Address, Email, SentMessage, Transport};
use laravel::queue::Refused;
use laravel::task;
use lettre::address::Envelope;
use lettre::transport::smtp::PoolConfig;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::transport::smtp::extension::ClientId;
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use percent_encoding::percent_decode_str;

use super::outside_requests::is_public;
use crate::config::smtp::Smtp;

/// Where mail servers take emails from people with a password. Others would let a project look for open doors elsewhere.
const PORTS: [u16; 5] = [465, 587, 2465, 2525, 2587];
const PATIENCE: Duration = Duration::from_secs(20);

pub struct SmtpTransport(AsyncSmtpTransport<Tokio1Executor>);

impl SmtpTransport {
    pub fn new(config: &Smtp) -> laravel::Result<Self> {
        if config.host.is_empty() {
            return Err(laravel::Error::msg("SMTP_HOST is empty"));
        }
        let (port, tls) = match config.encryption.as_str() {
            "tls" => (465, Tls::Wrapper(parameters(&config.host, &config.authority)?)),
            // Never goes on without encryption when the server doesn't offer it...
            "starttls" => (587, Tls::Required(parameters(&config.host, &config.authority)?)),
            "none" if !config.password.is_empty() && !is_here(&config.host) => {
                return Err(laravel::Error::msg(
                    "SMTP_ENCRYPTION is `none`, so SMTP_PASSWORD would be readable on its way",
                ));
            }
            "none" => (25, Tls::None),
            other => {
                return Err(laravel::Error::msg(format!(
                    "SMTP_ENCRYPTION is `{other}`, but has to be `tls`, `starttls` or `none`"
                )));
            }
        };

        Ok(Self::to(
            &config.host,
            config.port.unwrap_or(port),
            tls,
            &config.username,
            &config.password,
        ))
    }

    /// The server of a project, with an address that everyone can reach.
    pub(super) async fn of_project(server: &ProjectServer) -> laravel::Result<Self> {
        let config = laravel::config().section::<Smtp>().clone();
        let name = (server.host.clone(), server.port);
        let found = task::spawn_blocking(move || name.to_socket_addrs())
            .await?
            .map_err(|error| laravel::Error::msg(format!("{} can't be found: {error}", server.host)))?;
        let mut found: Vec<_> = found.map(|address| address.ip()).collect();
        // Many servers have no IPv6...
        found.sort_by_key(|address| address.is_ipv6());
        if !config.local_for_projects && !found.iter().copied().all(is_public) {
            return Err(Refused::new(format!("{} has an address that isn't public", server.host)).into());
        }
        let address = found
            .first()
            .ok_or_else(|| laravel::Error::msg(format!("{} has no address", server.host)))?;
        let parameters = parameters(&server.host, &config.authority)?;
        let tls = if server.is_encrypted_from_the_start {
            Tls::Wrapper(parameters)
        } else {
            Tls::Required(parameters)
        };

        // The address that was checked, because the name could lead elsewhere a moment later...
        Ok(Self::to(
            &address.to_string(),
            server.port,
            tls,
            &server.username,
            &server.password,
        ))
    }

    fn to(address: &str, port: u16, tls: Tls, username: &str, password: &str) -> Self {
        let mut transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(address)
            .port(port)
            .tls(tls)
            .timeout(Some(PATIENCE))
            // Nothing stays open while there are no emails.
            .pool_config(PoolConfig::new().min_idle(0).max_size(2).idle_timeout(PATIENCE));
        // Many servers want to hear a real name...
        if let Some(name) = Url::parse(&laravel::config().app.url)
            .ok()
            .and_then(|url| url.domain().map(str::to_owned))
        {
            transport = transport.hello_name(ClientId::Domain(name));
        }
        if !username.is_empty() {
            transport = transport.credentials(Credentials::new(username.into(), password.into()));
        }

        Self(transport.build())
    }
}

impl Transport for SmtpTransport {
    async fn send(&self, email: &Email) -> laravel::Result<SentMessage> {
        let to = email.to().iter().chain(email.cc()).chain(email.bcc());
        let envelope = Envelope::new(Some(address(email.from())?), to.map(address).collect::<Result<_, _>>()?)?;

        match self.0.send_raw(&envelope, &email.to_mime().await?).await {
            Ok(_) => Ok(SentMessage::new(email.id())),
            // Trying again wouldn't help...
            Err(error) if error.is_permanent() => {
                Err(Refused::new(format!("the mail server refused the email: {error}")).into())
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// What a project saves as `SMTP_URL`.
#[derive(PartialEq, Eq)]
pub(super) struct ProjectServer {
    host: String,
    port: u16,
    is_encrypted_from_the_start: bool,
    username: String,
    password: String,
}

impl ProjectServer {
    /// Read `smtps://name:password@smtp.example.com:465` or `smtp://…:587`. Both are encrypted, the second one with
    /// STARTTLS.
    pub fn parse(url: &str) -> Option<Self> {
        Self::read(url, laravel::config().section::<Smtp>().local_for_projects)
    }

    fn read(url: &str, on_any_port: bool) -> Option<Self> {
        let url = Url::parse(url.trim()).ok()?;
        let is_encrypted_from_the_start = match url.scheme() {
            "smtps" => true,
            "smtp" => false,
            _ => return None,
        };
        let decode = |text: &str| {
            let text = percent_decode_str(text).decode_utf8().ok()?;
            Some(text.into_owned()).filter(|text| !text.is_empty() && !text.contains(char::is_control))
        };
        let port = url
            .port()
            .unwrap_or(if is_encrypted_from_the_start { 465 } else { 587 });
        let is_plain = matches!(url.path(), "" | "/") && url.query().is_none() && url.fragment().is_none();

        (is_plain && (on_any_port || PORTS.contains(&port))).then_some(Self {
            host: url.host_str().filter(|host| host.contains('.'))?.to_ascii_lowercase(),
            port,
            is_encrypted_from_the_start,
            username: decode(url.username())?,
            password: decode(url.password()?)?,
        })
    }
}

fn parameters(host: &str, authority: &str) -> laravel::Result<TlsParameters> {
    let mut parameters = TlsParameters::builder(host.to_owned());
    if !authority.is_empty() {
        let certificate = std::fs::read(authority)
            .map_err(|error| laravel::Error::msg(format!("SMTP_AUTHORITY can't be read: {error}")))?;
        parameters = parameters.add_root_certificate(Certificate::from_pem(&certificate)?);
    }

    Ok(parameters.build()?)
}

fn is_here(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

fn address(address: &Address) -> laravel::Result<lettre::Address> {
    Ok(address.email().parse()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_projects_server_is_encrypted_and_has_a_password() {
        let server =
            ProjectServer::read("smtps://ada%40bistro.example:p%2Fw%3A%40rd@SMTP.bistro.example", false).unwrap();
        assert_eq!((server.host.as_str(), server.port), ("smtp.bistro.example", 465));
        assert!(server.is_encrypted_from_the_start);
        assert_eq!(
            (server.username.as_str(), server.password.as_str()),
            ("ada@bistro.example", "p/w:@rd")
        );
        let server = ProjectServer::read(" smtp://ada:secret@smtp.bistro.example:2525/\n", false).unwrap();
        assert_eq!((server.port, server.is_encrypted_from_the_start), (2525, false));
        for wrong in [
            "",
            "smtp.bistro.example",
            "https://ada:secret@smtp.bistro.example",
            "smtps://smtp.bistro.example",
            "smtps://ada@smtp.bistro.example",
            "smtps://:secret@smtp.bistro.example",
            "smtps://ada:secret@localhost",
            "smtps://ada:secret@smtp.bistro.example:22",
            "smtp://ada:secret@smtp.bistro.example:25",
            "smtps://ada:secret@smtp.bistro.example/inbox",
            "smtps://ada:secret@smtp.bistro.example?tls=none",
            "smtps://ada:a%0D%0Ab@smtp.bistro.example",
        ] {
            assert!(ProjectServer::read(wrong, false).is_none(), "{wrong}");
        }
    }
}
