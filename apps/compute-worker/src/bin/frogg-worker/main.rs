//! Frogg Worker: runs on the PC that lends its power. Dials out to one Frogg daemon, opens no ports,
//! and only accepts browser and, if its owner allows them, build and CI jobs, which it passes into a
//! sandbox.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
mod app;
mod builds;
mod ci;
mod config;
mod feature;
#[cfg(windows)]
mod flyout;
#[cfg(any(windows, target_os = "linux"))]
mod icon;
#[cfg(target_os = "linux")]
mod indicator;
mod log;
#[cfg(target_os = "linux")]
mod panel;
mod pc;
#[cfg(windows)]
mod pin;
mod policy;
mod sandbox;
#[cfg_attr(windows, path = "tray.rs")]
#[cfg_attr(not(windows), path = "console.rs")]
mod ui;
mod update;
mod usage;

use app::App;
use compute_worker::keys;
use std::{
    cmp::Ordering,
    fs, io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

/// In the settings folder, which the sandbox can't reach: what a second start asks of this one.
const REQUEST: &str = "request";
const QUIT: &str = "quit";
/// In the same folder: the version of the worker running now. Those before 0.8.1 leave none.
pub const RUNNING: &str = "running";

fn main() {
    if let Err(e) = run() {
        say!("{e}");
        ui::fatal(&e.to_string());
        std::process::exit(1);
    }
}

/// Done here and not by the worker that runs, so that whoever typed the code hears what was wrong.
fn pair_with_code(address: &str, code: &str) -> io::Result<String> {
    let keys = keys::load_or_create(&config::dir().join("worker.key"))?;
    app::join(address, code, &keys, config::load()?.no_sandbox)
}

/// `--pair <link>` or a bare link: that link. `--pair <address> <code>`: the link they stand for. `--quit`: [`QUIT`]. Anything else asks for nothing.
fn asked(args: impl Iterator<Item = String>) -> io::Result<Option<String>> {
    let mut args = args.peekable();
    match args.next().as_deref() {
        Some("--quit") => Ok(Some(QUIT.into())),
        Some("--pair") => match (args.next(), args.next()) {
            (Some(link), None) if keys::parse_link(&link).is_some() => Ok(Some(link)),
            (Some(address), Some(code)) => pair_with_code(&address, &code).map(Some),
            _ => Err(io::Error::other(
                "Give the address and the code that Frogg shows, or a whole pairing link.",
            )),
        },
        Some(a) if keys::parse_link(a).is_some() => Ok(Some(a.into())),
        _ => Ok(None),
    }
}

/// Leaves a request for the worker already running, and waits until it has taken it.
fn hand_over(dir: &Path, request: &str) -> io::Result<()> {
    let (file, draft) = (dir.join(REQUEST), dir.join("request.new"));
    keys::write_private(&draft, request.as_bytes())?;
    fs::rename(&draft, &file)?;
    let start = Instant::now();
    while file.exists() {
        if start.elapsed() > Duration::from_secs(5) {
            let _ = fs::remove_file(&file);
            return Err(io::Error::other(
                "Frogg Worker is already running and didn't answer. Quit it, then try again.",
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// What a start does while `running` is at work, by its version. `None` is a worker from before 0.8.1.
fn replaces(mine: &str, running: Option<&str>) -> Ordering {
    update::number(mine).cmp(&running.and_then(update::number))
}

/// Has an older worker quit, which ends its jobs, and waits until it is gone.
fn take_over(dir: &Path) -> io::Result<()> {
    say!("an older Frogg Worker is running: taking over from it");
    let start = Instant::now();
    // One that quit by itself meanwhile takes no request.
    let asked = hand_over(dir, QUIT);
    while !ui::only_one() {
        if asked.is_err() || start.elapsed() > Duration::from_secs(45) {
            return Err(io::Error::other(
                "An older Frogg Worker is running and didn't quit. Quit it, then open this one again.",
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn take_requests(app: &App, dir: &Path) {
    let file = dir.join(REQUEST);
    loop {
        if let Ok(request) = fs::read_to_string(&file) {
            let _ = fs::remove_file(&file);
            if request == QUIT {
                app.quit();
            }
            match app.pair(&request) {
                Ok(true) => say!("paired"),
                Ok(false) => say!("ignored a request that isn't a pairing link"),
                Err(e) => say!("couldn't save the pairing: {e}"),
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn run() -> io::Result<()> {
    #[cfg(not(windows))]
    if let Some(done) = ui::command() {
        return done;
    }
    let dir = config::dir();
    fs::create_dir_all(&dir)?;
    log::open(&dir);
    #[cfg(unix)]
    update::forward(&dir);
    let request = asked(std::env::args().skip(1))?;
    if !ui::only_one() {
        let running = fs::read_to_string(dir.join(RUNNING)).ok();
        let newer = replaces(env!("CARGO_PKG_VERSION"), running.as_deref());
        match request.as_deref() {
            Some(QUIT) => return hand_over(&dir, QUIT),
            _ if newer.is_gt() => take_over(&dir)?,
            Some(link) => return hand_over(&dir, link),
            None if newer.is_lt() => {
                return Err(io::Error::other(
                    "A newer Frogg Worker is already running. This older one isn't needed.",
                ))
            }
            None => return Err(io::Error::other("Frogg Worker is already running.")),
        }
    }
    if request.as_deref() == Some(QUIT) {
        return Ok(());
    }
    let _ = fs::remove_file(dir.join(REQUEST));
    fs::write(dir.join(RUNNING), env!("CARGO_PKG_VERSION"))?;
    let mut config = config::load()?;
    if let Some(link) = request {
        config.link = link;
    }
    config::save(&config)?;
    let keys = keys::load_or_create(&dir.join("worker.key"))?;
    let runtime = std::env::current_exe()?.parent().unwrap().join("runtime");
    if !runtime.is_dir() {
        return Err(io::Error::other(
            "The runtime folder is missing. Extract the whole zip and run it from there.",
        ));
    }
    sandbox::clean_up(&dir);
    update::clean_up(&dir);
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::Media::timeBeginPeriod(1)
    };
    if let Err(e) = ui::keep_autostart() {
        say!("couldn't start this copy with Windows: {e}");
    }
    let app = Arc::new(App::new(config, keys, runtime));
    say!(
        "Frogg Worker {}, code {}",
        env!("CARGO_PKG_VERSION"),
        app.code()
    );
    let a = app.clone();
    ctrlc::set_handler(move || a.quit()).map_err(io::Error::other)?;
    let a = app.clone();
    std::thread::spawn(move || a.watch_pc());
    let a = app.clone();
    std::thread::spawn(move || a.watch_usage());
    let a = app.clone();
    std::thread::spawn(move || a.run_network());
    let a = app.clone();
    std::thread::spawn(move || update::watch(&a));
    let a = app.clone();
    std::thread::spawn(move || take_requests(&a, &dir));
    ui::run(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_its_arguments() {
        let link = keys::make_link("10.0.0.2:6970", &[7; 32]);
        let ask = |a: &[&str]| asked(a.iter().map(|s| s.to_string()));
        assert_eq!(ask(&["--pair", &link]).unwrap(), Some(link.clone()));
        assert_eq!(ask(&[&link]).unwrap(), Some(link));
        assert_eq!(ask(&["--quit"]).unwrap().as_deref(), Some(QUIT));
        assert_eq!(ask(&["--quiet"]).unwrap(), None);
        assert_eq!(ask(&[]).unwrap(), None);
        assert!(ask(&["--pair", "http://x"]).is_err());
        assert!(ask(&["--pair"]).is_err());
        assert!(ask(&["--pair", "not an address", "K7QF-2M9P"]).is_err());
        assert!(ask(&["--pair", "10.0.0.2", "short"]).is_err());
    }

    #[test]
    fn only_a_newer_copy_takes_over() {
        assert!(replaces("0.8.1", None).is_gt());
        assert!(replaces("0.10.0", Some("0.9.9\n")).is_gt());
        assert!(replaces("0.8.1", Some("0.8.1")).is_eq());
        assert!(replaces("0.8.1", Some("0.8.2")).is_lt());
        assert!(update::number(env!("CARGO_PKG_VERSION")).is_some());
    }

    #[test]
    fn hands_over_to_the_running_worker() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(REQUEST);
        let taker = std::thread::spawn(move || loop {
            if let Ok(r) = fs::read_to_string(&file) {
                fs::remove_file(&file).unwrap();
                break r;
            }
        });
        hand_over(dir.path(), "a link").unwrap();
        assert_eq!(taker.join().unwrap(), "a link");
    }
}
