//! The Windows side: the question, the private folder, the running worker.
use super::{failed, Failure, EXE, FOLDER};
use std::ffi::{c_void, OsString};
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::CommandExt,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, io, ptr};
use windows_sys::core::PWSTR;
use windows_sys::Win32::Foundation::{
    LocalFree, ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenMutexW, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND,
};

const NEW: &str = "Frogg Worker.new";
const OLD: &str = "Frogg Worker.old";
/// For the worker to close its sandbox and leave.
const QUIT_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 20 });

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

/// Whether any Frogg Worker runs for this user: it holds this name (`only_one` in the worker's
/// tray.rs).
pub fn running_now() -> bool {
    let name = wide(r"Local\FroggWorker");
    owned(unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) }).is_ok()
}

/// What the person pressed, as the panel named it.
#[derive(Clone, Copy)]
pub enum Ask {
    Install,
    Update,
    Pair,
    Start,
}

/// Asks in a native window owned by the app's. Cancel is the default and what Escape means.
pub fn confirm(owner: isize, address: &str, ask: Ask) -> bool {
    let (title, ask, button) = match ask {
        Ask::Install => (
            "Install Frogg Worker",
            "Install Frogg Worker on this PC and pair it with this host?",
            "Install on this PC or Pair this PC",
        ),
        Ask::Update => (
            "Update Frogg Worker",
            "Update Frogg Worker on this PC and pair it with this host? Jobs running on this PC end.",
            "Update Frogg Worker",
        ),
        Ask::Pair => (
            "Pair Frogg Worker",
            "Pair the Frogg Worker on this PC with this host?",
            "Pair this PC",
        ),
        Ask::Start => (
            "Start Frogg Worker",
            "Start the Frogg Worker on this PC, paired with this host?",
            "Start Frogg Worker",
        ),
    };
    let text = wide(format!(
        "{ask}\n\n{address}\n\n\
         That host can then run jobs on this PC, inside Windows Sandbox. If Frogg Worker is \
         already paired with another host, this replaces it.\n\n\
         Press OK only if you just chose {button} and you know this host."
    ));
    let title = wide(title);
    let flags = MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING | MB_SETFOREGROUND;
    unsafe { MessageBoxW(owner as _, text.as_ptr(), title.as_ptr(), flags) == IDOK }
}

/// Fills a new private folder and puts it in place of the installed one, stopping that one's worker
/// first. On failure the installed one is left, or put back.
pub fn install(
    programs: &Path,
    fill: impl FnOnce(&Path) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let [folder, new, old] = [FOLDER, NEW, OLD].map(|n| programs.join(n));
    fs::create_dir_all(programs).map_err(failed)?;
    for path in [programs, &folder] {
        // A link could lead somewhere others can write.
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
            return Err(failed(format!("{} is a link", path.display())));
        }
    }
    remove(&new)?;
    create_private(&new).map_err(failed)?;
    let done = fill(&new).and_then(|()| {
        stop(&folder.join(EXE))?;
        remove(&old)?;
        let had = folder.exists();
        if had {
            // Fails while anything in it is in use, for example by a sandbox still closing.
            rename(&folder, &old).map_err(|e| Failure("running", e.to_string()))?;
        }
        rename(&new, &folder).map_err(|e| {
            if had {
                let _ = rename(&old, &folder);
            }
            failed(e)
        })
    });
    let _ = remove(if done.is_ok() { &old } else { &new });
    done
}

/// Starts the worker with the link. A worker already running takes the link over from it.
pub fn start(exe: &Path, dir: &Path, link: &str) -> Result<(), Failure> {
    let mut child = Command::new(exe)
        .args(["--pair", link])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    std::thread::sleep(Duration::from_millis(1500));
    match child.try_wait().map_err(failed)? {
        Some(s) if !s.success() => Err(failed(format!("Frogg Worker stopped at once ({s})"))),
        _ => Ok(()),
    }
}

fn remove(path: &Path) -> Result<(), Failure> {
    match retry(|| fs::remove_dir_all(path)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(failed(format!("{}: {e}", path.display())))
        }
        _ => Ok(()),
    }
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    retry(|| fs::rename(from, to))
}

/// Virus scanners hold new files open for a moment, and a stopped sandbox lets go of them late.
fn retry(mut f: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match f() {
            Err(e)
                if e.kind() != io::ErrorKind::NotFound
                    && start.elapsed() < Duration::from_secs(10) =>
            {
                std::thread::sleep(Duration::from_millis(250));
            }
            r => return r,
        }
    }
}

/// Takes ownership of a handle a call returned, or its error.
fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// This user's SID as text.
fn user_sid() -> io::Result<String> {
    unsafe {
        let mut token = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = owned(token)?;
        // Aligned for TOKEN_USER, with room for the longest SID.
        let mut buffer = [0u64; 32];
        let mut size = size_of_val(&buffer) as u32;
        let to = buffer.as_mut_ptr().cast::<c_void>();
        if GetTokenInformation(token.as_raw_handle(), TokenUser, to, size, &mut size) == 0 {
            return Err(io::Error::last_os_error());
        }
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text: PWSTR = ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let length = (0..).take_while(|i| *text.add(*i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Ok(sid)
    }
}

/// Creates a folder only this user, the system and administrators can reach, whatever its parent
/// allows. It keeps that when it is renamed, and everything put in it inherits it.
fn create_private(path: &Path) -> io::Result<()> {
    let sid = user_sid()?;
    let sddl = wide(format!(
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})"
    ));
    unsafe {
        let mut descriptor = ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let made = CreateDirectoryW(wide(path).as_ptr(), &attributes);
        let error = io::Error::last_os_error();
        LocalFree(descriptor);
        if made == 0 {
            return Err(error);
        }
    }
    Ok(())
}

/// Every running process whose program is this very file.
fn running(exe: &Path) -> io::Result<Vec<OwnedHandle>> {
    let Ok(exe) = fs::canonicalize(exe) else {
        return Ok(Vec::new()); // not installed
    };
    let mut found = Vec::new();
    unsafe {
        let list = owned(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0))?;
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(list.as_raw_handle(), &mut entry);
        while more != 0 {
            let access =
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
            // Fails for other users' processes, which are never ours.
            if let Ok(process) = owned(OpenProcess(access, 0, entry.th32ProcessID)) {
                if program(&process).is_some_and(|p| p == exe) {
                    found.push(process);
                }
            }
            more = Process32NextW(list.as_raw_handle(), &mut entry);
        }
        let end = io::Error::last_os_error();
        if end.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
            return Err(end);
        }
    }
    Ok(found)
}

fn program(process: &OwnedHandle) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let mut length = buffer.len() as u32;
    let handle = process.as_raw_handle();
    let ok =
        unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length) } != 0;
    let path = OsString::from_wide(&buffer[..length as usize]);
    ok.then(|| fs::canonicalize(path).ok()).flatten()
}

/// Stops the installed worker: asks it first, so it closes its sandbox, then ends it. A worker
/// someone runs from another folder is left alone.
fn stop(exe: &Path) -> Result<(), Failure> {
    let workers = running(exe).map_err(failed)?;
    if workers.is_empty() {
        return Ok(());
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut ask = Command::new(exe)
        .arg("--quit")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok();
    let until = Instant::now() + QUIT_LIMIT;
    for worker in &workers {
        let handle = worker.as_raw_handle();
        let wait = |ms: u128| unsafe { WaitForSingleObject(handle, ms as u32) } == WAIT_OBJECT_0;
        let left = until.saturating_duration_since(Instant::now()).as_millis();
        if !wait(left) {
            unsafe { TerminateProcess(handle, 1) };
            if !wait(5000) {
                return Err(Failure("running", String::new()));
            }
        }
    }
    if let Some(ask) = &mut ask {
        let _ = ask.kill();
        let _ = ask.wait();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(text: &'static str) -> impl FnOnce(&Path) -> Result<(), Failure> {
        move |to| fs::write(to.join(EXE), text).map_err(failed)
    }

    #[test]
    fn replaces_the_folder_or_leaves_it() {
        let dir = tempfile::tempdir().unwrap();
        let programs = dir.path().join("Programs");
        let exe = programs.join(FOLDER).join(EXE);
        let names = || fs::read_dir(&programs).unwrap().count();
        install(&programs, put("one")).unwrap();
        // Left behind by an install that was cut off.
        fs::create_dir(programs.join(NEW)).unwrap();
        fs::create_dir(programs.join(OLD)).unwrap();
        fs::write(programs.join(FOLDER).join("stale.dll"), "x").unwrap();
        install(&programs, put("two")).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "two");
        assert!(!programs.join(FOLDER).join("stale.dll").exists());
        assert_eq!(names(), 1);

        let refused = install(&programs, |to| {
            fs::write(to.join(EXE), "three").unwrap();
            Err(failed("no"))
        });
        assert_eq!(refused, Err(failed("no")));
        assert_eq!(fs::read_to_string(&exe).unwrap(), "two");
        assert_eq!(names(), 1);
    }

    /// Not a test: what the copy below runs.
    #[test]
    #[ignore]
    fn wait_to_be_stopped() {
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn stops_only_the_worker_in_its_own_folder() {
        let dir = tempfile::tempdir().unwrap();
        let run = |folder: &str| {
            let exe = dir.path().join(folder).join(EXE);
            fs::create_dir(exe.parent().unwrap()).unwrap();
            fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
            let child = Command::new(&exe)
                .args(["--ignored", "wait_to_be_stopped"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            (exe, child)
        };
        let ((ours, mut a), (_, mut b)) = (run("ours"), run("other"));
        assert_eq!(running(&ours).unwrap().len(), 1);
        stop(&ours).unwrap();
        assert!(running(&ours).unwrap().is_empty());
        assert!(a.try_wait().unwrap().is_some());
        assert!(b.try_wait().unwrap().is_none());
        b.kill().unwrap();
        b.wait().unwrap();
    }
}
