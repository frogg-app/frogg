//! Linux: the status window, the same as on Windows. It is a program of its own, `frogg-worker-window`
//! in the runtime folder, so that the worker needs no GTK and runs on PCs without a desktop. The worker
//! tells it its state, a line a second, and does what its owner presses there.
use crate::{app::App, config, say};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        mpsc::{self, RecvTimeoutError},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const REFRESH: Duration = Duration::from_secs(1);
/// The click that takes the window's focus closes it, and must not open it again.
const SAME_CLICK: Duration = Duration::from_millis(400);
/// What a program needs to show itself. The worker often starts before the desktop, without them.
const DESKTOP: [&str; 6] = [
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_DATA_DIRS",
];
const SERVICE: &str = "frogg-worker.service";

#[derive(Default)]
struct State {
    child: Option<Child>,
    closed: Option<Instant>,
}

pub struct Panel {
    app: Arc<App>,
    state: Arc<Mutex<State>>,
}

/// The values the desktop gave systemd when it started, by name.
fn desktop() -> Vec<(String, String)> {
    let out = Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdin(Stdio::null())
        .output();
    let text = out.map(|o| o.stdout).unwrap_or_default();
    wanted(&String::from_utf8_lossy(&text))
}

fn wanted(environment: &str) -> Vec<(String, String)> {
    environment
        .lines()
        .filter_map(|l| l.split_once('='))
        // systemd writes unusual values as $'...'. None of these has one in practice.
        .filter(|(k, v)| DESKTOP.contains(k) && !v.starts_with('$'))
        .map(|(k, v)| (k.into(), v.into()))
        .collect()
}

/// Opens the job log in whatever the owner reads text with.
pub fn open_log() {
    std::thread::spawn(|| {
        let done = Command::new("xdg-open")
            .arg(config::dir().join("worker.log"))
            .envs(desktop())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if let Err(e) = done {
            say!("couldn't open the job log: {e}");
        }
    });
}

/// The link `systemctl enable` makes.
fn starts_with_pc() -> bool {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let wants = ".config/systemd/user/default.target.wants";
    fs::symlink_metadata(home.join(wants).join(SERVICE)).is_ok()
}

fn start_with_pc(on: bool) -> std::io::Result<()> {
    let word = if on { "enable" } else { "disable" };
    let done = Command::new("systemctl")
        .args(["--user", word, SERVICE])
        .stdin(Stdio::null())
        .output()?;
    if done.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&done.stderr).trim().to_owned();
    Err(std::io::Error::other(why))
}

/// Does what was pressed. Words it doesn't know do nothing.
fn act(app: &Arc<App>, what: &str) {
    let done = match what {
        "pause" => {
            app.toggle_pause();
            Ok(())
        }
        "builds" => app.toggle_builds(),
        "ci" => app.toggle_ci(),
        "bare" => app.toggle_sandbox(),
        "bareRemote" => app.toggle_remote_sandbox(),
        "autostart" => start_with_pc(!starts_with_pc()),
        "log" => {
            open_log();
            Ok(())
        }
        "quit" => app.quit(),
        _ => match (what.strip_prefix("join:"), config::setting(what)) {
            (Some(typed), _) => {
                app.pair_typed(typed);
                Ok(())
            }
            (_, Some((key, value))) => app.set(key, value),
            _ => Ok(()),
        },
    };
    if let Err(e) = done {
        say!("couldn't change that: {e}");
    }
}

impl Panel {
    pub fn new(app: Arc<App>) -> Self {
        Panel {
            app,
            state: Arc::default(),
        }
    }

    /// Opens the window near a click at `x`, `y` (0, 0 when unknown), or closes it.
    pub fn toggle(&self, x: i32, y: i32) {
        let mut state = self.state.lock().unwrap();
        if let Some(child) = &mut state.child {
            let _ = child.kill();
            return; // `serve` sees it end
        }
        if state.closed.is_some_and(|t| t.elapsed() < SAME_CLICK) {
            return;
        }
        let environment = desktop();
        let x11 = environment.iter().any(|(k, _)| k == "DISPLAY")
            || std::env::var_os("DISPLAY").is_some();
        let mut c = Command::new(self.app.runtime().join("frogg-worker-window"));
        c.arg(env!("CARGO_PKG_VERSION"))
            .args([x.to_string(), y.to_string()])
            .envs(environment)
            // Its way of drawing fails on some graphics drivers, which leaves the window empty.
            .env("WEBKIT_DISABLE_DMABUF_RENDERER", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if x11 {
            // Wayland doesn't let a program choose where its window goes.
            c.env("GDK_BACKEND", "x11");
        }
        match c.spawn() {
            Ok(child) => {
                state.child = Some(child);
                let (app, state) = (self.app.clone(), self.state.clone());
                std::thread::spawn(move || serve(&app, &state));
            }
            Err(e) => say!("status window: {e}"),
        }
    }
}

/// Keeps the open window up to date and does what is pressed in it, until it closes.
fn serve(app: &Arc<App>, state: &Mutex<State>) {
    let (mut input, output, errors) = {
        let mut state = state.lock().unwrap();
        let Some(child) = &mut state.child else {
            return;
        };
        (
            child.stdin.take().expect("piped"),
            child.stdout.take().expect("piped"),
            child.stderr.take().expect("piped"),
        )
    };
    let (press, pressed) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if press.send(line).is_err() {
                break;
            }
        }
    });
    let last_error = std::thread::spawn(move || {
        let lines = BufReader::new(errors).lines().map_while(Result::ok);
        lines.filter(|l| !l.trim().is_empty()).last()
    });
    loop {
        let mut view = app.view();
        view["autostart"] = starts_with_pc().into();
        if writeln!(input, "{view}").is_err() {
            break;
        }
        match pressed.recv_timeout(REFRESH) {
            Ok(what) => act(app, &what),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(input);
    let child = state.lock().unwrap().child.take();
    let failed = child
        .and_then(|mut c| c.wait().ok())
        .is_some_and(|s| s.code().is_some_and(|c| c != 0));
    if let (true, Ok(Some(why))) = (failed, last_error.join()) {
        say!("status window: {why}");
    }
    state.lock().unwrap().closed = Some(Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_what_a_window_needs() {
        let all =
            "PATH=/x\nDISPLAY=:0\nLD_PRELOAD=/evil\nXAUTHORITY=/run/a=b\nWAYLAND_DISPLAY=$'a\\n'\n";
        let some = [("DISPLAY", ":0"), ("XAUTHORITY", "/run/a=b")];
        assert_eq!(wanted(all), some.map(|(k, v)| (k.into(), v.into())));
    }
}
