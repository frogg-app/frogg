//! Settings › Email: the daemon's own SMTP settings, used only to mail one-time codes.
//! No settings, no mail: email then simply stays unverified.
//!
//! A small SMTP client (implicit TLS, STARTTLS or plain on loopback-style relays),
//! AUTH PLAIN or LOGIN, rustls with the bundled web roots. The password lives in identity.db
//! (0600) and never goes back out over the wire.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::rustls::{pki_types::ServerName, ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

use super::IdentityStore;

const META_KEY: &str = "smtp";
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    /// `tls` (implicit, 465), `starttls` (587) or `none`.
    pub security: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    pub from: String,
}

impl SmtpConfig {
    pub fn load(store: &IdentityStore) -> Option<SmtpConfig> {
        store
            .meta(META_KEY)
            .and_then(|raw| serde_json::from_str::<SmtpConfig>(&raw).ok())
            .filter(|c| !c.host.is_empty() && !c.from.is_empty())
    }

    pub fn save(&self, store: &IdentityStore) -> bool {
        store.set_meta(META_KEY, &serde_json::to_string(self).unwrap_or_default())
    }

    /// Whether `other` signs in to the same server as the same user, just as protected.
    pub fn same_sign_in(&self, other: &SmtpConfig) -> bool {
        self.host.eq_ignore_ascii_case(&other.host)
            && self.port == other.port
            && self.security == other.security
            && self.username == other.username
    }

    pub fn clear(store: &IdentityStore) -> bool {
        store.set_meta(META_KEY, "")
    }

    /// What `email.config.get` shows: everything but the password.
    pub fn to_wire(config: Option<&SmtpConfig>) -> Value {
        match config {
            Some(c) => json!({
                "configured": true, "host": c.host, "port": c.port, "security": c.security,
                "username": c.username, "from": c.from, "hasPassword": !c.password.is_empty(),
            }),
            None => json!({
                "configured": false, "host": "", "port": 587, "security": "starttls",
                "username": "", "from": "", "hasPassword": false,
            }),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let clean = |s: &str| !s.chars().any(|c| c == '\r' || c == '\n' || c == '\0');
        if self.host.trim().is_empty() || !clean(&self.host) || self.host.contains(' ') {
            return Err("Enter the SMTP host".into());
        }
        if self.port == 0 {
            return Err("Enter the SMTP port".into());
        }
        if !matches!(self.security.as_str(), "tls" | "starttls" | "none") {
            return Err("Security must be tls, starttls or none".into());
        }
        if super::identifiers::normalize("email", &self.from).is_none() || !clean(&self.from) {
            return Err("Enter a valid From address".into());
        }
        if !clean(&self.username) || !clean(&self.password) {
            return Err("Invalid characters in the credentials".into());
        }
        if self.security == "none" && !self.username.is_empty() && !loopback(&self.host) {
            return Err("Use TLS or STARTTLS to sign in to a remote mail server".into());
        }
        Ok(())
    }
}

/// True for hosts on this machine, where unencrypted AUTH never leaves the box.
fn loopback(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost")
        || h.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

fn tls() -> TlsConnector {
    static CFG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    let cfg = CFG.get_or_init(|| {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        #[allow(deprecated)]
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        Arc::new(
            ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("rustls protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    });
    TlsConnector::from(cfg.clone())
}

async fn upgrade(stream: Box<dyn Stream>, host: &str) -> Result<Box<dyn Stream>, String> {
    let name = ServerName::try_from(host.to_string()).map_err(|_| "Invalid SMTP host name")?;
    let tls = tls()
        .connect(name, stream)
        .await
        .map_err(|e| format!("TLS with the mail server failed: {e}"))?;
    Ok(Box::new(tls))
}

struct Session {
    io: BufReader<Box<dyn Stream>>,
}

impl Session {
    async fn reply(&mut self) -> Result<(u16, String), String> {
        let mut text = String::new();
        loop {
            let mut line = String::new();
            let n = self
                .io
                .read_line(&mut line)
                .await
                .map_err(|e| format!("Mail server read failed: {e}"))?;
            if n == 0 {
                return Err("Mail server closed the connection".into());
            }
            text.push_str(&line);
            if line.len() < 4 || line.as_bytes()[3] != b'-' {
                let code = line.get(..3).and_then(|c| c.parse().ok()).unwrap_or(0);
                return Ok((code, text));
            }
        }
    }

    async fn expect(&mut self, ok: &[u16]) -> Result<String, String> {
        let (code, text) = self.reply().await?;
        if ok.contains(&code) {
            Ok(text)
        } else {
            Err(format!("Mail server refused: {}", text.trim()))
        }
    }

    async fn cmd(&mut self, line: &str, ok: &[u16]) -> Result<String, String> {
        self.io
            .get_mut()
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .map_err(|e| format!("Mail server write failed: {e}"))?;
        self.expect(ok).await
    }
}

/// The sign-in methods an EHLO reply offers, upper case. Older servers write `AUTH=`.
fn auth_methods(ehlo: &str) -> Vec<String> {
    ehlo.lines()
        .filter_map(|line| line.get(4..))
        .map(str::to_ascii_uppercase)
        .filter_map(|line| {
            let rest = line.strip_prefix("AUTH")?;
            rest.starts_with([' ', '=']).then(|| rest.to_string())
        })
        .flat_map(|rest| {
            rest.split([' ', '=', '\t'])
                .filter(|m| !m.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Signs in with PLAIN, else LOGIN, whichever `ehlo` (the reply on the connection as it
/// is now, so after STARTTLS) offers.
async fn sign_in(s: &mut Session, ehlo: &str, config: &SmtpConfig) -> Result<(), String> {
    let encode = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
    let methods = auth_methods(ehlo);
    let offers = |name: &str| methods.iter().any(|m| m == name);
    let (user, password) = (encode(&config.username), encode(&config.password));
    let plain = encode(&format!("\0{}\0{}", config.username, config.password));
    let result = if offers("PLAIN") {
        s.cmd(&format!("AUTH PLAIN {plain}"), &[235]).await
    } else if offers("LOGIN") {
        match s.cmd("AUTH LOGIN", &[334]).await {
            Ok(_) => match s.cmd(&user, &[334]).await {
                Ok(_) => s.cmd(&password, &[235]).await,
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        }
    } else if methods.is_empty() {
        return Err("The mail server does not offer a sign-in on this connection".into());
    } else {
        return Err(format!(
            "The mail server offers no password sign-in Frogg supports (PLAIN or LOGIN), only {}. \
             Signing in with OAuth is not supported",
            methods.join(", ")
        ));
    };
    result.map(|_| ()).map_err(|error| {
        // The error quotes the server, and a server may quote what it was sent.
        let secrets = [&config.password, &password, &plain];
        if secrets.iter().any(|x| !x.is_empty() && error.contains(*x)) {
            "Mail server refused the sign-in".into()
        } else {
            error
        }
    })
}

/// The message as sent after DATA: headers, dot-stuffed body, terminator.
pub fn compose(from: &str, to: &str, subject: &str, body: &str) -> String {
    let date = rfc5322_now();
    let id = uuid::Uuid::new_v4().simple();
    let domain = from.split('@').nth(1).unwrap_or("frogg.local");
    let mut out = format!(
        "From: Frogg <{from}>\r\nTo: <{to}>\r\nSubject: {subject}\r\nDate: {date}\r\n\
         Message-ID: <{id}@{domain}>\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n"
    );
    for line in body.lines() {
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str(".\r\n");
    out
}

/// `Thu, 01 Jan 1970 00:00:00 +0000`, now, in UTC.
fn rfc5322_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    rfc5322(secs)
}

fn rfc5322(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    const WD: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MO: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} +0000",
        WD[days.rem_euclid(7) as usize],
        d,
        MO[(m - 1) as usize],
        y,
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Sends one plain-text mail.
pub async fn send(config: &SmtpConfig, to: &str, subject: &str, body: &str) -> Result<(), String> {
    config.validate()?;
    if to
        .chars()
        .any(|c| c == '\r' || c == '\n' || c == '<' || c == '>')
    {
        return Err("Invalid recipient".into());
    }
    tokio::time::timeout(TIMEOUT, async {
        let host = config.host.trim();
        let tcp = TcpStream::connect((host, config.port))
            .await
            .map_err(|e| format!("Cannot reach the mail server: {e}"))?;
        let mut stream: Box<dyn Stream> = Box::new(tcp);
        if config.security == "tls" {
            stream = upgrade(stream, host).await?;
        }
        let mut s = Session {
            io: BufReader::new(stream),
        };
        s.expect(&[220]).await?;
        let mut ehlo = s.cmd("EHLO frogg", &[250]).await?;
        if config.security == "starttls" {
            s.cmd("STARTTLS", &[220]).await?;
            let plain = s.io.into_inner();
            s = Session {
                io: BufReader::new(upgrade(plain, host).await?),
            };
            ehlo = s.cmd("EHLO frogg", &[250]).await?;
        }
        if !config.username.is_empty() {
            sign_in(&mut s, &ehlo, config).await?;
        }
        s.cmd(&format!("MAIL FROM:<{}>", config.from.trim()), &[250])
            .await?;
        s.cmd(&format!("RCPT TO:<{to}>"), &[250, 251]).await?;
        s.cmd("DATA", &[354]).await?;
        let message = compose(config.from.trim(), to, subject, body);
        s.io.get_mut()
            .write_all(message.as_bytes())
            .await
            .map_err(|e| format!("Mail server write failed: {e}"))?;
        s.expect(&[250]).await?;
        let _ = s.cmd("QUIT", &[221]).await;
        Ok(())
    })
    .await
    .map_err(|_| "The mail server timed out".to_string())?
}

/// Blocking wrapper for the synchronous RPC handler (which runs in `block_in_place`).
pub fn send_blocking(
    config: &SmtpConfig,
    to: &str,
    subject: &str,
    body: &str,
) -> Result<(), String> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle.block_on(send(config, to, subject, body)),
        Err(_) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?
            .block_on(send(config, to, subject, body)),
    }
}

pub fn otp_mail(code: &str) -> (String, String) {
    (
        format!("Your Frogg code: {code}"),
        format!(
            "Your Frogg verification code is {code}.\n\nIt expires in 10 minutes. If you did not ask for it, ignore this mail."
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn dot_stuffs_and_terminates() {
        let m = compose("a@b.co", "c@d.co", "S", "hi\n.dot\nend");
        assert!(m.contains("\r\n\r\nhi\r\n..dot\r\nend\r\n.\r\n"));
    }

    #[test]
    fn dates() {
        assert_eq!(rfc5322(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(rfc5322(1_798_675_200), "Thu, 31 Dec 2026 00:00:00 +0000");
    }

    #[test]
    fn validates() {
        let mut c = SmtpConfig {
            host: "smtp.example.com".into(),
            port: 587,
            security: "starttls".into(),
            from: "frogg@example.com".into(),
            ..Default::default()
        };
        assert!(c.validate().is_ok());
        c.security = "none".into();
        c.username = "u".into();
        assert!(c.validate().is_err());
        c.host = "127.0.0.1".into();
        assert!(c.validate().is_ok());
        c.from = "x\r\nBcc: y@z.co".into();
        assert!(c.validate().is_err());
    }

    #[tokio::test]
    async fn talks_smtp_to_a_plain_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (r, mut w) = sock.into_split();
            let mut r = BufReader::new(r);
            let mut seen = Vec::new();
            w.write_all(b"220 hi\r\n").await.unwrap();
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let cmd = line.trim_end().to_string();
                seen.push(cmd.clone());
                let answer: &[u8] = if cmd.starts_with("EHLO") {
                    b"250-hello\r\n250 AUTH PLAIN\r\n"
                } else if cmd.starts_with("AUTH") {
                    b"235 ok\r\n"
                } else if cmd == "DATA" {
                    w.write_all(b"354 go\r\n").await.unwrap();
                    loop {
                        let mut l = String::new();
                        r.read_line(&mut l).await.unwrap();
                        seen.push(l.trim_end().to_string());
                        if l == ".\r\n" {
                            break;
                        }
                    }
                    b"250 queued\r\n"
                } else if cmd == "QUIT" {
                    w.write_all(b"221 bye\r\n").await.unwrap();
                    break;
                } else {
                    b"250 ok\r\n"
                };
                w.write_all(answer).await.unwrap();
            }
            seen
        });
        let config = SmtpConfig {
            host: "127.0.0.1".into(),
            port,
            security: "none".into(),
            username: "u".into(),
            password: "p".into(),
            from: "frogg@example.com".into(),
        };
        let (subject, body) = otp_mail("123456");
        send(&config, "ada@example.dev", &subject, &body)
            .await
            .unwrap();
        let seen = server.await.unwrap();
        assert!(seen.contains(&"MAIL FROM:<frogg@example.com>".to_string()));
        assert!(seen.contains(&"RCPT TO:<ada@example.dev>".to_string()));
        assert!(seen.iter().any(|l| l.contains("123456")));
    }

    #[test]
    fn reads_the_offered_sign_in_methods() {
        let ehlo =
            "250-mx.example.com\r\n250-AUTHORS x\r\n250-auth login XOAUTH2\r\n250 SIZE 1\r\n";
        assert_eq!(auth_methods(ehlo), ["LOGIN", "XOAUTH2"]);
        assert_eq!(auth_methods("250 AUTH=PLAIN LOGIN\r\n"), ["PLAIN", "LOGIN"]);
        assert!(auth_methods("250 hello\r\n").is_empty());
    }

    /// Signs in to a fake server that offers `offer` and answers with `replies`;
    /// returns the result and what the server was sent.
    async fn fake_sign_in(offer: &str, replies: &[&str]) -> (Result<(), String>, Vec<String>) {
        let (client, server) = tokio::io::duplex(4096);
        let replies: Vec<String> = replies.iter().map(|r| format!("{r}\r\n")).collect();
        let server = tokio::spawn(async move {
            let mut io = BufReader::new(server);
            let mut seen = Vec::new();
            let mut replies = replies.into_iter();
            let mut line = String::new();
            while io.read_line(&mut line).await.unwrap_or(0) > 0 {
                seen.push(std::mem::take(&mut line).trim_end().to_string());
                let Some(reply) = replies.next() else { break };
                io.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
            seen
        });
        let mut session = Session {
            io: BufReader::new(Box::new(client)),
        };
        let config = SmtpConfig {
            username: "user".into(),
            password: "secret".into(),
            ..Default::default()
        };
        let result = sign_in(&mut session, &format!("250 AUTH {offer}\r\n"), &config).await;
        drop(session);
        (result, server.await.unwrap())
    }

    #[tokio::test]
    async fn signs_in_the_way_the_server_offers() {
        let (result, seen) = fake_sign_in("LOGIN PLAIN", &["235 ok"]).await;
        result.unwrap();
        assert_eq!(seen, ["AUTH PLAIN AHVzZXIAc2VjcmV0"]);

        let prompts = ["334 VXNlcm5hbWU6", "334 UGFzc3dvcmQ6", "235 ok"];
        let (result, seen) = fake_sign_in("LOGIN XOAUTH2", &prompts).await;
        result.unwrap();
        assert_eq!(seen, ["AUTH LOGIN", "dXNlcg==", "c2VjcmV0"]);

        let (result, seen) = fake_sign_in("XOAUTH2", &[]).await;
        assert!(result.unwrap_err().contains("OAuth is not supported"));
        assert!(seen.is_empty(), "no password is sent: {seen:?}");
    }

    #[tokio::test]
    async fn a_refused_sign_in_never_shows_the_password() {
        let (result, _) = fake_sign_in("PLAIN", &["535 bad login"]).await;
        assert_eq!(result.unwrap_err(), "Mail server refused: 535 bad login");
        let (result, _) = fake_sign_in("PLAIN", &["500 what is AHVzZXIAc2VjcmV0"]).await;
        assert_eq!(result.unwrap_err(), "Mail server refused the sign-in");
        let echo = ["334 a", "334 b", "535 c2VjcmV0 is wrong"];
        let (result, _) = fake_sign_in("LOGIN", &echo).await;
        assert_eq!(result.unwrap_err(), "Mail server refused the sign-in");
    }
}
