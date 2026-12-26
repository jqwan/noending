//! Per-scope deny entries on pinned NTFS objects. No change to the host token.
//! Strict tokens need one level of inheritance. Older Windows needs a
//! recursive policy for native Codex, which requires traverse bypass.
use super::isolation::windows::Layout;
use super::windows_token::Marker;
use crate::{
    domain::AgentTool,
    error::{other, Result},
    workspace::home::NoEndingHome,
};
use std::{path::PathBuf, sync::Arc};
mod codex_tls;
mod compat;
mod native;
mod pi;
mod trust;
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
pub(super) use trust::native_trust;
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::SystemServices::{
        ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION,
    },
};

pub(super) fn pin(path: &Path, directory: bool) -> Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (directory && !meta.is_dir())
        || (!directory && !meta.is_file())
    {
        return Err(other("原生会话记录已重定向或类型不符。"));
    }
    if !directory {
        use cap_fs_ext::MetadataExt;
        if cap_std::fs::File::from_std(file.try_clone()?)
            .metadata()?
            .nlink()
            != 1
        {
            return Err(other("原生会话记录存在其他链接。"));
        }
    }
    Ok(file)
}

/// Full denial for an ordinary project outside a disposable Home. A supplied
/// path or environment variable alone can never enable ACL changes.
pub struct HomeFence<'a> {
    root: &'a tempfile::TempDir,
    boundary: Arc<Boundary>,
}
pub(super) struct Boundary {
    root: PathBuf,
    previous: Vec<PathBuf>,
    lease: Lease,
    policies: std::sync::Mutex<std::collections::BTreeMap<Policy, Lease>>,
    _owner: File,
    _vault: Vec<File>,
}
pub(super) struct Prepared {
    pub command: portable_pty::CommandBuilder,
    pub endpoint: std::path::PathBuf,
    pub binding: Binding,
    pub terminal_id: String,
    pub session_access: String,
}

/// A fixed session cannot inherit an agent's identity through a workspace
/// reassignment. Recheck on every RPC and independently while the PTY is idle.
pub(super) struct Binding {
    db: crate::storage::Db,
    home: crate::workspace::home::NoEndingHome,
    scope: super::isolation::FileScope,
    session: std::sync::OnceLock<BoundSession>,
    native_id: Option<String>,
    agent: crate::domain::AgentTool,
    cwd: std::path::PathBuf,
    user_initiated: bool,
    revoked: AtomicBool,
    projection: Option<trust::Projection>,
    pi: Option<pi::Admission>,
    native: Option<native::Admission>,
    pub(super) events: Option<Arc<crate::adapters::codex::events::windows::Private>>,
    codex_tls: Option<codex_tls::Bundle>,
    codex_mcp: Option<crate::mcp::terminal_http::Endpoint>,
    startup: Option<File>,
    scratch: Option<tempfile::TempDir>,
    _boundary: Arc<Boundary>,
    launch_agent: Option<uuid::Uuid>,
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
    fn expected(&self) -> Option<&str> {
        self.native_id
            .as_deref()
            .or_else(|| self.native.as_ref()?.native_id())
    }

    pub(super) fn activate(self: &Arc<Self>) {
        if let Some(native) = &self.native {
            native.activate(Arc::downgrade(self));
        }
    }

    pub(super) fn poll_startup(&self, report: &mut super::codex_startup::Report, terminal: &str) {
        if let (Some(file), Some(server)) = (&self.startup, &self.events) {
            if let Some(endpoint) = report.poll(file, &self.home.logs_dir, terminal) {
                let _ = server.endpoint.set(endpoint);
            }
        }
    }

    pub(super) fn retry_native(&self) {
        if let Some(native) = &self.native {
            native.retry(self);
        }
    }

    pub(super) fn initial_source(
        &self,
        native: &str,
    ) -> Option<(&str, &std::path::Path, std::path::PathBuf)> {
        if self.session.get().is_some() || self.expected() != Some(native) || !self.valid() {
            return None;
        }
        let path = match (&self.pi, &self.native) {
            (Some(pi), None) => pi.checked_source(self)?.0,
            (None, Some(proof)) => proof.initial_source()?,
            _ => return None,
        };
        Some((&self.scope.project, &self.cwd, path))
    }

    pub fn admit(&self, session: &crate::domain::Session) -> bool {
        if self.session.get().is_some()
            || session.is_archived()
            || session.agent != self.agent
            || self.expected() != Some(session.root_native_session_id.as_str())
            || !self.scope.owns_project(session.project_id.as_deref())
            || !match (&self.pi, &self.native) {
                (Some(pi), None) => pi.admit_source(&session.source_path, self),
                (None, Some(native)) => native.admits(session),
                _ => false,
            }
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
            let before = stamp(&self.db)?;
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
                            && self.expected() == Some(s.root_native_session_id.as_str())
                            && s.workspace_path_id == bound.workspace
                            && (s.source_path == bound.source
                                || self.native.as_ref().is_some_and(|n| {
                                    n.expanded_source(std::path::Path::new(&s.source_path))
                                }))
                    }),
                };
            if before == stamp(&self.db)? {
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

    pub(super) fn pi_inbox(&self, id: &str) -> Option<std::net::TcpStream> {
        self.pi.as_ref()?.bridge.pi_inbox(id)
    }
    pub(super) fn codex_event_source(
        &self,
        registered: &std::path::Path,
    ) -> Option<std::path::PathBuf> {
        self.native.as_ref()?.event_source(registered)
    }

    pub(super) fn native_root(&self) -> Option<&Path> {
        self.native.as_ref().map(native::Admission::root)
    }

    /// Codex and agy can wait for the first input before firing any hook.
    /// A pinned, explicitly selected resume may receive the standard reminder.
    /// Scheduled events additionally require a private Codex worker and
    /// an exact loaded rollout. Manual text and RPC still need the hook.
    pub(super) fn may_remind(&self) -> bool {
        if self
            .native
            .as_ref()
            .is_some_and(native::Admission::verified_resume)
        {
            return self.session.get().is_some() && self.valid();
        }
        self.authorized()
    }

    // Called only after credential, record and scope checks. Unbound native
    // launches can retry verification. This never authorizes an operation.
    pub(super) fn awaiting_native_binding(&self) -> bool {
        self.native.is_some()
            && self.session.get().is_none()
            && !self.revoked.load(Ordering::Acquire)
    }

    pub fn authorized(&self) -> bool {
        self.valid()
            && self.pi.as_ref().is_none_or(pi::Admission::confirmed)
            && self
                .native
                .as_ref()
                .is_none_or(|native| self.session.get().is_some() && native.confirmed())
    }

    pub fn matches(&self, record: &super::TerminalRecord) -> bool {
        record.summary.session_id.as_ref() == self.session.get().map(|s| &s.id)
            && record.root_native_session_id.as_deref() == self.expected()
            && record.summary.agent == self.agent
            && record.launch_agent_id == self.launch_agent
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
enum Policy {
    Owner(uuid::Uuid),
    Codex(Option<uuid::Uuid>),
}

impl Boundary {
    fn marker(home: uuid::Uuid, identity: &[u8]) -> uuid::Uuid {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(home.as_bytes());
        hash.update(identity);
        uuid::Uuid::from_bytes(hash.finalize()[..16].try_into().unwrap())
    }

    fn journal(root: &Path) -> PathBuf {
        root.join(".access/terminal-policies.json")
    }

    fn record(root: &Path, layouts: &[Policy]) -> io::Result<()> {
        crate::cli::transport::publish_private(
            &Self::journal(root),
            &serde_json::to_string(layouts)?,
        )
        .map_err(|e| io::Error::other(e.message))
    }

    // This ledger contains scope identifiers only. Never take an ACL path
    // or an arbitrary SID from disk. Run with both owner and worker locks.
    fn recover(root: &Path, previous: &[PathBuf], seed: uuid::Uuid) -> Result<()> {
        let data = match crate::platform::file_lock::read_control(&Self::journal(root)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        // Old crash journals can contain the removed profile. It is only
        // accepted here to release its marker, never as a launch policy.
        #[derive(serde::Deserialize)]
        enum JournalEntry {
            Owner(uuid::Uuid),
            Granted,
            Codex(Option<uuid::Uuid>),
        }
        let layouts: Vec<JournalEntry> = serde_json::from_slice(&data)?;
        if layouts.is_empty() {
            return Ok(());
        }
        for layout in layouts {
            let id = match layout {
                JournalEntry::Codex(owner) => {
                    let scope = compat::Scope::new(root, previous, owner);
                    scope.remove(&Marker::from_id(scope.id(seed))?)?;
                    continue;
                }
                JournalEntry::Owner(agent) => Self::marker(seed, agent.as_bytes()),
                JournalEntry::Granted => Self::marker(seed, b"vault"),
            };
            let mut lease = Lease::with_id(id)?;
            for old in previous {
                lease.apply(old, 0, 0)?;
            }
            for sub in [
                "",
                "vault",
                "agents",
                "runtime",
                "vault/agents",
                "vault/data",
            ] {
                let path = root.join(sub);
                if !path.try_exists()? {
                    continue;
                }
                if path.canonicalize()? != path
                    || path.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT
                        != 0
                {
                    return Err(other("恢复终端隔离权限时遇到重定向。"));
                }
                for flags in [0, child_flags(true), child_flags(false)] {
                    lease.apply(&path, 0, flags)?;
                }
                lease.tracked.push(path);
            }
            lease.release()?;
        }
        Self::record(root, &[])?;
        Ok(())
    }

    fn policy(&self, layout: Layout, compat: bool) -> Result<(uuid::Uuid, String)> {
        use std::collections::btree_map::Entry;
        let describe =
            |lease: &Lease| -> Result<_> { Ok((lease.id, serde_json::to_string(&lease.checks)?)) };
        let layout = match (layout, compat) {
            (Layout::Private, false) => return describe(&self.lease),
            (Layout::Owner(agent), false) => Policy::Owner(agent),
            (Layout::Private, true) => Policy::Codex(None),
            (Layout::Owner(agent), true) => Policy::Codex(Some(agent)),
        };
        let mut active = self
            .policies
            .lock()
            .map_err(|_| other("终端权限状态不可用"))?;
        if !active.contains_key(&layout) {
            let mut layouts = active.keys().copied().collect::<Vec<_>>();
            layouts.push(layout);
            Self::record(&self.root, &layouts)?;
        }
        let lease = match active.entry(layout) {
            Entry::Occupied(entry) => {
                let lease = entry.into_mut();
                if let Some(scope) = &lease.compat {
                    scope.refresh(&lease.marker)?;
                }
                lease
            }
            Entry::Vacant(entry) => match layout {
                Policy::Codex(owner) => {
                    let scope = compat::Scope::new(&self.root, &self.previous, owner);
                    entry.insert(scope.install(self.lease.id)?)
                }
                Policy::Owner(agent) => {
                    let own = self.root.join("agents").join(agent.to_string());
                    let mut lease = Lease::with_id(Self::marker(self.lease.id, agent.as_bytes()))?;
                    super::isolation::windows::apply(&mut lease, &self.root, Some(&own))?;
                    for old in &self.previous {
                        lease.protect_object(old, FILE_ALL_ACCESS)?;
                    }
                    entry.insert(lease)
                }
            },
        };
        describe(lease)
    }

    fn acquire(active: &NoEndingHome, sandbox: Option<&Path>) -> Result<Self> {
        let physical = |root: &Path| -> Result<PathBuf> {
            let path = root.canonicalize()?;
            // Never apply a policy to a drive root, a redirect, or an arbitrary
            // path from a migration record. Only accept materialized local Homes.
            if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::VerbatimDisk(_)))
                || path.parent().is_none()
                || sandbox.is_some_and(|temp| !path.starts_with(temp) || path == temp)
                || !crate::workspace::is_within(&path.to_string_lossy(), &root.to_string_lossy())
                || !crate::workspace::is_within(&root.to_string_lossy(), &path.to_string_lossy())
            {
                return Err(other("存储目录不是可以安全隔离的本地物理路径。"));
            }
            for part in [
                ".access",
                ".access/lock",
                "vault",
                "vault/data",
                "vault/data/noending.db",
            ] {
                let meta = path.join(part).symlink_metadata()?;
                if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    || meta.is_dir() != matches!(part, ".access" | "vault" | "vault/data")
                {
                    return Err(other("存储目录缺少可信的数据库或访问锁。"));
                }
            }
            Ok(path)
        };
        let home = physical(&active.root)?;
        let mut vault = ["vault", "vault/data", "vault/remote"]
            .iter()
            .map(|part| Lease::open(&home.join(part)))
            .collect::<io::Result<Vec<_>>>()?;
        if home.join("agents").try_exists()? {
            vault.push(Lease::open(&home.join("agents"))?);
        }
        let mut previous = Vec::new();
        for old in crate::workspace::home::relocation::protected_homes(active)? {
            let old = physical(&old)?;
            if old.starts_with(&home) || home.starts_with(&old) {
                return Err(other("当前和历史存储目录不能嵌套。"));
            }
            previous.push(old);
        }
        if !home.symlink_metadata()?.is_dir() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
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
            .open(home.join(".access/terminal-owner"))?;
        let mut hash = Sha256::new();
        hash.update(b"noending/disposable-home-deny/v1");
        hash.update(meta.dev().to_le_bytes());
        hash.update(meta.ino().to_le_bytes());
        let id = uuid::Uuid::from_bytes(hash.finalize()[..16].try_into().unwrap());
        let _exclusive = worker_lock(&home, true)?;
        Self::recover(&home, &previous, id)?;
        let mut lease = Lease::with_id(id)?;
        for directory in std::iter::once(&home).chain(&previous) {
            lease.protect_object(directory, FILE_ALL_ACCESS)?;
        }
        Ok(Self {
            root: home,
            previous,
            lease,
            policies: Default::default(),
            _owner: owner,
            _vault: vault,
        })
    }
}

impl<'a> HomeFence<'a> {
    pub fn new(root: &'a tempfile::TempDir) -> Result<Self> {
        let home = NoEndingHome::new(
            root.path()
                .join("home")
                .to_str()
                .ok_or_else(|| other("Home 路径无效"))?,
            None,
        )
        .ok_or_else(|| other("Home 路径无效"))?;
        let boundary = Arc::new(Boundary::acquire(
            &home,
            Some(&root.path().canonicalize()?),
        )?);
        Ok(Self { root, boundary })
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
        self.launch_with(tool, worker, host, target, None)
    }

    /// Exercise the native hook, file checks and RPC path in a disposable
    /// Home. The caller supplies the same registry used by the test host.
    pub fn launch_native(
        &self,
        tool: &crate::adapters::AgentToolCommand,
        worker: &Path,
        host: &crate::session_control::DesktopHost,
        target: &super::EmbeddedTarget,
        registry: &Arc<super::TerminalRegistry>,
    ) -> Result<crate::platform::launcher::LaunchOutcome> {
        if !std::ptr::eq(target.registry, registry.as_ref())
            || !matches!(
                target.agent,
                AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Antigravity
            )
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        self.launch_with(tool, worker, host, target, Some(Arc::downgrade(registry)))
    }

    fn launch_with(
        &self,
        tool: &crate::adapters::AgentToolCommand,
        worker: &Path,
        host: &crate::session_control::DesktopHost,
        target: &super::EmbeddedTarget,
        harness: Option<std::sync::Weak<super::TerminalRegistry>>,
    ) -> Result<crate::platform::launcher::LaunchOutcome> {
        if target.registry.app.is_some()
            || (harness.is_none()
                && target.session_id.is_none()
                && target.agent != crate::domain::AgentTool::Pi)
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        let cwd = tool
            .cwd
            .as_deref()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
            .canonicalize()?;
        let root = self.root.path().canonicalize()?;
        if !cwd.starts_with(&root) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }

        let home = self
            .root
            .path()
            .join("home")
            .to_str()
            .and_then(|p| NoEndingHome::new(p, None))
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let prepared = prepare(
            tool,
            worker,
            host,
            target,
            home,
            self.boundary.clone(),
            Some(self.root.path()),
            harness,
        )?;
        super::spawn_prepared(tool, target, || Ok(()), Some(prepared))
    }
}

/// A desktop launch always derives authority from the running host, not
/// from an environment flag or a caller-supplied Home.
pub(super) fn desktop(
    app: &tauri::AppHandle,
    tool: &crate::adapters::AgentToolCommand,
    target: &super::EmbeddedTarget,
) -> Result<Prepared> {
    use tauri::Manager;
    if !matches!(
        target.agent,
        AgentTool::Pi | AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Antigravity
    ) {
        return Err(other(
            "当前工具或智能体档案尚无可核验的 Windows 终端隔离策略。",
        ));
    }
    let home =
        crate::commands::noending_home(app).ok_or_else(|| other("缺少运行中的存储目录。"))?;
    let host = app.state::<crate::session_control::DesktopHost>();
    if !host.serves_home(&home) || host.terminal_rpc_socket().is_none() {
        return Err(other("本机会话工具连接未就绪。"));
    }
    let worker = crate::cli::executable()?;
    if !cfg!(debug_assertions) && worker.file_name().is_none_or(|n| n != "ne.exe") {
        return Err(other("缺少随应用安装的 ne.exe。"));
    }
    let boundary = {
        let mut slot = target
            .registry
            .windows_boundary
            .lock()
            .map_err(|_| other("终端隔离状态不可用"))?;
        if let Some(active) = slot.upgrade() {
            active
        } else {
            let active = Arc::new(Boundary::acquire(&home, None)?);
            *slot = Arc::downgrade(&active);
            active
        }
    };
    prepare(tool, &worker, &host, target, home, boundary, None, None)
}

#[allow(clippy::too_many_arguments)]
fn prepare(
    tool: &crate::adapters::AgentToolCommand,
    worker: &Path,
    host: &crate::session_control::DesktopHost,
    target: &super::EmbeddedTarget,
    home: NoEndingHome,
    boundary: Arc<Boundary>,
    sandbox: Option<&Path>,
    harness: Option<std::sync::Weak<super::TerminalRegistry>>,
) -> Result<Prepared> {
    use super::isolation::FileScope;
    use crate::storage::Db;
    let cwd = tool
        .cwd
        .as_ref()
        .ok_or_else(|| other("缺少隔离终端工作目录"))?
        .canonicalize()?;
    let endpoint = host
        .terminal_rpc_socket()
        .ok_or_else(|| other("会话工具连接不可用"))?
        .to_owned();
    if !host.serves_home(&home) || home.root.canonicalize()? != boundary.root {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
    }
    let db = Db::open(&home.db_path)?;
    let scope = FileScope::resolve(&db, &home, &cwd, target.session_id, target.user_initiated)?;
    if (target.session_id.is_none() && target.launch_agent_id != scope.agent)
        || (target.session_id.is_some() && target.launch_agent_id.is_some())
    {
        return Err(other("终端启动身份与当前档案不符。"));
    }
    let layout = scope.windows_layout(&boundary.root, &boundary.previous)?;
    let native_id = target.root_native_session_id;
    if native_id.is_none_or(str::is_empty)
        && !(native_id.is_none()
            && target.session_id.is_none()
            && matches!(target.agent, AgentTool::Codex | AgentTool::Antigravity))
    {
        return Err(other("缺少原生会话编号。"));
    }
    let session = std::sync::OnceLock::new();
    if let Some(id) = target.session_id {
        let row = db
            .get_session(id)?
            .ok_or_else(|| crate::error::other("会话已失效"))?;
        session.get_or_init(|| BoundSession::from(&row));
    } else if native_id
        .map(|id| db.find_session_by_root_native_id(target.agent, id))
        .transpose()?
        .flatten()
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
        native_id: native_id.map(str::to_owned),
        agent: target.agent,
        cwd,
        user_initiated: target.user_initiated,
        revoked: AtomicBool::new(false),
        projection: None,
        pi: None,
        native: None,
        events: None,
        codex_tls: None,
        codex_mcp: None,
        startup: None,
        scratch: None,
        _boundary: boundary.clone(),
        launch_agent: target.launch_agent_id,
    };
    if !binding.valid() {
        return Err(crate::error::other("终端身份或目录范围已变更，无法启动。"));
    }
    let observed;
    let mut environment = Vec::new();
    let runtime = if target.agent == crate::domain::AgentTool::Pi {
        let (admission, command) = pi::Admission::prepare(
            tool,
            &terminal_id,
            &binding,
            sandbox,
            target.registry.app.clone(),
        )?;
        observed = command;
        binding.pi = Some(admission);
        &observed
    } else if sandbox.is_none() || harness.is_some() {
        let (admission, command, env) = native::Admission::prepare(
            tool,
            worker,
            &terminal_id,
            &binding,
            sandbox,
            target.registry.app.clone(),
            harness,
        )?;
        observed = command;
        environment = env;
        binding.native = Some(admission);
        &observed
    } else {
        // Fixed-identity worker probes run only under HomeFence with no app.
        tool
    };
    let mut projected;
    let runtime = if sandbox.is_none() {
        projected = runtime.clone();
        binding.projection = trust::Projection::apply(
            &binding.db,
            &crate::skills::Roots::current()?,
            &binding.cwd,
            target.agent,
            &mut projected,
            &mut environment,
        )?;
        &projected
    } else {
        runtime
    };
    let container =
        target.agent == AgentTool::Codex && super::windows_token::container::supported();
    let compat = target.agent == AgentTool::Codex && !container && binding.native.is_some();
    if compat
        && !binding
            .scope
            .covered_by_codex_acl(&boundary.root, &boundary.previous)
    {
        return Err(other("当前工作区包含无法通过 Windows 文件权限保护的档案。"));
    }
    let session_access = crate::storage::new_id();
    let mut configured;
    let runtime = if target.agent == AgentTool::Codex
        && binding.native.is_some()
        && crate::packages::official::enabled(&binding.db, target.agent)
    {
        configured = runtime.clone();
        if let Some(config) = binding
            .native_root()
            .and_then(|root| trust::config(&root.join("config.toml")))
        {
            let mut flags = super::windows_native::codex_mcp_flags(
                &config,
                &binding.home.root,
                worker,
                || crate::platform::windows_desktop::connector::current_command().ok(),
            )?;
            if container && !flags.is_empty() {
                use crate::mcp::terminal_http::{Endpoint, TOKEN_ENV};
                let client = crate::session_control::terminal_rpc::Client::new(
                    endpoint.clone(),
                    terminal_id.clone(),
                    session_access.clone(),
                    Some(&binding.home.root),
                    true,
                );
                let http = Endpoint::start(client)?;
                flags = super::windows_native::codex_http_flags(&config, &http.address)?;
                environment.push((TOKEN_ENV.to_owned(), http.token.clone()));
                binding.codex_mcp = Some(http);
            }
            configured.args.splice(0..0, flags);
        }
        &configured
    } else {
        runtime
    };
    let (marker, checks) = boundary.policy(layout, compat)?;
    // Construct only the event route for embedded Codex. Failure must not
    // submit the prompt to an ordinary CLI without the private server.
    let pair = if target.agent == AgentTool::Codex && binding.native.is_some() {
        let mut builder = tempfile::Builder::new();
        builder.prefix("ne-codex-");
        let scratch = binding.scratch.insert(match sandbox {
            Some(root) => builder.tempdir_in(root)?,
            None => builder.tempdir()?,
        });
        let report = scratch.path().join("codex-startup");
        let (script, binary, token) =
            super::spawn::codex_pair(runtime, &report).ok_or_else(|| {
                other("无法为内嵌 Codex 配置本地事件服务，请检查程序路径和启动参数。")
            })?;
        File::create_new(&report)?;
        binding.startup = Some(pin(&report, false)?);
        binding.events = Some(Arc::new(crate::adapters::codex::events::windows::Private {
            binary,
            endpoint: Default::default(),
            token,
            worker: Default::default(),
        }));
        Some(script)
    } else {
        None
    };
    let mut cmd = super::spawn::windows_worker_command(runtime, worker, marker, container, pair)?;
    if let Some(root) = sandbox {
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
        for key in [
            "USERPROFILE",
            "HOME",
            "TEMP",
            "TMP",
            "APPDATA",
            "LOCALAPPDATA",
        ] {
            cmd.env(key, root);
        }
    } else {
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("NOENDING_")
            {
                cmd.env_remove(key);
            }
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
    if target.agent == AgentTool::Codex && binding.native.is_some() {
        binding.codex_tls = codex_tls::configure(&mut cmd, sandbox)?;
    }
    if container {
        use base64::Engine;
        let scratch = if let Some(dir) = &binding.scratch {
            cmd.env("TEMP", dir.path());
            cmd.env("TMP", dir.path());
            // BaseContainer redirects TEMP into LOCALAPPDATA/Packages.
            cmd.env("LOCALAPPDATA", dir.path());
            dir.path()
        } else {
            // HomeFence's fixed-identity probes use their disposable root.
            sandbox.ok_or_else(|| other("Codex 缺少隔离临时目录。"))?
        };
        let own = match layout {
            Layout::Owner(id) => Some(boundary.root.join("agents").join(id.to_string())),
            Layout::Private => None,
        };
        let mut writable = vec![binding.cwd.as_path(), scratch];
        if let Some(native) = &binding.native {
            writable.push(native.root());
        }
        let mut readable = vec![worker_dir];
        if let Some(bundle) = &binding.codex_tls {
            readable.push(bundle.directory());
        }
        if let Some(parent) = Path::new(&runtime.program)
            .parent()
            .filter(|p| p.is_absolute())
        {
            readable.push(parent);
        }
        let hook = binding
            .pi
            .as_ref()
            .map(|p| p.bridge.resource_dir())
            .or_else(|| binding.native.as_ref().map(|p| p.bridge.resource_dir()));
        // npm shims can delegate to Node in a separate installation.
        let dirs = std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .collect::<Vec<_>>();
        for name in ["node.exe", "codex.cmd", "git.exe"] {
            if let Some(dir) = dirs.iter().find(|dir| dir.join(name).is_file()) {
                readable.push(dir);
            }
        }
        let policy = super::windows_token::container::policy(
            &boundary.root,
            &boundary.previous,
            own.as_deref(),
            &writable,
            &readable,
            hook,
        )?;
        cmd.arg(base64::engine::general_purpose::STANDARD.encode(policy));
    } else if compat {
        cmd.arg(super::windows_token::CODEX_ACL);
    }
    // The Windows hook script or Antigravity target is generated by this
    // launch, never inherited from a shell or a previously active terminal.
    for (key, value) in environment {
        cmd.env(key, value);
    }
    cmd.env("NOENDING_HOME", &binding.home.root);
    cmd.env(super::windows_token::ACCESS_CHECKS, checks);
    if let Some(server) = &binding.events {
        if !super::windows_token::supports_codex_pair(&cmd, &server.binary) {
            return Err(other(
                "无法确认 Codex 支持带认证的本地事件服务，请检查安装或升级 Codex CLI。",
            ));
        }
        cmd.env("NOENDING_WAKE_TOKEN", &server.token);
    }
    // Native admission and ACL setup may outlive the launch identity.
    if !binding.valid() {
        return Err(other("终端身份或目录范围已变更，无法启动。"));
    }
    Ok(Prepared {
        command: cmd,
        endpoint,
        binding,
        terminal_id,
        session_access,
    })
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

impl Drop for Boundary {
    fn drop(&mut self) {
        let active = self.policies.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Ok(_exclusive) = worker_lock(&self.root, true) {
            let mut clean = true;
            for lease in active.values_mut() {
                if let Err(error) = lease.release() {
                    clean = false;
                    eprintln!("NoEnding: terminal ACL cleanup: {error}");
                }
            }
            if clean && !active.is_empty() {
                let _ = Self::record(&self.root, &[]);
            }
            active.clear();
            if let Err(e) = self.lease.release() {
                eprintln!("NoEnding: isolated Home cleanup failed: {e}");
            }
        }
        // Never retry outside the exclusive lock. A crash or a surviving
        // worker leaves just one deterministic deny, adopted on next open.
        for lease in active.values_mut() {
            lease.files.clear();
            lease.tracked.clear();
            lease.compat = None;
        }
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

fn edit(file: &File, marker: &Marker, rights: u32, flags: u32) -> io::Result<()> {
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
        // Owners otherwise have implicit WRITE_DAC even with a deny entry.
        // Make the same standard owner rights explicit so the restricted SID's
        // deny takes precedence. Refuse custom owner/deny policies: changing
        // how these combine could change the actual owner's permissions.
        let owner_mask = READ_CONTROL | WRITE_DAC;
        let mut owner = None;
        let mut other_marker = false;
        let mut remove = None;
        for index in 0..u32::from((*dacl).AceCount) {
            let mut raw = null_mut();
            if GetAce(dacl, index, &mut raw) == 0 {
                return Err(io::Error::last_os_error());
            }
            let header = &*raw.cast::<ACE_HEADER>();
            let kind = u32::from(header.AceType);
            if !matches!(kind, ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE) {
                if rights != 0 {
                    return Err(io::Error::other("unsupported access control entry"));
                }
                continue;
            }
            // ACCESS_ALLOWED_ACE and ACCESS_DENIED_ACE share the standard layout.
            let ace = raw.cast::<ACCESS_DENIED_ACE>();
            let sid = (&raw mut (*ace).SidStart).cast();
            let same_flags = u32::from(header.AceFlags) == flags;
            if kind == ACCESS_DENIED_ACE_TYPE && marker.is_marker(sid) {
                if same_flags {
                    if EqualSid(sid, marker.ptr()) != 0 {
                        if (*ace).Mask == rights && rights != 0 {
                            return Ok(());
                        }
                        remove = Some(index);
                    } else {
                        other_marker = true;
                    }
                }
            } else if kind == ACCESS_DENIED_ACE_TYPE && (*ace).Mask & owner_mask != 0 && rights != 0
            {
                return Err(io::Error::other(
                    "existing deny affects implicit owner rights",
                ));
            } else if IsWellKnownSid(sid, WinCreatorOwnerRightsSid) != 0 && same_flags {
                if kind != ACCESS_ALLOWED_ACE_TYPE || (*ace).Mask != owner_mask || owner.is_some() {
                    return Err(io::Error::other("custom owner rights"));
                }
                owner = Some(index);
            }
        }
        if rights == 0 {
            let Some(index) = remove else {
                return Ok(());
            };
            let owner = owner.filter(|_| !other_marker);
            let mut indices = vec![index];
            indices.extend(owner);
            indices.sort_unstable();
            for index in indices.into_iter().rev() {
                if DeleteAce(dacl, index) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            updated = dacl;
        } else {
            if remove.is_some() || (owner.is_some() && !other_marker) {
                return Err(io::Error::other(
                    "unrecognized owner or existing terminal policy",
                ));
            }
            let mut entries = [EXPLICIT_ACCESS_W::default(); 2];
            entries[0].grfAccessMode = DENY_ACCESS;
            entries[0].grfAccessPermissions = rights;
            entries[0].grfInheritance = flags;
            BuildTrusteeWithSidW(&mut entries[0].Trustee, marker.ptr());
            let mut owner_sid = [0u32; SECURITY_MAX_SID_SIZE as usize / 4];
            let mut len = SECURITY_MAX_SID_SIZE;
            if CreateWellKnownSid(
                WinCreatorOwnerRightsSid,
                null_mut(),
                owner_sid.as_mut_ptr().cast(),
                &mut len,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            entries[1].grfAccessMode = GRANT_ACCESS;
            entries[1].grfAccessPermissions = owner_mask;
            entries[1].grfInheritance = flags;
            BuildTrusteeWithSidW(&mut entries[1].Trustee, owner_sid.as_mut_ptr().cast());
            ok(SetEntriesInAclW(
                if owner.is_some() { 1 } else { 2 },
                entries.as_ptr(),
                dacl,
                &mut updated,
            ))?;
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
    compat: Option<compat::Scope>,
    pub marker: Marker,
    pub id: uuid::Uuid,
    files: Vec<(File, u32)>,
    tracked: Vec<PathBuf>,
    checks: Vec<(PathBuf, u32)>,
}

fn child_flags(files: bool) -> u32 {
    INHERIT_ONLY_ACE
        | NO_PROPAGATE_INHERIT_ACE
        | CONTAINER_INHERIT_ACE
        | if files { OBJECT_INHERIT_ACE } else { 0 }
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
            compat: None,
            files: vec![],
            tracked: vec![],
            checks: vec![],
        })
    }
    pub fn protect_object(&mut self, path: &Path, rights: u32) -> io::Result<()> {
        self.apply(path, rights, 0)?;
        self.checks.push((path.to_owned(), rights));
        Ok(())
    }

    pub fn protect_new_children(&mut self, path: &Path, files: bool) -> io::Result<()> {
        self.apply(path, FILE_ALL_ACCESS, child_flags(files))?;
        self.tracked.push(path.to_owned());
        Ok(())
    }
    fn apply(&mut self, path: &Path, rights: u32, flags: u32) -> io::Result<()> {
        let file = Self::open(path)?;
        edit(&file, &self.marker, rights, flags)?;
        if file.metadata()?.is_dir() && rights != 0 {
            self.files.push((file, flags));
        }
        Ok(())
    }

    fn open(path: &Path) -> io::Result<File> {
        if path.canonicalize()? != path {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Attribute-only handles do not prevent a directory rename on Windows.
        let is_file = path.is_file();
        let file = File::options()
            .access_mode(
                READ_CONTROL
                    | WRITE_DAC
                    | FILE_READ_ATTRIBUTES
                    | if is_file { 0 } else { FILE_LIST_DIRECTORY },
            )
            .share_mode(
                FILE_SHARE_READ | FILE_SHARE_WRITE | if is_file { FILE_SHARE_DELETE } else { 0 },
            )
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = file.metadata()?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || meta.is_file() != is_file {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "object changed or redirected",
            ));
        }
        if is_file {
            use cap_fs_ext::MetadataExt;
            if cap_std::fs::File::from_std(file.try_clone()?)
                .metadata()?
                .nlink()
                != 1
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "multiple names for protected file",
                ));
            }
        }
        Ok(file)
    }

    pub fn release(&mut self) -> io::Result<()> {
        if let Some(scope) = self.compat.take() {
            let result = scope.remove(&self.marker);
            self.files.clear();
            return result;
        }
        // Stop inheritance before sweeping immediate children while all
        // original directories are still pinned against replacement.
        for (file, flags) in &self.files {
            if *flags != 0 {
                edit(file, &self.marker, 0, *flags)?;
            }
        }
        for parent in std::mem::take(&mut self.tracked) {
            for entry in parent.read_dir()? {
                let path = entry?.path();
                if path.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
                    self.apply(&path, 0, 0)?;
                    self.apply(&path, 0, INHERITED_ACE)?;
                }
            }
        }
        while let Some((file, flags)) = self.files.last() {
            // Re-read, removing only this marker. Other terminals can still be live.
            edit(file, &self.marker, 0, *flags)?;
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

#[cfg(test)]
#[test]
#[cfg_attr(
    all(windows, feature = "embedded-tests"),
    ignore = "unrestricted token"
)]
fn interrupted_mixed_lease_is_reclaimed_only_after_workers_exit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    // Windows runners can expose an 8.3 TEMP alias (RUNNER~1). Build the
    // disposable Home from the same physical root as the sandbox guard.
    let home = NoEndingHome::new(root.join("home").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let _access = home.acquire_access().unwrap();
    let _db = crate::storage::Db::open(&home.db_path).unwrap();
    let acquire = || Boundary::acquire(&home, Some(&root));
    let boundary = acquire().unwrap();
    let agent = uuid::Uuid::new_v4();
    std::fs::create_dir_all(home.root.join("agents").join(agent.to_string())).unwrap();
    let (id, _) = boundary.policy(Layout::Owner(agent), false).unwrap();
    let marker = Marker::from_id(id).unwrap();
    assert!(std::fs::rename(home.root.join("agents"), home.root.join("elsewhere")).is_err());
    let path = home.data_dir.join("codex-windows-desktop-mailbox.json");
    crate::cli::transport::publish_private(&path, "fixture").unwrap();
    let executable =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let read = || {
        super::windows_token::Job::start(
            &marker,
            &executable,
            r"/d /c type home\vault\data\codex-windows-desktop-mailbox.json >nul",
            temp.path(),
        )
        .unwrap()
        .wait()
        .unwrap()
    };
    let active = worker_lock(&home.root, false).unwrap();
    drop(boundary);
    assert!(acquire().is_err());
    assert_ne!(read(), 0);
    for path in [
        r"home\vault\data\codex-windows-desktop-mailbox.json",
        r"home\vault\unknown\secret",
        r"home\teams\secret",
        r"home\vault\remote\secret",
    ] {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "test").unwrap();
        assert_ne!(
            super::windows_token::Job::start(
                &marker,
                &executable,
                &format!(r"/d /c type {path} >nul"),
                temp.path()
            )
            .unwrap()
            .wait()
            .unwrap(),
            0,
            "{path}"
        );
    }
    drop(active);
    let recovered = acquire().unwrap();
    assert_eq!(read(), 0);
    assert_eq!(
        std::fs::read_to_string(Boundary::journal(&home.root)).unwrap(),
        "[]"
    );
    drop(recovered);
}
