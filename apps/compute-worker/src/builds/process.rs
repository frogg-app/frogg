//! Runs a build's command so that all of it can be limited and stopped.
use std::{
    io::{self, BufRead, Write},
    path::Path,
    process::{Child, Command, ExitCode, Stdio},
};

const HELPER: &str = "--build-command";

/// The command, started through a second copy of this program that waits until it is in its job
/// objects. Otherwise the command could start others before the limits apply.
pub struct Running {
    pub child: Child,
    ended: bool,
    #[cfg(windows)]
    job: isize,
}

/// Call first thing in `main`: `Some` when this copy only exists to run a command.
pub fn helper() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != HELPER {
        return None;
    }
    let mut go = String::new();
    let program = args.next()?;
    if io::stdin().lock().read_line(&mut go).is_err() || go != "go\n" {
        return Some(ExitCode::FAILURE);
    }
    let done = Command::new(&program)
        .args(args)
        .stdin(Stdio::null())
        .status();
    let code = match done {
        Ok(s) => s.code().unwrap_or_else(|| {
            #[cfg(unix)]
            return 128 + std::os::unix::process::ExitStatusExt::signal(&s).unwrap_or(0);
            #[cfg(not(unix))]
            1
        }),
        Err(e) => {
            eprintln!("can't run {}: {e}", program.to_string_lossy());
            127
        }
    };
    std::process::exit(code)
}

impl Running {
    /// `limit` puts the new process under the owner's CPU limit.
    pub fn start(
        command: &[String],
        dir: &Path,
        env: impl Fn(&mut Command),
        limit: impl Fn(&Child) -> io::Result<()>,
    ) -> io::Result<Self> {
        let mut c = Command::new(std::env::current_exe()?);
        c.arg(HELPER)
            .args(command)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        env(&mut c);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        // Children inherit it, so the program carrying the messages always gets its turn.
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(
            &mut c,
            windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS,
        );
        let child = c.spawn()?;
        let ready = limit(&child).and_then(|()| Self::contain(child));
        #[cfg(windows)]
        let (mut child, job) = ready?;
        #[cfg(not(windows))]
        let mut child = ready?;
        let mut stdin = child.stdin.take().expect("piped");
        stdin.write_all(b"go\n")?;
        Ok(Self {
            child,
            ended: false,
            #[cfg(windows)]
            job,
        })
    }

    #[cfg(not(windows))]
    fn contain(child: Child) -> io::Result<Child> {
        Ok(child)
    }

    /// Its own job object, inside the one with the CPU limit, so the whole build can be ended.
    #[cfg(windows)]
    fn contain(mut child: Child) -> io::Result<(Child, isize)> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
                let e = io::Error::last_os_error();
                let _ = child.kill();
                windows_sys::Win32::Foundation::CloseHandle(job);
                return Err(e);
            }
            Ok((child, job as isize))
        }
    }

    /// Ends everything the command started, also what it left running in the background.
    pub fn end(&mut self) {
        // Its ID may be someone else's by now.
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL)
        };
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job as _, 1)
        };
        let _ = self.child.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.end();
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.job as _)
        };
    }
}
