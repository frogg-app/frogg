//! Deploy to host (desktop): install the Frogg daemon on a machine reached over SSH and fetch a
//! pairing code for this app, mirroring the classic client (`apps/ui/src/desktop/ssh-deploy/
//! deploy-to-host.ts`, `packages/protocol/src/ssh-deploy/{pair-code,harden}.ts`).
//!
//! - `ssh_deploy_releases` → the newest Stable and Next tags (GitHub releases).
//! - `ssh_deploy_probe { target, password }` → OS/arch, installed Stable/Next daemons and whether
//!   they answer, the service manager, curl/wget, free disk.
//! - `ssh_deploy_run { job, target, password, channel, tag, fresh }` → runs the steps, streaming
//!   `frogg://ssh-deploy` events (`step` and `log`), and returns the daemon's pairing code:
//!   1. `key` (password logins only): adds this machine's public key to the remote
//!      `authorized_keys`, so the saved host and its tunnel log in without the password.
//!   2. `install`: the branded `install.sh` of the channel's release, run as the SSH user (no root;
//!      systemd user unit or launchd agent). Idempotent, so it also upgrades and reinstalls.
//!   3. `secure` (fresh installs only): `<cli> daemon trust-lan off`, so LAN peers need a
//!      credential; an existing install's LAN clients are left alone.
//!   4. `pair`: `<cli> pair --json --role owner` over the same SSH session (the trust anchor).
//!
//!   The app then redeems the code through an SSH tunnel and saves the host (ssh.rs).
//! - `ssh_deploy_cancel { job }` kills the step in flight.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Runtime};

use crate::ssh::{deploy_args, destination, ssh_error, ssh_with_password, SshTarget};

pub const EVENT: &str = "frogg://ssh-deploy";
const REPOSITORY: &str = "frogg-app/frogg";

/// A daemon line: install id (`~/.local/share/<id>`), CLI name and daemon port.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Channel {
    pub id: &'static str,
    pub cli: &'static str,
    pub port: u16,
}

pub const STABLE: Channel = Channel {
    id: "frogg",
    cli: "frogg",
    port: 9999,
};
pub const NEXT: Channel = Channel {
    id: "frogg-next",
    cli: "frogg-next",
    port: 9969,
};

pub fn channel(name: &str) -> Result<Channel, String> {
    match name {
        "stable" => Ok(STABLE),
        "next" => Ok(NEXT),
        _ => Err(format!("Unknown channel {name:?}")),
    }
}

// ----- scripts (pure, host-tested) --------------------------------------------------------------

/// Finds the channel's CLI into `$cli`, or exits 127.
fn find_cli(c: Channel) -> String {
    format!(
        "cli=''\n\
         for p in \"$HOME/.local/share/{id}/current/bin/{cli}\" \"$HOME/.local/bin/{cli}\"; do [ -x \"$p\" ] && {{ cli=$p; break; }}; done\n\
         [ -n \"$cli\" ] || cli=$(command -v {cli} 2>/dev/null || true)\n\
         [ -n \"$cli\" ] || {{ echo '{cli} is not installed on this host' >&2; exit 127; }}\n",
        id = c.id,
        cli = c.cli
    )
}

pub fn probe_script() -> String {
    let mut s = String::from(
        "echo FROGG_OK\n\
         echo \"FROGG_OS=$(uname -s 2>/dev/null)\"\n\
         echo \"FROGG_ARCH=$(uname -m 2>/dev/null)\"\n\
         if [ -r /etc/os-release ]; then (. /etc/os-release; echo \"FROGG_PRETTY=$PRETTY_NAME\"); \
         elif command -v sw_vers >/dev/null 2>&1; then echo \"FROGG_PRETTY=macOS $(sw_vers -productVersion)\"; fi\n\
         command -v curl >/dev/null 2>&1 && echo FROGG_CURL=1\n\
         command -v wget >/dev/null 2>&1 && echo FROGG_WGET=1\n\
         systemctl --user show-environment >/dev/null 2>&1 && echo FROGG_SYSTEMD=1\n\
         df -Pk \"$HOME\" 2>/dev/null | awk 'NR==2{print \"FROGG_DISK=\"$4}'\n",
    );
    for (tag, c) in [("STABLE", STABLE), ("NEXT", NEXT)] {
        let url = format!("http://127.0.0.1:{}/api/health", c.port);
        s.push_str(&format!(
            "( {find} echo \"FROGG_{tag}_BIN=$cli\"; \"$cli\" --version </dev/null 2>/dev/null | head -n1 | sed 's/^/FROGG_{tag}_VER=/' ) 2>/dev/null\n\
             if command -v curl >/dev/null 2>&1; then curl -fsS -m 3 {url} >/dev/null 2>&1 && echo FROGG_{tag}_UP=1 || echo FROGG_{tag}_UP=0; \
             elif command -v wget >/dev/null 2>&1; then wget -q -T 3 -O /dev/null {url} && echo FROGG_{tag}_UP=1 || echo FROGG_{tag}_UP=0; fi\n",
            find = find_cli(c).replace('\n', "; ").replace("exit 127", "exit 0"),
        ));
    }
    s
}

/// `true` when `tag` is a plain release tag (nothing a shell would read specially).
pub fn safe_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// The branded installer for a channel: Stable's latest release, or Next's `tag`.
pub fn installer_url(c: Channel, tag: Option<&str>) -> Result<String, String> {
    if c == STABLE {
        return Ok(format!(
            "https://github.com/{REPOSITORY}/releases/latest/download/install.sh"
        ));
    }
    let tag = tag
        .filter(|t| safe_tag(t))
        .ok_or("No Frogg Next release to install")?;
    Ok(format!(
        "https://github.com/{REPOSITORY}/releases/download/{tag}/install.sh"
    ))
}

pub fn install_script(url: &str) -> String {
    format!(
        "set -e\n\
         url='{url}'\n\
         tmp=$(mktemp)\n\
         trap 'rm -f \"$tmp\"' EXIT\n\
         echo \"› downloading $url\"\n\
         if command -v curl >/dev/null 2>&1; then curl -fsSL \"$url\" -o \"$tmp\" </dev/null; \
         elif command -v wget >/dev/null 2>&1; then wget -q -O \"$tmp\" \"$url\" </dev/null; \
         else echo 'This host needs curl or wget to install Frogg' >&2; exit 127; fi\n\
         bash \"$tmp\" </dev/null 2>&1\n"
    )
}

pub const TRUST_UNSUPPORTED: &str = "FROGG_TRUST_UNSUPPORTED";

pub fn secure_script(c: Channel) -> String {
    format!(
        "set +e\n{find}\
         if ! \"$cli\" daemon trust-lan --help >/dev/null 2>&1 </dev/null; then echo {TRUST_UNSUPPORTED}; exit 0; fi\n\
         \"$cli\" daemon trust-lan off --json </dev/null\n",
        find = find_cli(c)
    )
}

const PAIR_BEGIN: &str = "FROGG_PAIR_BEGIN";
const PAIR_END: &str = "FROGG_PAIR_END";

/// `packages/protocol/src/ssh-deploy/pair-code.ts` `buildPairCodeScript`: the deploying device
/// becomes the owner; older CLIs fall back to `daemon pair --json`.
pub fn pair_script(c: Channel) -> String {
    format!(
        "set +e\n{find}\
         if help=$(\"$cli\" pair --help 2>&1 </dev/null); then source=pair-code; set -- pair --json; case \"$help\" in *--role*) set -- \"$@\" --role owner;; esac; else source=pair; set -- daemon pair --json; fi\n\
         out=$(\"$cli\" \"$@\" </dev/null); code=$?\n\
         [ \"$code\" = 0 ] || exit \"$code\"\n\
         printf '{PAIR_BEGIN} %s\\n%s\\n{PAIR_END}\\n' \"$source\" \"$out\"\n",
        find = find_cli(c)
    )
}

/// What the daemon's CLI printed for this app to redeem.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairCode {
    pub source: String,
    pub code: Option<String>,
    pub deep_link: Option<String>,
    pub fingerprint: Option<String>,
    pub expires_at: Option<String>,
}

pub fn parse_pair(stdout: &str) -> Result<PairCode, String> {
    let lines: Vec<&str> = stdout.lines().collect();
    let begin = lines
        .iter()
        .rposition(|l| l.starts_with(&format!("{PAIR_BEGIN} ")))
        .ok_or("The daemon printed no pairing code.")?;
    let end = lines
        .iter()
        .skip(begin + 1)
        .position(|l| l.trim() == PAIR_END)
        .map(|i| i + begin + 1)
        .ok_or("The daemon printed no pairing code.")?;
    let source = lines[begin][PAIR_BEGIN.len() + 1..].trim().to_owned();
    let v: Value = serde_json::from_str(&lines[begin + 1..end].join("\n"))
        .map_err(|_| "The pairing code could not be parsed.")?;
    let s = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(String::from)
    };
    let p = PairCode {
        source,
        code: s("code"),
        deep_link: s("deeplink").or_else(|| s("deepLink")),
        fingerprint: s("fingerprint"),
        expires_at: s("expiresAt"),
    };
    if p.code.is_none() && p.deep_link.is_none() {
        return Err("The daemon printed no pairing code or link.".into());
    }
    Ok(p)
}

/// Adds `key` (one `.pub` line) to `~/.ssh/authorized_keys` unless it is there already.
pub fn authorize_key_script(key: &str) -> Result<String, String> {
    let key = key.trim();
    if key.is_empty()
        || key.contains(['\'', '\n', '\r', '\\'])
        || key.split_whitespace().count() < 2
    {
        return Err("This machine's public key is unreadable".into());
    }
    Ok(format!(
        "set -e\numask 077\nmkdir -p \"$HOME/.ssh\"\ntouch \"$HOME/.ssh/authorized_keys\"\n\
         if grep -qxF '{key}' \"$HOME/.ssh/authorized_keys\"; then echo 'key already authorized'; \
         else printf '%s\\n' '{key}' >> \"$HOME/.ssh/authorized_keys\"; echo 'key added to ~/.ssh/authorized_keys'; fi\n"
    ))
}

// ----- probe ----------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub path: Option<String>,
    pub version: Option<String>,
    /// Some(true) when the daemon answered `/api/health` on its port.
    pub running: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployProbe {
    pub reachable: bool,
    /// Round trip of the probe, login included.
    pub ms: u64,
    /// `uname -s`: `Linux`, `Darwin`.
    pub os: Option<String>,
    pub arch: Option<String>,
    /// `Ubuntu 24.04.1 LTS`, `macOS 15.2`.
    pub pretty: Option<String>,
    pub stable: Installed,
    pub next: Installed,
    pub systemd: bool,
    pub curl: bool,
    pub wget: bool,
    pub disk_free_kb: Option<u64>,
    /// Why ssh failed, or why the platform can't take the daemon.
    pub error: Option<String>,
}

/// `1.6.14-next.3` from `frogg-next 1.6.14-next.3 (abc)` or `v1.6.14`.
pub fn version_of(line: &str) -> Option<String> {
    line.split_whitespace()
        .map(|w| w.trim_start_matches('v'))
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(String::from)
}

pub fn parse_deploy_probe(stdout: &str, stderr: &str, ok: bool) -> DeployProbe {
    let mut p = DeployProbe::default();
    for line in stdout.lines().map(str::trim) {
        let Some((k, v)) = line.split_once('=') else {
            if line == "FROGG_OK" {
                p.reachable = true;
            }
            continue;
        };
        let v = v.trim();
        let val = (!v.is_empty()).then(|| v.to_owned());
        match k {
            "FROGG_OS" => p.os = val,
            "FROGG_ARCH" => p.arch = val,
            "FROGG_PRETTY" => p.pretty = val,
            "FROGG_CURL" => p.curl = true,
            "FROGG_WGET" => p.wget = true,
            "FROGG_SYSTEMD" => p.systemd = true,
            "FROGG_DISK" => p.disk_free_kb = v.parse().ok(),
            "FROGG_STABLE_BIN" => p.stable.path = val,
            "FROGG_STABLE_VER" => p.stable.version = version_of(v),
            "FROGG_STABLE_UP" => p.stable.running = Some(v == "1"),
            "FROGG_NEXT_BIN" => p.next.path = val,
            "FROGG_NEXT_VER" => p.next.version = version_of(v),
            "FROGG_NEXT_UP" => p.next.running = Some(v == "1"),
            _ => {}
        }
    }
    if !p.reachable {
        p.error = Some(ssh_error(stderr, ok));
    } else if !matches!(p.os.as_deref(), Some("Linux" | "Darwin")) {
        p.error = Some(format!(
            "Frogg installs on Linux and macOS hosts; this one is {}",
            p.os.as_deref().unwrap_or("unknown")
        ));
    } else if !matches!(
        p.arch.as_deref(),
        Some("x86_64" | "amd64" | "aarch64" | "arm64")
    ) {
        p.error = Some(format!(
            "Frogg ships x86_64 and arm64 daemons; this host is {}",
            p.arch.as_deref().unwrap_or("unknown")
        ));
    } else if !p.curl && !p.wget {
        p.error = Some("This host needs curl or wget to install Frogg".into());
    }
    p
}

// ----- running scripts --------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Login {
    pub target: SshTarget,
    /// Typed into the form for this run only; never saved.
    #[serde(default)]
    pub password: Option<String>,
}

impl Login {
    fn password(&self) -> Option<&str> {
        self.password.as_deref().filter(|p| !p.is_empty())
    }

    /// `ssh … dest sh -s`, reading the script from stdin.
    fn command(&self) -> Result<Command, String> {
        let mut args = deploy_args(&self.target, self.password().is_some())?;
        args.push(destination(&self.target)?);
        args.extend(["sh".into(), "-s".into()]);
        Ok(ssh_with_password(&args, self.password()))
    }
}

fn spawn_error(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => {
            "No ssh client found. Install OpenSSH and make sure `ssh` is on PATH.".to_owned()
        }
        _ => format!("Couldn't run ssh: {e}"),
    }
}

/// Runs `script` on the host, collecting its output.
fn run_quiet(login: &Login, script: &str) -> Result<(String, String, bool), String> {
    let mut child = login
        .command()?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(spawn_error)?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(script.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    Ok((
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.success(),
    ))
}

struct Job {
    cancelled: AtomicBool,
    child: Mutex<Option<Child>>,
}

fn jobs() -> &'static Mutex<HashMap<String, Arc<Job>>> {
    static J: OnceLock<Mutex<HashMap<String, Arc<Job>>>> = OnceLock::new();
    J.get_or_init(Default::default)
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Event<'a> {
    job: &'a str,
    /// `step` or `log`.
    kind: &'a str,
    step: Option<&'a str>,
    /// `running`, `done`, `skipped`.
    status: Option<&'a str>,
    text: Option<&'a str>,
    stderr: bool,
}

struct Run<'a, R: Runtime> {
    app: &'a AppHandle<R>,
    id: &'a str,
    job: Arc<Job>,
}

impl<R: Runtime> Run<'_, R> {
    fn step(&self, step: &str, status: &str) {
        let _ = self.app.emit(
            EVENT,
            Event {
                job: self.id,
                kind: "step",
                step: Some(step),
                status: Some(status),
                text: None,
                stderr: false,
            },
        );
    }

    fn log(&self, text: &str, stderr: bool) {
        let _ = self.app.emit(
            EVENT,
            Event {
                job: self.id,
                kind: "log",
                step: None,
                status: None,
                text: Some(text),
                stderr,
            },
        );
    }

    fn check(&self) -> Result<(), String> {
        if self.job.cancelled.load(Ordering::SeqCst) {
            Err("Cancelled".into())
        } else {
            Ok(())
        }
    }

    /// Runs `script`, streaming each line as a log event; returns stdout.
    fn stream(&self, login: &Login, script: &str, echo: bool) -> Result<String, String> {
        self.check()?;
        let mut child = login
            .command()?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(spawn_error)?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(script.as_bytes());
        }
        let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill();
            return Err("Couldn't read ssh's output".into());
        };
        *self.job.child.lock().map_err(|_| "job poisoned")? = Some(child);
        let errors = Arc::new(Mutex::new(String::new()));
        let err_thread = {
            let errors = errors.clone();
            let (app, id) = (self.app.clone(), self.id.to_owned());
            std::thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if line.starts_with("Warning: Permanently added") {
                        continue;
                    }
                    let _ = app.emit(
                        EVENT,
                        Event {
                            job: &id,
                            kind: "log",
                            step: None,
                            status: None,
                            text: Some(&line),
                            stderr: true,
                        },
                    );
                    if let Ok(mut e) = errors.lock() {
                        e.push_str(&line);
                        e.push('\n');
                    }
                }
            })
        };
        let mut stdout = String::new();
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if echo {
                self.log(&line, false);
            }
            stdout.push_str(&line);
            stdout.push('\n');
        }
        let _ = err_thread.join();
        let status = self
            .job
            .child
            .lock()
            .ok()
            .and_then(|mut c| c.take())
            .and_then(|mut c| c.wait().ok());
        self.check()?;
        match status {
            Some(s) if s.success() => Ok(stdout),
            _ => {
                let e = errors.lock().map(|e| e.clone()).unwrap_or_default();
                Err(ssh_error(&e, false))
            }
        }
    }
}

/// This machine's public key for password hosts: an existing `id_ed25519`, else a dedicated
/// `frogg_ed25519` made now. Returns (`~/` private key path, `.pub` line).
fn local_key() -> Result<(String, String), String> {
    let dir = crate::ssh::home_dir()
        .map(|h| h.join(".ssh"))
        .ok_or("No home directory for an SSH key")?;
    for name in ["id_ed25519", "frogg_ed25519"] {
        let key = dir.join(name);
        let pubk = dir.join(format!("{name}.pub"));
        if key.is_file() {
            if let Ok(line) = std::fs::read_to_string(&pubk) {
                return Ok((crate::ssh::tilde_path(&key), line.trim().to_owned()));
            }
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create ~/.ssh: {e}"))?;
    let key: PathBuf = dir.join("frogg_ed25519");
    let out = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "frogg-next", "-f"])
        .arg(&key)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Couldn't run ssh-keygen: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ssh-keygen failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let line = std::fs::read_to_string(dir.join("frogg_ed25519.pub"))
        .map_err(|e| format!("Couldn't read the new key: {e}"))?;
    Ok((crate::ssh::tilde_path(&key), line.trim().to_owned()))
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Deployed {
    pub pair: PairCode,
    /// The key this run authorized for a password host; the saved host logs in with it.
    pub identity_file: Option<String>,
    /// False when the installed CLI couldn't turn trusted LAN off.
    pub lan_locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInput {
    pub job: String,
    #[serde(flatten)]
    pub login: Login,
    pub channel: String,
    #[serde(default)]
    pub tag: Option<String>,
    /// Nothing of this channel was installed: lock the daemon down before pairing.
    #[serde(default)]
    pub fresh: bool,
    /// Skip the installer: pair with the daemon that is already there.
    #[serde(default)]
    pub skip_install: bool,
}

fn run_deploy<R: Runtime>(
    app: &AppHandle<R>,
    input: RunInput,
    job: Arc<Job>,
) -> Result<Deployed, String> {
    let c = channel(&input.channel)?;
    let run = Run {
        app,
        id: &input.job,
        job,
    };
    let mut login = input.login;
    let mut identity_file = None;

    if login.password().is_some() {
        run.step("key", "running");
        let (path, line) = local_key()?;
        run.log(&format!("✓ using this machine's key {path}"), false);
        run.stream(&login, &authorize_key_script(&line)?, true)?;
        // Everything after this logs in with the key, as the saved host will.
        login.password = None;
        login.target.identity_file = Some(path.clone());
        identity_file = Some(path);
        run.step("key", "done");
    } else {
        run.step("key", "skipped");
    }

    if input.skip_install {
        run.step("install", "skipped");
    } else {
        run.step("install", "running");
        let url = installer_url(c, input.tag.as_deref())?;
        run.stream(&login, &install_script(&url), true)?;
        run.step("install", "done");
    }

    let mut lan_locked = false;
    if input.fresh && !input.skip_install {
        run.step("secure", "running");
        let out = run.stream(&login, &secure_script(c), false)?;
        if out.contains(TRUST_UNSUPPORTED) {
            run.log(
                "  this daemon can't turn trusted LAN off; LAN peers stay trusted",
                false,
            );
            run.step("secure", "skipped");
        } else {
            lan_locked = true;
            run.log(
                "✓ trusted LAN off: other devices need a pairing code",
                false,
            );
            run.step("secure", "done");
        }
    } else {
        run.step("secure", "skipped");
    }

    run.step("pair", "running");
    let out = run.stream(&login, &pair_script(c), false)?;
    let pair = parse_pair(&out)?;
    run.log("✓ pairing code issued for this app (owner)", false);
    run.step("pair", "done");
    Ok(Deployed {
        pair,
        identity_file,
        lan_locked,
    })
}

// ----- commands -----------------------------------------------------------------------------------

#[tauri::command]
pub async fn ssh_deploy_probe(
    target: SshTarget,
    password: Option<String>,
) -> Result<DeployProbe, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let login = Login { target, password };
        let start = Instant::now();
        let (out, err, ok) = run_quiet(&login, &probe_script())?;
        let mut p = parse_deploy_probe(&out, &err, ok);
        p.ms = start.elapsed().as_millis() as u64;
        Ok(p)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Releases {
    pub stable: Option<String>,
    pub next: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

pub fn pick_releases(list: &[(String, bool, bool)]) -> Releases {
    Releases {
        stable: list
            .iter()
            .find(|(t, d, p)| !d && !p && !t.contains('-'))
            .map(|r| r.0.clone()),
        next: list
            .iter()
            .find(|(t, d, _)| !d && t.contains("-next."))
            .map(|r| r.0.clone()),
    }
}

#[tauri::command]
pub async fn ssh_deploy_releases() -> Result<Releases, String> {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let list: Vec<Release> = reqwest::Client::builder()
        .user_agent("frogg-next-deploy")
        .build()
        .map_err(|e| e.to_string())?
        .get(format!(
            "https://api.github.com/repos/{REPOSITORY}/releases?per_page=50"
        ))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let flat: Vec<_> = list
        .into_iter()
        .map(|r| (r.tag_name, r.draft, r.prerelease))
        .collect();
    Ok(pick_releases(&flat))
}

#[tauri::command]
pub async fn ssh_deploy_run<R: Runtime>(
    app: AppHandle<R>,
    input: RunInput,
) -> Result<Deployed, String> {
    let job = Arc::new(Job {
        cancelled: AtomicBool::new(false),
        child: Mutex::new(None),
    });
    let id = input.job.clone();
    jobs()
        .lock()
        .map_err(|_| "jobs poisoned")?
        .insert(id.clone(), job.clone());
    let r = tauri::async_runtime::spawn_blocking(move || run_deploy(&app, input, job))
        .await
        .map_err(|e| e.to_string())?;
    if let Ok(mut j) = jobs().lock() {
        j.remove(&id);
    }
    r
}

#[tauri::command]
pub fn ssh_deploy_cancel(job: String) -> bool {
    let Some(j) = jobs().lock().ok().and_then(|m| m.get(&job).cloned()) else {
        return false;
    };
    j.cancelled.store(true, Ordering::SeqCst);
    if let Ok(mut c) = j.child.lock() {
        if let Some(c) = c.as_mut() {
            let _ = c.kill();
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_urls() {
        assert!(installer_url(STABLE, None)
            .unwrap()
            .ends_with("/releases/latest/download/install.sh"));
        assert_eq!(
            installer_url(NEXT, Some("v1.6.14-next.42")).unwrap(),
            "https://github.com/frogg-app/frogg/releases/download/v1.6.14-next.42/install.sh"
        );
        assert!(installer_url(NEXT, None).is_err());
        assert!(installer_url(NEXT, Some("v1'; rm -rf ~")).is_err());
    }

    #[test]
    fn scripts_name_the_channel_cli() {
        let p = pair_script(NEXT);
        assert!(p.contains("$HOME/.local/share/frogg-next/current/bin/frogg-next"));
        assert!(p.contains("--role owner"));
        assert!(secure_script(STABLE).contains("trust-lan off"));
        let probe = probe_script();
        assert!(probe.contains("127.0.0.1:9969/api/health"));
        assert!(probe.contains("127.0.0.1:9999/api/health"));
        assert!(!probe.contains("exit 127"));
    }

    #[test]
    fn parses_pair_output() {
        let out = "noise\nFROGG_PAIR_BEGIN pair-code\n{\"code\":\"K7QM-4XT2\",\"deeplink\":\"frogg-next://pair/direct?x\",\"fingerprint\":\"sha256:abc\"}\nFROGG_PAIR_END\n";
        let p = parse_pair(out).unwrap();
        assert_eq!(p.source, "pair-code");
        assert_eq!(p.code.as_deref(), Some("K7QM-4XT2"));
        assert_eq!(p.deep_link.as_deref(), Some("frogg-next://pair/direct?x"));
        assert!(parse_pair("nothing").is_err());
        assert!(parse_pair("FROGG_PAIR_BEGIN pair\n{}\nFROGG_PAIR_END\n").is_err());
    }

    #[test]
    fn parses_a_deploy_probe() {
        let p = parse_deploy_probe(
            "FROGG_OK\nFROGG_OS=Linux\nFROGG_ARCH=x86_64\nFROGG_PRETTY=Ubuntu 24.04 LTS\nFROGG_CURL=1\nFROGG_SYSTEMD=1\nFROGG_DISK=40000000\nFROGG_NEXT_BIN=/home/a/.local/bin/frogg-next\nFROGG_NEXT_VER=frogg-next 1.6.14-next.3\nFROGG_NEXT_UP=1\nFROGG_STABLE_UP=0\n",
            "",
            true,
        );
        assert!(p.reachable);
        assert_eq!(p.error, None);
        assert_eq!(p.pretty.as_deref(), Some("Ubuntu 24.04 LTS"));
        assert_eq!(p.next.version.as_deref(), Some("1.6.14-next.3"));
        assert_eq!(p.next.running, Some(true));
        assert_eq!(p.stable.path, None);
        assert_eq!(p.stable.running, Some(false));
        assert_eq!(p.disk_free_kb, Some(40_000_000));
        let win = parse_deploy_probe(
            "FROGG_OK\nFROGG_OS=MINGW64_NT\nFROGG_ARCH=x86_64\nFROGG_CURL=1\n",
            "",
            true,
        );
        assert!(win.error.unwrap().contains("Linux and macOS"));
        let denied = parse_deploy_probe("", "me@box: Permission denied (publickey).", false);
        assert!(!denied.reachable);
    }

    #[test]
    fn authorize_key_rejects_quotes() {
        assert!(authorize_key_script("ssh-ed25519 AAAA me")
            .unwrap()
            .contains("grep -qxF 'ssh-ed25519 AAAA me'"));
        assert!(authorize_key_script("ssh-ed25519 AA'AA").is_err());
        assert!(authorize_key_script("").is_err());
    }

    #[test]
    fn picks_release_tags() {
        let r = pick_releases(&[
            ("v1.7.0-next.2".into(), false, true),
            ("v1.6.15-beta.1".into(), false, true),
            ("v1.6.14".into(), false, false),
        ]);
        assert_eq!(r.next.as_deref(), Some("v1.7.0-next.2"));
        assert_eq!(r.stable.as_deref(), Some("v1.6.14"));
        assert_eq!(version_of("v1.2.3"), Some("1.2.3".into()));
    }
}
