//! Native tool admission, terminal registration and per-launch trust on Windows.
use crate::{
    domain::AgentTool,
    error::{other, Result},
    workspace::home::NoEndingHome,
};
use std::sync::Arc;
mod native;
mod pi;
mod trust;
use std::{
    fs::File,
    io,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
pub(super) use trust::native_trust;
use windows_sys::Win32::Storage::FileSystem::*;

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

/// Headless integration tests use only a disposable Home and matching RPC host.
pub struct TerminalHarness<'a> {
    root: &'a tempfile::TempDir,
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
    scope: super::launch::LaunchScope,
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
    startup: Option<File>,
    scratch: Option<tempfile::TempDir>,
    launch_agent: Option<uuid::Uuid>,
    // ConPTY starts the shell before it gives the host a process handle.
    // Hold the shell at an event until its descendants will inherit the job.
    job_ready: std::os::windows::io::OwnedHandle,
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
    pub(super) fn release_shell(&self) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: the binding owns this event for the entire call.
        if unsafe {
            windows_sys::Win32::System::Threading::SetEvent(self.job_ready.as_raw_handle())
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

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
        use super::launch::{stamp, LaunchScope};
        // Mail delivery and ingestion also advance SQLite's data_version.
        // Retry overlapping commits, never accept a torn snapshot.
        for _ in 0..3 {
            let bound = self.session.get();
            let before = stamp(&self.db)?;
            let current = LaunchScope::resolve(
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
    /// Scheduled events additionally require a private Codex server and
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

impl<'a> TerminalHarness<'a> {
    pub fn new(root: &'a tempfile::TempDir) -> Self {
        Self { root }
    }

    /// Run the normal PTY and terminal registry path with a disposable Home
    /// and a fixed native ID. Desktop/native identity is a separate gate.
    pub fn launch(
        &self,
        tool: &crate::adapters::AgentToolCommand,
        cli: &Path,
        host: &crate::session_control::DesktopHost,
        target: &super::EmbeddedTarget,
    ) -> crate::error::Result<crate::platform::launcher::LaunchOutcome> {
        self.launch_with(tool, cli, host, target, None)
    }

    /// Exercise the native hook, file checks and RPC path in a disposable
    /// Home. The caller supplies the same registry used by the test host.
    pub fn launch_native(
        &self,
        tool: &crate::adapters::AgentToolCommand,
        cli: &Path,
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
        self.launch_with(tool, cli, host, target, Some(Arc::downgrade(registry)))
    }

    fn launch_with(
        &self,
        tool: &crate::adapters::AgentToolCommand,
        cli: &Path,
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
            cli,
            host,
            target,
            home,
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
        return Err(other("当前工具不支持 Windows 终端身份核验。"));
    }
    let home =
        crate::commands::noending_home(app).ok_or_else(|| other("缺少运行中的存储目录。"))?;
    let host = app.state::<crate::session_control::DesktopHost>();
    if !host.serves_home(&home) || host.terminal_rpc_socket().is_none() {
        return Err(other("本机会话工具连接未就绪。"));
    }
    let cli = crate::cli::executable()?;
    if !cfg!(debug_assertions) && cli.file_name().is_none_or(|n| n != "ne.exe") {
        return Err(other("缺少随应用安装的 ne.exe。"));
    }
    prepare(tool, &cli, &host, target, home, None, None)
}

#[allow(clippy::too_many_arguments)]
fn prepare(
    tool: &crate::adapters::AgentToolCommand,
    cli: &Path,
    host: &crate::session_control::DesktopHost,
    target: &super::EmbeddedTarget,
    home: NoEndingHome,
    test_root: Option<&Path>,
    harness: Option<std::sync::Weak<super::TerminalRegistry>>,
) -> Result<Prepared> {
    use super::launch::LaunchScope;
    use crate::storage::Db;
    let cwd = tool
        .cwd
        .as_ref()
        .ok_or_else(|| other("缺少终端工作目录"))?
        .canonicalize()?;
    let endpoint = host
        .terminal_rpc_socket()
        .ok_or_else(|| other("会话工具连接不可用"))?
        .to_owned();
    if !host.serves_home(&home) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
    }
    let db = Db::open(&home.db_path)?;
    let scope = LaunchScope::resolve(&db, &home, &cwd, target.session_id, target.user_initiated)?;
    if (target.session_id.is_none() && target.launch_agent_id != scope.agent)
        || (target.session_id.is_some() && target.launch_agent_id.is_some())
    {
        return Err(other("终端启动身份与当前档案不符。"));
    }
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
    let job_event = format!("Local\\NoEnding-PTY-{terminal_id}");
    let job_ready = {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::Threading::CreateEventW;
        let name: Vec<u16> = job_event.encode_utf16().chain([0]).collect();
        // SAFETY: the name is nul-terminated. The host alone owns the returned handle.
        unsafe {
            let handle = CreateEventW(std::ptr::null(), 1, 0, name.as_ptr());
            if handle.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            OwnedHandle::from_raw_handle(handle)
        }
    };
    let mut binding = Binding {
        job_ready,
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
        startup: None,
        scratch: None,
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
            test_root,
            target.registry.app.clone(),
        )?;
        observed = command;
        binding.pi = Some(admission);
        &observed
    } else if test_root.is_none() || harness.is_some() {
        let (admission, command, env) = native::Admission::prepare(
            tool,
            cli,
            &terminal_id,
            &binding,
            test_root,
            target.registry.app.clone(),
            harness,
        )?;
        observed = command;
        environment = env;
        binding.native = Some(admission);
        &observed
    } else {
        // Fixed-identity probes run only in the headless test harness.
        tool
    };
    let mut projected;
    let runtime = if test_root.is_none() {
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
            let flags =
                super::windows_native::codex_mcp_flags(&config, &binding.home.root, cli, || {
                    crate::platform::windows_desktop::connector::current_command().ok()
                })?;
            configured.args.splice(0..0, flags);
        }
        &configured
    } else {
        runtime
    };
    // Construct only the event route for embedded Codex. Failure must not
    // submit the prompt to an ordinary CLI without the private server.
    let pair = if target.agent == AgentTool::Codex && binding.native.is_some() {
        let mut builder = tempfile::Builder::new();
        builder.prefix("ne-codex-");
        let scratch = binding.scratch.insert(match test_root {
            Some(root) => builder.tempdir_in(root)?,
            None => builder.tempdir()?,
        });
        let report = scratch.path().join("codex-startup");
        let (script, binary, token) =
            super::spawn::codex_pair(runtime, &report).ok_or_else(|| {
                other("无法为内嵌 Codex 配置本地事件服务，请检查程序路径和启动参数。")
            })?;
        if !supports_codex_pair(&binary, scratch.path()) {
            return Err(other(
                "无法确认 Codex 支持带认证的本地事件服务，请检查安装或升级 Codex CLI。",
            ));
        }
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
    let mut cmd = super::spawn::windows_command(runtime, true, pair, Some(&job_event));
    if let Some(root) = test_root {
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
    let cli_dir = cli
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    cmd.env(
        "PATH",
        std::env::join_paths(
            std::iter::once(cli_dir.to_path_buf())
                .chain(std::env::split_paths(&path).filter(|dir| dir.is_absolute())),
        )
        .map_err(crate::error::other)?,
    );
    // The Windows hook script or Antigravity target is generated by this
    // launch, never inherited from a shell or a previously active terminal.
    for (key, value) in environment {
        cmd.env(key, value);
    }
    cmd.env("NOENDING_HOME", &binding.home.root);
    if let Some(server) = &binding.events {
        cmd.env("NOENDING_WAKE_TOKEN", &server.token);
    }
    // Tool preparation can outlive the launch identity.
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

// Probe the selected native binary before passing any launch credentials
// or prompt. Both halves must understand the authenticated event protocol.
fn supports_codex_pair(binary: &Path, scratch: &Path) -> bool {
    use crate::platform::exec_runner;
    let supports = |args: &[&str], flags: &[&str]| {
        exec_runner::run(binary, args, Some(scratch), 3).is_ok_and(|help| {
            help.success
                && flags.iter().all(|flag| {
                    help.stdout.lines().any(|line| {
                        let mut words = line.split_whitespace();
                        let first = words.next().unwrap_or_default();
                        let option = if first.ends_with(',') {
                            words.next().unwrap_or_default()
                        } else {
                            first
                        };
                        option.split('=').next() == Some(*flag)
                    })
                })
        })
    };
    supports(&["--help"], &["--remote", "--remote-auth-token-env"])
        && supports(
            &["app-server", "--help"],
            &["--listen", "--ws-auth", "--ws-token-sha256"],
        )
}
