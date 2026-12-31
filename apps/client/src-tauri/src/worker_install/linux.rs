//! The Linux side: the question, the package's own installer, the user's systemd service.
//!
//! `install.sh` in the signed package does the installing. It uses `sudo` for the few steps that need
//! an administrator, which has nobody to ask here, so it finds one that asks through the desktop
//! (`pkexec`) instead.
use super::{failed, Failure, FOLDER, SETTINGS};
use gtk::prelude::*;
use std::fs::{self, DirBuilder, File, TryLockError};
use std::io::{self, Read as _, Seek as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use tauri::{Runtime, WebviewWindow};

/// Beside the install folder, only while installing.
const WORK: &str = "frogg-worker.install";
const SERVICE: &str = "frogg-worker.service";
/// `playwright install-deps`, which the installer runs, puts a `--` first.
const SUDO: &str = "#!/bin/sh\n[ \"$1\" != -- ] || shift\nexec pkexec \"$@\"\n";
/// What the installer and the worker need of this app's surroundings. An AppImage sets more, such as
/// LD_LIBRARY_PATH, that would break the system's programs.
const KEEP: [&str; 10] = [
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "XDG_RUNTIME_DIR",
    "XDG_SESSION_ID",
    "DBUS_SESSION_BUS_ADDRESS",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
];
const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin:/sbin";

/// What the person pressed, as the panel named it.
#[derive(Clone, Copy)]
pub enum Ask {
    Install,
    Update,
    Pair,
    Start,
}

/// Whether a Frogg Worker runs for this user: it holds this lock (`only_one` in the worker's
/// console.rs).
pub fn running_now(home: &Path) -> bool {
    File::open(home.join(SETTINGS).join("lock"))
        .is_ok_and(|f| matches!(f.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

/// Asks in a native window owned by the app's. Cancel is the default and what Escape means.
pub fn confirm<R: Runtime>(
    window: &WebviewWindow<R>,
    address: &str,
    ask: Ask,
) -> Result<bool, Failure> {
    let (title, ask, button) = match ask {
        Ask::Install => (
            "Install Frogg Worker",
            "Install Frogg Worker on this PC and pair it with this host?",
            "Install",
        ),
        Ask::Update => (
            "Update Frogg Worker",
            "Update Frogg Worker on this PC and pair it with this host? Jobs running on this PC end.",
            "Update",
        ),
        Ask::Pair => (
            "Pair Frogg Worker",
            "Pair the Frogg Worker on this PC with this host?",
            "Pair",
        ),
        Ask::Start => (
            "Start Frogg Worker",
            "Start the Frogg Worker on this PC, paired with this host?",
            "Start",
        ),
    };
    let mut text = format!(
        "{address}\n\n\
         That host can then run jobs on this PC, inside a sandbox that shares this PC's Linux \
         kernel. If Frogg Worker is already paired with another host, this replaces it.\n\n"
    );
    if matches!(button, "Install" | "Update") {
        text += "You may be asked for an administrator's password, more than once: to install \
                 Bubblewrap and libraries the browser needs, and on Ubuntu to let programs on this \
                 PC make sandboxes with Bubblewrap.\n\n";
    }
    text += "Go on only if you just chose this in Frogg and you know this host.";
    let (tell, told) = std::sync::mpsc::channel();
    let parent = window.clone();
    window
        .run_on_main_thread(move || {
            let parent = parent.gtk_window().ok();
            let dialog = gtk::MessageDialog::new(
                parent.as_ref(),
                gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
                gtk::MessageType::Warning,
                gtk::ButtonsType::None,
                ask,
            );
            dialog.set_title(title);
            dialog.set_secondary_text(Some(&text));
            dialog.add_button("Cancel", gtk::ResponseType::Cancel);
            dialog.add_button(button, gtk::ResponseType::Accept);
            dialog.set_default_response(gtk::ResponseType::Cancel);
            dialog.connect_response(move |dialog, response| {
                let _ = tell.send(response == gtk::ResponseType::Accept);
                dialog.close();
            });
            dialog.show_all();
            dialog.present();
        })
        .map_err(failed)?;
    // Closing the app drops the dialog without an answer.
    Ok(told.recv().unwrap_or(false))
}

/// A system program, or the worker, without what this app runs in.
fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(program);
    c.env_clear().env("PATH", PATH).stdin(Stdio::null());
    for name in KEEP {
        if let Some(value) = std::env::var_os(name) {
            c.env(name, value);
        }
    }
    c
}

/// Fills a new private folder with the package and has its installer put it in place. That keeps the
/// installed one until it has everything it needs.
pub fn install(
    programs: &Path,
    fill: impl FnOnce(&Path) -> Result<(), Failure>,
) -> Result<(), Failure> {
    fs::create_dir_all(programs).map_err(failed)?;
    for path in [programs, &programs.join(FOLDER)] {
        // A link could lead somewhere others can write.
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
            return Err(failed(format!("{} is a link", path.display())));
        }
    }
    let work = programs.join(WORK);
    remove(&work)?;
    DirBuilder::new()
        .mode(0o700)
        .create(&work)
        .map_err(failed)?;
    let done = run_installer(&work, fill);
    let _ = remove(&work);
    done
}

fn run_installer(
    work: &Path,
    fill: impl FnOnce(&Path) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let [package, bin] = ["package", "bin"].map(|n| work.join(n));
    fs::create_dir(&package).map_err(failed)?;
    fs::create_dir(&bin).map_err(failed)?;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(bin.join("sudo"))
        .and_then(|mut f| f.write_all(SUDO.as_bytes()))
        .map_err(failed)?;
    fill(&package)?;
    let mut installer = command("bash");
    installer
        .arg(package.join("install.sh"))
        .arg("--yes") // the person said so in `confirm`, which names these steps
        .env("PATH", format!("{}:{PATH}", bin.display()))
        .current_dir(&package);
    // No limit: it may wait for a password.
    finish(installer, None)
}

fn remove(path: &Path) -> Result<(), Failure> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(failed(format!("{}: {e}", path.display())))
        }
        _ => Ok(()),
    }
}

/// Runs it to its end. The last lines it wrote say why it failed.
fn finish(mut c: Command, limit: Option<Duration>) -> Result<(), Failure> {
    // A file, not a pipe: something it leaves running would keep a pipe open.
    let mut output = tempfile::tempfile().map_err(failed)?;
    let to = || output.try_clone().map_err(failed);
    let mut child = c.stdout(to()?).stderr(to()?).spawn().map_err(failed)?;
    let start = Instant::now();
    let status: Option<ExitStatus> = loop {
        match child.try_wait().map_err(failed)? {
            Some(status) => break Some(status),
            None if limit.is_some_and(|l| start.elapsed() > l) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    if status.is_some_and(|s| s.success()) {
        return Ok(());
    }
    let mut said = Vec::new();
    let _ = output.rewind();
    let _ = output.read_to_end(&mut said);
    let said = String::from_utf8_lossy(&said);
    log::warn!("Frogg Worker: {:?} failed: {said}", c.get_program());
    let lines: Vec<&str> = said.lines().filter(|l| !l.trim().is_empty()).collect();
    let end = lines[lines.len().saturating_sub(3)..].join("\n");
    Err(failed(match status {
        _ if !end.is_empty() => end,
        Some(status) => format!("{:?} failed ({status})", c.get_program()),
        None => format!("{:?} didn't answer", c.get_program()),
    }))
}

/// Starts the worker's service if need be, then has the running worker take the link.
pub fn start(exe: &Path, home: &Path, link: &str) -> Result<(), Failure> {
    if !running_now(home) {
        let mut service = command("systemctl");
        service.args(["--user", "enable", "--now", SERVICE]);
        finish(service, Some(Duration::from_secs(30)))?;
        let start = Instant::now();
        while !running_now(home) {
            if start.elapsed() > Duration::from_secs(15) {
                return Err(failed(format!(
                    "Frogg Worker didn't start. See: journalctl --user -u {SERVICE}"
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // It holds the lock a moment before it clears old requests and takes new ones.
        std::thread::sleep(Duration::from_secs(1));
    }
    let mut pair = command(exe);
    pair.args(["--pair", link]).current_dir(home);
    finish(pair, Some(Duration::from_secs(60)))
}

/// The code to compare in Frogg, once the worker has reached the host and waits for approval. The
/// worker has no window here that shows it.
pub fn code(home: &Path) -> Option<String> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let status = fs::read_to_string(home.join(SETTINGS).join("status")).unwrap_or_default();
        if let Some(code) = code_in(&status) {
            return Some(code.to_owned());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    None
}

/// From "Waiting for approval: Approve abcde-fghij in Frogg" (`App::state` in the worker).
fn code_in(status: &str) -> Option<&str> {
    let (_, rest) = status.split_once(": Approve ")?;
    rest.trim().strip_suffix(" in Frogg")
}

/// The version of a worker that was installed by hand, which leaves no version file.
pub fn version_of(exe: &Path) -> Option<String> {
    if !exe.is_file() {
        return None;
    }
    let output = command(exe).arg("--version").output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then_some(text)
}

#[cfg(test)]
mod tests {
    use super::super::EXE;
    use super::*;

    fn package(script: &'static str) -> impl FnOnce(&Path) -> Result<(), Failure> {
        move |to| {
            fs::write(to.join(EXE), "worker").map_err(failed)?;
            fs::write(to.join("install.sh"), script).map_err(failed)
        }
    }

    #[test]
    fn runs_the_installer_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let programs = dir.path().join("lib");
        // Left behind by an install that was cut off.
        fs::create_dir_all(programs.join(WORK)).unwrap();
        let script = "set -e\n[ \"$*\" = --yes ]\ncd \"$(dirname \"$0\")\"\n\
                      case $(command -v sudo) in */frogg-worker.install/bin/sudo) ;; *) exit 1 ;; esac\n\
                      [ -z \"${LD_LIBRARY_PATH:-}\" ]\ncp -a . ../../frogg-worker";
        install(&programs, package(script)).unwrap();
        let exe = programs.join(FOLDER).join(EXE);
        assert_eq!(fs::read_to_string(exe).unwrap(), "worker");
        assert_eq!(fs::read_dir(&programs).unwrap().count(), 1);

        let refused = install(
            &programs,
            package("echo first; echo 'Fix that.' >&2; exit 1"),
        );
        assert_eq!(refused, Err(failed("first\nFix that.")));
        assert_eq!(fs::read_dir(&programs).unwrap().count(), 1);
    }

    #[test]
    fn asks_for_a_password_through_the_desktop() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("sudo"), SUDO).unwrap();
        fs::write(dir.path().join("pkexec"), "#!/bin/sh\necho \"$@\"").unwrap();
        for args in [&["--", "sh", "-c", "a b"][..], &["sh", "-c", "a b"]] {
            Command::new("chmod")
                .args(["+x", "sudo", "pkexec"])
                .current_dir(dir.path())
                .status()
                .unwrap();
            let out = Command::new(dir.path().join("sudo"))
                .args(args)
                .env("PATH", format!("{}:/bin", dir.path().display()))
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), "sh -c a b\n");
        }
    }

    #[test]
    fn stops_waiting_for_what_does_not_end() {
        let mut c = command("sleep");
        c.arg("20");
        let end = finish(c, Some(Duration::from_millis(300)));
        assert_eq!(end, Err(failed("\"sleep\" didn't answer")));
    }

    #[test]
    fn sees_a_running_worker_by_its_lock() {
        let home = tempfile::tempdir().unwrap();
        assert!(!running_now(home.path()));
        fs::create_dir(home.path().join(SETTINGS)).unwrap();
        let lock = File::create(home.path().join(SETTINGS).join("lock")).unwrap();
        assert!(!running_now(home.path()));
        lock.lock().unwrap();
        assert!(running_now(home.path()));
    }

    #[test]
    fn finds_the_code_to_approve() {
        let waiting = "Waiting for approval: Approve gv7db-tsmq5 in Frogg";
        assert_eq!(code_in(waiting), Some("gv7db-tsmq5"));
        assert_eq!(code_in("Ready: No jobs"), None);
    }

    /// Installs, starts and pairs a real worker for this user, so only for a throwaway machine:
    /// WORKER_ZIP=<package> WORKER_LINK=<pairing link> <test program> --ignored installs_a_real_worker
    #[test]
    #[ignore]
    fn installs_a_real_worker() {
        let var = |n| std::env::var(n).unwrap();
        let (zip, link) = (fs::read(var("WORKER_ZIP")).unwrap(), var("WORKER_LINK"));
        let home = std::path::PathBuf::from(var("HOME"));
        let programs = home.join(super::super::PROGRAMS);
        install(&programs, |to| super::super::unpack(&zip, to)).unwrap();
        let exe = programs.join(FOLDER).join(EXE);
        start(&exe, &home, &link).unwrap();
        println!("version {:?}, code {:?}", version_of(&exe), code(&home));
        assert!(running_now(&home));
    }
}
