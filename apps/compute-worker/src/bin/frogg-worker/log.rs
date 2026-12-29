//! The owner's record of every job: worker.log in the settings folder, and the console if any.
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_BYTES: u64 = 1 << 20;
static RECENT: Mutex<VecDeque<(u64, String)>> = Mutex::new(VecDeque::new());
static FILE: Mutex<Option<(File, PathBuf)>> = Mutex::new(None);

fn append(path: &Path) -> Option<File> {
    OpenOptions::new().create(true).append(true).open(path).ok()
}

pub fn open(dir: &Path) {
    let path = dir.join("worker.log");
    *FILE.lock().unwrap() = append(&path).map(|f| (f, path));
}

/// UTC date and time, without pulling in a time library.
fn stamp() -> String {
    let t = std::time::SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs();
    // Days to a date (Howard Hinnant's civil_from_days).
    let z = (t / 86400) as i64 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (
        doy - (153 * mp + 2) / 5 + 1,
        if mp < 10 { mp + 3 } else { mp - 9 },
    );
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y}-{m:02}-{d:02} {:02}:{:02}:{:02}Z",
        t / 3600 % 24,
        t / 60 % 60,
        t % 60
    )
}

/// The last few things that happened, newest first, for the status window.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn recent() -> Vec<(u64, String)> {
    RECENT.lock().unwrap().iter().rev().cloned().collect()
}

pub fn line(text: &str) {
    println!("{text}");
    // Measurements and output from inside the sandbox belong in the file only.
    if !["CPU:", "status:", "  [", "Frogg Worker "]
        .iter()
        .any(|p| text.starts_with(p))
    {
        let at = std::time::SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_secs();
        let mut all = RECENT.lock().unwrap();
        all.push_back((at, text.into()));
        if all.len() > 4 {
            all.pop_front();
        }
    }
    let mut file = FILE.lock().unwrap();
    if let Some((f, path)) = &mut *file {
        let _ = writeln!(f, "{} {text}", stamp());
        if f.metadata().is_ok_and(|m| m.len() > MAX_BYTES) {
            let path = path.clone();
            // Windows can't rename an open file.
            *file = None;
            let _ = fs::rename(&path, path.with_extension("old.log"));
            *file = append(&path).map(|f| (f, path));
        }
    }
}

#[macro_export]
macro_rules! say {
    ($($t:tt)*) => { $crate::log::line(&format!($($t)*)) };
}
