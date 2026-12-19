//! OS-owned locks shared by desktop and short-lived CLI processes.
use std::{
    fs::{File, OpenOptions},
    io,
    path::Path,
};

/// Observe an existing native writer lock without creating, deleting or
/// truncating it. A file left behind by an exited process is not a writer.
pub(crate) fn writer_held(dir: &Path, thread: uuid::Uuid) -> io::Result<bool> {
    use std::fs::{self, TryLockError};
    let path = dir.join(format!("{thread}.lock"));
    for (path, directory) in [(dir, true), (path.as_path(), false)] {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
            Ok(meta) => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        return Err(io::Error::other("redirected native lock"));
                    }
                }
                if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
                    return Err(io::Error::other("unexpected native lock path"));
                }
            }
        }
    }
    let mut opts = File::options();
    opts.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let lock = match opts.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    // Existence alone is not evidence: abrupt exits can leave an empty file.
    match lock.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Read the same file we checked. An approval record must not be supplied
/// by a junction at the store or a link to a different file.
pub(crate) fn read_control(path: &Path) -> io::Result<Vec<u8>> {
    #[cfg(not(windows))]
    return std::fs::read(path);
    #[cfg(windows)]
    {
        use cap_fs_ext::MetadataExt;
        use cap_std::fs::MetadataExt as WindowsMetadataExt;
        use std::{io::Read, os::windows::fs::OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::*;
        let _dir = pin_store(path)?;
        let file = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let mut file = cap_std::fs::File::from_std(file);
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(io::Error::other("授权记录必须是独立的普通文件"));
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        Ok(data)
    }
}

#[cfg(windows)]
pub(crate) fn pin_store(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::*;
    let dir = File::options()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("授权目录不可重定向"));
    }
    Ok(dir)
}

/// Keep the returned handle alive for the entire operation. Never unlink the
/// lock file: another process may already have it open. The OS releases a lock
/// when its owner exits, including after a crash.
fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
pub fn exclusive(path: &Path) -> io::Result<File> {
    let file = open(path)?;
    try_lock(&file)?;
    Ok(file)
}
pub fn shared(path: &Path) -> io::Result<File> {
    let file = open(path)?;
    file.try_lock_shared().map_err(lock_error)?;
    Ok(file)
}
fn lock_error(error: std::fs::TryLockError) -> io::Error {
    match error {
        std::fs::TryLockError::WouldBlock => {
            io::Error::new(io::ErrorKind::WouldBlock, "操作正在其他进程中运行")
        }
        std::fs::TryLockError::Error(error) => error,
    }
}
pub fn try_lock(file: &File) -> io::Result<()> {
    file.try_lock().map_err(lock_error)
}

/// Bound startup contention without leaving lock ownership in a PID file.
pub fn exclusive_wait(path: &Path, timeout: std::time::Duration) -> io::Result<File> {
    let started = std::time::Instant::now();
    loop {
        match exclusive(path) {
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock && started.elapsed() < timeout =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            result => return result,
        }
    }
}

/// Windows can transiently deny a rename while a newly written file or a
/// directory entry is open. Retry only the rename, checking the destination
/// again before every attempt. Never fall back to copying or deleting it.
pub(crate) fn publish(
    staged: &Path,
    destination: &Path,
    validate: impl Fn() -> crate::error::Result<()>,
) -> crate::error::Result<()> {
    #[cfg(windows)]
    let mut delays = [10, 25, 50, 100, 200, 400, 500].into_iter();
    loop {
        validate()?;
        match std::fs::rename(staged, destination) {
            Ok(()) => return Ok(()),
            Err(error) => {
                #[cfg(windows)]
                if matches!(error.raw_os_error(), Some(5 | 32)) {
                    if let Some(ms) = delays.next() {
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                        continue;
                    }
                }
                return Err(error.into());
            }
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn sharing_conflict_rechecks_destination_before_publication() {
    use std::{cell::Cell, fs, os::windows::fs::OpenOptionsExt};
    let dir = tempfile::tempdir().unwrap();
    let staged = dir.path().join("staged");
    let target = dir.path().join("target");
    fs::write(&staged, "new").unwrap();
    fs::write(&target, "old").unwrap();
    let lock = Cell::new(Some(
        OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&target)
            .unwrap(),
    ));
    let checks = Cell::new(0);
    let error = publish(&staged, &target, || {
        checks.set(checks.get() + 1);
        if checks.get() == 2 {
            drop(lock.take());
            fs::write(&target, "changed")?;
        }
        if fs::read(&target)? != b"old" {
            return Err(crate::error::other("revision changed"));
        }
        Ok(())
    })
    .unwrap_err();
    assert!(error.to_string().contains("revision changed"));
    assert_eq!(fs::read(&target).unwrap(), b"changed");
    assert_eq!(fs::read(&staged).unwrap(), b"new");
}
