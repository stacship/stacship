//! Emails through a mail server, which is a small one of our own here.

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex};

use app::models::Project;
use app::services::auth_settings::AuthSettings;
use app::services::emails::{self, Reason};
use app::services::project_connections::ProjectConnections;
use app::services::secrets::{self, Use};
use laravel::Application;
use laravel::mail::{self, Attachment, Message};
use laravel::queue::Refused;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use support::ready_project;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    StartTls,
    Tls,
}

/// What the server heard, such as `MAIL FROM:<…>`, and the emails themselves.
type Heard = Arc<Mutex<Vec<String>>>;

struct MailServer {
    port: u16,
    heard: Heard,
}

/// Certificates that only these tests trust. Made once, by the same program that servers use.
static CERTIFICATES: LazyLock<PathBuf> = LazyLock::new(|| {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("smtp-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("names"),
        "subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE",
    )
    .unwrap();
    for command in [
        "req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 2 -subj /CN=Tests",
        "req -newkey rsa:2048 -nodes -keyout server.key -out server.csr -subj /CN=localhost",
        "x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out server.pem -days 2 -extfile names",
    ] {
        let made = Command::new("openssl")
            .args(command.split(' '))
            .current_dir(&folder)
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    }

    folder
});

static PLAIN: LazyLock<MailServer> = LazyLock::new(|| MailServer::start(Kind::Plain));
static STARTTLS: LazyLock<MailServer> = LazyLock::new(|| MailServer::start(Kind::StartTls));
static TLS: LazyLock<MailServer> = LazyLock::new(|| MailServer::start(Kind::Tls));

impl MailServer {
    /// On a thread of its own, so that all tests can use it.
    fn start(kind: Kind) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = Heard::default();
        let (chain, key) = (CERTIFICATES.join("server.pem"), CERTIFICATES.join("server.key"));
        let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_file(chain).unwrap()],
                PrivateKeyDer::from_pem_file(key).unwrap(),
            )
            .unwrap();
        let tls = TlsAcceptor::from(Arc::new(config));
        let all = heard.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            runtime.unwrap().block_on(async move {
                let listener = TcpListener::from_std(listener).unwrap();
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(serve(stream, tls.clone(), kind, all.clone()));
                }
            });
        });

        Self { port, heard }
    }

    fn heard(&self) -> Vec<String> {
        self.heard.lock().unwrap().clone()
    }

    /// The last email to this person, with its headers.
    fn last_to(&self, person: &str) -> String {
        let email = |text: &String| text.contains("Subject:") && text.contains(person);

        self.heard().into_iter().rfind(email).unwrap_or_default()
    }
}

async fn serve(stream: TcpStream, tls: TlsAcceptor, kind: Kind, heard: Heard) {
    if kind == Kind::Tls {
        if let Ok(stream) = tls.accept(stream).await {
            talk(stream, kind, true, &heard).await;
        }
    } else if let Some(stream) = talk(stream, kind, false, &heard).await
        && let Ok(stream) = tls.accept(stream).await
    {
        talk(stream, kind, true, &heard).await;
    }
}

/// Answer one client. Returns the connection once it asks for encryption.
async fn talk<S: AsyncRead + AsyncWrite + Unpin>(stream: S, kind: Kind, encrypted: bool, heard: &Heard) -> Option<S> {
    let mut stream = BufReader::new(stream);
    if kind != Kind::StartTls || !encrypted {
        stream.write_all(b"220 localhost\r\n").await.ok()?;
    }
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let line = line.trim_end().to_owned();
        let answer = match line.split([' ', ':']).next().unwrap_or_default() {
            "EHLO" if encrypted => "250-localhost\r\n250 AUTH PLAIN",
            "EHLO" if kind == Kind::StartTls => "250-localhost\r\n250 STARTTLS",
            "EHLO" => "250 localhost",
            "STARTTLS" => {
                heard.lock().unwrap().push(line);
                stream.write_all(b"220 go on\r\n").await.ok()?;
                return Some(stream.into_inner());
            }
            // `stacship` and `right`...
            "AUTH" if line.ends_with("AHN0YWNzaGlwAHJpZ2h0") => "235 welcome",
            "AUTH" => "535 wrong name or password",
            "RCPT" if line.contains("nobody@") => "550 there is nobody with this address",
            "RCPT" if line.contains("busy@") => "451 try again later",
            "DATA" => {
                stream.write_all(b"354 go on\r\n").await.ok()?;
                let mut text = String::new();
                while !text.ends_with("\r\n.\r\n") {
                    stream.read_line(&mut text).await.ok()?;
                }
                heard.lock().unwrap().push(text);
                "250 taken"
            }
            _ => "250 fine",
        };
        heard.lock().unwrap().push(line);
        stream.write_all(format!("{answer}\r\n").as_bytes()).await.ok()?;
    }
}

fn with(server: &MailServer, encryption: &str, more: &[(&str, &str)]) -> Application {
    let (port, authority) = (server.port.to_string(), CERTIFICATES.join("ca.pem"));
    let mut settings = vec![
        ("MAIL_MAILER", "smtp"),
        ("MAIL_FROM_ADDRESS", "stacship@example.com"),
        ("APP_URL", "https://stacship.example.com"),
        ("SMTP_HOST", "localhost"),
        ("SMTP_PORT", &port),
        ("SMTP_ENCRYPTION", encryption),
        ("SMTP_USERNAME", "stacship"),
        ("SMTP_PASSWORD", "right"),
        ("SMTP_AUTHORITY", authority.to_str().unwrap()),
        ("STACSHIP_LOCAL_SMTP", "true"),
    ];
    settings.extend(more);
    settings
        .into_iter()
        .fold(app::testing::configure(), |app, (name, value)| {
            app.with_env(name, value)
        })
        .create()
}

async fn send(to: &str) -> laravel::Result<()> {
    let email = Message::new()
        .bcc("hidden@example.com")
        .subject("Hello")
        .html("<p>Grüße an Žofie</p>\n.\n<p>after a line with one dot</p>")
        .text("Grüße")
        .attach(Attachment::from_bytes(vec![7_u8; 100_000], "ä.txt"));
    mail::to(to).send(email).await?;

    Ok(())
}

/// The error, and whether nobody tries again.
async fn fails(to: &str) -> (String, bool) {
    let error = send(to).await.unwrap_err();

    (format!("{error:#}"), error.is::<Refused>())
}

const NOBODY: &[(&str, &str)] = &[("SMTP_USERNAME", ""), ("SMTP_PASSWORD", "")];

fn without_encryption() -> Application {
    with(&PLAIN, "none", NOBODY)
}

fn starttls() -> Application {
    with(&STARTTLS, "starttls", &[])
}

fn tls() -> Application {
    with(&TLS, "tls", &[])
}

#[laravel::test(app = without_encryption)]
async fn a_server_on_the_same_machine_needs_no_encryption(_app: Application) -> laravel::Result<()> {
    send("plain@example.com").await?;
    let heard = PLAIN.heard();
    assert!(heard.contains(&"EHLO stacship.example.com".into()), "{heard:?}");
    assert!(heard.contains(&"MAIL FROM:<stacship@example.com>".into()), "{heard:?}");
    assert!(heard.contains(&"RCPT TO:<hidden@example.com>".into()), "{heard:?}");
    let email = PLAIN.last_to("plain@example.com");
    assert!(!email.contains("hidden@"), "nobody sees who else got it: {email}");

    Ok(())
}

#[laravel::test(app = starttls)]
async fn starttls_comes_before_the_password(_app: Application) -> laravel::Result<()> {
    send("starttls@example.com").await?;
    assert!(!STARTTLS.last_to("starttls@example.com").is_empty());
    let heard = STARTTLS.heard();
    let of = |what: &str| heard.iter().position(|line| line.starts_with(what)).unwrap();
    assert!(of("STARTTLS") < of("AUTH"));

    Ok(())
}

#[laravel::test(app = tls)]
async fn the_server_decides_who_gets_an_email(_app: Application) -> laravel::Result<()> {
    send("first@example.com").await?;
    send("second@example.com").await?;
    assert!(!TLS.last_to("second@example.com").is_empty());

    let (error, is_final) = fails("nobody@example.com").await;
    assert!(is_final && error.contains("there is nobody"), "{error}");
    let (error, is_final) = fails("busy@example.com").await;
    assert!(!is_final && error.contains("try again later"), "{error}");

    Ok(())
}

fn with_a_wrong_password() -> Application {
    with(&TLS, "tls", &[("SMTP_PASSWORD", "mistyped")])
}

#[laravel::test(app = with_a_wrong_password)]
async fn a_wrong_password_is_never_shown(_app: Application) {
    let (error, is_final) = fails("ada@example.com").await;
    assert!(is_final && error.contains("wrong name or password"), "{error}");
    assert!(!error.contains("mistyped"), "{error}");
}

fn with_a_stranger() -> Application {
    with(&TLS, "tls", &[("SMTP_AUTHORITY", "")])
}

#[laravel::test(app = with_a_stranger)]
async fn a_certificate_of_a_stranger_is_refused(_app: Application) {
    fails("stranger@example.com").await;
    assert_eq!(TLS.last_to("stranger@example.com"), "");
}

fn without_the_encryption_we_want() -> Application {
    with(&PLAIN, "starttls", &[])
}

#[laravel::test(app = without_the_encryption_we_want)]
async fn nothing_is_sent_without_the_encryption_from_the_settings(_app: Application) {
    fails("readable@example.com").await;
    assert_eq!(PLAIN.last_to("readable@example.com"), "");
}

fn with_a_readable_password() -> Application {
    with(&PLAIN, "none", &[("SMTP_HOST", "mail.example.com")])
}

#[laravel::test(app = with_a_readable_password)]
async fn a_password_never_travels_readable(_app: Application) {
    assert!(fails("ada@example.com").await.0.contains("readable"));
}

/// Sends an email of the project to one of its users.
async fn tell(project: &Project, to: &str) -> laravel::Result<Option<String>> {
    let reason = Reason::PasswordChanged;
    let connections = laravel::resolve::<ProjectConnections>().await?;
    emails::deliver(&connections, project.id, to, &reason).await?;

    Ok(project.fresh().await?.unwrap().email_problem)
}

async fn bistro(server: &str) -> laravel::Result<Project> {
    let (_, project) = ready_project("Bistro").await?;
    let settings = AuthSettings {
        sender: Some("Bistro <hello@bistro.example>".into()),
        ..AuthSettings::default()
    };
    Project::query()
        .filter(Project::id.eq(project.id))
        .update()
        .auth_settings(settings)
        .await?;
    secrets::set(&project, "SMTP_URL", server, Use::Name).await?;

    Ok(project)
}

#[laravel::test(app = without_encryption)]
async fn a_project_has_a_mail_server_of_its_own(_app: Application) -> laravel::Result<()> {
    let project = bistro(&format!("smtps://stacship:right@127.0.0.1:{}", TLS.port)).await?;
    assert_eq!(tell(&project, "guest@example.com").await?, None);
    let email = TLS.last_to("guest@example.com");
    assert!(email.contains("hello@bistro.example"), "{email}");
    assert_eq!(
        PLAIN.last_to("guest@example.com"),
        "",
        "it didn't go through StacShip's own"
    );

    // What the server says is told to whoever deploys, but not the password...
    let wrong = format!("smtp://stacship:mistyped@127.0.0.1:{}", STARTTLS.port);
    secrets::set(&project, "SMTP_URL", &wrong, Use::Name).await?;
    let problem = tell(&project, "guest@example.com").await?.unwrap();
    assert!(
        problem.contains("wrong name or password") && !problem.contains("mistyped"),
        "{problem}"
    );

    Ok(())
}

#[laravel::test]
async fn a_project_only_reaches_public_mail_servers(_app: Application) -> laravel::Result<()> {
    let project = bistro("smtps://stacship:right@127.0.0.1:465").await?;
    let problem = tell(&project, "guest@example.com").await?.unwrap();
    assert!(problem.contains("isn't public"), "{problem}");

    for wrong in ["smtps://127.0.0.1:465", "smtps://stacship:right@mail.example.com:22"] {
        assert!(secrets::set(&project, "SMTP_URL", wrong, Use::Name).await.is_err());
    }

    Ok(())
}
