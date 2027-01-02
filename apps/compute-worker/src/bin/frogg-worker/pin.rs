//! Keeps the tray icon on the taskbar across updates. Windows remembers whether an icon is shown there by
//! its program's path, and each version has a folder of its own, so every update would hide it again.
use crate::{say, update::number};
use std::{path::Path, ptr::null_mut, time::Duration};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, REG_DWORD, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};

/// Windows 11 has it. Without it there is nothing to keep.
const ICONS: &str = r"Control Panel\NotifyIconSettings";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

struct Entry {
    key: String,
    exe: String,
    /// `None` until a person chose.
    shown: Option<bool>,
}

fn value(key: &str, name: &str, kind: u32, to: &mut [u16]) -> Option<usize> {
    let mut bytes = (to.len() * 2) as u32;
    let (k, n) = (wide(key), wide(name));
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ptr(),
            kind,
            null_mut(),
            to.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    (code == 0).then_some(bytes as usize / 2)
}

fn entries(root: &str) -> Vec<Entry> {
    let mut all = Vec::new();
    let mut open: HKEY = null_mut();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(root).as_ptr(),
            0,
            KEY_READ,
            &mut open,
        )
    } != 0
    {
        return all;
    }
    for i in 0.. {
        let (mut name, mut len) = ([0u16; 256], 256u32);
        let code = unsafe {
            RegEnumKeyExW(
                open,
                i,
                name.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if code != 0 {
            break;
        }
        let key = format!(
            r"{root}\{}",
            String::from_utf16_lossy(&name[..len as usize])
        );
        let mut exe = vec![0u16; 2048];
        let Some(n) = value(&key, "ExecutablePath", RRF_RT_REG_SZ, &mut exe) else {
            continue;
        };
        let exe = String::from_utf16_lossy(&exe[..n]);
        let mut dword = [0u16; 2];
        all.push(Entry {
            shown: value(&key, "IsPromoted", RRF_RT_REG_DWORD, &mut dword).map(|_| dword != [0, 0]),
            exe: exe.trim_end_matches('\0').to_owned(),
            key,
        });
    }
    unsafe { RegCloseKey(open) };
    all
}

/// Whether the version before this one was on the taskbar, and nobody chose for this one yet.
fn carries(all: &[Entry], me: &str) -> bool {
    if all
        .iter()
        .any(|e| e.exe.eq_ignore_ascii_case(me) && e.shown.is_some())
    {
        return false;
    }
    // The one installed by hand isn't in a folder named after its version, and comes before all others.
    let version = |exe: &str| exe.split('\\').rev().find_map(number);
    all.iter()
        .filter(|e| !e.exe.eq_ignore_ascii_case(me))
        .filter(|e| {
            let name = e.exe.rsplit('\\').next().unwrap_or_default();
            name.eq_ignore_ascii_case("frogg-worker.exe")
        })
        .max_by_key(|e| (version(&e.exe), e.shown))
        .is_some_and(|e| e.shown == Some(true))
}

fn show(all: &[Entry], me: &str) -> bool {
    let Some(mine) = all.iter().find(|e| e.exe.eq_ignore_ascii_case(me)) else {
        return false;
    };
    let (k, n, on) = (wide(&mine.key), wide("IsPromoted"), 1u32);
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ptr(),
            REG_DWORD,
            (&raw const on).cast(),
            4,
        ) == 0
    }
}

/// Call before the icon is made: Windows adds its entry only then.
pub fn keep(exe: &Path) {
    let me = exe.display().to_string();
    if !carries(&entries(ICONS), &me) {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(500));
            if show(&entries(ICONS), &me) {
                return say!("kept the icon on the taskbar");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Registry::{RegDeleteTreeW, REG_SZ};

    fn entry(exe: &str, shown: Option<bool>) -> Entry {
        let (key, exe) = (String::new(), exe.to_owned());
        Entry { key, exe, shown }
    }

    #[test]
    fn follows_the_version_before_it() {
        let at = |v: &str| format!(r"C:\w\versions\{v}\frogg-worker\frogg-worker.exe");
        let me = at("0.8.13");
        let old = entry(r"C:\Apps\frogg-worker\frogg-worker.exe", Some(true));
        assert!(!carries(&[], &me));
        assert!(carries(&[old], &me));
        let old = || entry(r"C:\Apps\frogg-worker\frogg-worker.exe", Some(true));
        // Hidden again since.
        assert!(!carries(&[entry(&at("0.8.9"), Some(false)), old()], &me));
        assert!(carries(
            &[
                entry(&at("0.8.10"), Some(true)),
                entry(&at("0.8.9"), Some(false)),
                entry(&me, None)
            ],
            &me
        ));
        assert!(!carries(&[old(), entry(&me, Some(false))], &me));
        assert!(!carries(&[entry(r"C:\other.exe", Some(true))], &me));
    }

    #[test]
    fn reads_and_writes_the_registry() {
        let root = format!(r"Software\FroggWorkerTest{}", std::process::id());
        let exe = r"C:\w\frogg-worker.exe";
        let (k, n, v) = (
            wide(&format!(r"{root}\123")),
            wide("ExecutablePath"),
            wide(exe),
        );
        let code = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                n.as_ptr(),
                REG_SZ,
                v.as_ptr().cast(),
                (v.len() * 2) as u32,
            )
        };
        assert_eq!(code, 0);
        let before = entries(&root);
        let wrote = show(&before, exe);
        let after = entries(&root);
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&root).as_ptr()) };
        assert_eq!((before.len(), before[0].shown), (1, None));
        assert_eq!(before[0].exe, exe);
        assert!(wrote);
        assert_eq!(after[0].shown, Some(true));
    }
}
