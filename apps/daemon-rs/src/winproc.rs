//! Windows process probes the supervisor needs where Unix uses `kill(pid, 0)` and `getppid`.

use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// Whether a process with this PID is running. A process we may not query (another user's)
/// still counts as running, as EPERM does on Unix.
pub fn pid_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: plain Win32 calls on a handle we own and close.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // ERROR_ACCESS_DENIED (5): exists, not ours.
            return std::io::Error::last_os_error().raw_os_error() == Some(5);
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}
