//! What the PC is doing right now: input, fullscreen apps, battery and CPU use.
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default)]
pub struct Snapshot {
    pub idle: Duration,
    /// A 3D app in fullscreen, or a presentation.
    pub fullscreen: bool,
    /// Something covers the screen. Screenshot tools do too, for a moment.
    pub covered: bool,
    pub battery: bool,
    /// Percent of the whole PC, since the previous snapshot.
    pub cpu: f64,
    /// Part of `cpu` used by the sandbox, if it can be measured.
    pub sandbox_cpu: Option<f64>,
    /// Percent in use, of memory and of the graphics card. Not every PC says.
    pub memory: Option<u8>,
    pub gpu: Option<u8>,
    /// A sandbox is up or starting, and part of `memory` and `gpu` is its own.
    pub working: bool,
}

#[cfg(windows)]
#[derive(Default)]
pub struct Monitor {
    last: Option<(u64, u64, Option<u64>)>,
}

#[cfg(windows)]
impl Monitor {
    pub fn read(&mut self) -> Snapshot {
        use windows_sys::Win32::{
            Foundation::FILETIME,
            System::{
                Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
                SystemInformation::GetTickCount,
                Threading::GetSystemTimes,
            },
            UI::{
                Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
                Shell::{
                    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE,
                    QUNS_RUNNING_D3D_FULL_SCREEN,
                },
            },
        };
        let mut s = Snapshot::default();
        unsafe {
            let mut input = LASTINPUTINFO {
                cbSize: size_of::<LASTINPUTINFO>() as u32,
                dwTime: 0,
            };
            if GetLastInputInfo(&mut input) != 0 {
                s.idle =
                    Duration::from_millis(u64::from(GetTickCount().wrapping_sub(input.dwTime)));
            }
            let mut quns = 0;
            if SHQueryUserNotificationState(&mut quns) == 0 {
                s.fullscreen =
                    [QUNS_RUNNING_D3D_FULL_SCREEN, QUNS_PRESENTATION_MODE].contains(&quns);
                s.covered = quns == QUNS_BUSY;
            }
            let mut power: SYSTEM_POWER_STATUS = std::mem::zeroed();
            s.battery = GetSystemPowerStatus(&mut power) != 0 && power.ACLineStatus == 0;
            let mut t: [FILETIME; 3] = std::mem::zeroed();
            let [idle, kernel, user] = &mut t;
            if GetSystemTimes(idle, kernel, user) != 0 {
                let n =
                    |f: &FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
                // Kernel time includes idle time.
                // What runs without a sandbox is measured exactly, and spares the process list.
                let jobs = crate::sandbox::host_time().or_else(sandbox_time);
                let now = (n(kernel) + n(user), n(idle), jobs);
                if let Some(last) = self.last {
                    let all = now.0.saturating_sub(last.0).max(1) as f64;
                    s.cpu = 100.0 - 100.0 * now.1.saturating_sub(last.1) as f64 / all;
                    if let (Some(a), Some(b)) = (last.2, now.2) {
                        s.sandbox_cpu = Some(100.0 * b.saturating_sub(a) as f64 / all);
                    }
                }
                self.last = Some(now);
            }
        }
        s
    }
}

/// CPU time of the sandbox's VM process. The full process list gives this without admin.
#[cfg(windows)]
fn sandbox_time() -> Option<u64> {
    use windows_sys::Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SystemProcessInformation,
    };
    let mut buf = vec![0u64; 1 << 17];
    loop {
        let (size, mut need) = ((buf.len() * 8) as u32, 0);
        let r = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                size,
                &mut need,
            )
        };
        if r == 0 {
            break;
        }
        if need <= size || need > 1 << 28 {
            return None;
        }
        buf = vec![0; need as usize / 8 + 8192];
    }
    let base = buf.as_ptr().cast::<u8>();
    let (mut at, mut total) = (0usize, None);
    loop {
        // SYSTEM_PROCESS_INFORMATION, 64-bit: user time 40, kernel time 48, name 56 (length) and 64.
        let (next, time, len, name) = unsafe {
            let p = base.add(at);
            (
                p.cast::<u32>().read_unaligned() as usize,
                p.add(40).cast::<u64>().read_unaligned() + p.add(48).cast::<u64>().read_unaligned(),
                p.add(56).cast::<u16>().read_unaligned() as usize / 2,
                p.add(64).cast::<*const u16>().read_unaligned(),
            )
        };
        if !name.is_null() {
            let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(name, len) });
            if name.to_ascii_lowercase().starts_with("vmmemwindowssandbox") {
                total = Some(total.unwrap_or(0) + time);
            }
        }
        if next == 0 {
            return total;
        }
        at += next;
    }
}

#[cfg(target_os = "linux")]
#[path = "linux_pc.rs"]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{memory, Monitor};

#[cfg(not(any(windows, target_os = "linux")))]
#[derive(Default)]
pub struct Monitor {}

#[cfg(not(any(windows, target_os = "linux")))]
impl Monitor {
    pub fn read(&mut self) -> Snapshot {
        Snapshot::default()
    }
}

/// All of this PC's memory; 0 when unknown.
#[cfg(windows)]
pub fn memory_mb() -> u32 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of_val(&m) as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return 0;
    }
    (m.ullTotalPhys >> 20) as u32
}
#[cfg(target_os = "linux")]
pub fn memory_mb() -> u32 {
    memory().map_or(0, |m| m.1)
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn memory_mb() -> u32 {
    0
}
