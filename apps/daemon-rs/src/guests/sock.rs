//! The unix sockets that join a sandbox to the host. The container has no network at all: these
//! are its only ways out and in.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use std::sync::Arc;

use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Connections of every sandbox together. Each costs the daemon up to two descriptors, and it may
/// have no more than 1,024 for everything it does.
static ALL: std::sync::LazyLock<Arc<Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(Semaphore::new(192)));

/// How many connections one server of a sandbox may have open.
pub struct Slots(Arc<Semaphore>);

pub type Slot = (OwnedSemaphorePermit, OwnedSemaphorePermit);

impl Slots {
    pub fn new(own: usize) -> Self {
        Self(Arc::new(Semaphore::new(own)))
    }

    /// Waits for a place among its own; None when all sandboxes together have too many open, and
    /// the connection is to be dropped.
    pub async fn take(&self) -> Option<Slot> {
        let own = self.0.clone().acquire_owned().await.ok()?;
        let shared = ALL.clone().try_acquire_owned().ok()?;
        Some((own, shared))
    }
}

/// Listens on `path`, in a directory only the host writes to.
pub fn listen(path: &Path) -> std::io::Result<UnixListener> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Connects to a socket the sandbox made. The sandbox can put anything at that name, such as a
/// link to a socket of the host, so the name is opened without following links and the connection
/// is made to what was opened.
pub async fn connect_untrusted(path: &Path) -> std::io::Result<UnixStream> {
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let flags = libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: a valid C string; the descriptor is owned right after.
    let fd = unsafe { libc::open(name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: open returned a descriptor nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let link = format!("/proc/self/fd/{}", fd.as_raw_fd());
    let kind = std::fs::metadata(&link)?.file_type();
    if !std::os::unix::fs::FileTypeExt::is_socket(&kind) {
        return Err(std::io::Error::other("not a socket"));
    }
    UnixStream::connect(link).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_link_to_a_host_socket_is_not_followed() {
        let dir = std::env::temp_dir().join(format!("fg-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let _listener = listen(&dir.join("real")).unwrap();
        assert!(connect_untrusted(&dir.join("real")).await.is_ok());
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        assert!(connect_untrusted(&dir.join("link")).await.is_err());
        std::fs::write(dir.join("file"), "").unwrap();
        assert!(connect_untrusted(&dir.join("file")).await.is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
