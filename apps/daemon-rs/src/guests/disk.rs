//! Watching what a sandbox does to the host's disk.
//!
//! There is no quota: ext4 and XFS project quotas, a loop device and Docker's `--storage-opt size`
//! all need root (a Docker volume of `type=ext4,o=loop` was tried and is refused). So the free
//! space is looked at every second and the sandbox's files every quarter of a minute, and the
//! sandbox is stopped. What stays possible: in the second between two looks a sandbox can reserve
//! all that is free (`fallocate`), and its files stay until it is removed.

use std::path::Path;

/// Below this no sandbox starts, and those that run are stopped.
const FLOOR: u64 = 4 << 30;

/// An error when the disk that holds `dir` is nearly full, in bytes or in files.
pub fn room(dir: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: a valid C string, and a struct of plain numbers for the kernel to fill.
    let (failed, now) = unsafe {
        let mut now: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut now) != 0, now)
    };
    if failed {
        return Err("The free disk space could not be read".into());
    }
    // The types differ between platforms.
    #[allow(clippy::unnecessary_cast)]
    let (free, files, files_free) = (
        now.f_bavail as u64 * now.f_frsize as u64,
        now.f_files as u64,
        now.f_favail as u64,
    );
    enough(free, files, files_free)
}

fn enough(free: u64, files: u64, files_free: u64) -> Result<(), String> {
    if free < FLOOR {
        return Err("This host has less than 4 GB of disk left".into());
    }
    // Some filesystems have no fixed number, and say 0.
    if files > 0 && files_free < files / 50 {
        return Err("This host's disk can hold hardly any more files".into());
    }
    Ok(())
}

/// Goes through a sandbox's files. A folder that cannot be read, or whose path is too long to,
/// counts as too much: its size is not known.
pub fn within(dir: &Path, bytes: u64, files: u64) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    let unread = || Err("The sandbox has a folder that cannot be looked into".to_string());
    let (mut size, mut count) = (0u64, 0u64);
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if gone(&e) => continue,
            Err(_) => return unread(),
        };
        for entry in entries {
            let meta = match entry.and_then(|e| Ok((e.metadata()?, e.path()))) {
                Ok(found) => found,
                Err(e) if gone(&e) => continue,
                Err(_) => return unread(),
            };
            let (meta, path) = meta;
            size += meta.blocks() * 512;
            count += 1;
            if size > bytes {
                return Err(format!(
                    "The sandbox used more than {} GB of disk",
                    bytes >> 30
                ));
            }
            if count > files {
                return Err(format!("The sandbox made more than {files} files"));
            }
            if meta.is_dir() {
                folders.push(path);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_nearly_full_disk_has_no_room() {
        assert!(enough(FLOOR, 1000, 1000).is_ok());
        assert!(enough(FLOOR - 1, 1000, 1000).is_err());
        assert!(enough(FLOOR, 1000, 10).is_err());
        assert!(enough(FLOOR, 0, 0).is_ok());
        assert!(room(Path::new("/nonexistent")).is_err());
    }

    #[test]
    fn size_number_and_closed_folders_all_count() {
        let dir = std::env::temp_dir().join(format!("frogg-disk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/file"), vec![1u8; 100_000]).unwrap();
        std::os::unix::fs::symlink("/", dir.join("host")).unwrap();
        assert_eq!(within(&dir, 1 << 30, 10), Ok(()));
        assert!(within(&dir, 50_000, 10).unwrap_err().contains("disk"));
        assert!(within(&dir, 1 << 30, 3).unwrap_err().contains("files"));
        let shut = |mode| {
            std::fs::set_permissions(dir.join("a"), std::fs::Permissions::from_mode(mode)).unwrap()
        };
        shut(0o000);
        assert!(within(&dir, 1 << 30, 10).is_err());
        shut(0o700);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
