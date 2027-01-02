//! Keeps the worker current, from Frogg Worker's own releases. The daemon can only say when to look:
//! the worker asks a fixed address what the current version is, and takes only what the key that
//! signs Frogg's updates has signed.
//!
//! A newer version is unpacked beside the settings, in `versions/<version>`, and started once no
//! job runs. It takes over from this one, see `take_over` in `main.rs`.
use crate::{app::App, config, say};
use compute_worker::frame::{Frame, Kind};
use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

/// Where the feed is. `worker-release.yml` in Frogg's repository writes and signs it.
const RELEASES: &str = "https://github.com/frogg-app/frogg/releases/download";
const FEED: &str = "frogg-worker.json";
/// The key of Frogg's updater, as in `apps/client/src-tauri/tauri.conf.json`.
const KEY: &str = "RWQUbBoXx1liesEedZrQmD2YfdmXFDYRP890kFf9RmuDq++9/KiCaTVB";
const FIRST: Duration = Duration::from_secs(90);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_FEED: u64 = 64 << 10;
const MAX_PACKAGE: u64 = 2 << 30;

#[derive(Deserialize)]
struct Feed {
    version: String,
    packages: BTreeMap<String, Package>,
}

#[derive(Deserialize)]
struct Package {
    file: String,
    sha256: String,
    bytes: u64,
    signature: String,
}

fn no(why: impl Into<String>) -> io::Error {
    io::Error::other(why.into())
}

pub fn number(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = version
        .trim()
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// As the feed names systems: `windows-x64`, `linux-arm64`, `macos-arm64`.
fn platform() -> String {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{}-{arch}", std::env::consts::OS)
}

/// Whether `signature`, as `tauri signer sign` writes it, is `key`'s over these bytes under this name.
/// The name is signed too, and has the version in it, so no other signed file passes for this one.
fn signed(data: &[u8], signature: &str, name: &str, key: &str) -> io::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let text = STANDARD
        .decode(signature.trim())
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .ok_or_else(|| no("unreadable signature"))?;
    let signature = Signature::decode(&text).map_err(|e| no(format!("signature: {e}")))?;
    let key = PublicKey::from_base64(key).map_err(|e| no(format!("key: {e}")))?;
    key.verify(data, &signature, false)
        .map_err(|e| no(format!("not signed by Frogg: {e}")))?;
    let named = signature
        .trusted_comment()
        .split('\t')
        .any(|field| field.strip_prefix("file:") == Some(name));
    if !named {
        return Err(no(format!("signed, but not as {name}")));
    }
    Ok(())
}

/// The package for this system, when the feed is good and has a newer worker than `mine`.
fn newer(
    feed: &[u8],
    signature: &str,
    key: &str,
    mine: &str,
    system: &str,
) -> io::Result<Option<(String, Package)>> {
    signed(feed, signature, FEED, key)?;
    let feed: Feed = serde_json::from_slice(feed).map_err(|e| no(format!("feed: {e}")))?;
    let (Some(new), Some(mine)) = (number(&feed.version), number(mine)) else {
        return Err(no("feed: not a version"));
    };
    if new <= mine {
        return Ok(None);
    }
    let Some((_, package)) = feed.packages.into_iter().find(|(k, _)| *k == system) else {
        return Ok(None);
    };
    // Its place is made from this name, so it must be nothing else.
    if package.file != format!("Frogg-Worker-{}-{system}.zip", feed.version) {
        return Err(no("feed: unexpected file name"));
    }
    Ok(Some((feed.version, package)))
}

fn hidden(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(c, 0x0800_0000);
    c.stdin(Stdio::null()).stdout(Stdio::null())
}

/// With the system's own curl: Windows 10, macOS and Linux desktops have it. What it brings is
/// checked afterwards, so it is trusted with nothing.
fn fetch(url: &str, to: &Path, most: u64, progress: &dyn Fn(u64)) -> io::Result<()> {
    let mut c = Command::new("curl");
    c.args(["-fsSL", "--proto", "=https", "--proto-redir", "=https"])
        .args(["--retry", "3", "--connect-timeout", "20"])
        // A connection that stands still would otherwise hold the update up for good.
        .args(["--speed-limit", "1000", "--speed-time", "60"])
        .arg("--max-filesize")
        .arg(most.to_string())
        .arg("-o")
        .arg(to)
        .arg(url);
    let mut curl = hidden(&mut c).stderr(Stdio::piped()).spawn()?;
    while curl.try_wait()?.is_none() {
        progress(fs::metadata(to).map_or(0, |m| m.len()));
        std::thread::sleep(Duration::from_millis(250));
    }
    let out = curl.wait_with_output()?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(no(format!("{url}: {}", said.trim())));
    }
    if fs::metadata(to)?.len() > most {
        return Err(no(format!("{url}: too big")));
    }
    Ok(())
}

fn sha256(file: &Path) -> io::Result<String> {
    let mut sha = Sha256::new();
    io::copy(&mut fs::File::open(file)?, &mut sha)?;
    Ok(sha.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn unpack(zip: &Path, to: &Path) -> io::Result<()> {
    // Windows' tar reads zips; elsewhere unzip does.
    let mut c = if cfg!(windows) {
        let mut c = Command::new("tar");
        c.arg("-xf").arg(zip).arg("-C").arg(to);
        c
    } else {
        let mut c = Command::new("unzip");
        c.arg("-q").arg(zip).arg("-d").arg(to);
        c
    };
    let out = hidden(&mut c).stderr(Stdio::piped()).output()?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(no(format!("unpacking: {}", said.trim())));
    }
    Ok(())
}

fn program(version_dir: &Path) -> PathBuf {
    let name = if cfg!(windows) {
        "frogg-worker.exe"
    } else {
        "frogg-worker"
    };
    version_dir.join("frogg-worker").join(name)
}

/// How a download goes, as Frogg shows it. The plugin reads the numbers for its bar.
fn downloading(version: &str, got: u64, all: u64) -> String {
    let mb = |n: u64| n / 1_000_000;
    format!(
        "Downloading {version} ({} of {} MB)",
        mb(got.min(all)),
        mb(all)
    )
}

/// Gets, checks and unpacks a newer worker. `None` when this one is current.
fn prepare(dir: &Path, tell: &dyn Fn(&str)) -> io::Result<Option<(String, PathBuf)>> {
    let work = dir.join("update");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work)?;
    let (feed, sig) = (work.join(FEED), work.join("feed.sig"));
    fetch(
        &format!("{RELEASES}/worker-feed/{FEED}"),
        &feed,
        MAX_FEED,
        &|_| (),
    )?;
    fetch(
        &format!("{RELEASES}/worker-feed/{FEED}.sig"),
        &sig,
        MAX_FEED,
        &|_| (),
    )?;
    let found = newer(
        &fs::read(&feed)?,
        &fs::read_to_string(&sig)?,
        KEY,
        env!("CARGO_PKG_VERSION"),
        &platform(),
    )?;
    let Some((version, package)) = found else {
        let _ = fs::remove_dir_all(&work);
        return Ok(None);
    };
    let to = dir.join("versions").join(&version);
    if !to.join("complete").is_file() {
        say!("getting Frogg Worker {version}");
        let zip = work.join(&package.file);
        let url = format!("{RELEASES}/worker-v{version}/{}", package.file);
        // Said again only when it changed, and not more than once a second.
        let last = std::cell::RefCell::new((Instant::now(), String::new()));
        fetch(&url, &zip, package.bytes.min(MAX_PACKAGE), &|got| {
            let now = downloading(&version, got, package.bytes);
            let mut last = last.borrow_mut();
            if last.1.is_empty() || (last.1 != now && last.0.elapsed() >= Duration::from_secs(1)) {
                tell(&now);
                *last = (Instant::now(), now);
            }
        })?;
        tell("Checking and unpacking the update");
        if fs::metadata(&zip)?.len() != package.bytes || sha256(&zip)? != package.sha256 {
            return Err(no("the package isn't the one the feed names"));
        }
        signed(&fs::read(&zip)?, &package.signature, &package.file, KEY)?;
        let _ = fs::remove_dir_all(&to);
        fs::create_dir_all(&to)?;
        unpack(&zip, &to)?;
        if !program(&to).is_file() {
            return Err(no("the package has no worker in it"));
        }
        // Written last, so a folder with it is whole.
        fs::write(to.join("complete"), &version)?;
    }
    let _ = fs::remove_dir_all(&work);
    Ok(Some((version, program(&to))))
}

/// Removes the versions this one replaced. Never the folder it runs from.
pub fn clean_up(dir: &Path) {
    let _ = fs::remove_dir_all(dir.join("update"));
    let mine = number(env!("CARGO_PKG_VERSION"));
    let here = std::env::current_exe().ok();
    for e in fs::read_dir(dir.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let older = e.file_name().to_str().and_then(number) < mine;
        if older && !here.as_ref().is_some_and(|h| h.starts_with(e.path())) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(windows)]
fn start(_: &App, version: &str, exe: &Path) {
    match hidden(Command::new(exe).arg("--quiet"))
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => say!("started Frogg Worker {version}, which takes over"),
        Err(e) => say!("couldn't start Frogg Worker {version}: {e}"),
    }
}

/// Becomes the new worker, in the same process: systemd would end one started beside it, together
/// with this one.
#[cfg(unix)]
fn start(app: &App, version: &str, exe: &Path) {
    say!("starting Frogg Worker {version}");
    app.stop_sandbox("the worker is updating");
    let e = std::os::unix::process::CommandExt::exec(&mut Command::new(exe));
    say!("couldn't start Frogg Worker {version}: {e}");
}

/// The newest whole version in `versions`, when it is newer than this one.
#[cfg(unix)]
fn newest(dir: &Path) -> Option<PathBuf> {
    let all = fs::read_dir(dir.join("versions"))
        .into_iter()
        .flatten()
        .flatten();
    all.filter_map(|e| Some((number(e.file_name().to_str()?)?, e.path())))
        .filter(|(n, p)| {
            Some(*n) > number(env!("CARGO_PKG_VERSION")) && p.join("complete").is_file()
        })
        .max()
        .map(|(_, p)| program(&p))
}

/// Autostart runs the version that was installed. Becomes the one it was updated to, if any.
#[cfg(unix)]
pub fn forward(dir: &Path) {
    if let Some(exe) = newest(dir) {
        let mut c = Command::new(&exe);
        c.args(std::env::args_os().skip(1));
        let e = std::os::unix::process::CommandExt::exec(&mut c);
        say!("couldn't start {}: {e}", exe.display());
    }
}

/// Set when a person pressed Update in Frogg.
static ASKED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Has [`watch`] look at once. That is all Frogg can do: what is taken is still only what [`KEY`] signed,
/// and nothing when the PC's owner turned updates off.
pub fn look_now() {
    *ASKED.0.lock().unwrap() = true;
    ASKED.1.notify_all();
}

/// Waits this long, or until someone asks. True when someone did.
fn wait(most: Duration) -> bool {
    let asked = ASKED.0.lock().unwrap();
    let (mut asked, _) = ASKED
        .1
        .wait_timeout_while(asked, most, |asked| !*asked)
        .unwrap();
    std::mem::take(&mut asked)
}

/// Looks for a newer worker now and then, and when asked, for as long as the program runs.
pub fn watch(app: &App) {
    let dir = config::dir();
    let mut asked = wait(FIRST);
    loop {
        // Frogg shows it beside this worker, but only once it asked. That can be halfway.
        let tell = |what: &str| {
            if asked || *ASKED.0.lock().unwrap() {
                app.reply(&Frame::new(Kind::Update, 0, what));
            }
        };
        if app.config.lock().unwrap().auto_update {
            tell("Getting the update");
            match prepare(&dir, &tell) {
                Ok(Some((version, exe))) => {
                    say!("Frogg Worker {version} is ready, starting it once no job runs");
                    // It asks this one to quit, which would end a job.
                    while app.busy() {
                        tell("Updates once its jobs end");
                        std::thread::sleep(Duration::from_secs(5));
                    }
                    if app.config.lock().unwrap().auto_update {
                        tell("Restarting with the update");
                        start(app, &version, &exe);
                        // Still here on Windows for a moment, or because it couldn't start.
                        std::thread::sleep(Duration::from_secs(60));
                    }
                    tell("Could not start the update");
                }
                Ok(None) => tell("Up to date"),
                Err(e) => {
                    say!("no update: {e}");
                    tell("Could not get the update. Its job log says why");
                }
            }
        } else {
            tell("Updates are turned off on that PC");
        }
        asked = wait(EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_a_download_goes_within_what_the_hub_lets_through() {
        let said = downloading("0.8.13", 45_600_000, 582_646_676);
        assert_eq!(said, "Downloading 0.8.13 (45 of 582 MB)");
        assert!(said.len() <= 60);
    }

    #[test]
    fn being_asked_ends_the_wait_once() {
        assert!(!wait(Duration::from_millis(10)));
        look_now();
        assert!(wait(Duration::from_secs(20)));
        assert!(!wait(Duration::from_millis(10)));
    }

    // A minisign key made for these tests, and what `tauri signer sign` wrote with it.
    include!("update_test_key.rs");

    #[test]
    fn the_key_is_the_one_that_signs_frogg() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let conf = include_str!("../../../../client/src-tauri/tauri.conf.json");
        let conf: serde_json::Value = serde_json::from_str(conf).unwrap();
        let file = STANDARD
            .decode(conf["plugins"]["updater"]["pubkey"].as_str().unwrap())
            .unwrap();
        let file = String::from_utf8(file).unwrap();
        assert_eq!(file.lines().nth(1).unwrap().trim(), KEY);
    }

    #[test]
    fn takes_only_a_newer_worker_that_frogg_signed() {
        let feed = FEED_TEXT.as_bytes();
        let ask = |mine: &str, system: &str| newer(feed, FEED_SIG, TEST_KEY, mine, system);
        let (version, package) = ask("0.1.0", "windows-x64").unwrap().unwrap();
        assert_eq!(version, "9.9.9");
        assert_eq!(package.file, "Frogg-Worker-9.9.9-windows-x64.zip");
        assert!(ask("9.9.9", "windows-x64").unwrap().is_none());
        assert!(ask("10.0.0", "windows-x64").unwrap().is_none());
        assert!(ask("0.1.0", "plan9-x64").unwrap().is_none());
        // Another key, another name, and a feed that was changed after signing.
        assert!(newer(feed, FEED_SIG, KEY, "0.1.0", "windows-x64").is_err());
        assert!(signed(
            feed,
            FEED_SIG,
            "Frogg-Worker-9.9.9-windows-x64.zip",
            TEST_KEY
        )
        .is_err());
        let changed = FEED_TEXT.replace("9.9.9", "9.9.8");
        assert!(newer(
            changed.as_bytes(),
            FEED_SIG,
            TEST_KEY,
            "0.1.0",
            "windows-x64"
        )
        .is_err());
    }

    #[test]
    fn reads_versions_and_names_this_system() {
        assert!(number("0.10.0") > number("0.9.9"));
        assert_eq!(number("1.8.0-next.56"), None);
        assert!(platform().contains('-'));
    }

    #[cfg(unix)]
    #[test]
    fn autostart_goes_on_to_the_newest_whole_version() {
        let dir = tempfile::tempdir().unwrap();
        let at = |v: &str| dir.path().join("versions").join(v);
        assert_eq!(newest(dir.path()), None);
        for v in ["0.0.1", "999.0.0", "999.0.10", "999.1.0"] {
            fs::create_dir_all(at(v)).unwrap();
            if v != "999.1.0" {
                fs::write(at(v).join("complete"), v).unwrap();
            }
        }
        assert_eq!(newest(dir.path()), Some(program(&at("999.0.10"))));
    }

    #[test]
    fn keeps_the_folder_it_runs_from_and_newer_ones() {
        let dir = tempfile::tempdir().unwrap();
        for v in ["0.0.1", "999.0.0", "junk"] {
            fs::create_dir_all(dir.path().join("versions").join(v)).unwrap();
        }
        fs::create_dir_all(dir.path().join("update")).unwrap();
        clean_up(dir.path());
        let left = |v: &str| dir.path().join("versions").join(v).exists();
        assert!(!left("0.0.1") && left("999.0.0") && !dir.path().join("update").exists());
    }
}
