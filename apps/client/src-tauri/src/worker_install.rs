//! "Install on this PC" for the Frogg Workers plugin: gets Frogg Worker from Frogg's own release,
//! checks it, installs it for this user, starts it and pairs it. Windows only for now.
//!
//! The daemon, its agents and the plugin are not trusted here; nothing they say can choose what runs:
//!
//! - The one input is the pairing link, held to a strict form ([`parse_link`]) and handed to the
//!   worker as a single argument, without a shell.
//! - A native dialog names the host in the link and has Cancel as its default. Web content can
//!   neither draw over it nor press it.
//! - The package comes from a URL built here, for this app's own version, and must carry a signature
//!   by the key the app's updates use. The signature also covers the file's name, which has the
//!   version in it, so neither another file nor an older worker passes ([`verify`]). It stays in
//!   memory from the check to the extraction, so nothing can swap it in between.
//! - Only expected paths leave the zip ([`target`]), into a new folder closed to other users.
//!
//! There is no way around a failed check.

use base64::Engine as _;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewWindow};

#[cfg(windows)]
#[path = "worker_install/windows.rs"]
mod os;

/// Event carrying every [`State`] change to the UI.
const STATE_EVENT: &str = "frogg://worker-install";
const EXE: &str = "frogg-worker.exe";
/// Inside the install folder: the version it holds. Written last, so a folder with it is complete.
const VERSION_FILE: &str = "version";
/// The package is about 260 MB, and 560 MB unpacked.
const MAX_PACKAGE: u64 = 700 << 20;
const MAX_UNPACKED: u64 = 2 << 30;
const MAX_FILES: usize = 10_000;
const MAX_SIGNATURE: u64 = 4096;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// "unavailable" | "idle" | "confirming" | "downloading" | "installing" | "done" | "error"
    status: &'static str,
    percent: f64,
    /// Why it failed: "link" | "missing" | "download" | "untrusted" | "running" | "failed"
    code: Option<&'static str>,
    detail: Option<String>,
    /// The worker version this app installs.
    version: String,
    /// Installed by this app before, and whether that one is older than `version`.
    installed: bool,
    outdated: bool,
}

#[derive(Default)]
pub struct WorkerInstall {
    state: Mutex<Option<State>>,
}

#[derive(Debug, PartialEq)]
struct Failure(&'static str, String);

fn failed(e: impl std::fmt::Display) -> Failure {
    Failure("failed", e.to_string())
}

fn state_of<R: Runtime>(app: &AppHandle<R>, status: &'static str) -> State {
    let ours = &app.package_info().version;
    let programs = app.path().local_data_dir().map(|d| d.join("Programs"));
    let folder = programs.ok().map(|p| p.join("Frogg Worker"));
    let folder = folder.filter(|f| cfg!(windows) && f.join(EXE).is_file());
    State {
        installed: folder.is_some(),
        outdated: folder.is_some_and(|f| needs_install(&f, ours)),
        status,
        percent: 0.0,
        code: None,
        detail: None,
        version: ours.to_string(),
    }
}

fn publish<R: Runtime>(app: &AppHandle<R>, state: State) {
    let shared = app.state::<WorkerInstall>();
    *shared.state.lock().unwrap() = Some(state.clone());
    let _ = app.emit(STATE_EVENT, state);
}

#[tauri::command]
pub fn worker_install_state<R: Runtime>(app: AppHandle<R>) -> State {
    let last = app.state::<WorkerInstall>().state.lock().unwrap().clone();
    last.unwrap_or_else(|| {
        let status = if cfg!(windows) { "idle" } else { "unavailable" };
        state_of(&app, status)
    })
}

/// Asks, then installs, starts and pairs. Progress and failures arrive as [`STATE_EVENT`]; one runs
/// at a time.
#[tauri::command]
pub async fn worker_install<R: Runtime>(
    app: AppHandle<R>,
    window: WebviewWindow<R>,
    link: String,
) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Frogg Worker can only be installed on Windows for now".into());
    }
    {
        let shared = app.state::<WorkerInstall>();
        let mut state = shared.state.lock().unwrap();
        let busy = |s: &State| matches!(s.status, "confirming" | "downloading" | "installing");
        if state.as_ref().is_some_and(busy) {
            return Ok(());
        }
        *state = Some(state_of(&app, "confirming"));
    }
    let end = match run(&app, &window, &link).await {
        Ok(true) => state_of(&app, "done"),
        Ok(false) => state_of(&app, "idle"),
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

#[cfg(not(windows))]
async fn run<R: Runtime>(_: &AppHandle<R>, _: &WebviewWindow<R>, _: &str) -> Result<bool, Failure> {
    Err(failed("not available on this system"))
}

/// False when the person said no.
#[cfg(windows)]
async fn run<R: Runtime>(
    app: &AppHandle<R>,
    window: &WebviewWindow<R>,
    link: &str,
) -> Result<bool, Failure> {
    let address = parse_link(link)
        .ok_or_else(|| Failure("link", String::new()))?
        .to_owned();
    publish(app, state_of(app, "confirming"));
    let update = state_of(app, "confirming").outdated;
    let owner = window.hwnd().map_err(failed)?.0 as isize;
    if !blocking(move || Ok(os::confirm(owner, &address, update))).await? {
        return Ok(false);
    }
    let local = app.path().local_data_dir().map_err(failed)?;
    let programs = local.join("Programs");
    let ours = app.package_info().version.clone();
    let package = if needs_install(&programs.join(os::FOLDER), &ours) {
        let file = package_name(&ours);
        let (package, signature) = download(app, &ours, &file).await?;
        publish(app, state_of(app, "installing"));
        let key = updater_key(app)?;
        Some((package, signature, key, file))
    } else {
        None
    };
    let link = link.to_owned();
    blocking(move || {
        if let Some((package, signature, key, file)) = package {
            verify(&package, &signature, &key, &file).map_err(|e| Failure("untrusted", e))?;
            os::install(&programs, |to| {
                unpack(&package, to)?;
                fs::write(to.join(VERSION_FILE), ours.to_string()).map_err(failed)
            })?;
        }
        os::start(&programs.join(os::FOLDER).join(EXE), &local, &link)?;
        Ok(true)
    })
    .await
}

/// Off the async threads: files, processes and a dialog that waits for a person.
#[cfg(windows)]
async fn blocking(
    f: impl FnOnce() -> Result<bool, Failure> + Send + 'static,
) -> Result<bool, Failure> {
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

fn package_name(version: &semver::Version) -> String {
    format!("Frogg-Worker-{version}-windows-x64.zip")
}

/// Whether to put `ours` in `folder`. Never over a newer version: that one is used as it is.
fn needs_install(folder: &Path, ours: &semver::Version) -> bool {
    let installed = fs::read_to_string(folder.join(VERSION_FILE))
        .ok()
        .and_then(|v| semver::Version::parse(v.trim()).ok());
    !folder.join(EXE).is_file() || installed.is_none_or(|v| v < *ours)
}

/// The updater's public key, compiled in from tauri.conf.json.
fn updater_key<R: Runtime>(app: &AppHandle<R>) -> Result<String, Failure> {
    let updater = app.config().plugins.0.get("updater");
    updater
        .and_then(|u| u["pubkey"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| Failure("untrusted", "this build has no update key".into()))
}

/// Accepts `package` only when `key` signed exactly these bytes under exactly this file name. Both
/// texts are base64 of minisign's own, as Tauri writes them.
fn verify(package: &[u8], signature: &str, key: &str, file: &str) -> Result<(), String> {
    let text = |s: &str| {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(s.trim())
            .map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|e| e.to_string())
    };
    let key = minisign_verify::PublicKey::decode(&text(key)?).map_err(|e| e.to_string())?;
    let signature =
        minisign_verify::Signature::decode(&text(signature)?).map_err(|e| e.to_string())?;
    key.verify(package, &signature, false)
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

async fn download<R: Runtime>(
    app: &AppHandle<R>,
    version: &semver::Version,
    file: &str,
) -> Result<(Vec<u8>, String), Failure> {
    publish(app, state_of(app, "downloading"));
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let client = reqwest::Client::builder()
        .user_agent("frogg-next-updater")
        .https_only(true)
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(failed)?;
    let url = format!(
        "https://github.com/{}/releases/download/v{version}/{file}",
        crate::updates::REPOSITORY
    );
    // The signature goes up last, so a release without one isn't ready yet.
    let signature = fetch(&client, &format!("{url}.sig"), MAX_SIGNATURE, |_| {}).await?;
    let signature =
        String::from_utf8(signature).map_err(|e| Failure("untrusted", e.to_string()))?;
    let mut shown = 0.0;
    let package = fetch(&client, &url, MAX_PACKAGE, |percent| {
        // One event per whole percent is plenty.
        if percent.floor() > shown {
            shown = percent.floor();
            let state = state_of(app, "downloading");
            publish(app, State { percent, ..state });
        }
    })
    .await?;
    Ok((package, signature))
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

/// Where a zip entry goes inside the install folder. Only the worker's own program and `runtime`
/// exist there, and every part must be a plain Windows file name.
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
    let known = path == EXE || path.starts_with("runtime/");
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
        fs::create_dir_all(path.parent().unwrap_or(to)).map_err(failed)?;
        let mut file = fs::File::create_new(&path).map_err(failed)?;
        let n = io::copy(&mut entry.take(left + 1), &mut file).map_err(failed)?;
        left = left
            .checked_sub(n)
            .ok_or_else(|| failed("the package is too large"))?;
    }
    for needed in [EXE, "runtime/frogg-worker-guest.exe", "runtime/node.exe"] {
        if !to.join(needed).is_file() {
            return Err(failed(format!("the package has no {needed}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
