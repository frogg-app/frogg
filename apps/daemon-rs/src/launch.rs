//! Starts agents without copying the daemon's memory map.
//!
//! An agent has to die with the daemon and be killed before it when memory runs out, which the
//! program itself must be told between fork and exec. Code there makes the kernel copy the page
//! tables of the whole daemon for every start: at 4 GB, ten agents starting at once held the
//! daemon up for 1.8 seconds. So the daemon starts its own binary, which needs no such code
//! (`posix_spawn`), and that sets itself up and becomes the agent, under the same process id.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

/// The binary that is running, also after an update replaced its file.
const SELF: &str = "/proc/self/exe";
const FLAG: &str = "--frogg-launch";
/// `SELF FLAG <daemon pid> <oom score or -> <program>`.
const PROGRAM: usize = 3;

/// A command that starts `program` this way; None where that is not possible.
pub fn command(program: &OsStr) -> Option<Command> {
    static USABLE: OnceLock<bool> = OnceLock::new();
    if !*USABLE.get_or_init(|| Path::new(SELF).exists()) {
        return None;
    }
    let mut command = crate::command::daemon_std(SELF);
    command
        .arg(FLAG)
        .arg(std::process::id().to_string())
        .arg(crate::oom_score::wanted().unwrap_or("-"))
        .arg(program);
    Some(command)
}

/// Whether `command` was made by [`command`].
pub fn is_launch(command: &Command) -> bool {
    command.get_program() == SELF && command.get_args().next() == Some(OsStr::new(FLAG))
}

/// The error starting the program itself would give when there is none.
pub fn check(command: &Command) -> io::Result<()> {
    let Some(program) = command
        .get_args()
        .nth(PROGRAM)
        .filter(|_| is_launch(command))
    else {
        return Ok(());
    };
    let own = command.get_envs().find(|(key, _)| *key == "PATH");
    let path = match own {
        Some((_, value)) => value.map(OsStr::to_owned),
        None => std::env::var_os("PATH"),
    };
    let found = if program.as_encoded_bytes().contains(&b'/') {
        let cwd = command.get_current_dir().unwrap_or(Path::new(""));
        cwd.join(program).exists()
    } else {
        let path = path.unwrap_or_else(|| "/bin:/usr/bin".into());
        std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
    };
    if found {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(libc::ENOENT))
    }
}

/// Becomes the program, when this process was started for that. Call it first in `main`.
pub fn run_if_asked(args: impl IntoIterator<Item = OsString>) {
    let mut args = args.into_iter().skip(1);
    if args.next().as_deref() != Some(OsStr::new(FLAG)) {
        return;
    }
    let (Some(daemon), Some(oom), Some(program)) = (args.next(), args.next(), args.next()) else {
        std::process::exit(2);
    };
    // SAFETY: plain system calls about this process.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0);
        // The daemon died before that: nobody will signal us.
        if libc::getppid().to_string() != daemon.to_string_lossy() {
            libc::_exit(1);
        }
    }
    if oom != "-" {
        // Best effort, as in Node.
        let _ = std::fs::write("/proc/self/oom_score_adj", oom.as_encoded_bytes());
    }
    let error = Command::new(&program).args(args).exec();
    eprintln!("could not start {}: {error}", program.to_string_lossy());
    std::process::exit(127);
}

/// The test binary's own `main` knows nothing of this, so it is asked before that.
#[cfg(test)]
#[used]
#[link_section = ".init_array"]
static BEFORE_TESTS: extern "C" fn(libc::c_int, *const *const libc::c_char) = {
    extern "C" fn before(count: libc::c_int, args: *const *const libc::c_char) {
        use std::os::unix::ffi::OsStringExt;
        let arg = |i: isize| {
            // SAFETY: the C library passes `count` valid strings.
            let text = unsafe { std::ffi::CStr::from_ptr(*args.offset(i)) };
            OsString::from_vec(text.to_bytes().to_vec())
        };
        run_if_asked((0..count as isize).map(arg));
        crate::voice::model_check::run_if_asked((0..count as isize).map(arg));
    }
    before
};

#[cfg(test)]
mod tests {
    use super::*;

    fn output(command: Command) -> String {
        let out = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let mut command = tokio::process::Command::from(command);
                command.stdout(std::process::Stdio::piped());
                let child = crate::resources::spawn(command).unwrap();
                let pid = child.id().unwrap();
                let out = child.wait_with_output().await.unwrap();
                format!("{pid} {}", String::from_utf8_lossy(&out.stdout))
            });
        out
    }

    #[test]
    fn the_program_takes_over_the_process_set_up() {
        let mut launch = command(OsStr::new("sh")).unwrap();
        assert!(is_launch(&launch));
        launch
            .args([
                "-c",
                "echo $$ $(cat /proc/$$/oom_score_adj) $(ps -o pgid=,ni= -p $$) $X \"$@\"",
            ])
            .args(["sh", "a b", "--flag"])
            .env("X", "set");
        let out = output(launch);
        let words: Vec<&str> = out.split_whitespace().collect();
        let (pid, wanted) = (words[0], crate::oom_score::wanted());
        assert_eq!((words[1], words[3]), (pid, pid), "{out}");
        if let Some(wanted) = wanted {
            assert_eq!(words[2], wanted, "{out}");
        }
        assert!(
            words[4].parse::<i32>().unwrap() >= crate::resources::NICE,
            "{out}"
        );
        assert_eq!(words[5..], ["set", "a", "b", "--flag"], "{out}");
    }

    #[test]
    fn a_missing_program_is_reported_as_before() {
        let missing = |program: &str, path: Option<&str>| {
            let mut launch = command(OsStr::new(program)).unwrap();
            if let Some(path) = path {
                launch.env("PATH", path);
            }
            check(&launch).err().map(|e| e.kind())
        };
        assert_eq!(missing("sh", None), None);
        assert_eq!(missing("/bin/sh", None), None);
        assert_eq!(
            missing("no-such-program", None),
            Some(io::ErrorKind::NotFound)
        );
        assert_eq!(missing("/no/such", None), Some(io::ErrorKind::NotFound));
        assert_eq!(
            missing("sh", Some("/nowhere")),
            Some(io::ErrorKind::NotFound)
        );
        assert!(check(&Command::new("no-such-program")).is_ok());
    }
}
