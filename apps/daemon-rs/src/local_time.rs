//! The wall clock of this host.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalTime {
    pub year: i32,
    /// From 1.
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// The local time `secs` after the Unix epoch, with the UTC offset in force on that day.
#[cfg(unix)]
pub fn at(secs: i64) -> Option<LocalTime> {
    let secs: libc::time_t = secs.try_into().ok()?;
    // SAFETY: `localtime_r` only writes the zeroed `tm` it is given.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&secs, &mut tm).is_null() {
            return None;
        }
        tm
    };
    Some(LocalTime {
        year: tm.tm_year + 1900,
        month: tm.tm_mon as u8 + 1,
        day: tm.tm_mday as u8,
        hour: tm.tm_hour as u8,
        minute: tm.tm_min as u8,
        second: tm.tm_sec as u8,
    })
}

#[cfg(windows)]
pub fn at(secs: i64) -> Option<LocalTime> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    /// From 1601, where file times start, to the Unix epoch.
    const EPOCH: i64 = 11_644_473_600;
    let ticks = u64::try_from(secs.checked_add(EPOCH)?.checked_mul(10_000_000)?).ok()?;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: both only read their inputs and write the zeroed struct they are given; no zone
    // given means this host's.
    let local = unsafe {
        let (mut utc, mut local) = (std::mem::zeroed(), std::mem::zeroed());
        if FileTimeToSystemTime(&file_time, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return None;
        }
        local
    };
    Some(LocalTime {
        year: i32::from(local.wYear),
        month: local.wMonth as u8,
        day: local.wDay as u8,
        hour: local.wHour as u8,
        minute: local.wMinute as u8,
        second: local.wSecond as u8,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_offset_is_the_one_of_that_day() {
        // The zone is the process's, so the check runs in one of its own.
        const CHILD: &str = "FROGG_TEST_LOCAL_TIME";
        if std::env::var_os(CHILD).is_none() {
            let me = std::env::current_exe().unwrap();
            let name = "local_time::tests::the_offset_is_the_one_of_that_day";
            let status = std::process::Command::new(me)
                .args(["--exact", name])
                // New York, spelled out so that it needs no zone files.
                .env("TZ", "EST5EDT,M3.2.0,M11.1.0")
                .env(CHILD, "1")
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let is = |secs: i64, day: (i32, u8, u8), time: (u8, u8, u8)| {
            let t = at(secs).unwrap();
            assert_eq!((t.year, t.month, t.day), day);
            assert_eq!((t.hour, t.minute, t.second), time);
        };
        // 2026-01-16T00:54:03Z and 2026-07-16T00:54:03Z.
        is(1_768_524_843, (2026, 1, 15), (19, 54, 3));
        is(1_784_163_243, (2026, 7, 15), (20, 54, 3));
    }
}
