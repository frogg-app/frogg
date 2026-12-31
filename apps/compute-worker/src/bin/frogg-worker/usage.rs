//! CPU, graphics card, memory and disk use of this PC, for the bars in Frogg.
use compute_worker::usage::Usage;

#[derive(Default)]
pub struct Meter {
    #[cfg(windows)]
    gpu: Option<gpu::Counter>,
    #[cfg(windows)]
    tried: bool,
}

impl Meter {
    /// `cpu` is measured by `pc::Monitor` already.
    #[cfg(windows)]
    pub fn read(&mut self, cpu: f64) -> Usage {
        if !self.tried {
            self.tried = true;
            self.gpu = gpu::Counter::open();
        }
        Usage {
            cpu: cpu.round() as u8,
            gpu: self.gpu.as_mut().and_then(gpu::Counter::read),
            memory: memory(),
            disk: disk(),
        }
    }

    #[cfg(target_os = "linux")]
    pub fn read(&mut self, cpu: f64) -> Usage {
        let mb = |b: u64| u32::try_from(b >> 20).unwrap_or(u32::MAX);
        Usage {
            cpu: cpu.round() as u8,
            gpu: gpu_busy(),
            memory: crate::pc::memory().map(|(free, all)| [all.saturating_sub(free), all]),
            disk: crate::sandbox::disk(&crate::config::dir())
                .map(|(free, all)| [mb(all.saturating_sub(free)), mb(all)]),
        }
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    pub fn read(&mut self, cpu: f64) -> Usage {
        Usage {
            cpu: cpu.round() as u8,
            ..Usage::default()
        }
    }
}

/// AMD's driver says it in a file, NVIDIA's through its own tool. Intel's needs an administrator.
#[cfg(target_os = "linux")]
fn gpu_busy() -> Option<u8> {
    let cards = std::fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten();
    let amd = cards
        .filter_map(|c| std::fs::read_to_string(c.path().join("device/gpu_busy_percent")).ok())
        .filter_map(|t| t.trim().parse().ok())
        .max();
    if amd.is_some() || !std::path::Path::new("/proc/driver/nvidia/version").exists() {
        return amd;
    }
    let o = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=utilization.gpu",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&o.stdout);
    text.lines().filter_map(|l| l.trim().parse().ok()).max()
}

#[cfg(windows)]
fn used(free: u64, all: u64) -> Option<[u32; 2]> {
    let mb = |b: u64| u32::try_from(b >> 20).unwrap_or(u32::MAX);
    (all > 0).then(|| [mb(all.saturating_sub(free)), mb(all)])
}

#[cfg(windows)]
fn memory() -> Option<[u32; 2]> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of_val(&m) as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return None;
    }
    used(m.ullAvailPhys, m.ullTotalPhys)
}

#[cfg(windows)]
fn disk() -> Option<[u32; 2]> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir = crate::config::dir();
    let dir: Vec<u16> = dir
        .ancestors()
        .find(|d| d.exists())?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let (mut all, mut free) = (0u64, 0u64);
    let ok =
        unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), std::ptr::null_mut(), &mut all, &mut free) };
    if ok == 0 {
        return None;
    }
    used(free, all)
}

/// The engine a counter belongs to: `pid_4_luid_0x0_0x1_phys_0_eng_3_engtype_3D` without the process.
#[cfg_attr(not(windows), allow(dead_code))]
fn engine(instance: &str) -> &str {
    instance.find("luid_").map_or(instance, |i| &instance[i..])
}

/// The busiest engine. Each process has a counter per engine, so an engine's are added up.
#[cfg_attr(not(windows), allow(dead_code))]
fn busiest(all: impl IntoIterator<Item = (String, f64)>) -> Option<u8> {
    let mut sums = std::collections::HashMap::<String, f64>::new();
    for (name, value) in all {
        *sums.entry(engine(&name).to_owned()).or_default() += value;
    }
    let most = sums.into_values().reduce(f64::max)?;
    Some(most.round().clamp(0.0, 100.0) as u8)
}

#[cfg(windows)]
mod gpu {
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W,
        PDH_FMT_DOUBLE, PDH_MORE_DATA,
    };

    /// Windows' own counters, which work for every maker's card and need no admin.
    pub struct Counter {
        query: isize,
        counter: isize,
    }

    impl Counter {
        pub fn open() -> Option<Self> {
            let path: Vec<u16> = r"\GPU Engine(*)\Utilization Percentage"
                .encode_utf16()
                .chain([0])
                .collect();
            let mut c = Self {
                query: 0,
                counter: 0,
            };
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &mut c.query) != 0 {
                    c.query = 0;
                    return None;
                }
                if PdhAddEnglishCounterW(c.query, path.as_ptr(), 0, &mut c.counter) != 0 {
                    return None;
                }
                // A rate needs two looks; the first is this one.
                PdhCollectQueryData(c.query);
            }
            Some(c)
        }

        pub fn read(&mut self) -> Option<u8> {
            unsafe {
                if PdhCollectQueryData(self.query) != 0 {
                    return None;
                }
                let (mut size, mut count) = (0u32, 0u32);
                let mut get = |size: &mut u32, to: *mut PDH_FMT_COUNTERVALUE_ITEM_W| {
                    PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, size, &mut count, to)
                };
                if get(&mut size, std::ptr::null_mut()) != PDH_MORE_DATA {
                    return None;
                }
                // The names are stored behind the items. u64 keeps both aligned.
                let mut buf = vec![0u64; size as usize / 8 + 1];
                let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                if get(&mut size, items) != 0 {
                    return None;
                }
                let items = std::slice::from_raw_parts(items, count as usize);
                super::busiest(items.iter().filter_map(|i| {
                    let ok = [PDH_CSTATUS_VALID_DATA, PDH_CSTATUS_NEW_DATA];
                    if !ok.contains(&i.FmtValue.CStatus) || i.szName.is_null() {
                        return None;
                    }
                    let len = (0..).take_while(|n| *i.szName.add(*n) != 0).count();
                    let name = std::slice::from_raw_parts(i.szName, len);
                    let value = i.FmtValue.Anonymous.doubleValue;
                    Some((String::from_utf16_lossy(name), value))
                }))
            }
        }
    }

    impl Drop for Counter {
        fn drop(&mut self) {
            if self.query != 0 {
                unsafe { PdhCloseQuery(self.query) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_engine_adds_up_its_processes_and_the_busiest_counts() {
        let of = |pid: u32, eng: &str, v: f64| (format!("pid_{pid}_luid_0x0_0x1_phys_0_{eng}"), v);
        let all = [
            of(1, "eng_0_engtype_3D", 30.0),
            of(2, "eng_0_engtype_3D", 25.4),
            of(1, "eng_3_engtype_Copy", 40.0),
        ];
        assert_eq!(busiest(all), Some(55));
        assert_eq!(busiest([]), None);
        assert_eq!(busiest([of(1, "eng_0", 130.0)]), Some(100));
    }

    #[cfg(windows)]
    #[test]
    fn reads_this_pc() {
        let mut m = Meter::default();
        m.read(0.0);
        std::thread::sleep(std::time::Duration::from_secs(1));
        let u = m.read(12.4);
        println!("{u:?}");
        assert_eq!(u.cpu, 12);
        for part in [u.memory, u.disk] {
            assert!(part.is_some_and(|m| m[0] > 0 && m[0] < m[1]));
        }
    }
}
