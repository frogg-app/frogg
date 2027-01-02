//! "Install on this PC" for the Frogg Workers plugin: gets the current Frogg Worker from the worker's
//! own release feed, checks it, installs it for this user, starts it and pairs it. The worker's
//! version has nothing to do with this app's. Windows and Linux on x64.
//!
//! The daemon, its agents and the plugin are not trusted here; nothing they say can choose what runs:
//!
//! - The one input is the pairing link, held to a strict form ([`parse_link`]) and handed to the
//!   worker as a single argument, without a shell.
//! - A native dialog names the host in the link and has Cancel as its default. Web content can
//!   neither draw over it nor press it.
//! - What to install comes from a manifest at a URL built into the app. It must carry a signature by
//!   the key the app's updates use, made for a file of its name ([`read_feed`]), and can only name
//!   the package that a worker release of its version has on Frogg's GitHub.
//! - The package must have the size and checksum in the manifest, and a signature of its own by the
//!   same key. That one also covers the file's name, which has the version and system in it, so no
//!   other signed file passes ([`check`]). It stays in memory from the check to the extraction, so
//!   nothing can swap it in between.
//! - An old manifest can't bring back an old worker: a version below the installed one, or the one
//!   that last ran here, is never installed ([`plan`]).
//! - Only expected paths leave the zip ([`target`]), into a new folder closed to other users.
//!
//! There is no way around a failed check.

use base64::Engine as _;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewWindow};

#[cfg(windows)]
#[path = "worker_install/windows.rs"]
mod os;
#[cfg(target_os = "linux")]
#[path = "worker_install/linux.rs"]
mod os;

/// Whether there is a worker for this system.
const AVAILABLE: bool = cfg!(windows) || cfg!(all(target_os = "linux", target_arch = "x86_64"));

/// Event carrying every [`State`] change to the UI.
const STATE_EVENT: &str = "frogg://worker-install";
/// The manifest, on a release of its own whose files change with every worker release.
const FEED: &str = "frogg-worker.json";
const FEED_TAG: &str = "worker-feed";
/// Where programs go, below [`base`]: %LOCALAPPDATA%\Programs, or ~/.local/lib as in the worker's
/// linux/install.sh.
const PROGRAMS: &str = if cfg!(target_os = "linux") {
    ".local/lib"
} else {
    "Programs"
};
/// In there. Settings are in [`SETTINGS`] and stay.
const FOLDER: &str = if cfg!(target_os = "linux") {
    "frogg-worker"
} else {
    "Frogg Worker"
};
/// Below [`base`]: the worker's own folder. It updates itself into `versions` in there.
const SETTINGS: &str = if cfg!(target_os = "linux") {
    ".frogg-worker"
} else {
    "FroggWorker"
};
/// In the settings folder: the version that runs, or ran last. Workers before 0.8.1 leave none.
const RUNNING_FILE: &str = "running";
const EXE: &str = if cfg!(target_os = "linux") {
    "frogg-worker"
} else {
    "frogg-worker.exe"
};
/// What a package can't do without.
const NEEDED: &[&str] = if cfg!(target_os = "linux") {
    &[
        EXE,
        "install.sh",
        "runtime/frogg-worker-guest",
        "runtime/node",
    ]
} else {
    &[EXE, "runtime/frogg-worker-guest.exe", "runtime/node.exe"]
};
/// Inside the install folder: the version it holds. Written last, so a folder with it is complete.
const VERSION_FILE: &str = "version";
/// The package is about 580 MB.
const MAX_PACKAGE: u64 = 700 << 20;
const MAX_UNPACKED: u64 = 2 << 30;
const MAX_FILES: usize = 10_000;
const MAX_SIGNATURE: u64 = 4096;
const MAX_FEED: u64 = 256 << 10;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// "unavailable" | "idle" | "confirming" | "downloading" | "installing" | "done" | "error"
    status: &'static str,
    percent: f64,
    /// Why it failed: "link" | "missing" | "download" | "untrusted" | "running" | "failed"
    code: Option<&'static str>,
    /// More about the failure. When done, the code to approve, on systems where the worker has no
    /// window that shows it.
    detail: Option<String>,
    /// The feed's worker version, or until that is known the installed one. Empty without either.
    version: String,
    /// The feed was read, so not being `outdated` means up to date.
    checked: bool,
    #[serde(flatten)]
    here: Here,
}

/// The worker on this PC.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Here {
    /// There is one to start.
    installed: bool,
    /// One runs now, from any folder.
    running: bool,
    /// Its version, if known.
    have: Option<String>,
    /// The feed is known to have a newer one.
    outdated: bool,
    /// The public key of the host it is paired with: the last part of that host's pairing link.
    paired: Option<String>,
}

impl State {
    fn busy(&self) -> bool {
        matches!(self.status, "confirming" | "downloading" | "installing")
    }
}

#[derive(Default)]
pub struct WorkerInstall {
    state: Mutex<Option<State>>,
    /// The version in the last feed that passed its check.
    latest: Mutex<Option<Version>>,
}

/// What the feed says is current for this system. Everything in it was signed.
#[derive(Clone, Debug, PartialEq)]
struct Feed {
    version: Version,
    file: String,
    url: String,
    sha256: String,
    bytes: u64,
    signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    /// By `<os>-<arch>`.
    packages: HashMap<String, Package>,
}

#[derive(Deserialize)]
struct Package {
    file: String,
    url: String,
    sha256: String,
    bytes: u64,
    signature: String,
}

#[derive(Debug, PartialEq)]
struct Failure(&'static str, String);

fn failed(e: impl std::fmt::Display) -> Failure {
    Failure("failed", e.to_string())
}

fn untrusted(e: impl std::fmt::Display) -> Failure {
    Failure("untrusted", e.to_string())
}

/// The folder everything of the worker is below: %LOCALAPPDATA%, or the home folder on Linux.
fn base<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<PathBuf> {
    if cfg!(target_os = "linux") {
        app.path().home_dir()
    } else {
        app.path().local_data_dir()
    }
}

fn state_of<R: Runtime>(app: &AppHandle<R>, status: &'static str) -> State {
    let latest = app.state::<WorkerInstall>().latest.lock().unwrap().clone();
    let local = base(app).unwrap_or_default();
    let here = here(&local, latest.as_ref(), running(&local));
    let version = latest.as_ref().map(Version::to_string);
    State {
        checked: latest.is_some(),
        version: version.or(here.have.clone()).unwrap_or_default(),
        here,
        status,
        percent: 0.0,
        code: None,
        detail: None,
    }
}

fn running(_local: &Path) -> bool {
    #[cfg(windows)]
    return os::running_now();
    #[cfg(target_os = "linux")]
    return os::running_now(_local);
    #[cfg(not(any(windows, target_os = "linux")))]
    false
}

fn here(local: &Path, latest: Option<&Version>, running: bool) -> Here {
    let newest = newest(local);
    let installed = newest.is_some();
    if !installed && !running {
        return Here::default(); // settings may be left from a worker that is gone
    }
    let have = newest
        .and_then(|(v, _)| v)
        .max(last_run(local).filter(|_| running));
    Here {
        installed,
        running,
        outdated: latest.is_some_and(|l| Some(l) > have.as_ref()),
        have: have.map(|v| v.to_string()),
        paired: paired(local),
    }
}

/// The host key in the worker's own settings.
fn paired(local: &Path) -> Option<String> {
    let text = fs::read_to_string(local.join(SETTINGS).join("settings.json")).ok()?;
    let settings: serde_json::Value = serde_json::from_str(&text).ok()?;
    let link = settings["link"].as_str()?.trim();
    let (_, key) = link.strip_prefix("frogg-worker://")?.split_once('/')?;
    let key = key.trim_end_matches('/');
    (!key.is_empty()).then(|| key.to_owned())
}

/// `last` with what is true now, unless an install is on.
fn refreshed(last: Option<State>, now: State) -> State {
    match last {
        Some(s) if s.busy() => s,
        Some(s) => State {
            version: now.version,
            checked: now.checked,
            here: now.here,
            ..s
        },
        None => now,
    }
}

fn publish<R: Runtime>(app: &AppHandle<R>, state: State) {
    let shared = app.state::<WorkerInstall>();
    *shared.state.lock().unwrap() = Some(state.clone());
    let _ = app.emit(STATE_EVENT, state);
}

/// Looks in the feed for a newer worker and publishes what it finds, unless an install is on. Only
/// for the button's label: an install reads the feed again.
async fn look<R: Runtime>(app: AppHandle<R>) {
    if let Err(Failure(code, detail)) = latest(&app).await {
        log::info!("Frogg Worker feed: {code}: {detail}");
        return;
    }
    let found = state_of(&app, "idle");
    let shared = app.state::<WorkerInstall>();
    let mut state = shared.state.lock().unwrap();
    let now = refreshed(state.take(), found);
    *state = Some(now.clone());
    drop(state);
    let _ = app.emit(STATE_EVENT, now);
}

/// Answers at once with what is known, and has [`look`] correct it.
#[tauri::command]
pub fn worker_install_state<R: Runtime>(app: AppHandle<R>) -> State {
    if AVAILABLE {
        tauri::async_runtime::spawn(look(app.clone()));
    }
    let status = if AVAILABLE { "idle" } else { "unavailable" };
    let now = state_of(&app, status);
    let shared = app.state::<WorkerInstall>();
    let mut state = shared.state.lock().unwrap();
    // The outcome of a finished install has been shown; from here on its result is.
    let last = state.take().filter(|s| s.status != "done");
    let now = refreshed(last, now);
    *state = Some(now.clone());
    now
}

/// Asks, then installs, starts and pairs. Progress and failures arrive as [`STATE_EVENT`]; one runs
/// at a time.
#[tauri::command]
pub async fn worker_install<R: Runtime>(
    app: AppHandle<R>,
    window: WebviewWindow<R>,
    link: String,
) -> Result<(), String> {
    if !AVAILABLE {
        return Err("Frogg Worker can't be installed on this system yet".into());
    }
    {
        let shared = app.state::<WorkerInstall>();
        let mut state = shared.state.lock().unwrap();
        if state.as_ref().is_some_and(State::busy) {
            return Ok(());
        }
        *state = Some(state_of(&app, "downloading"));
    }
    let end = match run(&app, &window, &link).await {
        Ok(Some(done)) => State {
            detail: done.code,
            ..state_of(&app, "done")
        },
        Ok(None) => state_of(&app, "idle"),
        Err(Failure(code, detail)) => {
            log::warn!("Frogg Worker install: {code}: {detail}");
            State {
                code: Some(code),
                detail: Some(detail),
                ..state_of(&app, "error")
            }
        }
    };
    publish(&app, end);
    Ok(())
}

struct Done {
    /// To compare in Frogg, if the worker can't show it itself.
    code: Option<String>,
}

#[cfg(not(any(windows, target_os = "linux")))]
async fn run<R: Runtime>(
    _: &AppHandle<R>,
    _: &WebviewWindow<R>,
    _: &str,
) -> Result<Option<Done>, Failure> {
    Err(failed("not available on this system"))
}

/// None when the person said no.
#[cfg(any(windows, target_os = "linux"))]
async fn run<R: Runtime>(
    app: &AppHandle<R>,
    window: &WebviewWindow<R>,
    link: &str,
) -> Result<Option<Done>, Failure> {
    let address = parse_link(link)
        .ok_or_else(|| Failure("link", String::new()))?
        .to_owned();
    // Before the question, which says whether this is an update.
    publish(app, state_of(app, "downloading"));
    let local = base(app).map_err(failed)?;
    let feed = match latest(app).await {
        Ok(feed) => Some(feed),
        // Pairing the worker that is here needs no download.
        Err(e) if e.0 != "untrusted" && newest(&local).is_some() => {
            log::info!("Frogg Worker feed: {}: {}", e.0, e.1);
            None
        }
        Err(e) => return Err(e),
    };
    let version = feed.as_ref().map(|f| f.version.clone());
    let state = state_of(app, "confirming");
    let key = link.rsplit('/').next();
    let ask = match &state.here {
        h if h.outdated => os::Ask::Update,
        h if h.installed && h.paired.as_deref() == key => os::Ask::Start,
        h if h.installed => os::Ask::Pair,
        _ => os::Ask::Install,
    };
    publish(app, state);
    #[cfg(windows)]
    let yes = {
        let owner = window.hwnd().map_err(failed)?.0 as isize;
        blocking(move || Ok(os::confirm(owner, &address, ask))).await?
    };
    #[cfg(target_os = "linux")]
    let yes = {
        let window = window.clone();
        blocking(move || os::confirm(&window, &address, ask)).await?
    };
    if !yes {
        return Ok(None);
    }
    let package = match (plan(&local, version.as_ref())?, feed) {
        (Plan::Install, Some(feed)) => {
            let package = download(app, &feed).await?;
            publish(app, state_of(app, "installing"));
            Some((package, updater_key(app)?, feed))
        }
        _ => None,
    };
    let link = link.to_owned();
    blocking(move || {
        // Planned again: the worker may have updated itself during the download.
        let exe = match (plan(&local, version.as_ref())?, package) {
            (Plan::Start(exe), _) => exe,
            (Plan::Install, Some((package, key, feed))) => {
                check(&package, &feed, &key)?;
                let programs = local.join(PROGRAMS);
                os::install(&programs, |to| {
                    unpack(&package, to)?;
                    fs::write(to.join(VERSION_FILE), feed.version.to_string()).map_err(failed)
                })?;
                programs.join(FOLDER).join(EXE)
            }
            (Plan::Install, None) => return Err(failed("the installed worker is gone")),
        };
        os::start(&exe, &local, &link)?;
        Ok(Some(Done {
            #[cfg(target_os = "linux")]
            code: os::code(&local),
            #[cfg(windows)]
            code: None,
        }))
    })
    .await
}

/// Off the async threads: files, processes and a dialog that waits for a person.
#[cfg(any(windows, target_os = "linux"))]
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    let done = tauri::async_runtime::spawn_blocking(f).await;
    done.map_err(failed)?
}

/// The `host:port` of a pairing link, or nothing unless all of it has exactly the form the plugin
/// writes (`make_link` in apps/compute-worker/src/keys.rs). Stricter than the worker's own reading:
/// the address is shown to a person and the link becomes a process argument.
fn parse_link(link: &str) -> Option<&str> {
    let (address, key) = link.strip_prefix("frogg-worker://")?.split_once('/')?;
    let (host, port) = address.rsplit_once(':')?;
    let digits = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    if !digits || port.starts_with('0') || port.parse::<u16>().is_err() {
        return None;
    }
    let host_ok = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) => v6.parse::<std::net::Ipv6Addr>().is_ok(),
        None => {
            let label = |l: &str| {
                (1..=63).contains(&l.len())
                    && !l.starts_with('-')
                    && !l.ends_with('-')
                    && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            };
            host.len() <= 253 && host.split('.').all(label)
        }
    };
    // 32 bytes in the worker's base32: 52 characters, the last one carrying a single bit.
    let key_ok = key.len() == 52
        && key
            .bytes()
            .all(|b| b"abcdefghjkmnpqrstuvwxyz023456789".contains(&b))
        && matches!(key.as_bytes()[51], b'a' | b's');
    (host_ok && key_ok).then_some(address)
}

/// This system's key in the feed, such as `windows-x64`.
fn platform() -> String {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{}-{arch}", std::env::consts::OS)
}

fn package_name(version: &Version, platform: &str) -> String {
    format!("Frogg-Worker-{version}-{platform}.zip")
}

fn release_url(tag: &str, file: &str) -> String {
    let repository = crate::updates::REPOSITORY;
    format!("https://github.com/{repository}/releases/download/{tag}/{file}")
}

/// A worker's version is three plain numbers. Older apps wrote their own version, such as
/// `1.8.0-next.56`, for the worker they installed: that says nothing about the worker.
fn worker_version(text: &str) -> Option<Version> {
    let version = Version::parse(text.trim()).ok()?;
    (version.pre.is_empty() && version.build.is_empty()).then_some(version)
}

fn version_in(file: &Path) -> Option<Version> {
    worker_version(&fs::read_to_string(file).ok()?)
}

/// The version that runs, or ran last. None is older than any other.
fn last_run(local: &Path) -> Option<Version> {
    version_in(&local.join(SETTINGS).join(RUNNING_FILE))
}

/// The newest worker there is to start: the one installed here, or the one it updated itself to. Its
/// version is None when unknown, which counts as older than any other.
fn newest(local: &Path) -> Option<(Option<Version>, PathBuf)> {
    let folder = local.join(PROGRAMS).join(FOLDER);
    let exe = folder.join(EXE);
    let version = version_in(&folder.join(VERSION_FILE));
    #[cfg(target_os = "linux")]
    let version = version.or_else(|| worker_version(&os::version_of(&exe)?));
    let installed = (version, exe);
    let updated = last_run(local).map(|v| {
        let folder = local.join(SETTINGS).join("versions").join(v.to_string());
        (Some(v), folder.join("frogg-worker").join(EXE))
    });
    [Some(installed), updated]
        .into_iter()
        .flatten()
        .filter(|(_, exe)| exe.is_file())
        .max_by(|a, b| a.0.cmp(&b.0))
}

#[derive(Debug, PartialEq)]
enum Plan {
    Install,
    /// Nothing newer to install: this one takes the link.
    Start(PathBuf),
}

/// What to do when the feed has version `latest`, or None when it can't be reached. Never installs
/// one below the installed worker or the one that last ran.
fn plan(local: &Path, latest: Option<&Version>) -> Result<Plan, Failure> {
    let ran = last_run(local);
    // An unknown `latest` is below everything, so whatever is here starts.
    match (newest(local), latest) {
        (Some((have, exe)), _) if latest <= have.as_ref() || latest < ran.as_ref() => {
            Ok(Plan::Start(exe))
        }
        (None, Some(v)) if Some(v) < ran.as_ref() => Err(failed(format!(
            "a newer Frogg Worker ran on this PC, and {v} is the latest one available"
        ))),
        (_, Some(_)) => Ok(Plan::Install),
        (_, None) => Err(Failure("missing", String::new())),
    }
}

/// The manifest's entry for `platform`, once `key` is found to have signed it as [`FEED`].
fn read_feed(manifest: &[u8], signature: &str, key: &str, platform: &str) -> Result<Feed, Failure> {
    verify(manifest, signature, key, FEED).map_err(untrusted)?;
    parse_feed(manifest, platform)
}

fn parse_feed(manifest: &[u8], platform: &str) -> Result<Feed, Failure> {
    let mut manifest: Manifest = serde_json::from_slice(manifest).map_err(untrusted)?;
    let version = worker_version(&manifest.version)
        .filter(|v| v.to_string() == manifest.version)
        .ok_or_else(|| untrusted(format!("not a worker version: {:?}", manifest.version)))?;
    let package = manifest
        .packages
        .remove(platform)
        .ok_or_else(|| Failure("missing", format!("no {platform} package")))?;
    let file = package_name(&version, platform);
    let url = release_url(&format!("worker-v{version}"), &file);
    if package.file != file || package.url != url {
        return Err(untrusted(format!("unexpected package {:?}", package.url)));
    }
    Ok(Feed {
        version,
        file,
        url,
        sha256: package.sha256,
        bytes: package.bytes,
        signature: package.signature,
    })
}

/// Accepts exactly the package the feed names.
fn check(package: &[u8], feed: &Feed, key: &str) -> Result<(), Failure> {
    if package.len() as u64 != feed.bytes {
        return Err(untrusted(format!(
            "{} bytes, not {}",
            package.len(),
            feed.bytes
        )));
    }
    let sha256: String = Sha256::digest(package)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !sha256.eq_ignore_ascii_case(&feed.sha256) {
        return Err(untrusted("the checksum doesn't match"));
    }
    verify(package, &feed.signature, key, &feed.file).map_err(untrusted)
}

/// The updater's public key, compiled in from tauri.conf.json.
fn updater_key<R: Runtime>(app: &AppHandle<R>) -> Result<String, Failure> {
    let updater = app.config().plugins.0.get("updater");
    updater
        .and_then(|u| u["pubkey"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| untrusted("this build has no update key"))
}

/// Accepts `bytes` only when `key` signed exactly them under exactly this file name. Both
/// texts are base64 of minisign's own, as Tauri writes them.
fn verify(bytes: &[u8], signature: &str, key: &str, file: &str) -> Result<(), String> {
    let text = |s: &str| {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(s.trim())
            .map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|e| e.to_string())
    };
    let key = minisign_verify::PublicKey::decode(&text(key)?).map_err(|e| e.to_string())?;
    let signature =
        minisign_verify::Signature::decode(&text(signature)?).map_err(|e| e.to_string())?;
    key.verify(bytes, &signature, false)
        .map_err(|e| e.to_string())?;
    // `verify` covers the trusted comment too, so only now can it be believed.
    let mut names = signature
        .trusted_comment()
        .split('\t')
        .filter_map(|f| f.strip_prefix("file:"));
    match (names.next(), names.next()) {
        (Some(name), None) if name == file => Ok(()),
        (name, _) => Err(format!("signed as {name:?}, not {file}")),
    }
}

fn client() -> Result<reqwest::Client, Failure> {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    reqwest::Client::builder()
        .user_agent("frogg-next-updater")
        .https_only(true)
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(failed)
}

/// Reads and checks the feed, and remembers its version for [`state_of`].
async fn latest<R: Runtime>(app: &AppHandle<R>) -> Result<Feed, Failure> {
    let client = client()?;
    let url = release_url(FEED_TAG, FEED);
    let manifest = fetch(&client, &url, MAX_FEED, |_| {}).await?;
    let signature = fetch(&client, &format!("{url}.sig"), MAX_SIGNATURE, |_| {}).await?;
    let signature = String::from_utf8(signature).map_err(untrusted)?;
    let feed = read_feed(&manifest, &signature, &updater_key(app)?, &platform())?;
    let shared = app.state::<WorkerInstall>();
    *shared.latest.lock().unwrap() = Some(feed.version.clone());
    Ok(feed)
}

async fn download<R: Runtime>(app: &AppHandle<R>, feed: &Feed) -> Result<Vec<u8>, Failure> {
    publish(app, state_of(app, "downloading"));
    let mut shown = 0.0;
    let max = feed.bytes.min(MAX_PACKAGE);
    fetch(&client()?, &feed.url, max, |percent| {
        // One event per whole percent is plenty.
        if percent.floor() > shown {
            shown = percent.floor();
            let state = state_of(app, "downloading");
            publish(app, State { percent, ..state });
        }
    })
    .await
}

async fn fetch(
    client: &reqwest::Client,
    url: &str,
    max: u64,
    mut progress: impl FnMut(f64),
) -> Result<Vec<u8>, Failure> {
    let error = |e: reqwest::Error| Failure("download", e.to_string());
    let mut response = client.get(url).send().await.map_err(error)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(Failure("missing", String::new()));
    }
    response = response.error_for_status().map_err(error)?;
    let total = response.content_length();
    let mut out = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(error)? {
        if (out.len() + chunk.len()) as u64 > max {
            return Err(Failure("download", "the file is too large".into()));
        }
        out.extend_from_slice(&chunk);
        progress(crate::updates::percent(out.len() as u64, total));
    }
    Ok(out)
}

/// Where a zip entry goes inside the install folder. Only the worker's own program, `runtime` and on
/// Linux its installer exist there, and every part must be a plain file name, on Windows too.
fn target(entry: &str) -> Option<PathBuf> {
    let path = entry.strip_prefix("frogg-worker/")?;
    let plain = |part: &str| {
        let stem = part.split('.').next().unwrap_or_default().trim_end();
        let device = |names: &[&str]| names.iter().any(|n| stem.eq_ignore_ascii_case(n));
        let numbered = stem.len() == 4
            && stem.is_ascii()
            && (stem[..3].eq_ignore_ascii_case("com") || stem[..3].eq_ignore_ascii_case("lpt"));
        !part.is_empty()
            && !part.ends_with(['.', ' '])
            && !part.contains(|c: char| c.is_control() || "<>:\"|?*\\/".contains(c))
            && part.is_ascii()
            && !device(&["con", "prn", "aux", "nul", "conin$", "conout$"])
            && !numbered
    };
    let known = path == EXE
        || (cfg!(target_os = "linux") && path == "install.sh")
        || path.starts_with("runtime/");
    (known && path.split('/').all(plain)).then(|| path.split('/').collect())
}

/// Unpacks a verified package into `to`, an empty folder.
fn unpack(package: &[u8], to: &Path) -> Result<(), Failure> {
    let mut zip = zip::ZipArchive::new(io::Cursor::new(package)).map_err(failed)?;
    if zip.len() > MAX_FILES {
        return Err(failed("the package has too many files"));
    }
    let mut left = MAX_UNPACKED;
    let mut seen = HashSet::new();
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(failed)?;
        let name = entry.name().map_err(failed)?.into_owned();
        if name.ends_with('/') && !entry.is_symlink() {
            continue; // folders are made for the files in them
        }
        let bad = || failed(format!("the package has an unexpected entry: {name:?}"));
        let path = target(&name)
            .filter(|_| !entry.is_symlink())
            .ok_or_else(bad)?;
        // Windows ignores case, so two such names would be one file.
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(bad());
        }
        let path = to.join(path);
        #[cfg(unix)]
        let program = entry.unix_mode().is_some_and(|m| m & 0o100 != 0);
        fs::create_dir_all(path.parent().unwrap_or(to)).map_err(failed)?;
        let mut file = fs::File::create_new(&path).map_err(failed)?;
        let n = io::copy(&mut entry.take(left + 1), &mut file).map_err(failed)?;
        left = left
            .checked_sub(n)
            .ok_or_else(|| failed("the package is too large"))?;
        #[cfg(unix)]
        if program {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(failed)?;
        }
    }
    for needed in NEEDED {
        if !to.join(needed).is_file() {
            return Err(failed(format!("the package has no {needed}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
