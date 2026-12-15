//! Remote hosts over SSH (#126; classic `apps/desktop/src/deploy/*` and
//! `packages/protocol/src/ssh-transport.ts`). Uses the system OpenSSH client, so `~/.ssh/config`,
//! known_hosts and ssh-agent all apply exactly as they do in a terminal. Desktop only.
//!
//! - `ssh_probe { target }` → `Probe`: can we log in, is `frogg` on the remote PATH, does a daemon
//!   answer on the remote loopback port.
//! - `ssh_tunnel_open { key, target }` → `"127.0.0.1:N"`: a loopback listener; every accepted
//!   connection gets its own `ssh -W 127.0.0.1:<daemonPort> host` child (classic `forward.ts`), so
//!   the client's reconnects just work. Idempotent per `key` (the saved host id).
//! - `ssh_tunnel_close { key }`.
//!
//! Auth is non-interactive (`BatchMode=yes`): keys and the agent only. Closing the app drops the
//! tunnels and never touches the remote daemon.
//!
//! Deploy to host (ssh_deploy.rs) adds the target form's helpers here:
//! - `ssh_config_hosts` → the concrete `Host` entries of `~/.ssh/config` (and its `Include`s).
//! - `ssh_keys` → private keys in `~/.ssh` that have a `.pub` beside them, and the agent's count.
//! - `ssh_pick_key` → a key file from the file picker.
//! - `ssh_reach { target }` → a TCP connect to the resolved SSH port, with its latency.
//! - Password auth for deploy runs: ssh asks this app's own binary for the password
//!   (`SSH_ASKPASS`, see [`ASKPASS_ENV`]), so no terminal is needed and nothing is saved.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Frogg Next's daemon port.
pub const DEFAULT_DAEMON_PORT: u16 = 9969;

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SshTarget {
    /// `host`, `user@host` or a `~/.ssh/config` alias.
    pub host: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub ssh_port: Option<u16>,
    /// An explicit key; otherwise ssh-agent and `~/.ssh/config` decide.
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default)]
    pub daemon_port: Option<u16>,
}

impl SshTarget {
    pub fn daemon_port(&self) -> u16 {
        self.daemon_port
            .filter(|p| *p != 0)
            .unwrap_or(DEFAULT_DAEMON_PORT)
    }
}

// ----- pure logic (host-tested) ----------------------------------------------------------------

fn bad_char(c: char) -> bool {
    c.is_whitespace() || c.is_control()
}

/// The ssh destination: `user@host`, refusing anything ssh could read as a flag or that would
/// split into another argument.
pub fn destination(t: &SshTarget) -> Result<String, String> {
    let host = t.host.trim();
    if host.is_empty() {
        return Err("SSH host is required".into());
    }
    if host.starts_with('-') || host.chars().any(bad_char) {
        return Err("SSH host is invalid".into());
    }
    match t.user.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        None => Ok(host.to_owned()),
        Some(_) if host.contains('@') => Err("Give the user in one place, not both".into()),
        Some(u) if u.starts_with('-') || u.contains('@') || u.chars().any(bad_char) => {
            Err("SSH user is invalid".into())
        }
        Some(u) => Ok(format!("{u}@{host}")),
    }
}

/// An absolute, `~/` or drive-letter key path with nothing ssh could take as another argument.
pub fn identity_file(raw: &str) -> Result<String, String> {
    let p = raw.trim();
    let rooted = p.starts_with("~/")
        || p.starts_with('/')
        || (p.len() > 2
            && p.as_bytes()[0].is_ascii_alphabetic()
            && p.as_bytes()[1] == b':'
            && matches!(p.as_bytes()[2], b'\\' | b'/'));
    if p.is_empty() || p.len() > 1024 || p.starts_with('-') || p.chars().any(bad_char) || !rooted {
        return Err("SSH key file must be an absolute or ~/ path".into());
    }
    Ok(p.to_owned())
}

/// Options every invocation shares; the destination is pushed by the caller.
fn base_args(t: &SshTarget) -> Result<Vec<String>, String> {
    let mut a: Vec<String> = ["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]
        .map(String::from)
        .to_vec();
    if let Some(p) = t.ssh_port.filter(|p| *p != 0) {
        a.extend(["-p".into(), p.to_string()]);
    }
    if let Some(k) = t.identity_file.as_deref().filter(|k| !k.trim().is_empty()) {
        a.extend([
            "-i".into(),
            identity_file(k)?,
            "-o".into(),
            "IdentitiesOnly=yes".into(),
        ]);
    }
    Ok(a)
}

/// `ssh ... host -W 127.0.0.1:<port>`: one stdio stream to the remote daemon's loopback port.
pub fn tunnel_args(t: &SshTarget) -> Result<Vec<String>, String> {
    let dest = destination(t)?;
    let mut a = base_args(t)?;
    a.extend(
        [
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ExitOnForwardFailure=yes",
        ]
        .map(String::from),
    );
    a.extend(["-W".into(), format!("127.0.0.1:{}", t.daemon_port()), dest]);
    Ok(a)
}

/// The remote probe: POSIX sh, markers on their own lines. The port is a number, so nothing the
/// user typed reaches the remote shell.
pub fn probe_script(daemon_port: u16) -> String {
    let url = format!("http://127.0.0.1:{daemon_port}/api/health");
    format!(
        "echo FROGG_OK; uname -sm 2>/dev/null | sed 's/^/FROGG_OS=/'; \
         b=$(command -v frogg 2>/dev/null || ls \"$HOME/.frogg/bin/frogg\" 2>/dev/null); \
         [ -n \"$b\" ] && echo \"FROGG_BIN=$b\" && \"$b\" --version 2>/dev/null | head -n1 | sed 's/^/FROGG_VER=/'; \
         if command -v curl >/dev/null 2>&1; then curl -fsS -m 3 {url} >/dev/null 2>&1 && echo FROGG_DAEMON=up || echo FROGG_DAEMON=down; \
         elif command -v wget >/dev/null 2>&1; then wget -q -T 3 -O /dev/null {url} && echo FROGG_DAEMON=up || echo FROGG_DAEMON=down; \
         else echo FROGG_DAEMON=unknown; fi"
    )
}

pub fn probe_args(t: &SshTarget) -> Result<Vec<String>, String> {
    let dest = destination(t)?;
    let mut a = base_args(t)?;
    a.push(dest);
    a.push(probe_script(t.daemon_port()));
    Ok(a)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    /// Logged in and ran the probe.
    pub reachable: bool,
    /// `uname -sm`, e.g. `Linux x86_64`.
    pub os: Option<String>,
    /// Where `frogg` is installed on the remote, if anywhere.
    pub frogg_path: Option<String>,
    pub frogg_version: Option<String>,
    /// Some(true) when the daemon answered `/api/health`; None when the remote has no curl/wget.
    pub daemon_running: Option<bool>,
    pub daemon_port: u16,
    /// Why ssh failed, from its stderr.
    pub error: Option<String>,
}

pub fn parse_probe(stdout: &str, stderr: &str, ok: bool, daemon_port: u16) -> Probe {
    let mut p = Probe {
        daemon_port,
        ..Probe::default()
    };
    for line in stdout.lines().map(str::trim) {
        let val = |k: &str| {
            line.strip_prefix(k)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(String::from)
        };
        if line == "FROGG_OK" {
            p.reachable = true;
        } else if let Some(v) = val("FROGG_OS=") {
            p.os = Some(v);
        } else if let Some(v) = val("FROGG_BIN=") {
            p.frogg_path = Some(v);
        } else if let Some(v) = val("FROGG_VER=") {
            p.frogg_version = Some(v);
        } else if let Some(v) = val("FROGG_DAEMON=") {
            p.daemon_running = match v.as_str() {
                "up" => Some(true),
                "down" => Some(false),
                _ => None,
            };
        }
    }
    if !p.reachable {
        p.error = Some(ssh_error(stderr, ok));
    }
    p
}

/// The useful line of ssh's stderr, with plain-language hints for the usual failures.
pub fn ssh_error(stderr: &str, ok: bool) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("Warning: Permanently added"))
        .last()
        .unwrap_or("");
    let low = line.to_lowercase();
    if low.contains("permission denied") {
        format!("{line}. Load the key into ssh-agent or choose a key file; password login isn't supported.")
    } else if low.contains("host key verification failed") {
        format!("{line}. Connect once from a terminal to trust the host key.")
    } else if line.is_empty() {
        if ok {
            "The host ran the probe but gave no answer".into()
        } else {
            "ssh failed without a message".into()
        }
    } else {
        line.to_owned()
    }
}

// ----- processes --------------------------------------------------------------------------------

pub(crate) fn ssh_command(args: &[String]) -> Command {
    let mut c = Command::new("ssh");
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

fn run_probe(t: SshTarget) -> Result<Probe, String> {
    let args = probe_args(&t)?;
    let out = ssh_command(&args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                "No ssh client found. Install OpenSSH and make sure `ssh` is on PATH.".to_owned()
            }
            _ => format!("Couldn't run ssh: {e}"),
        })?;
    Ok(parse_probe(
        &String::from_utf8_lossy(&out.stdout),
        &String::from_utf8_lossy(&out.stderr),
        out.status.success(),
        t.daemon_port(),
    ))
}

struct Tunnel {
    endpoint: String,
    target: SshTarget,
    stop: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<Child>>>,
}

impl Tunnel {
    fn shut(&self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees `stop`.
        let _ = TcpStream::connect_timeout(
            &self.endpoint.parse().expect("own endpoint"),
            Duration::from_millis(200),
        );
        for mut c in self
            .children
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn tunnels() -> &'static Mutex<HashMap<String, Tunnel>> {
    static T: OnceLock<Mutex<HashMap<String, Tunnel>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn pump(mut from: impl Read, mut to: impl Write) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() || to.flush().is_err() {
                    break;
                }
            }
        }
    }
}

fn serve(sock: TcpStream, args: Arc<Vec<String>>, children: Arc<Mutex<Vec<Child>>>) {
    let child = ssh_command(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        let _ = sock.shutdown(Shutdown::Both);
        return;
    };
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        return;
    };
    let pid = child.id();
    if let Ok(mut v) = children.lock() {
        v.push(child);
    }
    let Ok(read_sock) = sock.try_clone() else {
        return;
    };
    let up = std::thread::spawn(move || pump(read_sock, stdin));
    pump(stdout, &sock);
    let _ = sock.shutdown(Shutdown::Both);
    let _ = up.join();
    if let Ok(mut v) = children.lock() {
        if let Some(i) = v.iter().position(|c| c.id() == pid) {
            let mut c = v.swap_remove(i);
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn open_tunnel(key: String, t: SshTarget) -> Result<String, String> {
    let args = Arc::new(tunnel_args(&t)?);
    let mut map = tunnels().lock().map_err(|_| "tunnel table poisoned")?;
    if let Some(open) = map.get(&key) {
        if open.target == t {
            return Ok(open.endpoint.clone());
        }
        open.shut();
        map.remove(&key);
    }
    // Loopback only: nothing off this machine may borrow the tunnel.
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Couldn't open a local port: {e}"))?;
    let endpoint = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let children = Arc::new(Mutex::new(Vec::new()));
    {
        let (stop, children) = (stop.clone(), children.clone());
        std::thread::spawn(move || {
            for sock in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(sock) = sock else { continue };
                let (args, children) = (args.clone(), children.clone());
                std::thread::spawn(move || serve(sock, args, children));
            }
        });
    }
    map.insert(
        key,
        Tunnel {
            endpoint: endpoint.clone(),
            target: t,
            stop,
            children,
        },
    );
    Ok(endpoint)
}

#[tauri::command]
pub async fn ssh_probe(target: SshTarget) -> Result<Probe, String> {
    tauri::async_runtime::spawn_blocking(move || run_probe(target))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn ssh_tunnel_open(key: String, target: SshTarget) -> Result<String, String> {
    open_tunnel(key, target)
}

#[tauri::command]
pub fn ssh_tunnel_close(key: String) -> bool {
    let Ok(mut map) = tunnels().lock() else {
        return false;
    };
    match map.remove(&key) {
        Some(t) => {
            t.shut();
            true
        }
        None => false,
    }
}

// ----- deploy-to-host helpers -------------------------------------------------------------------

/// Set on the ssh child for password logins: ssh runs this app's binary as `SSH_ASKPASS`, and
/// `main` prints the value and exits before any UI starts.
pub const ASKPASS_ENV: &str = "FROGG_SSH_ASKPASS_SECRET";

/// Options for deploy runs. Like [`base_args`], but trusts a host key on first use (the deploy
/// shows who it reached) and, with a password, allows password logins only.
pub fn deploy_args(t: &SshTarget, password: bool) -> Result<Vec<String>, String> {
    let mut a: Vec<String> = [
        "-T",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-o",
        "ServerAliveInterval=15",
    ]
    .map(String::from)
    .to_vec();
    if password {
        a.extend(
            [
                "-o",
                "PreferredAuthentications=keyboard-interactive,password",
                "-o",
                "PubkeyAuthentication=no",
                "-o",
                "NumberOfPasswordPrompts=1",
            ]
            .map(String::from),
        );
    } else {
        a.extend(["-o".into(), "BatchMode=yes".into()]);
    }
    if let Some(p) = t.ssh_port.filter(|p| *p != 0) {
        a.extend(["-p".into(), p.to_string()]);
    }
    if !password {
        if let Some(k) = t.identity_file.as_deref().filter(|k| !k.trim().is_empty()) {
            a.extend([
                "-i".into(),
                identity_file(k)?,
                "-o".into(),
                "IdentitiesOnly=yes".into(),
            ]);
        }
    }
    Ok(a)
}

/// An ssh command that answers its password prompt from `password` (via [`ASKPASS_ENV`]).
pub fn ssh_with_password(args: &[String], password: Option<&str>) -> Command {
    let mut c = ssh_command(args);
    if let Some(pw) = password {
        if let Ok(exe) = std::env::current_exe() {
            c.env("SSH_ASKPASS", exe)
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env(ASKPASS_ENV, pw);
            if std::env::var_os("DISPLAY").is_none() {
                c.env("DISPLAY", ":0");
            }
        }
    }
    c
}

/// One concrete `Host` entry of `~/.ssh/config`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigHost {
    pub alias: String,
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
}

fn config_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let split = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let key = line[..split].to_ascii_lowercase();
    let value = line[split..]
        .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
        .trim()
        .trim_matches('"')
        .to_owned();
    (!value.is_empty()).then_some((key, value))
}

/// The `Host` entries of an ssh config, without wildcard patterns. `include` returns the text
/// of an `Include`d path (already relative to `~/.ssh`); it is followed one level deep.
pub fn parse_ssh_config(text: &str, include: &dyn Fn(&str) -> Vec<String>) -> Vec<ConfigHost> {
    let mut out: Vec<ConfigHost> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = config_line(line) else {
            continue;
        };
        match key.as_str() {
            "host" => {
                current.clear();
                for alias in value.split_whitespace() {
                    if alias.contains(['*', '?', '!']) {
                        continue;
                    }
                    if out.iter().any(|h| h.alias == alias) {
                        continue;
                    }
                    out.push(ConfigHost {
                        alias: alias.to_owned(),
                        ..Default::default()
                    });
                    current.push(out.len() - 1);
                }
            }
            "match" => current.clear(),
            "include" if current.is_empty() => {
                for inc in value.split_whitespace() {
                    for body in include(inc) {
                        for h in parse_ssh_config(&body, &|_| Vec::new()) {
                            if !out.iter().any(|x| x.alias == h.alias) {
                                out.push(h);
                            }
                        }
                    }
                }
            }
            _ => {
                for &i in &current {
                    let h = &mut out[i];
                    // ssh keeps the first value it sees for each option.
                    match key.as_str() {
                        "hostname" if h.host_name.is_none() => h.host_name = Some(value.clone()),
                        "user" if h.user.is_none() => h.user = Some(value.clone()),
                        "port" if h.port.is_none() => h.port = value.parse().ok(),
                        "identityfile" if h.identity_file.is_none() => {
                            h.identity_file = Some(value.clone())
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    out
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// `~/…` for paths under the home directory.
fn tilde(p: &Path) -> String {
    match home().and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        None => p.to_string_lossy().into_owned(),
    }
}

/// `*`/`?` glob on one path segment.
fn glob_match(pat: &[u8], s: &[u8]) -> bool {
    match (pat.first(), s.first()) {
        (None, None) => true,
        (Some(b'*'), _) => glob_match(&pat[1..], s) || (!s.is_empty() && glob_match(pat, &s[1..])),
        (Some(b'?'), Some(_)) => glob_match(&pat[1..], &s[1..]),
        (Some(a), Some(b)) if a == b => glob_match(&pat[1..], &s[1..]),
        _ => false,
    }
}

fn read_include(ssh_dir: &Path, raw: &str) -> Vec<String> {
    let path = match raw.strip_prefix("~/") {
        Some(rest) => home().map(|h| h.join(rest)),
        None if Path::new(raw).is_absolute() => Some(PathBuf::from(raw)),
        None => Some(ssh_dir.join(raw)),
    };
    let Some(path) = path else { return Vec::new() };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !name.contains(['*', '?']) {
        return std::fs::read_to_string(&path).into_iter().collect();
    }
    let Some(dir) = path.parent() else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name().is_some_and(|n| {
                        glob_match(name.as_bytes(), n.to_string_lossy().as_bytes())
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
        .into_iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect()
}

fn config_hosts() -> Vec<ConfigHost> {
    let Some(dir) = home().map(|h| h.join(".ssh")) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(dir.join("config")) else {
        return Vec::new();
    };
    parse_ssh_config(&text, &|inc| read_include(&dir, inc))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyInfo {
    /// `~/.ssh/id_ed25519`.
    pub path: String,
    /// `ed25519`, `rsa`, `ecdsa`…
    pub kind: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyScan {
    pub keys: Vec<KeyInfo>,
    /// Identities ssh-agent holds; None when no agent answers.
    pub agent: Option<u32>,
}

/// The key type from a `.pub` line (`ssh-ed25519 AAAA… comment`).
pub fn key_kind(pub_line: &str) -> String {
    let t = pub_line.split_whitespace().next().unwrap_or("");
    let t = t.strip_prefix("ssh-").unwrap_or(t);
    let t = t
        .strip_prefix("sk-")
        .map(|r| format!("sk-{r}"))
        .unwrap_or(t.to_owned());
    if t.starts_with("ecdsa") {
        "ecdsa".into()
    } else {
        t.split('@').next().unwrap_or("").to_owned()
    }
}

fn scan_keys() -> KeyScan {
    let mut keys = Vec::new();
    if let Some(dir) = home().map(|h| h.join(".ssh")) {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            paths.sort();
            for p in paths {
                if p.extension().is_some_and(|e| e == "pub") || !p.is_file() {
                    continue;
                }
                let mut pub_path = p.clone().into_os_string();
                pub_path.push(".pub");
                let Ok(line) = std::fs::read_to_string(&pub_path) else {
                    continue;
                };
                keys.push(KeyInfo {
                    path: tilde(&p),
                    kind: key_kind(&line),
                });
            }
        }
    }
    // Prefer the modern key types first.
    keys.sort_by_key(|k| match k.kind.as_str() {
        "ed25519" => 0,
        "ecdsa" => 1,
        "rsa" => 2,
        _ => 3,
    });
    let agent = Command::new("ssh-add")
        .arg("-l")
        .stdin(Stdio::null())
        .output()
        .ok()
        .and_then(|o| match o.status.code() {
            Some(0) => Some(String::from_utf8_lossy(&o.stdout).lines().count() as u32),
            Some(1) => Some(0),
            _ => None,
        });
    KeyScan { keys, agent }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reach {
    pub ok: bool,
    /// TCP connect time.
    pub ms: Option<u64>,
    /// The host and port actually dialled (an alias resolved through `ssh -G`).
    pub address: String,
    pub error: Option<String>,
}

/// `hostname` and `port` from `ssh -G` output.
pub fn parse_ssh_g(out: &str) -> (Option<String>, Option<u16>) {
    let mut host = None;
    let mut port = None;
    for line in out.lines() {
        match line.split_once(' ') {
            Some(("hostname", v)) => host = Some(v.trim().to_owned()),
            Some(("port", v)) => port = v.trim().parse().ok(),
            _ => {}
        }
    }
    (host, port)
}

fn reach(t: &SshTarget) -> Reach {
    let raw = t.host.trim();
    let bare = raw.rsplit('@').next().unwrap_or(raw).to_owned();
    let (mut host, mut port) = (bare.clone(), t.ssh_port.filter(|p| *p != 0).unwrap_or(22));
    if !bare.is_empty() && !bare.starts_with('-') && !bare.chars().any(bad_char) {
        let mut args = vec!["-G".to_owned()];
        if let Some(p) = t.ssh_port.filter(|p| *p != 0) {
            args.extend(["-p".into(), p.to_string()]);
        }
        args.push(bare.clone());
        if let Ok(o) = ssh_command(&args).stdin(Stdio::null()).output() {
            if o.status.success() {
                let (h, p) = parse_ssh_g(&String::from_utf8_lossy(&o.stdout));
                host = h.unwrap_or(host);
                port = p.unwrap_or(port);
            }
        }
    }
    let address = format!("{host}:{port}");
    let fail = |e: String| Reach {
        address: address.clone(),
        error: Some(e),
        ..Default::default()
    };
    if host.is_empty() {
        return fail("Enter a host".into());
    }
    use std::net::ToSocketAddrs;
    let addrs: Vec<_> = match (host.as_str(), port).to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(_) => return fail(format!("Can't resolve {host}")),
    };
    let start = Instant::now();
    let mut last = format!("No response from {host}");
    for a in addrs.iter().take(4) {
        match TcpStream::connect_timeout(a, Duration::from_secs(3)) {
            Ok(_) => {
                return Reach {
                    ok: true,
                    ms: Some(start.elapsed().as_millis() as u64),
                    address,
                    error: None,
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                last = format!("{host} refused SSH on port {port}");
            }
            Err(_) => {}
        }
    }
    fail(last)
}

#[tauri::command]
pub async fn ssh_config_hosts() -> Vec<ConfigHost> {
    tauri::async_runtime::spawn_blocking(config_hosts)
        .await
        .unwrap_or_default()
}

#[tauri::command]
pub async fn ssh_keys() -> KeyScan {
    tauri::async_runtime::spawn_blocking(scan_keys)
        .await
        .unwrap_or_default()
}

#[tauri::command]
pub async fn ssh_reach(target: SshTarget) -> Reach {
    tauri::async_runtime::spawn_blocking(move || reach(&target))
        .await
        .unwrap_or_default()
}

/// A private key from the file picker, starting in `~/.ssh`; None when cancelled.
#[tauri::command]
pub async fn ssh_pick_key<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    let mut d = app.dialog().file().set_title("Choose an SSH key");
    if let Some(dir) = home().map(|h| h.join(".ssh")).filter(|d| d.is_dir()) {
        d = d.set_directory(dir);
    }
    let picked = d.blocking_pick_file()?;
    let path = picked.into_path().ok()?;
    Some(tilde(&path))
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    home()
}

pub(crate) fn tilde_path(p: &Path) -> String {
    tilde(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(host: &str) -> SshTarget {
        SshTarget {
            host: host.into(),
            ..Default::default()
        }
    }

    #[test]
    fn destination_joins_user_and_rejects_flags() {
        assert_eq!(destination(&t("box")).unwrap(), "box");
        let mut x = t("box.lan");
        x.user = Some("dev".into());
        assert_eq!(destination(&x).unwrap(), "dev@box.lan");
        assert!(destination(&t("-oProxyCommand=x")).is_err());
        assert!(destination(&t("a b")).is_err());
        assert!(destination(&t("  ")).is_err());
        let mut y = t("me@box");
        y.user = Some("dev".into());
        assert!(destination(&y).is_err());
        let mut z = t("box");
        z.user = Some("-l".into());
        assert!(destination(&z).is_err());
    }

    #[test]
    fn identity_file_must_be_rooted() {
        assert!(identity_file("~/.ssh/id_ed25519").is_ok());
        assert!(identity_file("/home/a/key").is_ok());
        assert!(identity_file("C:\\Users\\a\\key").is_ok());
        assert!(identity_file("id_rsa").is_err());
        assert!(identity_file("-i").is_err());
        assert!(identity_file("~/my key").is_err());
    }

    #[test]
    fn tunnel_args_match_the_classic_transport() {
        let x = SshTarget {
            host: "box".into(),
            user: Some("dev".into()),
            ssh_port: Some(2222),
            identity_file: Some("~/.ssh/k".into()),
            daemon_port: Some(7000),
        };
        assert_eq!(
            tunnel_args(&x).unwrap(),
            [
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-p",
                "2222",
                "-i",
                "~/.ssh/k",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "ExitOnForwardFailure=yes",
                "-W",
                "127.0.0.1:7000",
                "dev@box"
            ]
        );
        let d = tunnel_args(&t("box")).unwrap();
        assert_eq!(&d[d.len() - 2..], ["127.0.0.1:9969", "box"]);
        assert!(!d.contains(&"-p".to_string()));
    }

    #[test]
    fn probe_args_end_with_destination_then_script() {
        let a = probe_args(&t("box")).unwrap();
        assert_eq!(a[a.len() - 2], "box");
        assert!(a[a.len() - 1].contains("127.0.0.1:9969/api/health"));
        assert!(a.contains(&"BatchMode=yes".to_string()));
    }

    #[test]
    fn parses_a_probe() {
        let p = parse_probe(
            "FROGG_OK\nFROGG_OS=Linux x86_64\nFROGG_BIN=/usr/local/bin/frogg\nFROGG_VER=0.6.1-next.3\nFROGG_DAEMON=up\n",
            "",
            true,
            9969,
        );
        assert!(p.reachable);
        assert_eq!(p.os.as_deref(), Some("Linux x86_64"));
        assert_eq!(p.frogg_path.as_deref(), Some("/usr/local/bin/frogg"));
        assert_eq!(p.frogg_version.as_deref(), Some("0.6.1-next.3"));
        assert_eq!(p.daemon_running, Some(true));
        assert_eq!(p.error, None);

        let none = parse_probe("FROGG_OK\nFROGG_DAEMON=unknown\n", "", true, 9969);
        assert_eq!(none.frogg_path, None);
        assert_eq!(none.daemon_running, None);
    }

    #[test]
    fn explains_ssh_failures() {
        let p = parse_probe("", "dev@box: Permission denied (publickey).\n", false, 9969);
        assert!(!p.reachable);
        assert!(p.error.unwrap().contains("ssh-agent"));
        assert!(ssh_error("Host key verification failed.", false).contains("terminal"));
        assert_eq!(
            ssh_error(
                "ssh: Could not resolve hostname nope: Name or service not known",
                false
            ),
            "ssh: Could not resolve hostname nope: Name or service not known"
        );
        assert_eq!(ssh_error("", false), "ssh failed without a message");
    }

    #[test]
    fn parses_ssh_config_hosts() {
        let cfg = "Host *\n  ServerAliveInterval 30\nHost build-box bb\n  HostName build-box.lan\n  User frogg\n  Port 2222\n  IdentityFile ~/.ssh/id_ed25519\n  User other\nHost nas\n    hostname=192.168.1.40\nMatch host x\n  User ignored\nInclude conf.d/*\n";
        let inc = |p: &str| {
            assert_eq!(p, "conf.d/*");
            vec!["Host pi4\n  User pi\n".to_owned()]
        };
        let h = parse_ssh_config(cfg, &inc);
        let names: Vec<_> = h.iter().map(|x| x.alias.as_str()).collect();
        assert_eq!(names, ["build-box", "bb", "nas", "pi4"]);
        assert_eq!(h[0].host_name.as_deref(), Some("build-box.lan"));
        assert_eq!(h[0].user.as_deref(), Some("frogg"));
        assert_eq!(h[0].port, Some(2222));
        assert_eq!(h[1].identity_file.as_deref(), Some("~/.ssh/id_ed25519"));
        assert_eq!(h[2].host_name.as_deref(), Some("192.168.1.40"));
        assert_eq!(h[2].user, None);
        assert_eq!(h[3].user.as_deref(), Some("pi"));
    }

    #[test]
    fn key_kinds_and_globs() {
        assert_eq!(key_kind("ssh-ed25519 AAAA me"), "ed25519");
        assert_eq!(key_kind("ssh-rsa AAAA"), "rsa");
        assert_eq!(key_kind("ecdsa-sha2-nistp256 AAAA"), "ecdsa");
        assert_eq!(
            key_kind("sk-ssh-ed25519@openssh.com AAAA"),
            "sk-ssh-ed25519"
        );
        assert!(glob_match(b"*.conf", b"a.conf"));
        assert!(!glob_match(b"*.conf", b"a.txt"));
        assert!(glob_match(b"h?st", b"host"));
    }

    #[test]
    fn reads_ssh_g() {
        let (h, p) = parse_ssh_g("user frogg\nhostname 10.0.0.5\nport 2200\n");
        assert_eq!(h.as_deref(), Some("10.0.0.5"));
        assert_eq!(p, Some(2200));
    }

    #[test]
    fn deploy_args_switch_auth() {
        let mut x = t("box");
        x.identity_file = Some("~/.ssh/k".into());
        let key = deploy_args(&x, false).unwrap();
        assert!(key.contains(&"BatchMode=yes".to_string()));
        assert!(key.contains(&"~/.ssh/k".to_string()));
        let pw = deploy_args(&x, true).unwrap();
        assert!(!pw.contains(&"BatchMode=yes".to_string()));
        assert!(pw.contains(&"PubkeyAuthentication=no".to_string()));
        assert!(!pw.contains(&"-i".to_string()));
    }
}
