//! Non-inheriting deny entries on pinned NTFS objects. An entire Home
//! boundary covers future children and replacement files without a watcher.
use super::windows_token::Marker;
mod pi;
use std::{
    fs::File,
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::SystemServices::{ACCESS_DENIED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION},
};

/// Full denial for an ordinary project outside a disposable Home. A supplied
/// path or environment variable alone can never enable ACL changes.
pub struct HomeFence<'a> {
    root: &'a tempfile::TempDir,
    lease: Lease,
    _owner: File,
}
pub(super) struct Prepared {
    pub command: portable_pty::CommandBuilder,
    pub endpoint: std::path::PathBuf,
    pub binding: Binding,
    pub terminal_id: String,
}

/// A fixed session cannot inherit an agent's identity through a workspace
/// reassignment. Recheck on every RPC and independently while the PTY is idle.
pub(super) struct Binding {
    db: crate::storage::Db,
    home: crate::workspace::home::NoEndingHome,
    scope: super::isolation::FileScope,
    session: std::sync::OnceLock<BoundSession>,
    native_id: String,
    agent: crate::domain::AgentTool,
    cwd: std::path::PathBuf,
    user_initiated: bool,
    revoked: AtomicBool,
    pi: Option<pi::Admission>,
}

struct BoundSession {
    id: String,
    workspace: Option<String>,
    source: String,
}

impl From<&crate::domain::Session> for BoundSession {
    fn from(s: &crate::domain::Session) -> Self {
        Self {
            id: s.id.clone(),
            workspace: s.workspace_path_id.clone(),
            source: s.source_path.clone(),
        }
    }
}

impl Binding {
    pub fn admit(&self, session: &crate::domain::Session) -> bool {
        if self.session.get().is_some()
            || session.is_archived()
            || session.agent != self.agent
            || session.root_native_session_id != self.native_id
            || !self.scope.owns_project(session.project_id.as_deref())
            || !self
                .pi
                .as_ref()
                .is_some_and(|pi| pi.admit_source(&session.source_path, self))
        {
            return false;
        }
        self.session.set(session.into()).is_ok() && self.authorized()
    }

    fn current(&self) -> crate::error::Result<bool> {
        use super::isolation::{stamp, FileScope};
        // Mail delivery and ingestion also advance SQLite's data_version.
        // Retry overlapping commits, never accept a torn snapshot.
        for _ in 0..3 {
            let bound = self.session.get();
            let before = stamp(&self.scope, &self.db, &self.home)?;
            let current = FileScope::resolve(
                &self.db,
                &self.home,
                &self.cwd,
                bound.map(|s| s.id.as_str()),
                self.user_initiated,
            )?;
            let matches = self.scope.retains(&current)
                && match bound {
                    None => true,
                    Some(bound) => self.db.get_session(&bound.id)?.is_some_and(|s| {
                        !s.is_archived()
                            && s.agent == self.agent
                            && s.root_native_session_id == self.native_id
                            && s.workspace_path_id == bound.workspace
                            && s.source_path == bound.source
                    }),
                };
            if before == stamp(&self.scope, &self.db, &self.home)? {
                return Ok(matches);
            }
        }
        Ok(false)
    }

    pub fn valid(&self) -> bool {
        if self.revoked.load(Ordering::Acquire) {
            return false;
        }
        if self.pi.as_ref().is_some_and(|pi| !pi.live()) || !self.current().unwrap_or(false) {
            self.revoked.store(true, Ordering::Release);
            return false;
        }
        !self.revoked.load(Ordering::Acquire)
    }

    pub fn authorized(&self) -> bool {
        self.valid() && self.pi.as_ref().is_none_or(pi::Admission::confirmed)
    }

    pub fn matches(&self, record: &super::TerminalRecord) -> bool {
        record.summary.session_id.as_ref() == self.session.get().map(|s| &s.id)
            && record.root_native_session_id.as_ref() == Some(&self.native_id)
            && record.summary.agent == self.agent
            && record.launch_agent_id == self.scope.agent
    }
}

impl<'a> HomeFence<'a> {
    pub fn new(root: &'a tempfile::TempDir) -> io::Result<Self> {
        let home = root.path().canonicalize()?.join("home");
        if !home.symlink_metadata()?.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // One owner shares its marker across terminals. Use the directory's
        // stable identity to re-adopt a previous deny on crash recovery.
        use cap_fs_ext::MetadataExt;
        use sha2::{Digest, Sha256};
        let owner = File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&home)?;
        let meta = cap_std::fs::File::from_std(owner).metadata()?;
        let owner = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(0)
            .open(root.path().join(".terminal-owner"))?;
        let mut hash = Sha256::new();
        hash.update(b"noending/disposable-home-deny/v1");
        hash.update(meta.dev().to_le_bytes());
        hash.update(meta.ino().to_le_bytes());
        let id = uuid::Uuid::from_bytes(hash.finalize()[..16].try_into().unwrap());
        match worker_lock(&home, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => drop(worker_lock(&home, true)?),
            result => drop(result?),
        }
        let mut lease = Lease::with_id(id)?;
        lease.protect(root, &home, FILE_ALL_ACCESS)?;
        Ok(Self {
            root,
            lease,
            _owner: owner,
        })
    }

    /// Run the normal PTY and terminal registry path with a disposable Home
    /// and a fixed native ID. Desktop/native identity is a separate gate.
    pub fn launch(
        &self,
        tool: &crate::adapters::AgentToolCommand,
        worker: &Path,
        host: &crate::session_control::DesktopHost,
        target: &super::EmbeddedTarget,
    ) -> crate::error::Result<crate::platform::launcher::LaunchOutcome> {
        if target.registry.app.is_some()
            || (target.session_id.is_none() && target.agent != crate::domain::AgentTool::Pi)
            || target.launch_agent_id.is_some()
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        let endpoint = host
            .terminal_rpc_socket()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?
            .to_owned();
        let cwd = tool
            .cwd
            .as_deref()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
            .canonicalize()?;
        let root = self.root.path().canonicalize()?;
        if !cwd.starts_with(&root) || cwd.starts_with(root.join("home")) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        use super::isolation::FileScope;
        use crate::{storage::Db, workspace::home::NoEndingHome};
        let home = self
            .root
            .path()
            .join("home")
            .to_str()
            .and_then(|p| NoEndingHome::new(p, None))
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        if !host.serves_home(&home) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        let db = Db::open(&home.db_path)?;
        let scope = FileScope::resolve(&db, &home, &cwd, target.session_id, target.user_initiated)?;
        if !scope.permits_whole_home_denial(&root.join("home")) {
            return Err(crate::error::other(
                "此终端需要单独的档案访问授权，无法按整目录隔离启动。",
            ));
        }
        let native_id = target
            .root_native_session_id
            .filter(|s| !s.is_empty())
            .ok_or_else(|| crate::error::other("缺少原生会话编号。"))?;
        let session = std::sync::OnceLock::new();
        if let Some(id) = target.session_id {
            let row = db
                .get_session(id)?
                .ok_or_else(|| crate::error::other("会话已失效"))?;
            session.get_or_init(|| BoundSession::from(&row));
        } else if db
            .find_session_by_root_native_id(target.agent, native_id)?
            .is_some()
        {
            return Err(crate::error::other("原生会话编号已绑定，无法用于新会话。"));
        }
        let terminal_id = crate::storage::new_id();
        let mut binding = Binding {
            home,
            db,
            scope,
            session,
            native_id: native_id.into(),
            agent: target.agent,
            cwd,
            user_initiated: target.user_initiated,
            revoked: AtomicBool::new(false),
            pi: None,
        };
        if !binding.valid() {
            return Err(crate::error::other("终端身份或档案权限已变更，无法启动。"));
        }
        let observed;
        let runtime = if target.agent == crate::domain::AgentTool::Pi {
            let (admission, command) =
                pi::Admission::prepare(tool, &terminal_id, &binding, self.root.path())?;
            observed = command;
            binding.pi = Some(admission);
            &observed
        } else {
            tool
        };
        let mut cmd = super::spawn::windows_worker_command(runtime, worker, self.lease.id)?;
        cmd.env_clear();
        // Pi resolves Git Bash from ProgramFiles before searching PATH,
        // which may otherwise select the WindowsApps WSL alias.
        for key in [
            "SystemRoot",
            "windir",
            "ComSpec",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "PATHEXT",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let worker_dir = worker
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        cmd.env(
            "PATH",
            std::env::join_paths(
                std::iter::once(worker_dir.to_path_buf())
                    .chain(std::env::split_paths(&path).filter(|dir| dir.is_absolute())),
            )
            .map_err(crate::error::other)?,
        );
        for key in [
            "USERPROFILE",
            "HOME",
            "TEMP",
            "TMP",
            "APPDATA",
            "LOCALAPPDATA",
        ] {
            cmd.env(key, self.root.path());
        }
        cmd.env("NOENDING_HOME", self.root.path().join("home"));
        super::spawn_embedded_with_management(
            tool,
            target,
            false,
            Some(Prepared {
                command: cmd,
                endpoint,
                binding,
                terminal_id,
            }),
        )
    }
}

// A worker holds a read-sharing handle until the job is empty. If shutdown
// races a launch, leave the deny intact for the next owner instead of
// broadening permissions under an already-running process.
pub(super) fn worker_lock(home: &Path, exclusive: bool) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .write(exclusive)
        .create(exclusive)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(if exclusive { 0 } else { FILE_SHARE_READ })
        .open(home.join(".terminal-workers"))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

impl Drop for HomeFence<'_> {
    fn drop(&mut self) {
        if let Ok(_exclusive) = worker_lock(&self.root.path().join("home"), true) {
            if let Err(e) = self.lease.release() {
                eprintln!("NoEnding: isolated Home cleanup failed: {e}");
            }
        }
        // Never retry outside the exclusive lock. A crash or a surviving
        // worker leaves just one deterministic deny, adopted on next open.
        self.lease.files.clear();
    }
}

struct Local(*mut std::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: GetSecurityInfo and SetEntriesInAclW allocate with LocalAlloc.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn ok(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as _))
    }
}

fn edit(file: &File, marker: &Marker, rights: u32) -> io::Result<()> {
    static EDIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = EDIT
        .lock()
        .map_err(|_| io::Error::other("ACL update interrupted"))?;
    let mut descriptor = null_mut();
    let mut dacl = null_mut();
    let mut updated = null_mut();
    let handle = file.as_raw_handle();
    // SAFETY: Both ACLs remain live through the write. Only the DACL of this
    // open object is set. Do not propagate changes into its descendants.
    unsafe {
        ok(GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        ))?;
        let _old = Local(descriptor);
        if dacl.is_null() {
            return Err(io::Error::other("null DACL"));
        }
        let _new;
        {
            // REVOKE_ACCESS does not remove a deny ACE. Match our own
            // explicit deny by SID, leaving the rest of the live DACL intact.
            for index in (0..u32::from((*dacl).AceCount)).rev() {
                let mut raw = null_mut();
                if GetAce(dacl, index, &mut raw) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let header = &*raw.cast::<ACE_HEADER>();
                if u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE && header.AceFlags == 0 {
                    let ace = raw.cast::<ACCESS_DENIED_ACE>();
                    if EqualSid((&raw mut (*ace).SidStart).cast(), marker.ptr()) != 0 {
                        if rights != 0 && (*ace).Mask == rights {
                            return Ok(());
                        }
                        if DeleteAce(dacl, index) == 0 {
                            return Err(io::Error::last_os_error());
                        }
                    }
                }
            }
        }
        if rights == 0 {
            updated = dacl;
        } else {
            let mut entry = EXPLICIT_ACCESS_W {
                grfAccessMode: DENY_ACCESS,
                grfAccessPermissions: rights,
                ..Default::default()
            };
            BuildTrusteeWithSidW(&mut entry.Trustee, marker.ptr());
            ok(SetEntriesInAclW(1, &entry, dacl, &mut updated))?;
            _new = Local(updated.cast());
        }
        let mut sd = SECURITY_DESCRIPTOR::default();
        let ptr = (&raw mut sd).cast();
        if InitializeSecurityDescriptor(ptr, SECURITY_DESCRIPTOR_REVISION) == 0
            || SetSecurityDescriptorDacl(ptr, 1, updated, 0) == 0
            || SetKernelObjectSecurity(handle, DACL_SECURITY_INFORMATION, ptr) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub(super) struct Lease {
    pub marker: Marker,
    pub id: uuid::Uuid,
    files: Vec<File>,
}

impl Lease {
    #[cfg(test)]
    pub fn new() -> io::Result<Self> {
        Self::with_id(uuid::Uuid::new_v4())
    }
    fn with_id(id: uuid::Uuid) -> io::Result<Self> {
        Ok(Self {
            id,
            marker: Marker::from_id(id)?,
            files: vec![],
        })
    }
    pub fn protect(
        &mut self,
        temp: &tempfile::TempDir,
        path: &Path,
        rights: u32,
    ) -> io::Result<()> {
        let home = temp.path().canonicalize()?.join("home");
        if !path.starts_with(&home) || path.canonicalize()? != path {
            return Err(io::Error::other("outside isolated physical Home"));
        }
        let file = File::options()
            .access_mode(READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("reparse point"));
        }
        if file.metadata()?.is_file() {
            use cap_fs_ext::MetadataExt;
            if cap_std::fs::File::from_std(file.try_clone()?)
                .metadata()?
                .nlink()
                != 1
            {
                return Err(io::Error::other("multiple names for protected file"));
            }
        }
        edit(&file, &self.marker, rights)?;
        self.files.push(file);
        Ok(())
    }

    pub fn release(&mut self) -> io::Result<()> {
        while let Some(file) = self.files.last() {
            // Re-read, removing only this marker. Other terminals can still be live.
            edit(file, &self.marker, 0)?;
            self.files.pop();
        }
        Ok(())
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if let Err(error) = self.release() {
            eprintln!("failed to release isolated ACL: {error}");
        }
    }
}
