//! Home-scoped desktop control. Data-only CLI/MCP commands remain standalone.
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
        Arc,
    },
    time::{Duration, Instant},
};
use tauri::Manager;

pub(crate) const CALLER_TERMINAL_ENV: &str = "NOENDING_TERMINAL_ID";
pub(crate) const SESSION_ACCESS_ENV: &str = "NOENDING_SESSION_ACCESS";

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartSession {
    pub tool: String,
    pub cwd: Option<String>,
    pub message: Option<String>,
    pub runtime: Option<AgentRuntimeOverrides>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlCommand {
    List {
        session: Option<String>,
    },
    Identity {
        claimed: Option<String>,
    },
    VerifyAgentSession {
        access: String,
    },
    VerifyAgentProfile {
        access: String,
    },
    RegisterCodexLaunch {
        registration: crate::external_session::trusted_launch::Registration,
    },
    CallExternalSession {
        call: crate::external_session::Call,
    },
    Start(StartSession),
}
impl ControlCommand {
    pub(crate) fn is_write(&self) -> bool {
        !matches!(
            self,
            Self::List { .. }
                | Self::Identity { .. }
                | Self::VerifyAgentSession { .. }
                | Self::VerifyAgentProfile { .. }
                | Self::RegisterCodexLaunch { .. }
                | Self::CallExternalSession { .. }
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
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
pub(crate) fn external_connector_connection(
    home: &NoEndingHome,
) -> CliResult<transport::Connection> {
    transport::Connection::read(&endpoint(home)).map_err(|_| unavailable())
}
fn unavailable() -> CliError {
    CliError::new(
        "desktop_unavailable",
        "会话终端控制需要同一数据目录的 NoEnding 桌面应用正在运行；其他数据命令无需应用运行",
    )
}

/// The desktop owns side-effect receipts, so a lost CLI connection cannot cause
/// a second process launch or message submission on a retry.
pub(crate) fn request(
    home: &NoEndingHome,
    command: ControlCommand,
    request_id: Option<String>,
) -> CliResult<Value> {
    if let ControlCommand::Start(options) = &command {
        require_ordinary_launch(home, options.cwd.as_deref())?;
    }
    let sender_terminal = std::env::var(CALLER_TERMINAL_ENV)
        .ok()
        .filter(|s| !s.is_empty());
    if matches!(command, ControlCommand::Identity { .. }) && sender_terminal.is_none() {
        return Err(CliError::new(
            "terminal_context_missing",
            "当前命令未继承 NoEnding 终端上下文，请使用宿主提供的原生会话 ID 解析身份",
        ));
    }
    request_as(home, command, request_id, sender_terminal)
}

fn require_ordinary_launch(home: &NoEndingHome, cwd: Option<&str>) -> CliResult<()> {
    use crate::workspace::is_within;
    let cwd = cwd
        .map(std::path::Path::new)
        .unwrap_or(&home.default_workspace);
    let archives = crate::agent::directory(home);
    let under_archives = is_within(&cwd.to_string_lossy(), &archives.to_string_lossy())
        || std::fs::canonicalize(cwd)
            .ok()
            .zip(std::fs::canonicalize(&archives).ok())
            .is_some_and(|(cwd, archives)| {
                is_within(&cwd.to_string_lossy(), &archives.to_string_lossy())
            });
    if under_archives {
        return Err(CliError::new(
            "permission_denied",
            "智能体档案对话须由桌面用户启动",
        ));
    }
    Ok(())
}

fn request_as(
    home: &NoEndingHome,
    command: ControlCommand,
    request_id: Option<String>,
    sender_terminal: Option<String>,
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
    transport::request_with_timeout(
        &endpoint(home),
        serde_json::to_value(Request {
            command,
            request_id,
            sender_terminal,
        })?,
        Duration::from_secs(30),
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

#[derive(Serialize, Deserialize)]
pub(crate) struct ProfileAccess {
    pub agent_id: uuid::Uuid,
    pub session_id: Option<String>,
    pub identity_revision: u64,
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

    pub(crate) fn verify_profile(&self, home: &NoEndingHome) -> CliResult<uuid::Uuid> {
        let current = self
            .request_verification(home, |access| ControlCommand::VerifyAgentProfile { access })?;
        let profile: ProfileAccess = serde_json::from_value(current)
            .map_err(|_| CliError::new("protocol_mismatch", "桌面端未返回有效的智能体档案身份"))?;
        self.bind(
            profile.session_id.as_deref(),
            profile.identity_revision,
            Some(profile.agent_id),
        )?;
        Ok(profile.agent_id)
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
        request_as(home, command(access.clone()), None, Some(terminal.clone()))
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

pub(crate) fn resolve_profile_access(
    db: &crate::storage::Db,
    current: crate::terminal::VerifiedTerminalAccess,
) -> CliResult<ProfileAccess> {
    let agent_id = if let Some(session) = current.session_id.as_deref() {
        let bound = crate::agent::session_agent_id(db, session)?
            .ok_or_else(|| CliError::new("permission_denied", "当前对话不属于智能体档案"))?;
        if current
            .launch_agent_id
            .is_some_and(|launched| launched != bound)
        {
            return Err(CliError::new(
                "permission_denied",
                "当前对话与启动时的智能体档案不一致",
            ));
        }
        bound
    } else {
        current
            .launch_agent_id
            .ok_or_else(|| CliError::new("sender_unbound", "来源终端尚未绑定会话"))?
    };
    Ok(ProfileAccess {
        agent_id,
        session_id: current.session_id,
        identity_revision: current.identity_revision,
    })
}

pub struct DesktopHost {
    connection: transport::Connection,
    endpoint: PathBuf,
    stopped: Arc<AtomicBool>,
    _lease: File,
    _access: crate::workspace::home::HomeAccess,
    worker: Option<std::thread::JoinHandle<()>>,
    external_sessions: Option<Arc<crate::external_session::ExternalSessions>>,
}
impl DesktopHost {
    pub fn start(
        home: &NoEndingHome,
        dispatch: impl Fn(ControlCommand, Option<String>) -> CliResult<Value> + Send + 'static,
    ) -> CliResult<Self> {
        Self::start_inner(home, None, dispatch, || {})
    }

    pub fn start_with_external_sessions(
        home: &NoEndingHome,
        db: Arc<crate::storage::Db>,
        dispatch: impl Fn(ControlCommand, Option<String>) -> CliResult<Value> + Send + 'static,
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
        dispatch: impl Fn(ControlCommand, Option<String>) -> CliResult<Value> + Send + 'static,
        on_mailbox_sent: impl Fn() + Send + 'static,
    ) -> CliResult<Self> {
        let access = home.acquire_access()?;
        let lease = crate::platform::file_lock::exclusive(&lease_path(home)).map_err(|_| {
            CliError::new("desktop_already_running", "此数据目录已有桌面会话控制服务")
        })?;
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
            connection,
            endpoint,
            stopped,
            _lease: lease,
            _access: access,
            worker: None,
            external_sessions,
        };
        host.worker = Some(
            std::thread::Builder::new()
                .name("desktop-session-control".into())
                .spawn(move || {
                    let mut last_external_cleanup = Instant::now();
                    while !worker_stop.load(Ordering::Acquire) {
                        transport::serve_pending(&worker_connection, |value| {
                            if worker_stop.load(Ordering::Acquire) {
                                return Err(unavailable());
                            }
                            let request: Request = serde_json::from_value(value)?;
                            if request.command.is_write() {
                                let id = request.request_id.ok_or_else(|| {
                                    CliError::new("invalid_arguments", "会话写操作需要请求编号")
                                })?;
                                let command = Command::SessionControl {
                                    command: request.command.clone(),
                                };
                                let payload = if let Some(sender) = &request.sender_terminal {
                                    serde_json::to_vec(&(command, sender))?
                                } else {
                                    serde_json::to_vec(&command)?
                                };
                                receipts::execute(&worker_home, &id, &payload, || {
                                    dispatch(request.command, request.sender_terminal)
                                })
                            } else if request.request_id.is_some() {
                                Err(CliError::new("invalid_arguments", "查询操作不接受请求编号"))
                            } else {
                                match request.command {
                                    ControlCommand::RegisterCodexLaunch { registration } => {
                                        worker_external
                                            .as_ref()
                                            .ok_or_else(unavailable)?
                                            .register_launch(&worker_connection.token, registration)
                                    }
                                    ControlCommand::CallExternalSession { call } => {
                                        worker_external.as_ref().ok_or_else(unavailable)?.call(
                                            &worker_home,
                                            &worker_connection.token,
                                            call,
                                            &on_mailbox_sent,
                                        )
                                    }
                                    command => dispatch(command, request.sender_terminal),
                                }
                            }
                        });
                        if let Some(external) = &worker_external {
                            #[cfg(target_os = "macos")]
                            external.serve_native_desktops(&on_mailbox_sent);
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

    #[cfg(target_os = "macos")]
    pub(crate) fn open_native_desktop(
        &self,
        host: crate::external_session::ExternalHost,
        uri: &str,
    ) -> CliResult<Option<bool>> {
        self.external_sessions
            .as_ref()
            .ok_or_else(unavailable)?
            .open_native_desktop(host, uri)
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

    pub fn set_codex_launch_enabled(&self, enabled: bool) -> CliResult<()> {
        self.set_desktop_launch_enabled(AgentTool::Codex, enabled)
    }

    pub fn set_desktop_launch_enabled(&self, tool: AgentTool, enabled: bool) -> CliResult<()> {
        let host = crate::external_session::ExternalHost::for_tool(tool)?;
        self.external_sessions
            .as_ref()
            .ok_or_else(unavailable)?
            .set_launch_enabled(host, enabled)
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

    #[cfg(target_os = "macos")]
    pub(crate) fn discard_desktop_launch_key(&self, tool: AgentTool, key: &str) -> CliResult<()> {
        let host = crate::external_session::ExternalHost::for_tool(tool)?;
        self.external_sessions
            .as_ref()
            .ok_or_else(unavailable)?
            .discard_launch_key(host, key)
    }
}
impl Drop for DesktopHost {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.connection.deactivate();
        if let Some(worker) = self.worker.take() {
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

pub(crate) fn dispatch(
    app: &tauri::AppHandle,
    command: ControlCommand,
    sender_terminal: Option<&str>,
) -> CliResult<Value> {
    let registry = app.state::<crate::terminal::TerminalRegistry>();
    let state = app.state::<crate::commands::AppState>();
    match command {
        ControlCommand::List { session } => Ok(
            json!({"items":registry.list().into_iter().filter(|t|session.as_ref().is_none_or(|s|t.session_id.as_ref()==Some(s))).collect::<Vec<_>>()}),
        ),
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
        ControlCommand::VerifyAgentProfile { access } => {
            let terminal = sender_terminal
                .ok_or_else(|| CliError::new("session_access_required", "缺少会话凭证来源"))?;
            let mut current = registry.verify_session_access(terminal, &access)?;
            if current.session_id.is_none() && current.launch_agent_id.is_none() {
                registry.bind_discovered(&state.db);
                current = registry.verify_session_access(terminal, &access)?;
            }
            Ok(serde_json::to_value(resolve_profile_access(
                &state.db, current,
            )?)?)
        }
        ControlCommand::RegisterCodexLaunch { .. } | ControlCommand::CallExternalSession { .. } => {
            Err(CliError::new(
                "invalid_request",
                "外部会话请求须由桌面授权服务处理",
            ))
        }
        ControlCommand::Start(options) => {
            let home = app.state::<NoEndingHome>();
            require_ordinary_launch(&home, options.cwd.as_deref())?;
            if let Some(cwd) = &options.cwd {
                if !std::path::Path::new(cwd).is_absolute() || !std::path::Path::new(cwd).is_dir() {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "cwd 必须是已存在的绝对目录",
                    ));
                }
            }
            let message = options.message.filter(|s| !s.trim().is_empty());
            let result = crate::commands::launch_embedded_new(
                app.clone(),
                state,
                registry,
                options.tool,
                options.cwd,
                message,
                options.runtime,
            )?;
            Ok(json!({"launch":result,"session_id":Value::Null,"binding":"pending"}))
        }
    }
}
