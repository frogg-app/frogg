//! Linux and macOS: no window. The worker runs in the background, and the same program, started with a
//! word, shows and changes it. On Linux there is an icon in the status bar too (indicator.rs).
use crate::{app::App, config, say};
use std::{
    fs, io,
    os::fd::AsRawFd,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

const HELP: &str = "\
frogg-worker                    run it here
frogg-worker --pair <address> <code>
                                pair with a Frogg host, by the code it shows
frogg-worker --pair <link>      the same with a whole link
frogg-worker --status           what it is doing, and the code to approve
frogg-worker --check            whether this PC can run jobs
frogg-worker --builds on|off    take build jobs
frogg-worker --ci on|off        take CI jobs
frogg-worker --sandbox on|off   run jobs in the sandbox. Off is for a Frogg host you trust fully:
                                jobs can then read and change all you can (Linux only)
frogg-worker --remote-sandbox on|off
                                let people in Frogg turn the sandbox off
frogg-worker --updates on|off   update by itself
frogg-worker --set <name> <n>   change a limit, such as idleCpuPercent
frogg-worker --settings         all limits
frogg-worker --quit             stop it";

fn status_file() -> PathBuf {
    config::dir().join("status")
}

/// Answers a command that needs no worker of its own. The running one reads its settings every 5 s.
pub fn command() -> Option<io::Result<()>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let change = |f: &dyn Fn(&mut config::Config) -> bool| {
        fs::create_dir_all(config::dir())?;
        let mut c = config::load()?;
        if !f(&mut c) {
            return Err(io::Error::other(
                "Unknown setting. See frogg-worker --settings",
            ));
        }
        config::save(&c)
    };
    Some(match args[..] {
        ["--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        ["--version"] => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["--status"] => {
            let running = lock().is_ok_and(|l| l.is_none());
            let text = fs::read_to_string(status_file()).unwrap_or_default();
            println!("{}", if running { text.trim() } else { "Not running" });
            Ok(())
        }
        #[cfg(target_os = "linux")]
        ["--check"] if config::load().is_ok_and(|c| c.no_sandbox) => crate::sandbox::probe_bare()
            .map(|()| println!("This PC can run jobs, without a sandbox."))
            .map_err(io::Error::other),
        ["--check"] => crate::sandbox::probe()
            .map(|()| println!("This PC can run jobs."))
            .map_err(io::Error::other),
        ["--settings"] => config::load().map(|c| println!("{:#}", c.shown(crate::pc::memory_mb()))),
        ["--builds", to @ ("on" | "off")] => change(&|c| {
            c.accept_builds = to == "on";
            true
        }),
        ["--ci", to @ ("on" | "off")] => change(&|c| {
            c.accept_ci = to == "on";
            true
        }),
        #[cfg(target_os = "linux")]
        ["--sandbox", to @ ("on" | "off")] => change(&|c| {
            c.no_sandbox = to == "off";
            true
        }),
        #[cfg(target_os = "linux")]
        ["--remote-sandbox", to @ ("on" | "off")] => change(&|c| {
            c.remote_sandbox = to == "on";
            true
        }),
        ["--updates", to @ ("on" | "off")] => change(&|c| {
            c.auto_update = to == "on";
            true
        }),
        ["--set", key, value] => match value.parse() {
            Ok(n) => change(&|c| c.set(key, n)),
            Err(_) => Err(io::Error::other("The value has to be a number.")),
        },
        [] | ["--quit"] | ["--pair", ..] => return None,
        [link] if compute_worker::keys::parse_link(link).is_some() => return None,
        _ => Err(io::Error::other(HELP)),
    })
}

pub fn fatal(_: &str) {}

/// Held while the file is open. `None` when another worker holds it.
fn lock() -> io::Result<Option<fs::File>> {
    let f = fs::File::create(config::dir().join("lock"))?;
    let got = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    Ok(got.then_some(f))
}

pub fn only_one() -> bool {
    static MINE: Mutex<Option<fs::File>> = Mutex::new(None);
    let mut mine = MINE.lock().unwrap();
    if mine.is_none() {
        *mine = lock().ok().flatten();
    }
    mine.is_some()
}

/// The installer's systemd service does that.
pub fn keep_autostart() -> io::Result<()> {
    Ok(())
}

pub fn run(app: Arc<App>) -> io::Result<()> {
    let a = app.clone();
    std::thread::spawn(move || {
        println!("Type p to pause or resume, or paste a pairing link.");
        for line in io::stdin().lines().map_while(Result::ok) {
            if line.trim().eq_ignore_ascii_case("p") {
                a.toggle_pause();
            } else if matches!(a.pair(&line), Ok(true)) {
                say!("paired");
            }
        }
    });
    let mut last = String::new();
    #[cfg(target_os = "linux")]
    let mut indicator = crate::indicator::Indicator::new(app.clone());
    loop {
        let (look, text) = app.status();
        #[cfg(target_os = "linux")]
        indicator.show(look, &text);
        if text != last {
            say!("status: {text} ({look:?})");
            let _ = fs::write(status_file(), &text);
            last = text;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}
