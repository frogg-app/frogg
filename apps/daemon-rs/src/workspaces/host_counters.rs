//! The host figures behind `daemon.host.get_metrics` (Node's `os.cpus`, `os.totalmem`,
//! `os.freemem`, `os.loadavg`, `os.uptime`, `process.cpuUsage`, `process.memoryUsage`), read
//! from the system on each platform. A figure that cannot be read is zero or None.

/// CPU time of the whole host since boot, in units of its own: only ratios mean anything.
#[derive(Clone, Copy, Debug, Default)]
pub struct CpuTimes {
    pub idle: u64,
    pub total: u64,
}

pub use imp::{cpu_model, cpu_times, load_average, memory, process_cpu_secs, rss, uptime_secs};

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use super::CpuTimes;

    fn read(path: &str) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn sysconf(name: libc::c_int) -> u64 {
        // SAFETY: sysconf has no preconditions.
        unsafe { libc::sysconf(name) }.max(1) as u64
    }

    pub fn cpu_times() -> CpuTimes {
        let stat = read("/proc/stat");
        let v: Vec<u64> = stat
            .lines()
            .find(|l| l.starts_with("cpu "))
            .unwrap_or("")
            .split_whitespace()
            .skip(1)
            .filter_map(|x| x.parse().ok())
            .collect();
        // user nice system idle iowait irq (as os.cpus: user+nice+sys+idle+irq)
        if v.len() < 6 {
            return CpuTimes::default();
        }
        CpuTimes {
            idle: v[3],
            total: v[0] + v[1] + v[2] + v[3] + v[5],
        }
    }

    pub fn process_cpu_secs() -> f64 {
        let stat = read("/proc/self/stat");
        let rest = stat.rsplit(')').next().unwrap_or("");
        // Fields after the comm: state is the first; utime the 12th, stime the 13th.
        let ticks: u64 = rest
            .split_whitespace()
            .skip(11)
            .take(2)
            .filter_map(|x| x.parse::<u64>().ok())
            .sum();
        ticks as f64 / sysconf(libc::_SC_CLK_TCK) as f64
    }

    /// (total, available). `MemFree` leaves out the page cache, which programs can have back;
    /// kernels before 3.14 have nothing better.
    pub(super) fn parse_meminfo(text: &str) -> (u64, u64) {
        let bytes = |key: &str| {
            text.lines()
                .find_map(|l| {
                    l.strip_prefix(key)?
                        .split_whitespace()
                        .next()?
                        .parse::<u64>()
                        .ok()
                })
                .map(|kb| kb * 1024)
        };
        (
            bytes("MemTotal:").unwrap_or(0),
            bytes("MemAvailable:")
                .or_else(|| bytes("MemFree:"))
                .unwrap_or(0),
        )
    }

    pub fn memory() -> (u64, u64) {
        parse_meminfo(&read("/proc/meminfo"))
    }

    pub fn cpu_model() -> Option<String> {
        read("/proc/cpuinfo")
            .lines()
            .find(|l| l.starts_with("model name"))
            .and_then(|l| l.split_once(':'))
            .map(|(_, m)| m.trim().to_string())
            .filter(|m| !m.is_empty())
    }

    pub fn load_average() -> Option<[f64; 3]> {
        let text = std::fs::read_to_string("/proc/loadavg").ok()?;
        let mut v = text.split_whitespace().map(|x| x.parse().unwrap_or(0.0));
        Some([v.next()?, v.next()?, v.next()?])
    }

    pub fn uptime_secs() -> f64 {
        read("/proc/uptime")
            .split_whitespace()
            .next()
            .and_then(|x| x.parse().ok())
            .unwrap_or(0.0)
    }

    pub fn rss() -> u64 {
        let pages: u64 = read("/proc/self/statm")
            .split_whitespace()
            .nth(1)
            .and_then(|x| x.parse().ok())
            .unwrap_or(0);
        pages * sysconf(libc::_SC_PAGESIZE)
    }
}

#[cfg(target_os = "macos")]
#[allow(deprecated)] // libc points at the mach2 crate for these; the calls are the same.
mod imp {
    use super::CpuTimes;

    /// One fixed-size `sysctl` value.
    fn sysctl<T: Copy>(name: &std::ffi::CStr) -> Option<T> {
        let mut value = std::mem::MaybeUninit::<T>::zeroed();
        let mut size = std::mem::size_of::<T>();
        // SAFETY: `value` has room for `size` bytes, which the call never exceeds.
        let ok = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        // SAFETY: the kernel filled the whole value; T is a plain integer or struct of them.
        (ok && size == std::mem::size_of::<T>()).then(|| unsafe { value.assume_init() })
    }

    pub fn cpu_times() -> CpuTimes {
        // SAFETY: plain C structs of integers; `count` says how many fit.
        unsafe {
            let mut info: libc::host_cpu_load_info = std::mem::zeroed();
            let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
            let ok = libc::host_statistics64(
                libc::mach_host_self(),
                libc::HOST_CPU_LOAD_INFO,
                (&mut info as *mut libc::host_cpu_load_info).cast(),
                &mut count,
            ) == libc::KERN_SUCCESS;
            if !ok {
                return CpuTimes::default();
            }
            CpuTimes {
                idle: info.cpu_ticks[libc::CPU_STATE_IDLE as usize].into(),
                total: info.cpu_ticks.iter().map(|t| u64::from(*t)).sum(),
            }
        }
    }

    pub fn process_cpu_secs() -> f64 {
        // SAFETY: getrusage fills the struct it is given.
        let usage = unsafe {
            let mut usage: libc::rusage = std::mem::zeroed();
            libc::getrusage(libc::RUSAGE_SELF, &mut usage);
            usage
        };
        let secs = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        secs(usage.ru_utime) + secs(usage.ru_stime)
    }

    /// (total, available): free pages and the inactive ones the system hands out on demand.
    pub fn memory() -> (u64, u64) {
        let total = sysctl::<u64>(c"hw.memsize").unwrap_or(0);
        // SAFETY: as in `cpu_times`.
        let available = unsafe {
            let mut info: libc::vm_statistics64 = std::mem::zeroed();
            let mut count = libc::HOST_VM_INFO64_COUNT;
            let ok = libc::host_statistics64(
                libc::mach_host_self(),
                libc::HOST_VM_INFO64,
                (&mut info as *mut libc::vm_statistics64).cast(),
                &mut count,
            ) == libc::KERN_SUCCESS;
            let pages = u64::from(info.free_count) + u64::from(info.inactive_count);
            if ok {
                pages * libc::sysconf(libc::_SC_PAGESIZE).max(1) as u64
            } else {
                0
            }
        };
        (total, available.min(total))
    }

    pub fn cpu_model() -> Option<String> {
        let mut buf = [0u8; 256];
        let mut size = buf.len();
        // SAFETY: `buf` has room for `size` bytes, which the call never exceeds.
        let ok = unsafe {
            libc::sysctlbyname(
                c"machdep.cpu.brand_string".as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        let text = String::from_utf8_lossy(&buf[..size.min(buf.len())]).into_owned();
        let text = text.trim_matches(['\0', ' ']).to_string();
        (ok && !text.is_empty()).then_some(text)
    }

    pub fn load_average() -> Option<[f64; 3]> {
        let mut load = [0f64; 3];
        // SAFETY: room for the three values asked for.
        (unsafe { libc::getloadavg(load.as_mut_ptr(), 3) } == 3).then_some(load)
    }

    pub fn uptime_secs() -> f64 {
        let Some(boot) = sysctl::<libc::timeval>(c"kern.boottime") else {
            return 0.0;
        };
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |now| (now.as_secs_f64() - boot.tv_sec as f64).max(0.0))
    }

    pub fn rss() -> u64 {
        // SAFETY: `info` is as large as the size passed.
        unsafe {
            let mut info: libc::proc_taskinfo = std::mem::zeroed();
            let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
            let got = libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTASKINFO,
                0,
                (&mut info as *mut libc::proc_taskinfo).cast(),
                size,
            );
            if got == size {
                info.pti_resident_size
            } else {
                0
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::CpuTimes;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    use windows_sys::Win32::System::SystemInformation::{
        GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, GetSystemTimes,
    };

    const NO_TIME: FILETIME = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };

    /// 100 ns units.
    fn units(t: FILETIME) -> u64 {
        (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
    }

    pub fn cpu_times() -> CpuTimes {
        let (mut idle, mut kernel, mut user) = (NO_TIME, NO_TIME, NO_TIME);
        // SAFETY: three valid out pointers.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return CpuTimes::default();
        }
        // Kernel time includes idle time.
        CpuTimes {
            idle: units(idle),
            total: units(kernel) + units(user),
        }
    }

    pub fn process_cpu_secs() -> f64 {
        let (mut created, mut exited, mut kernel, mut user) = (NO_TIME, NO_TIME, NO_TIME, NO_TIME);
        // SAFETY: the pseudo handle of this process and four valid out pointers.
        let ok = unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        } != 0;
        if ok {
            (units(kernel) + units(user)) as f64 / 1e7
        } else {
            0.0
        }
    }

    pub fn memory() -> (u64, u64) {
        // SAFETY: a plain struct, with its size set as the call requires.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut m) == 0 {
                return (0, 0);
            }
            (m.ullTotalPhys, m.ullAvailPhys)
        }
    }

    pub fn cpu_model() -> Option<String> {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let key = wide(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
        let name = wide("ProcessorNameString");
        let mut buf = [0u16; 256];
        let mut size = std::mem::size_of_val(&buf) as u32;
        // SAFETY: NUL-terminated names and a buffer of `size` bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        let text = String::from_utf16_lossy(&buf[..(size as usize / 2).min(buf.len())]);
        let text = text.trim_matches(['\0', ' ']).to_string();
        (status == 0 && !text.is_empty()).then_some(text)
    }

    /// Windows keeps none.
    pub fn load_average() -> Option<[f64; 3]> {
        None
    }

    pub fn uptime_secs() -> f64 {
        // SAFETY: no preconditions.
        unsafe { GetTickCount64() as f64 / 1000.0 }
    }

    pub fn rss() -> u64 {
        // SAFETY: a plain struct of the size passed.
        unsafe {
            let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, size) == 0 {
                return 0;
            }
            m.WorkingSetSize as u64
        }
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    windows
)))]
mod imp {
    use super::CpuTimes;

    pub fn cpu_times() -> CpuTimes {
        CpuTimes::default()
    }
    pub fn process_cpu_secs() -> f64 {
        0.0
    }
    pub fn memory() -> (u64, u64) {
        (0, 0)
    }
    pub fn cpu_model() -> Option<String> {
        None
    }
    pub fn load_average() -> Option<[f64; 3]> {
        None
    }
    pub fn uptime_secs() -> f64 {
        0.0
    }
    pub fn rss() -> u64 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_this_host() {
        let cpu = cpu_times();
        assert!(cpu.total > cpu.idle && cpu.idle > 0, "{cpu:?}");
        let (total, available) = memory();
        assert!(total > available && available > 0);
        assert!(rss() > 1 << 20 && rss() < total);
        assert!(uptime_secs() > 1.0);
        assert!(process_cpu_secs() >= 0.0);
        assert_eq!(load_average().is_some(), cfg!(unix));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cached_memory_counts_as_free() {
        let old = "MemTotal:  1000 kB\nMemFree:    100 kB\n";
        let new = format!("{old}MemAvailable:  700 kB\nBuffers: 5 kB\n");
        assert_eq!(imp::parse_meminfo(&new), (1_024_000, 716_800));
        assert_eq!(imp::parse_meminfo(old), (1_024_000, 102_400));
    }
}
