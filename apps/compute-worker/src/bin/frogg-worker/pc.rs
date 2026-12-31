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
    cycles: Option<Cycles>,
}

/// CPU cycles by process, for a PC whose jobs run without a sandbox.
#[cfg(windows)]
struct Cycles {
    /// The processor's own clock, which cycles are counted by.
    at: u64,
    /// By process ID and start time, since IDs are used again.
    used: std::collections::HashMap<(usize, u64), u64>,
}

#[cfg(windows)]
impl Cycles {
    /// `None` when Windows doesn't say.
    fn read() -> Option<Self> {
        let mut used = std::collections::HashMap::new();
        each_process(|p| {
            // 0 stands for the time nothing ran.
            if p.id != 0 {
                used.insert((p.id, p.started), p.cycles);
            }
        })?;
        let at = unsafe { std::arch::x86_64::_rdtsc() };
        Some(Self { at, used })
    }

    /// Percent of the whole PC used since `last`: by the processes in `jobs`, and by all others.
    /// What a process used after the last look and before it ended is missed. For the others that
    /// is little, and for jobs it only makes the check of their limit milder.
    fn since(&self, last: &Self, jobs: &std::collections::HashSet<usize>) -> (f64, f64) {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let all = self.at.saturating_sub(last.at).max(1) as f64 * cores as f64;
        let (mut ours, mut others) = (0, 0);
        for (process, now) in &self.used {
            let used = now.saturating_sub(last.used.get(process).copied().unwrap_or(0));
            if jobs.contains(&process.0) {
                ours += used;
            } else {
                others += used;
            }
        }
        let percent = |n: u64| (100.0 * n as f64 / all).min(100.0);
        (percent(ours), percent(others))
    }
}

#[cfg(windows)]
impl Monitor {
    /// `bare`: jobs run without a sandbox. Their CPU use is then counted in cycles. Windows' usual
    /// times come from clock ticks, and on a PC set up to have fewer of those they counted one core
    /// of eight. Jobs looked like other programs then, and were stopped for it.
    pub fn read(&mut self, bare: bool) -> Snapshot {
        let mut s = self.look();
        let now = bare.then(Cycles::read).flatten();
        if let (Some(now), Some(last)) = (&now, &self.cycles) {
            let (jobs, others) = now.since(last, &crate::sandbox::host_processes());
            s.cpu = (jobs + others).min(100.0);
            s.sandbox_cpu = Some(jobs);
        }
        self.cycles = now;
        s
    }

    fn look(&mut self) -> Snapshot {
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
    let mut total = None;
    each_process(|p| {
        if p.name
            .to_ascii_lowercase()
            .starts_with("vmmemwindowssandbox")
        {
            total = Some(total.unwrap_or(0) + p.time);
        }
    })?;
    total
}

#[cfg(windows)]
struct Process {
    id: usize,
    started: u64,
    name: String,
    time: u64,
    cycles: u64,
}

#[cfg(windows)]
fn each_process(mut f: impl FnMut(Process)) -> Option<()> {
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
    let mut at = 0usize;
    loop {
        // SYSTEM_PROCESS_INFORMATION, 64-bit: cycles 24, start 32, user time 40, kernel time 48,
        // name 56 (length) and 64, ID 80.
        let (next, p) = unsafe {
            let p = base.add(at);
            let number = |at: usize| p.add(at).cast::<u64>().read_unaligned();
            let len = p.add(56).cast::<u16>().read_unaligned() as usize / 2;
            let name = p.add(64).cast::<*const u16>().read_unaligned();
            let name = if name.is_null() {
                String::new()
            } else {
                String::from_utf16_lossy(std::slice::from_raw_parts(name, len))
            };
            (
                p.cast::<u32>().read_unaligned() as usize,
                Process {
                    id: number(80) as usize,
                    started: number(32),
                    name,
                    time: number(40) + number(48),
                    cycles: number(24),
                },
            )
        };
        f(p);
        if next == 0 {
            return Some(());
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
    pub fn read(&mut self, _bare: bool) -> Snapshot {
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn counts_every_busy_core_and_whose_it_is() {
        let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let cores = std::thread::available_parallelism().unwrap().get();
        let threads = (cores / 2).max(1);
        for _ in 0..threads {
            let busy = busy.clone();
            std::thread::spawn(move || {
                while busy.load(std::sync::atomic::Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        let me = [std::process::id() as usize].into();
        let mut last = Cycles::read().unwrap();
        let mut seen = Vec::new();
        for _ in 0..4 {
            std::thread::sleep(Duration::from_secs(1));
            let now = Cycles::read().unwrap();
            seen.push(now.since(&last, &me));
            last = now;
        }
        busy.store(false, std::sync::atomic::Ordering::Relaxed);
        println!("{threads} of {cores} cores busy; (mine, others) in percent: {seen:?}");
        let mine = seen.iter().map(|s| s.0).sum::<f64>() / 4.0;
        let share = 100.0 * threads as f64 / cores as f64;
        // Another program may take some of it, and a virtual machine's clock is less exact.
        assert!(
            mine > share * 0.5 && mine < share * 1.3,
            "{mine} of {share}"
        );
    }
}
