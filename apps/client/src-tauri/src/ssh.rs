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

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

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

fn ssh_command(args: &[String]) -> Command {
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
}
