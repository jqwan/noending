//! Home-scoped desktop control. Data-only CLI/MCP commands remain standalone.
pub(crate) mod terminal_rpc;
pub use crate::schedules::api::ScheduleCommand;
use crate::{
    agent_runtime::AgentRuntimeOverrides,
    cli::{receipts, service::Command, transport, CliError, CliResult},
    domain::AgentTool,
    workspace::home::NoEndingHome,
};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::File,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::Manager;

pub(crate) const CALLER_TERMINAL_ENV: &str = "NOENDING_TERMINAL_ID";
pub(crate) const SESSION_ACCESS_ENV: &str = "NOENDING_SESSION_ACCESS";
pub(crate) const TERMINAL_RPC_SOCKET_ENV: &str = "NOENDING_TERMINAL_RPC_SOCKET";

fn initial_message_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    // Match Rust's Unicode White_Space even in clients with a different \s.
    let space = r"\u0009-\u000d\u0020\u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000";
    schemars::json_schema!({
        "type": "string",
        "minLength": 1,
        "pattern": format!(r"^[{space}]*[^{space}\u0000][^\u0000]*$"),
        "description": "首条消息须含非空白字符，不能含 NUL。"
    })
}

// Resume also supports desktop. Keep the wire type so an explicit desktop
// start still receives the existing unsupported_target error.
fn start_target_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type":"string","enum":["embedded","terminal"]})
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionTarget {
    #[default]
    Embedded,
    Terminal,
    Desktop,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartSession {
    /// 默认用所属项目。与 cwd 同传时须匹配。
    pub project_id: Option<String>,
    pub tool: String,
    /// 已登记的绝对目录。
    pub cwd: Option<String>,
    #[schemars(schema_with = "initial_message_schema")]
    pub message: String,
    pub runtime: Option<AgentRuntimeOverrides>,
    /// 内嵌终端或系统终端。
    #[serde(default)]
    #[schemars(schema_with = "start_target_schema")]
    pub target: SessionTarget,
    #[serde(skip)]
    pub(crate) verified_sender: Option<String>,
}

impl StartSession {
    pub(crate) fn validate(&self) -> CliResult<()> {
        if self.message.trim().is_empty() || self.message.contains('\0') {
            return Err(CliError::new(
                "invalid_arguments",
                "首条消息 message 不能为空、全为空白或含有 NUL",
            ));
        }
        if self.target == SessionTarget::Desktop {
            return Err(CliError::new(
                "unsupported_target",
                "桌面应用只支持续接，新建请选择终端",
            ));
        }
        Ok(())
    }
}

/// Resolve only registered project directories; never teach the registry a
/// caller-supplied path merely to authorize a launch.
pub(crate) fn resolve_start_directory(
    db: &crate::storage::Db,
    home: &NoEndingHome,
    sender: &str,
    start: &StartSession,
) -> CliResult<String> {
    let access = crate::cli::access::Access::load(db, home, sender)?;
    let project = start
        .project_id
        .as_deref()
        .or(access.own_project.as_deref());
    let cwd = if let Some(cwd) = start.cwd.as_deref() {
        crate::platform::paths::expand_tilde(cwd)
            .to_string_lossy()
            .into_owned()
    } else {
        let project = project
            .ok_or_else(|| CliError::new("invalid_arguments", "请指定登记项目或工作目录"))?;
        db.list_workspace_paths_for_project(project)?
            .into_iter()
            .find(|p| std::path::Path::new(&p.canonical_path).is_dir())
            .map(|p| p.canonical_path)
            .ok_or_else(|| CliError::new("invalid_arguments", "该项目没有可用的登记目录"))?
    };
    let physical = crate::cli::authority::authorized_launch_directory(db, home, &access, &cwd)?;
    if let Some(project) = start.project_id.as_deref() {
        let belongs = db
            .list_workspace_paths_for_project(project)?
            .into_iter()
            .any(|p| {
                std::fs::canonicalize(&p.canonical_path).ok()
                    == std::fs::canonicalize(&physical).ok()
            });
        if !belongs {
            return Err(crate::cli::access::denied());
        }
    }
    Ok(physical)
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceOperation {
    Status,
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpgradeInstall {
    /// Absolute path of a local build directory under NoEndingReleases.
    pub package: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlCommand {
    Service {
        operation: ServiceOperation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance_id: Option<String>,
        #[serde(default)]
        offer_settings: bool,
    },
    Handoff {
        current_build: String,
        candidate_build: String,
        pid: u32,
        instance_id: String,
    },
    List {
        session: Option<String>,
    },
    Identity {
        claimed: Option<String>,
    },
    VerifyAgentSession {
        access: String,
    },
    VerifyTerminalIdentity {
        access: String,
    },
    RegisterCodexLaunch {
        registration: crate::external_session::trusted_launch::Registration,
    },
    CallExternalSession {
        call: crate::external_session::Call,
    },
    UpgradeInstall {
        package: String,
        #[serde(skip)]
        verified_session: Option<String>,
    },
    Schedule {
        operation: ScheduleCommand,
        // A caller cannot choose the target, even through raw session RPC.
        #[serde(skip)]
        verified_session: Option<String>,
    },
    Start(StartSession),
    SessionStartStatus {
        id: String,
    },
    Resume {
        session: String,
        #[serde(default)]
        target: SessionTarget,
    },
}
impl ControlCommand {
    fn requires_session(&self) -> bool {
        matches!(
            self,
            Self::UpgradeInstall { .. }
                | Self::Schedule { .. }
                | Self::Start(_)
                | Self::Resume { .. }
                | Self::List { .. }
                | Self::SessionStartStatus { .. }
                | Self::Identity { .. }
        )
    }

    pub(crate) fn is_write(&self) -> bool {
        if let Self::Schedule { operation, .. } = self {
            return operation.is_write();
        }
        !matches!(
            self,
            Self::List { .. }
                | Self::SessionStartStatus { .. }
                | Self::Service {
                    operation: ServiceOperation::Status,
                    ..
                }
                | Self::Identity { .. }
                | Self::VerifyAgentSession { .. }
                | Self::VerifyTerminalIdentity { .. }
                | Self::RegisterCodexLaunch { .. }
                | Self::CallExternalSession { .. }
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    session_access: Option<String>,
    command: ControlCommand,
    request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sender_terminal: Option<String>,
}

fn endpoint(home: &NoEndingHome) -> PathBuf {
    home.runtime_dir.join("desktop-control.json")
}
fn lease_path(home: &NoEndingHome) -> PathBuf {
    home.runtime_dir.join("desktop-control.lock")
}
/// The status path does not acquire workspace access or initialize the database.
/// Always talk to the owner of the live lease, never a stale connection file.
pub(crate) fn service_request(
    home: &NoEndingHome,
    command: ControlCommand,
    timeout: Duration,
) -> CliResult<Value> {
    debug_assert!(matches!(
        command,
        ControlCommand::Service { .. } | ControlCommand::Handoff { .. }
    ));
    if !crate::background::service::held(&lease_path(home))? {
        return Err(unavailable());
    }
    transport::request_with_timeout(
        &endpoint(home),
        serde_json::to_value(Request {
            command,
            sender_terminal: None,
            session_access: None,
            request_id: None,
        })?,
        timeout,
    )
}
pub(crate) fn external_connector_connection(
    home: &NoEndingHome,
) -> CliResult<transport::Connection> {
    transport::Connection::read(&endpoint(home)).map_err(|_| unavailable())
}
fn unavailable() -> CliError {
    CliError::new(
        "desktop_unavailable",
        "请打开同一工作区的 NoEnding，或执行 ne service start 启动后台。",
    )
}

/// The desktop owns side-effect receipts, so a lost CLI connection cannot cause
/// a second process launch or message submission on a retry.
pub(crate) fn request(
    home: &NoEndingHome,
    command: ControlCommand,
    request_id: Option<String>,
) -> CliResult<Value> {
    let sender_terminal = std::env::var(CALLER_TERMINAL_ENV)
        .ok()
        .filter(|s| !s.is_empty());
    if matches!(command, ControlCommand::Identity { .. }) && sender_terminal.is_none() {
        return Err(CliError::new(
            "terminal_context_missing",
            "当前命令未继承 NoEnding 终端上下文，请使用宿主提供的原生会话 ID 解析身份",
        ));
    }
    request_as(home, command, request_id, sender_terminal, &mut false)
}

pub(crate) fn external_request(
    home: &NoEndingHome,
    call: crate::external_session::Call,
    notice: &mut bool,
) -> CliResult<Value> {
    request_as(
        home,
        ControlCommand::CallExternalSession { call },
        None,
        None,
        notice,
    )
}

fn request_as(
    home: &NoEndingHome,
    command: ControlCommand,
    request_id: Option<String>,
    sender_terminal: Option<String>,
    notice: &mut bool,
) -> CliResult<Value> {
    let lease = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lease_path(home))
        .map_err(|_| unavailable())?;
    match crate::platform::file_lock::try_lock(&lease) {
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
        Ok(()) => return Err(unavailable()),
        Err(error) => return Err(error.into()),
    }
    transport::request_with_notice(
        &endpoint(home),
        serde_json::to_value(Request {
            session_access: if command.requires_session() {
                std::env::var(SESSION_ACCESS_ENV).ok()
            } else {
                None
            },
            command,
            request_id,
            sender_terminal,
        })?,
        Duration::from_secs(30),
        notice,
    )
}

/// A CLI invocation or one MCP connection inherits the credential once. Its
/// first verified binding fixes its session until the process reconnects.
pub(crate) struct AgentCaller {
    credentials: Option<(String, String)>,
    binding: std::sync::Mutex<CallerBinding>,
}

#[derive(Default)]
struct CallerBinding {
    session: Option<(String, u64)>,
    agent_id: Option<uuid::Uuid>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TerminalIdentity {
    pub session_id: Option<String>,
    pub identity_revision: u64,
    pub agent_id: Option<uuid::Uuid>,
    pub launch_agent_id: Option<uuid::Uuid>,
}

pub(crate) fn sender_unbound() -> CliError {
    CliError::new("sender_unbound", "来源终端尚未绑定会话")
}

impl AgentCaller {
    pub(crate) fn from_environment() -> Self {
        let credentials = std::env::var(CALLER_TERMINAL_ENV)
            .ok()
            .zip(std::env::var(SESSION_ACCESS_ENV).ok())
            .filter(|(terminal, access)| !terminal.is_empty() && !access.is_empty());
        Self {
            credentials,
            binding: Default::default(),
        }
    }

    pub(crate) fn has_credentials(&self) -> bool {
        self.credentials.is_some()
    }

    pub(crate) fn verify(&self, home: &NoEndingHome) -> CliResult<String> {
        let current = self
            .request_verification(home, |access| ControlCommand::VerifyAgentSession { access })?;
        let session = current["session_id"]
            .as_str()
            .ok_or_else(|| CliError::new("sender_unbound", "来源终端尚未绑定会话"))?;
        let revision = current["identity_revision"]
            .as_u64()
            .ok_or_else(|| CliError::new("protocol_mismatch", "桌面端未返回会话身份版本"))?;
        let agent_id = serde_json::from_value(current["agent_id"].clone())
            .map_err(|_| CliError::new("protocol_mismatch", "桌面端未返回有效的智能体档案身份"))?;
        self.bind(Some(session), revision, agent_id)?;
        Ok(session.to_owned())
    }

    fn request_verification(
        &self,
        home: &NoEndingHome,
        command: impl FnOnce(String) -> ControlCommand,
    ) -> CliResult<Value> {
        let (terminal, access) = self.credentials.as_ref().ok_or_else(|| {
            CliError::new(
                "session_access_required",
                "此操作需要 NoEnding 签发的会话凭证",
            )
        })?;
        request_as(
            home,
            command(access.clone()),
            None,
            Some(terminal.clone()),
            &mut false,
        )
    }

    fn bind(
        &self,
        session: Option<&str>,
        revision: u64,
        agent_id: Option<uuid::Uuid>,
    ) -> CliResult<()> {
        let mut binding = self
            .binding
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if binding
            .session
            .as_ref()
            .is_some_and(|(old_session, old_revision)| {
                Some(old_session.as_str()) != session || *old_revision != revision
            })
            || binding.agent_id.is_some_and(|old| agent_id != Some(old))
        {
            return Err(CliError::new(
                "sender_identity_changed",
                "终端已切换身份，请重连 NoEnding",
            ));
        }
        if let Some(session) = session {
            binding.session = Some((session.to_owned(), revision));
        }
        if agent_id.is_some() {
            binding.agent_id = agent_id;
        }
        Ok(())
    }
}

pub struct DesktopHost {
    terminal_rpc: Option<terminal_rpc::Host>,
    connection: transport::Connection,
    endpoint: PathBuf,
    stopped: Arc<AtomicBool>,
    _lease: File,
    _access: crate::workspace::home::HomeAccess,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    external_sessions: Option<Arc<crate::external_session::ExternalSessions>>,
}
impl DesktopHost {
    #[cfg(windows)]
    pub(crate) fn serves_home(&self, home: &NoEndingHome) -> bool {
        self.endpoint == endpoint(home) && !self.stopped.load(Ordering::Acquire)
    }

    pub fn start(
        home: &NoEndingHome,
        dispatch: impl Fn(ControlCommand, Option<String>) -> CliResult<Value> + Send + Sync + 'static,
    ) -> CliResult<Self> {
        Self::start_inner(home, None, dispatch, || {})
    }

    pub fn start_with_external_sessions(
        home: &NoEndingHome,
        db: Arc<crate::storage::Db>,
        dispatch: impl Fn(ControlCommand, Option<String>) -> CliResult<Value> + Send + Sync + 'static,
        on_mailbox_sent: impl Fn() + Send + 'static,
    ) -> CliResult<Self> {
        Self::start_inner(
            home,
            Some(Arc::new(crate::external_session::ExternalSessions::new(
                db,
                home.clone(),
            ))),
            dispatch,
            on_mailbox_sent,
        )
    }

    fn start_inner(
        home: &NoEndingHome,
        external_sessions: Option<Arc<crate::external_session::ExternalSessions>>,
        dispatch: impl Fn(ControlCommand, Option<String>) -> CliResult<Value> + Send + Sync + 'static,
        on_mailbox_sent: impl Fn() + Send + 'static,
    ) -> CliResult<Self> {
        let access = home.acquire_access()?;
        let lease = crate::platform::file_lock::exclusive(&lease_path(home)).map_err(|_| {
            CliError::new("desktop_already_running", "此数据目录已有桌面会话控制服务")
        })?;
        let dispatch = Arc::new(dispatch);
        let terminal_rpc = (|| -> CliResult<_> {
            // Use a separate writer so the desktop change watcher still observes
            // proxied CLI writes (including mail delivery) as external commits.
            let db = Arc::new(crate::storage::Db::open(&home.db_path)?);
            terminal_rpc::Host::start(home.clone(), db, dispatch.clone())
        })()
        .map_err(|error| eprintln!("[noending] restricted terminal tools unavailable: {error}"))
        .ok();
        let connection = transport::Connection::create(
            home.runtime_dir
                .join(format!("desktop-control-{}", crate::storage::new_id())),
        )?;
        let endpoint = endpoint(home);
        connection.publish(&endpoint)?;
        #[cfg(target_os = "macos")]
        if let Some(external) = &external_sessions {
            external.restore_native_desktops();
        }
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stop = stopped.clone();
        let worker_connection = connection.clone();
        let worker_home = home.clone();
        let worker_external = external_sessions.clone();
        let mut host = Self {
            terminal_rpc,
            connection,
            endpoint,
            stopped,
            _lease: lease,
            _access: access,
            worker: Mutex::default(),
            external_sessions,
        };
        *host.worker.get_mut().unwrap() = Some(
            std::thread::Builder::new()
                .name("desktop-session-control".into())
                .spawn(move || {
                    // Do not accept business writes into a still-reversible upgrade.
                    if crate::background::upgrade::database::trial() {
                        while !worker_stop.load(Ordering::Acquire)
                            && !crate::background::upgrade::database::accepting()
                        {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                    }
                    let mut last_external_cleanup = Instant::now();
                    while !worker_stop.load(Ordering::Acquire) {
                        // Do not let an accepted service exit race its final IPC reply.
                        let mut replies = None;
                        transport::serve_pending_with_notice(
                            &worker_connection,
                            |value, notice| {
                                if worker_stop.load(Ordering::Acquire) {
                                    return Err(unavailable());
                                }
                                let request: Request = serde_json::from_value(value)?;
                                if matches!(
                                    request.command,
                                    ControlCommand::Service { .. } | ControlCommand::Handoff { .. }
                                ) {
                                    if request.sender_terminal.is_some()
                                        || request.session_access.is_some()
                                    {
                                        return Err(crate::background::service::terminal_denied());
                                    }
                                    if !matches!(
                                        request.command,
                                        ControlCommand::Service {
                                            operation: ServiceOperation::Status,
                                            ..
                                        }
                                    ) {
                                        replies.get_or_insert_with(crate::background::hold_reply);
                                    }
                                }
                                // Authenticate on the desktop as well as at the tool entry.
                                // The terminal ID alone is never a session credential.
                                if request.command.requires_session() {
                                    let access = request.session_access.ok_or_else(|| {
                                        CliError::new(
                                            "session_access_required",
                                            "终端控制需要会话凭证",
                                        )
                                    })?;
                                    if let ControlCommand::Identity { claimed } = &request.command {
                                        if request.request_id.is_some() {
                                            return Err(CliError::new(
                                                "invalid_arguments",
                                                "查询操作不接受请求编号",
                                            ));
                                        }
                                        let value = dispatch(
                                            ControlCommand::VerifyTerminalIdentity { access },
                                            request.sender_terminal.clone(),
                                        )?;
                                        let verified: TerminalIdentity =
                                            serde_json::from_value(value)?;
                                        let db = crate::storage::Db::open(&worker_home.db_path)?;
                                        let details = terminal_identity_details(
                                            &db,
                                            &worker_home,
                                            &verified,
                                        )?;
                                        if claimed.as_ref().is_some_and(|claim| {
                                            details["session_id"].as_str() != Some(claim)
                                        }) {
                                            return Err(crate::cli::access::denied());
                                        }
                                        return Ok(details);
                                    }
                                    let identity = dispatch(
                                        ControlCommand::VerifyAgentSession { access },
                                        request.sender_terminal.clone(),
                                    )?;
                                    let session =
                                        identity["session_id"].as_str().ok_or_else(|| {
                                            CliError::new("sender_unbound", "会话尚未绑定")
                                        })?;
                                    let db = crate::storage::Db::open(&worker_home.db_path)?;
                                    return dispatch_verified(
                                        &worker_home,
                                        &db,
                                        session,
                                        request.command,
                                        request.request_id.as_deref(),
                                        |c| dispatch(c, request.sender_terminal),
                                    );
                                } else if request.request_id.is_some() {
                                    Err(CliError::new(
                                        "invalid_arguments",
                                        "查询操作不接受请求编号",
                                    ))
                                } else {
                                    match request.command {
                                        ControlCommand::RegisterCodexLaunch { registration } => {
                                            worker_external
                                                .as_ref()
                                                .ok_or_else(unavailable)?
                                                .register_launch(
                                                    &worker_connection.token,
                                                    registration,
                                                )
                                        }
                                        ControlCommand::CallExternalSession { call } => {
                                            worker_external.as_ref().ok_or_else(unavailable)?.call(
                                                &worker_home,
                                                &worker_connection.token,
                                                call,
                                                notice,
                                                &on_mailbox_sent,
                                                &|c| dispatch(c, None),
                                            )
                                        }
                                        command => dispatch(command, request.sender_terminal),
                                    }
                                }
                            },
                        );
                        drop(replies);
                        if let Some(external) = &worker_external {
                            #[cfg(target_os = "macos")]
                            external
                                .serve_native_desktops(&on_mailbox_sent, &|c| dispatch(c, None));
                            if last_external_cleanup.elapsed() >= Duration::from_secs(1) {
                                external.prune_disconnected();
                                last_external_cleanup = Instant::now();
                            }
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                })?,
        );
        Ok(host)
    }

    pub fn terminal_rpc_socket(&self) -> Option<&std::path::Path> {
        self.terminal_rpc.as_ref().map(terminal_rpc::Host::socket)
    }

    pub(crate) fn repair_plugin_transport(&self, tool: AgentTool) -> CliResult<()> {
        if let Ok(host) = crate::external_session::ExternalHost::for_tool(tool) {
            self.external_sessions
                .as_ref()
                .ok_or_else(unavailable)?
                .repair_plugin_transport(host)?;
        }
        Ok(())
    }

    pub fn codex_launch_status(
        &self,
    ) -> CliResult<crate::external_session::trusted_launch::LaunchStatus> {
        self.desktop_launch_status(AgentTool::Codex)
    }

    pub fn desktop_launch_status(
        &self,
        tool: AgentTool,
    ) -> CliResult<crate::external_session::trusted_launch::LaunchStatus> {
        let host = crate::external_session::ExternalHost::for_tool(tool)?;
        self.external_sessions
            .as_ref()
            .ok_or_else(unavailable)?
            .launch_status(host)
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn refresh_desktop_configs(&self) {
        if let Some(external) = &self.external_sessions {
            external.refresh_desktop_configs();
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn prepare_native_desktop(
        &self,
        host: crate::external_session::ExternalHost,
    ) -> CliResult<()> {
        self.external_sessions
            .as_ref()
            .ok_or_else(unavailable)?
            .prepare_native_desktop(host)
    }

    #[cfg(windows)]
    pub(crate) fn open_windows_desktop(
        &self,
        tool: AgentTool,
        confirmed: Option<crate::platform::connector_process::ProcessIdentity>,
    ) -> CliResult<crate::platform::windows_desktop::OpenResult> {
        self.external_sessions
            .as_ref()
            .ok_or_else(unavailable)?
            .open_windows_desktop(
                crate::external_session::ExternalHost::for_tool(tool)?,
                confirmed,
            )
    }

    pub fn issue_codex_launch_key(&self) -> CliResult<Option<String>> {
        self.issue_desktop_launch_key(AgentTool::Codex)
    }

    pub fn issue_desktop_launch_key(&self, tool: AgentTool) -> CliResult<Option<String>> {
        let host = crate::external_session::ExternalHost::for_tool(tool)?;
        self.external_sessions
            .as_ref()
            .ok_or_else(unavailable)?
            .issue_launch_key(host)
    }
}
impl DesktopHost {
    // Older builds did not take the early service lease. Detect them before
    // a newer desktop opens storage or attempts a layout upgrade.
    pub(crate) fn check_legacy_owner(home: &NoEndingHome) -> crate::error::Result<()> {
        let path = lease_path(home);
        if path.try_exists()? {
            let _probe = crate::platform::file_lock::exclusive(&path).map_err(|_| {
                crate::error::other("此数据目录已有其他版本的会话服务，请先完全退出该版本再启动。")
            })?;
        }
        Ok(())
    }

    // Tauri handles are captured by dispatch callbacks, so Drop alone cannot
    // unpublish the endpoint reliably when the application's event loop exits.
    pub(crate) fn shutdown(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.connection.deactivate();
        if let Some(rpc) = &self.terminal_rpc {
            rpc.shutdown();
        }
        if let Some(worker) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = worker.join();
        }
        #[cfg(target_os = "macos")]
        if let Some(external) = &self.external_sessions {
            external.detach_native_desktops();
        }
        if std::fs::read_to_string(&self.endpoint)
            .ok()
            .and_then(|s| serde_json::from_str::<transport::Connection>(&s).ok())
            .is_some_and(|value| value.token == self.connection.token)
        {
            let _ = std::fs::remove_file(&self.endpoint);
        }
        let _ = std::fs::remove_dir_all(&self.connection.directory);
    }
}

impl Drop for DesktopHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) fn sender_session(
    registry: &crate::terminal::TerminalRegistry,
    db: &crate::storage::Db,
    terminal: Option<&str>,
    claimed: Option<&str>,
) -> CliResult<Option<String>> {
    if let Some(terminal) = terminal {
        registry.bind_discovered(db);
        let current = registry
            .attach(terminal)
            .map_err(|_| {
                CliError::new(
                    "sender_unavailable",
                    "来源终端已关闭或不属于此 NoEnding Home",
                )
            })?
            .summary;
        if !current.live {
            return Err(CliError::new("sender_unavailable", "来源终端已退出"));
        }
        let session = current.session_id.ok_or_else(|| {
            CliError::new(
                "sender_unbound",
                "来源终端尚未绑定会话，请等待会话摄入后再发送",
            )
        })?;
        if claimed.is_some_and(|id| id != session) {
            return Err(CliError::new(
                "sender_identity_changed",
                "来源会话与当前终端绑定不一致",
            ));
        }
        Ok(Some(session))
    } else if let Some(session) = claimed {
        if db.get_session(session)?.is_none() {
            return Err(CliError::new("sender_not_found", "来源会话不存在"));
        }
        Ok(Some(session.into()))
    } else {
        Ok(None)
    }
}

pub(crate) fn dispatch_verified(
    home: &NoEndingHome,
    db: &crate::storage::Db,
    session: &str,
    mut command: ControlCommand,
    request_id: Option<&str>,
    run: impl FnOnce(ControlCommand) -> CliResult<Value>,
) -> CliResult<Value> {
    if matches!(
        command,
        ControlCommand::Service { .. } | ControlCommand::Handoff { .. }
    ) {
        // Lifecycle writes only use the local management endpoint. A session
        // RPC must never be able to smuggle one in as a terminal operation.
        return Err(crate::background::service::terminal_denied());
    }
    crate::packages::official::require_session(db, session)?;
    if !command.is_write() && request_id.is_some() {
        return Err(CliError::new("invalid_arguments", "查询操作不接受请求编号"));
    }
    if let ControlCommand::Identity { claimed } = &command {
        if let Some(claim) = claimed {
            crate::mailbox::require_session(session, claim)?;
        }
        return identity(db, session);
    }
    if let ControlCommand::UpgradeInstall {
        verified_session, ..
    } = &mut command
    {
        crate::schedules::api::require_active(&db.read(), session)?;
        *verified_session = Some(session.into());
        let id =
            request_id.ok_or_else(|| CliError::new("invalid_arguments", "升级请求需要请求编号"))?;
        let payload = serde_json::to_vec(&Command::SessionControl {
            command: command.clone(),
        })?;
        return receipts::execute_for(db, home, id, Some(session), &payload, || run(command));
    }
    if let ControlCommand::Schedule {
        verified_session,
        operation,
    } = &mut command
    {
        crate::schedules::api::require_active(&db.read(), session)?;
        *verified_session = Some(session.to_owned());
        if !operation.is_write() {
            return run(command);
        }
        let id =
            request_id.ok_or_else(|| CliError::new("invalid_arguments", "写入指令需要请求编号"))?;
        let payload = serde_json::to_vec(&Command::SessionControl {
            command: command.clone(),
        })?;
        return receipts::execute_for(db, home, id, Some(session), &payload, || run(command));
    }
    let scope = crate::cli::access::Access::load(db, home, session)?;
    let payload = serde_json::to_vec(&Command::SessionControl {
        command: command.clone(),
    })?;
    match &mut command {
        ControlCommand::SessionStartStatus { id } => {
            let receipt = match receipts::session_launch(db, home, id, session) {
                Err(e) if e.code == "request_running" => return Ok(json!({"binding":"pending"})),
                result => result?,
            };
            let data = match receipt {
                Some(Ok(data)) => data,
                Some(Err(_)) => return Ok(json!({"binding":"failed"})),
                None => return Ok(json!({"binding":"unknown"})),
            };
            if let Some(bound) = data["session_id"].as_str() {
                return Ok(json!({"binding":"bound","session_id":bound}));
            }
            if let (Some(native), Some(tool)) = (
                data["native_session_id"].as_str(),
                data["tool"].as_str().and_then(AgentTool::parse),
            ) {
                let bound = db.find_session_by_root_native_id(tool, native)?;
                return Ok(match bound {
                    Some(bound) if scope.base_session_access(&bound.id) => {
                        json!({"binding":"bound","session_id":bound.id})
                    }
                    Some(_) => json!({"binding":"failed"}),
                    None => json!({"binding":"pending"}),
                });
            }
            let Some(tid) = data["launch"]["terminal_id"].as_str() else {
                return Ok(json!({"binding":"unknown"}));
            };
            let list = run(ControlCommand::List { session: None })?;
            let item = list["items"]
                .as_array()
                .and_then(|items| items.iter().find(|v| v["terminal_id"] == tid));
            return Ok(match item {
                None => json!({"binding":"unavailable"}),
                Some(v) if v["live"] != true => json!({"binding":"ended"}),
                Some(v) if v["session_id"].is_string() => {
                    json!({"binding":"bound","session_id":v["session_id"]})
                }
                _ => json!({"binding":"pending"}),
            });
        }
        ControlCommand::List { session: target } => {
            if target
                .as_ref()
                .is_some_and(|id| !scope.base_session_access(id))
            {
                return Err(CliError::new("permission_denied", "该会话不在可见范围内"));
            }
            let mut result = run(command)?;
            if let Some(items) = result["items"].as_array_mut() {
                items.retain(|item| {
                    item["session_id"]
                        .as_str()
                        .is_some_and(|id| scope.base_session_access(id))
                });
            }
            return Ok(result);
        }
        ControlCommand::Start(start) => {
            start.validate()?;
            start.cwd = Some(resolve_start_directory(db, home, session, start)?);
            start.verified_sender = Some(session.to_owned());
        }
        ControlCommand::Resume { session, .. } => {
            crate::cli::authority::check_resume(db, home, &scope, session)?
        }
        _ => {
            return Err(CliError::new(
                "permission_denied",
                "受信会话不能调用内部控制命令",
            ))
        }
    }
    let id =
        request_id.ok_or_else(|| CliError::new("invalid_arguments", "启动会话需要请求编号"))?;
    receipts::execute_launch(db, home, id, session, &payload, || run(command))
}

// The first MCP handshake can beat Windows native discovery. Only retry
// pending identity checks, never a denied credential or a tool operation.
fn first_terminal_access<T>(
    deadline: Instant,
    mut verify: impl FnMut() -> CliResult<T>,
    mut bind: impl FnMut(),
) -> CliResult<T> {
    let mut result = verify();
    while matches!(&result, Err(e) if e.code == "sender_unbound") && Instant::now() < deadline {
        bind();
        result = verify();
        if matches!(&result, Err(e) if e.code == "sender_unbound") {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    result
}

/// The RPC host and the desktop use the same terminal credential and profile
/// checks. Discovery may change the binding, so verify again afterwards.
pub fn verify_terminal_identity(
    registry: &crate::terminal::TerminalRegistry,
    db: &crate::storage::Db,
    sender_terminal: Option<&str>,
    access: &str,
) -> CliResult<Value> {
    let terminal = sender_terminal
        .ok_or_else(|| CliError::new("session_access_required", "缺少会话凭证来源"))?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let initial = first_terminal_access(
        deadline,
        || registry.verify_session_access(terminal, access),
        || registry.bind_pending(db, Some(terminal)),
    )?;
    if !crate::packages::official::enabled(db, initial.tool) {
        return Err(crate::packages::official::disabled());
    }
    registry.bind_pending(db, Some(terminal));
    let mut current = registry.verify_session_access(terminal, access)?;
    // At cold start a full scan may still be ahead of Pi's first transcript.
    // Wait only for the original native ID, before accepting any operation,
    // and leave headroom for the five-second RPC handshake.
    if initial.session_id.is_none() && initial.pi_native_id.is_some() {
        loop {
            if initial.pi_native_id != current.pi_native_id
                || current.identity_revision
                    != initial
                        .identity_revision
                        .saturating_add(u64::from(current.session_id.is_some()))
            {
                return Err(CliError::new(
                    "identity_mismatch",
                    "等待绑定时终端会话已切换",
                ));
            }
            if current.session_id.is_some() || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            registry.bind_pending(db, Some(terminal));
            current = registry.verify_session_access(terminal, access)?;
        }
    }
    let agent_id = match current.session_id.as_deref() {
        Some(session) => {
            if db.get_session(session)?.is_some_and(|s| !s.is_archived()) {
                crate::agent::session_agent_id(db, session)?
            } else {
                None
            }
        }
        None => current.launch_agent_id,
    };
    Ok(serde_json::to_value(TerminalIdentity {
        session_id: current.session_id,
        identity_revision: current.identity_revision,
        agent_id,
        launch_agent_id: current.launch_agent_id,
    })?)
}

pub(crate) fn dispatch(
    app: &tauri::AppHandle,
    command: ControlCommand,
    sender_terminal: Option<&str>,
) -> CliResult<Value> {
    let registry = app.state::<crate::terminal::TerminalRegistry>();
    let state = app.state::<crate::commands::AppState>();
    match command {
        ControlCommand::UpgradeInstall {
            package,
            verified_session,
        } => {
            // Only dispatch_verified sets this non-serializable identity. External
            // connectors have a verified local session but no embedded terminal.
            let session = verified_session.ok_or_else(crate::cli::access::denied)?;
            if let Some(terminal) = sender_terminal {
                sender_session(&registry, &state.db, Some(terminal), Some(&session))?;
            }
            crate::background::upgrade::submit(app, &session, sender_terminal, &package)
        }
        ControlCommand::Schedule {
            verified_session,
            operation,
        } => {
            let session = verified_session
                .as_deref()
                .ok_or_else(crate::cli::access::denied)?;
            crate::schedules::api::dispatch(app, session, operation)
        }
        ControlCommand::Service {
            operation,
            instance_id,
            offer_settings,
        } => crate::background::service::on_command(
            app,
            operation,
            instance_id.as_deref(),
            sender_terminal.is_some(),
            offer_settings,
        ),
        ControlCommand::Handoff {
            current_build,
            candidate_build,
            pid,
            instance_id,
        } => crate::background::service::on_handoff(
            app,
            &current_build,
            &candidate_build,
            pid,
            &instance_id,
            sender_terminal.is_some(),
        ),
        ControlCommand::List { session } => {
            use crate::workspace::dispatch::automatic::{availability, models};
            let items = registry
                .list()
                .into_iter()
                .filter(|t| {
                    session
                        .as_ref()
                        .is_none_or(|s| t.session_id.as_ref() == Some(s))
                })
                .map(|t| {
                    let mut item = json!(t);
                    if t.live {
                        let key = t
                            .selected_model_key()
                            .or_else(|| {
                                t.turn_model()
                                    .map(|(m, p)| availability::key(t.agent, p, Some(m)))
                            })
                            .or_else(|| registry.launch_runtime(&t.terminal_id));
                        item["model"] = json!(key.as_deref().and_then(models::label));
                    }
                    item
                })
                .collect::<Vec<_>>();
            let mut result = json!({"items":items});
            // A targeted read is scoped by dispatch_verified. Do not probe
            // every session for list or startup-binding requests.
            if let Some(id) = session {
                if let Some(row) = state.db.get_session(&id)? {
                    result["dispatch_status"] =
                        json!(crate::workspace::dispatch::automatic::status::session(
                            &state.db, &registry, &row
                        ));
                }
            }
            Ok(result)
        }
        ControlCommand::Identity { claimed } => Ok(
            json!({"session_id":sender_session(&registry,&state.db,sender_terminal,claimed.as_deref())?}),
        ),
        ControlCommand::VerifyAgentSession { access } => {
            let terminal = sender_terminal
                .ok_or_else(|| CliError::new("session_access_required", "缺少会话凭证来源"))?;
            registry.bind_discovered(&state.db);
            let current = registry.verify_session_access(terminal, &access)?;
            let session = current
                .session_id
                .ok_or_else(|| CliError::new("sender_unbound", "来源终端尚未绑定会话"))?;
            let agent_id = crate::agent::session_agent_id(&state.db, &session)?;
            Ok(
                json!({"session_id":session,"identity_revision":current.identity_revision,"agent_id":agent_id}),
            )
        }
        ControlCommand::VerifyTerminalIdentity { access } => {
            verify_terminal_identity(&registry, &state.db, sender_terminal, &access)
        }
        ControlCommand::RegisterCodexLaunch { .. } | ControlCommand::CallExternalSession { .. } => {
            Err(CliError::new(
                "invalid_request",
                "外部会话请求须由桌面授权服务处理",
            ))
        }
        ControlCommand::Resume { session, target } => {
            let result = resume_target(app, &session, target, false)?;
            Ok(json!({"launch":result,"session_id":session}))
        }
        ControlCommand::SessionStartStatus { .. } => Err(crate::cli::access::denied()),
        ControlCommand::Start(options) => {
            let home = app.state::<NoEndingHome>();
            let mut options = options;
            if let Some(sender) = options.verified_sender.as_deref() {
                options.cwd = Some(resolve_start_directory(&state.db, &home, sender, &options)?);
            }
            options.validate()?;
            if options.target == SessionTarget::Terminal {
                return Ok(crate::launcher::external::start_with_binding(
                    app, &options,
                )?);
            }
            let result = crate::commands::launch_embedded_new_with_origin(
                app.clone(),
                app.state(),
                app.state(),
                options.tool,
                options.cwd,
                Some(options.message),
                options.runtime,
                false,
            )?;
            Ok(json!({"launch":result,"session_id":Value::Null,"binding":"pending"}))
        }
    }
}

#[test]
fn first_terminal_access_only_waits_for_a_pending_binding() {
    let deadline = Instant::now() + Duration::from_secs(3);
    for revoked in [false, true] {
        let mut checks = 0;
        let mut binds = 0;
        let result = first_terminal_access(
            deadline,
            || {
                checks += 1;
                if checks == 1 {
                    Err(sender_unbound())
                } else if revoked {
                    Err(CliError::new("session_access_denied", "revoked"))
                } else {
                    Ok("bound")
                }
            },
            || binds += 1,
        );
        assert_eq!((checks, binds), (2, 1));
        if revoked {
            assert_eq!(result.unwrap_err().code, "session_access_denied");
        } else {
            assert_eq!(result.unwrap(), "bound");
        }
    }
    for (until, error) in [
        (Instant::now(), sender_unbound()),
        (
            deadline,
            CliError::new("session_access_denied", "wrong credential"),
        ),
    ] {
        let expected = error.code.clone();
        let result = first_terminal_access::<()>(
            until,
            || Err(CliError::new(&expected, "")),
            || panic!("unexpected bind"),
        );
        assert_eq!(result.unwrap_err().code, error.code);
    }
}

fn identity(db: &crate::storage::Db, session: &str) -> CliResult<Value> {
    use rusqlite::OptionalExtension;
    let current = db
        .get_session(session)?
        .ok_or_else(crate::cli::access::denied)?;
    if current.is_archived() {
        return Err(crate::cli::access::denied());
    }
    let mut value = json!({"session_id":session});
    if let Some(project) = current.project_id {
        value["project_id"] = json!(project);
    }
    if let Some(agent) = crate::agent::session_agent_id(db, session)? {
        if !crate::agent::active_agent(&db.read(), agent)? {
            return Ok(value);
        }
        value["agent_id"] = json!(agent.to_string());
        let name:Option<String>=db.read().query_row("SELECT p.name FROM project_agents a JOIN projects p ON p.id=a.project_id WHERE a.agent_id=?",[agent.to_string()],|r|r.get(0)).optional()?;
        if let Some(name) = name {
            value["agent_name"] = json!(name);
        }
    }
    Ok(value)
}

fn resume_target(
    app: &tauri::AppHandle,
    session: &str,
    target: SessionTarget,
    user_initiated: bool,
) -> CliResult<crate::launcher::LaunchResult> {
    crate::launcher::external::require_not_started(session)?;
    match target {
        SessionTarget::Embedded => Ok(crate::commands::launch_embedded_resume_with_origin(
            app.clone(),
            app.state(),
            app.state(),
            None,
            session.into(),
            user_initiated,
        )?),
        SessionTarget::Terminal => Ok(
            crate::launcher::external::launch_external_resume_with_origin(
                app.clone(),
                session.into(),
                user_initiated,
            )?,
        ),
        SessionTarget::Desktop => {
            let state = app.state::<crate::commands::AppState>();
            let registry = app.state::<crate::terminal::TerminalRegistry>();
            let current = state
                .db
                .get_session(session)?
                .ok_or_else(crate::cli::access::denied)?;
            crate::launcher::availability::validate_resume_session(&current)?;
            registry.bind_discovered(&state.db);
            let _reservation = registry.reserve_resume(session)?;
            let route = crate::adapters::adapter_for(current.agent).desktop_resume_route(&current);
            let crate::adapters::ResumeRoute::Desktop(open) = route else {
                return Err(CliError::new(
                    "unsupported_target",
                    "该会话格式不支持桌面续接",
                ));
            };
            #[cfg(target_os = "macos")]
            crate::terminal::native_history::prepare_desktop(
                &app.state::<NoEndingHome>(),
                &current,
            )?;
            crate::platform::launcher::open_uri(&open.uri)?;
            Ok(crate::launcher::LaunchResult {
                launched_via: "desktop app".into(),
                command_line: open.uri,
                note: open.note,
                terminal_id: None,
            })
        }
    }
}

pub(crate) fn terminal_identity_details(
    db: &crate::storage::Db,
    home: &NoEndingHome,
    current: &TerminalIdentity,
) -> CliResult<Value> {
    if let Some(session) = current.session_id.as_deref() {
        return identity(db, session);
    }
    let agent = current
        .agent_id
        .or(current.launch_agent_id)
        .ok_or_else(sender_unbound)?;
    let project =
        crate::agent::verified_project(db, home, agent)?.ok_or_else(crate::cli::access::denied)?;
    Ok(
        json!({"session_id":Value::Null,"agent_id":agent,"agent_name":project.name,"project_id":project.id}),
    )
}

#[cfg(test)]
mod start_tests;
