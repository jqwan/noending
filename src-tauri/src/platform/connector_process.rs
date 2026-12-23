//! Process identity for connectors created by a trusted Codex launch.
use serde::{Deserialize, Serialize};
use std::{fs::File, io};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProcessIdentity {
    pid: u32,
    #[cfg(not(windows))]
    started_seconds: u64,
    #[cfg(not(windows))]
    started_microseconds: u64,
    #[cfg(windows)]
    created_filetime: u64,
}

impl ProcessIdentity {
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn current() -> Option<Self> {
        imp::identity(std::process::id())
    }

    pub(crate) fn is_live(&self) -> bool {
        imp::identity(self.pid).as_ref() == Some(self)
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn for_pid(pid: u32) -> Option<Self> {
        imp::identity(pid)
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn started_millis(&self) -> u64 {
        self.started_seconds * 1000 + self.started_microseconds / 1000
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn parent(&self) -> Option<Self> {
        imp::parent(self)
    }
}

/// The connector records the holder of a byte-range lock with the kernel.
/// This also supplies the lifetime lock for trusted-launch connectors.
pub(crate) fn track_connector(file: &File) -> io::Result<()> {
    imp::track_connector(file)
}

#[cfg(not(windows))]
pub(crate) fn connector_parent(file: &File) -> Option<ProcessIdentity> {
    imp::connector_parent(file)
}

#[cfg(target_os = "macos")]
pub(crate) fn connector_owner(file: &File) -> Option<ProcessIdentity> {
    let pid = imp::lock_owner(file)?;
    let owner = imp::identity(pid)?;
    (imp::lock_owner(file) == Some(pid) && owner.is_live()).then_some(owner)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::{
        mem::{size_of, MaybeUninit},
        os::fd::AsRawFd,
    };

    fn lock_record() -> libc::flock {
        libc::flock {
            l_start: 0,
            l_len: 1,
            l_pid: 0,
            l_type: libc::F_WRLCK as i16,
            l_whence: libc::SEEK_SET as i16,
        }
    }

    pub(super) fn track_connector(file: &File) -> io::Result<()> {
        let mut record = lock_record();
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &mut record) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn lock_owner(file: &File) -> Option<u32> {
        let mut record = lock_record();
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut record) } == -1
            || record.l_type != libc::F_WRLCK as i16
        {
            return None;
        }
        u32::try_from(record.l_pid).ok().filter(|pid| *pid > 1)
    }

    fn process(pid: u32) -> Option<libc::proc_bsdinfo> {
        let mut result = MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let read = unsafe {
            libc::proc_pidinfo(
                libc::c_int::try_from(pid).ok()?,
                libc::PROC_PIDTBSDINFO,
                0,
                result.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            return None;
        }
        let result = unsafe { result.assume_init() };
        (result.pbi_pid == pid && result.pbi_status != libc::SZOMB).then_some(result)
    }

    pub(super) fn identity(pid: u32) -> Option<ProcessIdentity> {
        let process = process(pid)?;
        Some(ProcessIdentity {
            pid,
            started_seconds: process.pbi_start_tvsec,
            started_microseconds: process.pbi_start_tvusec,
        })
    }

    pub(super) fn connector_parent(file: &File) -> Option<ProcessIdentity> {
        let owner_pid = lock_owner(file)?;
        let child = process(owner_pid)?;
        let parent = identity(child.pbi_ppid)?;
        // Recheck the owner in case the child exited during the lookup.
        (parent.pid > 1 && lock_owner(file) == Some(owner_pid)).then_some(parent)
    }

    pub(super) fn parent(child: &ProcessIdentity) -> Option<ProcessIdentity> {
        let parent = identity(process(child.pid)?.pbi_ppid)?;
        child.is_live().then_some(parent)
    }
}

#[cfg(windows)]
mod imp {
    use super::*;

    pub(super) fn track_connector(file: &File) -> io::Result<()> {
        crate::platform::file_lock::try_lock(file)
    }

    pub(super) fn identity(pid: u32) -> Option<ProcessIdentity> {
        Some(ProcessIdentity {
            pid,
            created_filetime: crate::platform::windows_desktop::creation_time(pid)?,
        })
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::*;

    pub(super) fn track_connector(_: &File) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub(super) fn connector_parent(_: &File) -> Option<ProcessIdentity> {
        None
    }

    pub(super) fn identity(_: u32) -> Option<ProcessIdentity> {
        None
    }
}
