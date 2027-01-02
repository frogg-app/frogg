//! Fixed addresses for sandboxes on the owner's own domain at Cloudflare.
//!
//! The owner signs in once (`cloudflared tunnel login`), which leaves a certificate for one domain.
//! Each sandbox then has a tunnel and a DNS record of its own. What Frogg made is written down
//! first (`made.json`), and only what is written down is ever deleted.
//!
//! The certificate can manage every tunnel of the owner's account. It stays in this folder, and is
//! handed to cloudflared by path, never in an argument, a log or an answer. The link to sign in
//! with is as secret: whoever has it can fetch the certificate once the owner agrees. A running
//! tunnel does not need the certificate, only its own credentials file.
//!
//! cloudflared looks in `$HOME/.cloudflared` by itself, so it always gets a home of its own here:
//! the owner's other tunnels are never read or changed.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use base64::Engine;
use http_body_util::{BodyExt, Full, Limited};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use super::accounts::Secret;
use super::records::private_dir;

/// How long the owner has to agree. cloudflared itself gives up after about as long.
const LOGIN_LIMIT: Duration = Duration::from_secs(600);
const COMMAND_LIMIT: Duration = Duration::from_secs(60);
const API: &str = "https://api.cloudflare.com/client/v4";
const LOGIN_PAGE: &str = "https://dash.cloudflare.com/argotunnel?";

type Res<T> = Result<T, String>;

/// A tunnel and a DNS record that Frogg made for a sandbox.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Made {
    pub sandbox: String,
    /// The tunnel's name, which has the sandbox's id in it.
    pub tunnel: String,
    pub tunnel_id: Option<String>,
    /// The full name, once Cloudflare has said it, or as it should be.
    pub hostname: Option<String>,
}

impl Made {
    fn target(&self) -> Option<String> {
        Some(format!("{}.cfargotunnel.com", self.tunnel_id.as_ref()?))
    }
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    /// The name has a record already, which is somebody's.
    Taken(String),
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Login {
    Idle,
    Waiting(Secret),
    Failed(String),
}

#[derive(Default, Serialize, Deserialize)]
struct Domain {
    domain: Option<String>,
}

#[derive(Deserialize)]
struct Certificate {
    #[serde(rename = "zoneID")]
    zone: String,
    #[serde(rename = "apiToken")]
    token: String,
}

pub struct Cloudflare {
    program: String,
    dir: PathBuf,
    api: String,
    login: Mutex<Login>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Held while something is made or deleted.
    working: tokio::sync::Mutex<()>,
}

impl Cloudflare {
    /// `api` is only given by tests.
    pub fn new(program: &str, guests: &Path, api: Option<String>) -> Self {
        Self {
            program: program.into(),
            dir: guests.join("cloudflare"),
            api: api.unwrap_or_else(|| API.into()),
            login: Mutex::new(Login::Idle),
            task: Mutex::default(),
            working: Default::default(),
        }
    }

    pub fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn certificate_file(&self) -> PathBuf {
        self.home().join(".cloudflared/cert.pem")
    }

    pub fn credentials(&self, sandbox: &str) -> PathBuf {
        self.dir.join("tunnels").join(format!("{sandbox}.json"))
    }

    pub fn connected(&self) -> bool {
        self.certificate_file()
            .metadata()
            .is_ok_and(|m| m.len() > 0)
    }

    pub fn login(&self) -> Login {
        self.login.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_login(&self, login: Login) {
        *self.login.lock().unwrap_or_else(|e| e.into_inner()) = login;
    }

    /// None while Cloudflare has not said it.
    pub fn domain(&self) -> Option<String> {
        let text = std::fs::read(self.dir.join("domain.json")).ok()?;
        serde_json::from_slice::<Domain>(&text).ok()?.domain
    }

    fn save_domain(&self, domain: &str) {
        let domain = Domain {
            domain: Some(domain.into()),
        };
        let _ = self.save("domain.json", &domain);
    }

    fn save(&self, name: &str, value: &impl Serialize) -> Res<()> {
        private_dir(&self.dir)?;
        let text = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
        crate::store::atomic::write_private_atomic(&self.dir.join(name), &text)
            .map_err(|e| format!("The list of addresses could not be saved: {e}"))
    }

    // ----- signing in -----

    /// Starts signing in and answers once there is a link to open. `done` is told when the owner
    /// agreed.
    pub async fn connect(self: &Arc<Self>, done: impl FnOnce() + Send + 'static) -> Res<()> {
        if self.connected() {
            return Err("A domain is connected already".into());
        }
        if matches!(self.login(), Login::Waiting(_)) {
            return Ok(());
        }
        let folder = self.home().join(".cloudflared");
        private_dir(&self.dir)?;
        private_dir(&self.home())?;
        private_dir(&folder)?;
        let mut child = cloudflared(&self.program, &self.home())
            .args(["tunnel", "login"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| missing())?;
        let mut lines = BufReader::new(child.stderr.take().expect("piped")).lines();
        let find = async {
            while let Ok(Some(line)) = lines.next_line().await {
                let word = line.split_whitespace().find(|w| w.starts_with(LOGIN_PAGE));
                if let Some(url) = word {
                    return Some(Secret::new(url));
                }
            }
            None
        };
        let Ok(Some(url)) = tokio::time::timeout(Duration::from_secs(20), find).await else {
            return Err("cloudflared gave no link to sign in with".into());
        };
        self.set_login(Login::Waiting(url));
        let me = self.clone();
        let task = tokio::spawn(async move {
            // What it says is dropped: at a failure that can be the certificate itself.
            let read = async { while let Ok(Some(_)) = lines.next_line().await {} };
            let ended = async { tokio::join!(read, child.wait()) };
            let _ = tokio::time::timeout(LOGIN_LIMIT, ended).await;
            if me.certificate().is_ok() {
                use std::os::unix::fs::PermissionsExt;
                let owner_only = std::fs::Permissions::from_mode(0o600);
                let _ = std::fs::set_permissions(me.certificate_file(), owner_only);
                if let Some(domain) = me.ask_domain().await {
                    me.save_domain(&domain);
                }
                me.set_login(Login::Idle);
                done();
            } else {
                let _ = std::fs::remove_file(me.certificate_file());
                me.set_login(Login::Failed(
                    "Cloudflare was not approved in time. Try again.".into(),
                ));
            }
        });
        *self.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
        Ok(())
    }

    /// Stops waiting. The link then leads nowhere.
    pub fn cancel(&self) {
        let task = self.task.lock().unwrap_or_else(|e| e.into_inner()).take();
        if matches!(self.login(), Login::Waiting(_)) {
            // cloudflared is killed with the task that holds it.
            if let Some(task) = task {
                task.abort();
            }
        }
        self.set_login(Login::Idle);
    }

    /// Forgets the certificate and the domain, and what was left at Cloudflare: without the
    /// certificate nothing can be done about it.
    pub fn forget(&self) -> Res<()> {
        self.cancel();
        let gone = std::fs::remove_dir_all(&self.dir);
        match gone {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("The connection could not be deleted: {e}"))
            }
            _ => Ok(()),
        }
    }

    /// Reads the certificate. No error says what is in it.
    fn certificate(&self) -> Res<Certificate> {
        let broken = || "The connection to Cloudflare is damaged. Connect again.".to_string();
        let text = std::fs::read_to_string(self.certificate_file()).map_err(|_| broken())?;
        let mut inside = false;
        let mut body = String::new();
        for line in text.lines() {
            match line.trim() {
                "-----BEGIN ARGO TUNNEL TOKEN-----" => inside = true,
                "-----END ARGO TUNNEL TOKEN-----" => inside = false,
                line if inside => body.push_str(line),
                _ => {}
            }
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(body);
        let bytes = bytes.map_err(|_| broken())?;
        serde_json::from_slice(&bytes).map_err(|_| broken())
    }

    // ----- Cloudflare's API -----

    async fn call(&self, method: &str, path: &str) -> Res<Value> {
        let certificate = self.certificate()?;
        let mut token = axum::http::HeaderValue::from_str(&format!("Bearer {}", certificate.token))
            .map_err(|_| "The connection to Cloudflare is damaged".to_string())?;
        token.set_sensitive(true);
        let request = axum::http::Request::builder()
            .method(method)
            .uri(format!("{}/zones/{}{path}", self.api, certificate.zone))
            .header("authorization", token)
            .body(Full::new(Bytes::new()))
            .map_err(|_| "Cloudflare could not be asked".to_string())?;
        let silent = |_| "Cloudflare did not answer".to_string();
        let answer = async {
            let answer = super::gateway::https_client().request(request).await;
            let answer = answer.map_err(|_| silent(()))?;
            let status = answer.status();
            let body = Limited::new(answer.into_body(), 1 << 20).collect().await;
            let body = body.map_err(|_| silent(()))?.to_bytes();
            if !status.is_success() {
                return Err(format!("Cloudflare refused ({})", status.as_u16()));
            }
            serde_json::from_slice(&body).map_err(|_| silent(()))
        };
        tokio::time::timeout(Duration::from_secs(20), answer)
            .await
            .map_err(|_| silent(()))?
    }

    /// The certificate's domain. It may not be allowed to read that; the first address then says.
    async fn ask_domain(&self) -> Option<String> {
        let zone = self.call("GET", "").await.ok()?;
        let name = zone["result"]["name"].as_str()?;
        is_domain(name).then(|| name.to_string())
    }

    /// Deletes the record of `made`, when it still leads to its tunnel.
    async fn delete_record(&self, made: &Made) -> Res<()> {
        let (Some(name), Some(target)) = (&made.hostname, made.target()) else {
            return Ok(());
        };
        let found = self
            .call("GET", &format!("/dns_records?type=CNAME&name={name}"))
            .await?;
        for record in found["result"].as_array().into_iter().flatten() {
            // Someone can have pointed the name elsewhere since. That is theirs now.
            let ours = record["type"] == "CNAME"
                && record["name"].as_str() == Some(name)
                && record["content"].as_str() == Some(target.as_str());
            if let (true, Some(id)) = (ours, record["id"].as_str()) {
                if id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    self.call("DELETE", &format!("/dns_records/{id}")).await?;
                }
            }
        }
        Ok(())
    }

    // ----- addresses -----

    pub fn made(&self) -> Vec<Made> {
        std::fs::read(self.dir.join("made.json"))
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    pub fn of(&self, sandbox: &str) -> Option<Made> {
        self.made().into_iter().find(|m| m.sandbox == sandbox)
    }

    fn note(&self, made: &Made) -> Res<()> {
        let mut all = self.made();
        all.retain(|m| m.sandbox != made.sandbox);
        all.push(made.clone());
        self.save("made.json", &all)
    }

    fn strike(&self, sandbox: &str) -> Res<()> {
        let mut all = self.made();
        all.retain(|m| m.sandbox != sandbox);
        self.save("made.json", &all)
    }

    async fn run(&self, args: &[&std::ffi::OsStr]) -> Res<(bool, String)> {
        let empty = self.dir.join("empty.yml");
        std::fs::write(&empty, "").map_err(|e| format!("Cannot write the tunnel's config: {e}"))?;
        let mut command = cloudflared(&self.program, &self.home());
        command
            .args(["tunnel", "--no-autoupdate", "--config"])
            .arg(&empty)
            .arg("--origincert")
            .arg(self.certificate_file())
            .args(args)
            // `create` prints the tunnel's token there.
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let output = tokio::time::timeout(COMMAND_LIMIT, command.output())
            .await
            .map_err(|_| "cloudflared took too long".to_string())?
            .map_err(|_| missing())?;
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        Ok((output.status.success(), said))
    }

    /// Makes `<label>.<domain>` for a sandbox. When anything fails, what was made is deleted.
    pub async fn allocate(&self, sandbox: &str, label: &str) -> Result<Made, Refused> {
        let _one = self.working.lock().await;
        let made = self.make(sandbox, label).await;
        if made.is_err() {
            let left = self.release_locked(sandbox).await;
            if !left.is_empty() {
                tracing::warn!(?left, "an address that failed left something at Cloudflare");
            }
        }
        made
    }

    async fn make(&self, sandbox: &str, label: &str) -> Result<Made, Refused> {
        let other = Refused::Other;
        let mut made = Made {
            sandbox: sandbox.into(),
            tunnel: format!("frogg-sandbox-{sandbox}"),
            tunnel_id: None,
            hostname: None,
        };
        // Before it exists, so a crash cannot leave one nobody knows of.
        self.note(&made).map_err(other)?;
        let credentials = self.credentials(sandbox);
        private_dir(credentials.parent().expect("a folder")).map_err(other)?;
        let _ = std::fs::remove_file(&credentials);
        let args = [
            "create".as_ref(),
            "--credentials-file".as_ref(),
            credentials.as_os_str(),
            made.tunnel.as_ref(),
        ];
        let (worked, said) = self.run(&args).await.map_err(other)?;
        if !worked {
            return Err(Refused::Other(reason(&said, "make a tunnel")));
        }
        let id = std::fs::read(&credentials)
            .ok()
            .and_then(|text| serde_json::from_slice::<Value>(&text).ok())
            .and_then(|v| Some(v["TunnelID"].as_str()?.to_string()))
            .filter(|id| uuid::Uuid::parse_str(id).is_ok())
            .ok_or_else(|| other("cloudflared made no usable tunnel".into()))?;
        made.tunnel_id = Some(id.clone());
        let domain = self.domain();
        made.hostname = domain.as_ref().map(|d| format!("{label}.{d}"));
        self.note(&made).map_err(other)?;
        // Without a domain Cloudflare adds the certificate's own, and says the whole name.
        let asked = made.hostname.clone().unwrap_or_else(|| label.to_string());
        // Never with --overwrite-dns.
        let args = ["route", "dns", &id, &asked].map(std::ffi::OsStr::new);
        let (worked, said) = self.run(&args).await.map_err(other)?;
        if !worked {
            // The record is not ours, whatever it is.
            made.hostname = None;
            self.note(&made).map_err(other)?;
            let lower = said.to_lowercase();
            if lower.contains("already exists") || lower.contains("code: 1003") {
                return Err(Refused::Taken(asked));
            }
            return Err(Refused::Other(reason(&said, "add the address")));
        }
        let full = routed(&said).or(made.hostname.clone());
        let full = full.ok_or_else(|| other("Cloudflare did not say the address".into()))?;
        made.hostname = Some(full.clone());
        self.note(&made).map_err(other)?;
        let expected = full
            .strip_prefix(&format!("{label}."))
            .filter(|d| is_domain(d));
        match (expected, &domain) {
            (Some(new), None) => self.save_domain(new),
            (Some(new), Some(known)) if new == known => {}
            _ => return Err(other(format!("Cloudflare made {full} instead"))),
        }
        Ok(made)
    }

    /// Deletes a sandbox's record and tunnel. What could not be deleted is returned, in words for
    /// the owner, and stays written down.
    pub async fn release(&self, sandbox: &str) -> Vec<String> {
        let _one = self.working.lock().await;
        self.release_locked(sandbox).await
    }

    async fn release_locked(&self, sandbox: &str) -> Vec<String> {
        let Some(made) = self.of(sandbox) else {
            return Vec::new();
        };
        let mut left = Vec::new();
        if let Err(error) = self.delete_record(&made).await {
            left.push(format!(
                "the DNS record {} (CNAME to {}): {error}",
                made.hostname.as_deref().unwrap_or("?"),
                made.target().unwrap_or_default(),
            ));
        }
        // By name when a crash hid its id. The name is this sandbox's and nobody else's.
        let which = made.tunnel_id.as_deref().unwrap_or(&made.tunnel);
        // --force ends connections that are still closing.
        let args = ["delete", "--force", which].map(std::ffi::OsStr::new);
        match self.run(&args).await {
            Ok((true, _)) => {}
            Ok((false, said)) if gone(&said) => {}
            Ok((false, said)) => left.push(format!(
                "the tunnel {}: {}",
                made.tunnel,
                reason(&said, "delete it")
            )),
            Err(error) => left.push(format!("the tunnel {}: {error}", made.tunnel)),
        }
        if left.is_empty() {
            let _ = std::fs::remove_file(self.credentials(sandbox));
            let _ = self.strike(sandbox);
        }
        left
    }

    /// Tries again to delete what earlier sandboxes left.
    pub async fn sweep(&self, still_there: impl Fn(&str) -> bool) {
        if !self.connected() {
            return;
        }
        for made in self.made() {
            if !still_there(&made.sandbox) {
                let left = self.release(&made.sandbox).await;
                if !left.is_empty() {
                    tracing::warn!(?left, "a removed sandbox still has something at Cloudflare");
                }
            }
        }
    }
}

fn missing() -> String {
    "cloudflared is not installed on this host".into()
}

/// cloudflared with nothing of the owner's: a home of its own, no variables, and no `xdg-open` to
/// find, which would open a browser on the host. The network's own settings stay.
pub fn cloudflared(program: &str, home: &Path) -> Command {
    let mut command = crate::command::tool(program);
    let kept: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| {
            let name = name.to_string_lossy().to_uppercase();
            [
                // Where it is looked up, too.
                "PATH",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "NO_PROXY",
                "SSL_CERT_FILE",
                "SSL_CERT_DIR",
            ]
            .contains(&name.as_str())
        })
        .collect();
    command
        .env_clear()
        .envs(kept)
        .env("HOME", home)
        .env("NO_AUTOUPDATE", "true")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    command
}

/// The first part of an address, made of what it is called.
pub fn label(name: &str) -> Res<String> {
    let label = name.trim().to_ascii_lowercase();
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    let edges = label.starts_with('-') || label.ends_with('-');
    if label.is_empty() || label.len() > 50 || edges || !label.chars().all(plain) {
        return Err("An address is 1 to 50 letters, digits and dashes".into());
    }
    Ok(label)
}

/// Another name to try, which is hardly taken too.
pub fn suggestion(label: &str) -> String {
    let mut bytes = [0u8; 4];
    getrandom::getrandom(&mut bytes).expect("OS randomness");
    let letters = b"abcdefghjkmnpqrstuvwxyz23456789";
    let end: String = bytes
        .iter()
        .map(|b| letters[*b as usize % letters.len()] as char)
        .collect();
    let start: String = label.chars().take(45).collect();
    format!("{}-{end}", start.trim_end_matches('-'))
}

fn is_domain(name: &str) -> bool {
    let part = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    name.contains('.') && name.len() <= 253 && name.split('.').all(part)
}

/// The whole name in what `route dns` says when it worked.
fn routed(said: &str) -> Option<String> {
    let name = said.lines().find_map(|line| {
        if let Some((_, rest)) = line.split_once("Added CNAME ") {
            return rest.split_whitespace().next();
        }
        let (before, _) = line.split_once(" is already configured to route to your tunnel")?;
        before.split_whitespace().last()
    })?;
    is_domain(name).then(|| name.to_ascii_lowercase())
}

fn gone(said: &str) -> bool {
    let said = said.to_lowercase();
    [
        "already been deleted",
        "not found",
        "neither the id nor the name",
    ]
    .iter()
    .any(|what| said.contains(what))
}

/// Why cloudflared failed, from what is known to be harmless in what it said.
fn reason(said: &str, what: &str) -> String {
    let lower = said.to_lowercase();
    if [
        "unauthorized",
        "status 401",
        "status 403",
        "authentication error",
    ]
    .iter()
    .any(|w| lower.contains(w))
    {
        return format!(
            "Cloudflare would not {what}: it no longer accepts this connection. Disconnect your domain and connect it again."
        );
    }
    let code = lower
        .split_once("code: ")
        .map(|(_, rest)| {
            rest.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .filter(|code| !code.is_empty());
    match code {
        Some(code) => format!("Cloudflare would not {what} (code {code})"),
        None => format!("Cloudflare would not {what}"),
    }
}

#[cfg(test)]
#[path = "cloudflare_tests.rs"]
mod tests;
