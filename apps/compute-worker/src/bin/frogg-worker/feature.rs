//! Windows Sandbox is an optional part of Windows. Says whether it is there, and turns it on with
//! Windows' own tool, which asks for an administrator. The worker itself never runs as one.
use std::sync::Mutex;

pub const OFF: &str = if cfg!(windows) {
    "Windows Sandbox is off"
} else {
    "the sandbox can't start"
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    On,
    Off,
    /// The administrator prompt is open, or Windows is at work.
    TurningOn,
    /// Turned on; there from the next start of Windows.
    Restart,
    /// This edition of Windows doesn't have it.
    Missing,
    Failed(u32),
}

impl Feature {
    /// A title and a line for the status window, unless it is on.
    pub fn problem(self) -> Option<(&'static str, String)> {
        let (title, detail) = match self {
            Self::On => return None,
            _ if cfg!(not(windows)) => (
                "One more step",
                "Jobs only run in a sandbox. Run frogg-worker --check to see what it needs".into(),
            ),
            Self::Off => (
                "One more step",
                "Turn on Windows Sandbox. Jobs only ever run inside it".into(),
            ),
            Self::TurningOn => (
                "Turning on Windows Sandbox",
                "Say yes to Windows, then wait a minute or two".into(),
            ),
            Self::Restart => (
                "Restart this PC",
                "Windows Sandbox is ready after a restart".into(),
            ),
            Self::Missing => (
                "Can't run jobs here",
                "Windows Sandbox needs Windows 11 Pro, Enterprise or Education".into(),
            ),
            Self::Failed(code) => (
                "Couldn't turn on Windows Sandbox",
                format!("Windows said 0x{code:08x}. Try again"),
            ),
        };
        Some((title, detail))
    }

    pub fn can_turn_on(self) -> bool {
        matches!(self, Self::Off | Self::Failed(_))
    }

    /// From the exit code of `dism /enable-feature`.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn from_exit(code: u32) -> Self {
        match code {
            0 | 3010 => Self::Restart,    // 3010: a restart is needed
            0x800f_080c => Self::Missing, // unknown feature
            code => Self::Failed(code),
        }
    }
}

/// What turning it on led to, until the next start of the worker.
static LAST: Mutex<Option<Feature>> = Mutex::new(None);

pub fn read() -> Feature {
    if os::present() {
        return Feature::On;
    }
    LAST.lock().unwrap().unwrap_or(Feature::Off)
}

/// Returns at once.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn turn_on() {
    let mut last = LAST.lock().unwrap();
    if os::present() || !last.unwrap_or(Feature::Off).can_turn_on() {
        return;
    }
    *last = Some(Feature::TurningOn);
    std::thread::spawn(|| {
        let now = os::turn_on().map(Feature::from_exit);
        crate::say!("turning on Windows Sandbox: {now:?}");
        *LAST.lock().unwrap() = now;
    });
}

#[cfg(windows)]
mod os {
    use std::path::PathBuf;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED},
        System::{
            SystemInformation::GetSystemDirectoryW,
            Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE},
        },
        UI::{
            Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
            WindowsAndMessaging::SW_HIDE,
        },
    };

    /// From Windows, not from the environment, which anyone could have changed.
    fn system() -> PathBuf {
        let mut b = [0u16; 260];
        let n = unsafe { GetSystemDirectoryW(b.as_mut_ptr(), b.len() as u32) } as usize;
        String::from_utf16_lossy(&b[..n.min(b.len())]).into()
    }

    pub fn present() -> bool {
        system().join("WindowsSandbox.exe").is_file()
    }

    /// The tool's exit code; `None` when the person said no.
    pub fn turn_on() -> Option<u32> {
        let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
        let (verb, file, args) = (
            wide("runas"),
            wide(&system().join("dism.exe").to_string_lossy()),
            wide("/online /enable-feature /featurename:Containers-DisposableClientVM /all /norestart /quiet"),
        );
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = args.as_ptr();
            info.nShow = SW_HIDE;
            if ShellExecuteExW(&mut info) == 0 {
                let e = GetLastError();
                return (e != ERROR_CANCELLED).then_some(e);
            }
            let mut code = 1;
            WaitForSingleObject(info.hProcess, INFINITE);
            GetExitCodeProcess(info.hProcess, &mut code);
            CloseHandle(info.hProcess);
            Some(code)
        }
    }
}

#[cfg(not(windows))]
mod os {
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };

    /// Asked every second, and finding out starts programs.
    pub fn present() -> bool {
        if cfg!(feature = "dev-no-sandbox") {
            return true;
        }
        static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap();
        if let Some((at, yes)) = *last {
            if yes || at.elapsed() < Duration::from_secs(15) {
                return yes;
            }
        }
        let found = crate::sandbox::probe();
        if let (Err(e), None) = (&found, *last) {
            crate::say!("can't run jobs: {e}");
        }
        *last = Some((Instant::now(), found.is_ok()));
        found.is_ok()
    }
    pub fn turn_on() -> Option<u32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_to_do_next() {
        assert_eq!(Feature::from_exit(3010), Feature::Restart);
        assert_eq!(Feature::from_exit(0x800f_080c), Feature::Missing);
        assert!(Feature::from_exit(5).can_turn_on());
        assert!(!Feature::Missing.can_turn_on() && !Feature::TurningOn.can_turn_on());
        assert!(Feature::On.problem().is_none());
        let said = Feature::Failed(5).problem().unwrap().1;
        let next = if cfg!(windows) {
            "0x00000005"
        } else {
            "--check"
        };
        assert!(said.contains(next));
    }
}
