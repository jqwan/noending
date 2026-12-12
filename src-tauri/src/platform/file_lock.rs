//! OS-owned locks shared by desktop and short-lived CLI processes.
use std::{
    fs::{File, OpenOptions},
    io,
    path::Path,
};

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
