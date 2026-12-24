//! External sessions. macOS verifies live transport peers on each call.
//! Windows verifies the registered app or a signed per-call pipe and live record.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) mod dsh_desktop;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) mod mcp_config;
#[cfg(target_os = "macos")]
pub(crate) mod native_desktop;
#[cfg(target_os = "macos")]
pub(crate) use native_desktop::external_cli::claude_loaded;
pub(crate) mod trusted_launch;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) mod turn;
#[cfg(windows)]
mod windows_peer;

use crate::{
    cli::{receipts, service::Command, CliError, CliResult},
    domain::{AgentTool, Session},
    mailbox,
    platform::file_lock,
    session_control::ControlCommand,
    storage::Db,
    workspace::home::NoEndingHome,
};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use trusted_launch::{LaunchAuthorization, LaunchStatus, Registration};
use uuid::Uuid;

// Only incompatible transport changes require a new protocol. Discover
// operations from the live catalog and identify builds by their digest.
pub(crate) const CONNECTOR_PROTOCOL: u32 = 2;
// Both shipped revisions understand the same discovery/read/write envelope.
// This does not authorize a process or exempt any call from scope checks.
pub(crate) fn supports_protocol(revision: u32) -> bool {
    matches!(revision, 1 | 2)
}
pub(crate) const MCP_SERVER: &str = "noending";
const PROOF_WINDOW_SECONDS: u64 = 30;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExternalHost {
    #[default]
    Codex,
    Dsh,
    ZCode,
    QoderCn,
    #[cfg(windows)]
    QoderWindows,
    Antigravity,
    WorkBuddy,
    #[cfg(target_os = "macos")]
    ClaudeCode,
}

impl ExternalHost {
    pub(crate) const ALL: &'static [Self] = &[
        Self::Codex,
        Self::Dsh,
        #[cfg(windows)]
        Self::QoderWindows,
    ];
    #[cfg(any(windows, target_os = "macos"))]
    const NATIVE: [Self; 6] = [
        Self::Codex,
        Self::Dsh,
        Self::ZCode,
        Self::QoderCn,
        Self::Antigravity,
        Self::WorkBuddy,
    ];

    // External Claude Code is terminal-only, never a desktop application.
    #[cfg(target_os = "macos")]
    fn native_endpoints() -> impl Iterator<Item = Self> {
        Self::NATIVE.into_iter().chain([Self::ClaudeCode])
    }

    pub(crate) fn for_tool(tool: AgentTool) -> CliResult<Self> {
        match tool {
            AgentTool::Codex => Ok(Self::Codex),
            AgentTool::Dsh => Ok(Self::Dsh),
            AgentTool::ZCode => Ok(Self::ZCode),
            #[cfg(not(windows))]
            AgentTool::Qoder => Ok(Self::QoderCn),
            #[cfg(windows)]
            AgentTool::Qoder => Ok(Self::QoderWindows),
            AgentTool::Antigravity => Ok(Self::Antigravity),
            AgentTool::WorkBuddy => Ok(Self::WorkBuddy),
            _ => Err(CliError::new("invalid_arguments", "未支持此 MCP 会话宿主")),
        }
    }

    pub(crate) fn tool(self) -> AgentTool {
        match self {
            Self::Codex => AgentTool::Codex,
            Self::Dsh => AgentTool::Dsh,
            Self::ZCode => AgentTool::ZCode,
            Self::QoderCn => AgentTool::Qoder,
            #[cfg(windows)]
            Self::QoderWindows => AgentTool::Qoder,
            Self::Antigravity => AgentTool::Antigravity,
            #[cfg(target_os = "macos")]
            Self::ClaudeCode => AgentTool::ClaudeCode,
            Self::WorkBuddy => AgentTool::WorkBuddy,
        }
    }

    pub(crate) fn metadata_key(self) -> &'static str {
        match self {
            Self::Codex => "threadId",
            Self::Dsh => "sessionId",
            Self::ZCode => "session_id",
            Self::QoderCn => "com.qoder/turnContext",
            #[cfg(windows)]
            Self::QoderWindows => "com.qoder/turnContext",
            Self::Antigravity => "antigravity.google/root_conversation_id",
            #[cfg(target_os = "macos")]
            Self::ClaudeCode => "claudecode/toolUseId",
            Self::WorkBuddy => "workbuddy.ai/conversationId",
        }
    }

    fn launch_env(self) -> Option<&'static str> {
        match self {
            Self::Codex => Some(trusted_launch::LAUNCH_KEY_ENV),
            Self::Dsh => Some("NOENDING_DSH_LAUNCH_KEY"),
            _ => None,
        }
    }

    fn storage_name(self) -> &'static str {
        match self {
            Self::Codex => "codex-desktop-mailbox",
            Self::Dsh => "dsh-desktop-session",
            Self::ZCode => "zcode-native-session",
            Self::QoderCn => "qoder-cn-native-session",
            #[cfg(windows)]
            Self::QoderWindows => "qoder-windows-desktop-mailbox",
            Self::Antigravity => "antigravity-native-session",
            #[cfg(target_os = "macos")]
            Self::ClaudeCode => "claude-code-terminal",
            Self::WorkBuddy => "workbuddy-native-session",
        }
    }

    fn is_codex(&self) -> bool {
        *self == Self::Codex
    }

    pub(crate) fn uses_native_launch(self) -> bool {
        cfg!(target_os = "macos")
            || !cfg!(windows)
                && matches!(
                    self,
                    Self::ZCode | Self::QoderCn | Self::Antigravity | Self::WorkBuddy
                )
    }

    pub(crate) fn connector_name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Dsh => "dsh",
            Self::ZCode => "zcode",
            Self::QoderCn => "qoder_cn",
            #[cfg(windows)]
            Self::QoderWindows => "qoder_windows",
            Self::Antigravity => "antigravity",
            #[cfg(target_os = "macos")]
            Self::ClaudeCode => "claude_code",
            Self::WorkBuddy => "workbuddy",
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn native_for_uri(tool: AgentTool, uri: &str) -> Option<Self> {
        let host = Self::for_tool(tool).ok()?;
        #[cfg(windows)]
        let host = match host {
            Self::QoderWindows if Self::QoderCn.accepts_native_uri(uri) => Self::QoderCn,
            Self::Codex | Self::QoderWindows => return None,
            _ => host,
        };
        host.accepts_native_uri(uri).then_some(host)
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn accepts_native_uri(self, uri: &str) -> bool {
        let scheme = match self {
            #[cfg(target_os = "macos")]
            Self::ClaudeCode => return false,

            Self::Codex => "codex",
            Self::Dsh => "dsh",
            Self::ZCode => "zcode",
            Self::QoderCn => "qoder-cn",
            #[cfg(windows)]
            Self::QoderWindows => "qoder",
            Self::Antigravity => "antigravity",
            Self::WorkBuddy => "workbuddy",
        };
        url::Url::parse(uri).is_ok_and(|destination| destination.scheme() == scheme)
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn owns_native_session(self, session: &Session) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            Self::ClaudeCode => session.agent == AgentTool::ClaudeCode,
            Self::Codex | Self::Dsh => session.agent == self.tool(),
            Self::ZCode => session.agent == AgentTool::ZCode,
            #[cfg(windows)]
            Self::QoderWindows => crate::platform::windows_desktop::qoder::owns_session(session),
            Self::QoderCn => {
                session.agent == AgentTool::Qoder
                    && std::path::Path::new(&session.source_path)
                        .components()
                        .any(|part| part.as_os_str() == ".qoder-cn")
            }
            Self::Antigravity => {
                session.agent == AgentTool::Antigravity
                    && (session.source_kind == "antigravity_ide_conversation"
                        || (session.source_kind == "antigravity_conversation"
                            && !session.source_path.contains("antigravity-cli")))
            }
            Self::WorkBuddy => {
                session.agent == AgentTool::WorkBuddy
                    && session.source_kind == "workbuddy_transcript"
            }
        }
    }

    pub(crate) fn access_required(self) -> CliError {
        CliError::new(
            "session_access_required",
            "未能核验当前会话的宿主或连接器身份。请从原会话重试。",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    host: AgentTool,
    native_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    origin: Origin,
    desktop_epoch: String,
    #[cfg(windows)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    windows_peer: Option<windows_peer::Evidence>,
    // Keep the v4 wire shape so an already running trusted connector can keep sending.
    connector_id: Option<Uuid>,
    trusted_connector_id: Option<Uuid>,
    sequence: u64,
    issued_at: i64,
    command: Value,
    request_id: Option<String>,
}

impl Payload {
    fn signed_bytes(&self) -> CliResult<Vec<u8>> {
        Ok(serde_json::to_vec(&("noending.external-session/v4", self))?)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    payload: Payload,
    signature: Vec<u8>,
}

pub(crate) struct Connector {
    host: ExternalHost,
    key: SigningKey,
    state: Mutex<ConnectorState>,
}

#[derive(Default)]
struct ConnectorState {
    #[cfg(windows)]
    peer: Option<crate::platform::windows_desktop::trust::Link>,
    #[cfg(windows)]
    verified_cli: std::sync::OnceLock<bool>,
    #[cfg(windows)]
    launch_image: Option<PathBuf>,
    trusted_presence: Option<ConnectorPresence>,
    launch_key: Option<SigningKey>,
    sequence: u64,
}

fn presence_path(directory: &Path, id: Uuid) -> PathBuf {
    directory.join(format!("external-mailbox-{id}.lock"))
}

struct ConnectorPresence {
    id: Uuid,
    path: PathBuf,
    lock: File,
}

impl ConnectorPresence {
    fn new(
        directory: &Path,
        acquire: impl FnOnce(&File) -> std::io::Result<()>,
    ) -> CliResult<Self> {
        let id = Uuid::new_v4();
        let path = presence_path(directory, id);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let presence = Self {
            id,
            lock: options.open(&path)?,
            path,
        };
        acquire(&presence.lock)?;
        Ok(presence)
    }
}

impl Drop for ConnectorPresence {
    fn drop(&mut self) {
        let _ = self.lock.unlock();
        let _ = fs::remove_file(&self.path);
    }
}

/// A separate handle to the same file. The kernel releases the exclusive
/// lock even when the connector crashes and cannot run its Drop handler.
struct PresenceProbe {
    file: File,
    path: PathBuf,
}

impl PresenceProbe {
    fn open(directory: &Path, id: Uuid) -> CliResult<Self> {
        let path = presence_path(directory, id);
        let open = || {
            if !fs::symlink_metadata(&path)?.is_file() {
                return Err(std::io::Error::from(ErrorKind::InvalidInput));
            }
            OpenOptions::new().read(true).write(true).open(&path)
        };
        let file = open().map_err(|_| access_required())?;
        let probe = Self { file, path };
        if !probe.is_live() {
            return Err(access_required());
        }
        Ok(probe)
    }

    fn is_live(&self) -> bool {
        match file_lock::try_lock(&self.file) {
            Err(error) => error.kind() == ErrorKind::WouldBlock,
            Ok(()) => {
                let _ = self.file.unlock();
                // This filename was created exclusively for this connector.
                let _ = fs::remove_file(&self.path);
                false
            }
        }
    }
}

fn new_signing_key() -> SigningKey {
    let mut seed = [0; 32];
    seed[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    seed[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    SigningKey::from_bytes(&seed)
}

impl Connector {
    fn new(host: ExternalHost) -> Self {
        Self {
            host,
            key: new_signing_key(),
            state: Default::default(),
        }
    }

    pub(crate) fn from_launch(host: ExternalHost) -> Self {
        let connector = Self::new(host);
        if host.uses_native_launch() {
            return connector;
        }
        // Inspect both pipe endpoints before Tokio starts its blocking read.
        // A synchronous pipe query can otherwise wait for the next MCP frame.
        #[cfg(windows)]
        {
            use crate::platform::windows_desktop;
            let mut state = connector.state.lock().unwrap_or_else(|e| e.into_inner());
            state.launch_image = windows_desktop::process_image(std::process::id());
            state.peer = windows_desktop::trust::Link::local();
        }
        let key = host
            .launch_env()
            .and_then(|name| std::env::var(name).ok())
            .and_then(|value| {
                base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, value)
                    .ok()
            })
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .map(|seed| SigningKey::from_bytes(&seed));
        #[cfg(windows)]
        let key = match host {
            ExternalHost::QoderWindows => {
                crate::platform::windows_desktop::parent_owns_stdio("Qoder.exe")
                    .then(|| connector.key.clone())
            }
            ExternalHost::Codex
                if key.is_none() && crate::platform::windows_desktop::store_owns_stdio() =>
            {
                Some(connector.key.clone())
            }
            _ => key,
        };
        connector
            .state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .launch_key = key;
        connector
    }

    #[cfg(windows)]
    fn registration_denied(&self, state: &ConnectorState) -> CliError {
        // Diagnose a moved image only after registration was refused. Already
        // registered connectors keep using their normal lifetime proofs.
        if self.host.is_codex() {
            let current = crate::platform::windows_desktop::process_image(std::process::id());
            if let (Some(start), Some(now)) = (&state.launch_image, current) {
                if *start != now {
                    let mut error = CliError::new(
                        "session_access_required",
                        "运行中的 NoEnding 连接器已移位，无法首次核验。请在 ChatGPT 的 MCP 设置中重新加载 noending，再回到原会话重试。",
                    );
                    error.details = Some(json!({"reason":"connector_image_moved"}));
                    return error;
                }
            }
        }
        self.host.access_required()
    }

    fn register_launch(
        &self,
        home: &NoEndingHome,
        epoch: &str,
        state: &mut ConnectorState,
    ) -> CliResult<()> {
        let Some(launch_key) = &state.launch_key else {
            return Ok(());
        };
        let directory = trusted_launch::connector_directory(home, self.host);
        if state.trusted_presence.is_none() {
            crate::cli::transport::private_dir(&directory)?;
            let presence = ConnectorPresence::new(
                &directory,
                crate::platform::connector_process::track_connector,
            )?;
            state.trusted_presence = Some(presence);
        }
        let presence = state.trusted_presence.as_ref().unwrap();
        let mut registration = Registration {
            host: self.host,
            epoch: epoch.to_owned(),
            connector_id: presence.id,
            connector_key: self.key.verifying_key().to_bytes(),
            launch_key: launch_key.verifying_key().to_bytes(),
            signature: Vec::new(),
        };
        registration.signature = launch_key.sign(&registration.signed_bytes()?).to_vec();
        #[cfg(windows)]
        let _registration_pipe =
            crate::platform::windows_desktop::registration_pipe(&registration.signed_bytes()?)?;
        crate::session_control::request(
            home,
            ControlCommand::RegisterCodexLaunch { registration },
            None,
        )
        .map_err(|error| {
            if error.code == "untrusted_codex_launch" || error.code == "untrusted_external_launch" {
                #[cfg(windows)]
                {
                    self.registration_denied(state)
                }
                #[cfg(not(windows))]
                {
                    self.host.access_required()
                }
            } else {
                error
            }
        })?;
        state.launch_key = None;
        Ok(())
    }

    pub(crate) fn host(&self) -> ExternalHost {
        self.host
    }

    fn origin(&self, native_id: String) -> Origin {
        Origin {
            host: self.host.tool(),
            native_id,
        }
    }

    pub(crate) fn call(
        &self,
        home: &NoEndingHome,
        native_id: String,
        #[cfg(any(windows, target_os = "macos"))] turn: Option<turn::Turn>,
        command: Command,
        request_id: Option<String>,
        notice: &mut bool,
    ) -> CliResult<Value> {
        // A synchronous request under this lock keeps the signed sequence in
        // delivery order even if the MCP client dispatches tools concurrently.
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        crate::platform::cancellation::check()?;
        if self.host.uses_native_launch() {
            #[cfg(target_os = "macos")]
            return native_desktop::call(
                home, self.host, native_id, turn, command, request_id, notice,
            );
            #[cfg(not(target_os = "macos"))]
            return Err(self.host.access_required());
        }
        if state.trusted_presence.is_none() && state.launch_key.is_none() {
            #[cfg(windows)]
            return windows_peer::call(
                self, &state, home, native_id, turn, command, request_id, notice,
            );
            #[cfg(not(windows))]
            return Err(self.host.access_required());
        }
        crate::background::service::ensure_for_connector(home, &command)?;
        let desktop_epoch = crate::session_control::external_connector_connection(home)?.token;
        // Catalog discovery never reaches this path or consumes the launch key.
        self.register_launch(home, &desktop_epoch, &mut state)?;
        let connector_id = state
            .trusted_presence
            .as_ref()
            .ok_or_else(|| self.host.access_required())?
            .id;
        state.sequence = state
            .sequence
            .checked_add(1)
            .ok_or_else(|| self.host.access_required())?;
        let payload = Payload {
            origin: self.origin(native_id),
            #[cfg(windows)]
            windows_peer: None,
            desktop_epoch,
            connector_id: None,
            trusted_connector_id: Some(connector_id),
            sequence: state.sequence,
            issued_at: chrono::Utc::now().timestamp(),
            command: serde_json::to_value(command)?,
            request_id,
        };
        let signature = self.key.sign(&payload.signed_bytes()?).to_vec();
        crate::session_control::external_request(home, Call { payload, signature }, notice)
    }
}

struct ConnectorProof {
    key: VerifyingKey,
    connector_id: Uuid,
    presence: PresenceProbe,
    last_sequence: u64,
}

impl ConnectorProof {
    fn verify_proof(&mut self, call: &Call, connector_id: Option<Uuid>, now: i64) -> CliResult<()> {
        if connector_id != Some(self.connector_id) {
            return Err(CliError::new("invalid_session_proof", "会话证明无效"));
        }
        if now.abs_diff(call.payload.issued_at) > PROOF_WINDOW_SECONDS {
            return Err(CliError::new(
                "invalid_session_proof",
                "会话证明已超出有效时间",
            ));
        }
        let invalid = |_| CliError::new("invalid_session_proof", "会话证明无效");
        let signature = Signature::from_slice(&call.signature).map_err(invalid)?;
        self.key
            .verify_strict(&call.payload.signed_bytes()?, &signature)
            .map_err(invalid)?;
        if call.payload.sequence <= self.last_sequence {
            return Err(CliError::new(
                "session_proof_replayed",
                "这份会话证明已使用",
            ));
        }
        self.last_sequence = call.payload.sequence;
        Ok(())
    }
}

pub(crate) struct ExternalSessions {
    db: Arc<Db>,
    #[cfg(windows)]
    peers: windows_peer::Peers,
    home: NoEndingHome,
    proofs: Mutex<HashMap<(ExternalHost, Uuid), ConnectorProof>>,
    hinted: Mutex<HashMap<(String, String), std::collections::HashSet<String>>>,
    #[cfg(target_os = "macos")]
    native_desktop: native_desktop::Desktop,
}

fn access_required() -> CliError {
    CliError::new(
        "session_access_required",
        "未能核验 Codex 桌面会话。请先启动 NoEnding，重新加载 noending，或从「在桌面应用中继续」启动 ChatGPT",
    )
}

impl ExternalSessions {
    pub(crate) fn new(db: Arc<Db>, home: NoEndingHome) -> Self {
        Self {
            db,
            home,
            proofs: Default::default(),
            #[cfg(windows)]
            peers: Default::default(),
            hinted: Default::default(),
            #[cfg(target_os = "macos")]
            native_desktop: Default::default(),
        }
    }

    pub(super) fn repair_plugin_transport(&self, host: ExternalHost) -> CliResult<()> {
        if !crate::packages::official::enabled(&self.db, host.tool()) {
            return Ok(());
        }
        // Do not provision a new desktop authorization during plugin repair.
        let managed = mcp_config::managed_profile(&self.home, host)
            || LaunchAuthorization::path(&self.home, host).is_file();
        #[cfg(target_os = "macos")]
        if native_desktop::external_cli::configured(host)
            || (managed && native_desktop::available(host))
        {
            self.prepare_native_desktop(host)?;
        }
        #[cfg(windows)]
        if managed {
            self.prepare_connector(host, &Default::default())?;
        }
        Ok(())
    }

    pub(super) fn launch_status(&self, host: ExternalHost) -> CliResult<LaunchStatus> {
        let mut saved = LaunchAuthorization::load(&self.home, host)?;
        saved.enabled &= crate::packages::official::enabled(&self.db, host.tool());
        if host.uses_native_launch() {
            #[cfg(target_os = "macos")]
            return Ok(LaunchStatus {
                supported: native_desktop::available(host),
                enabled: saved.enabled,
                connected: saved.enabled && self.native_desktop.connected(host),
            });
            #[cfg(not(target_os = "macos"))]
            return Ok(LaunchStatus {
                supported: false,
                enabled: false,
                connected: false,
            });
        }
        Ok(LaunchStatus {
            supported: {
                #[cfg(windows)]
                {
                    match host {
                        ExternalHost::Codex => {
                            !crate::platform::windows_desktop::app_paths().is_empty()
                        }
                        ExternalHost::QoderWindows => {
                            crate::platform::windows_desktop::qoder::app_path().is_some()
                                || crate::platform::windows_desktop::release::release(
                                    ExternalHost::QoderCn,
                                )
                                .is_some_and(|spec| spec.present())
                        }
                        _ => crate::platform::windows_desktop::release::release(host)
                            .is_some_and(|spec| spec.present()),
                    }
                }
                #[cfg(not(windows))]
                {
                    cfg!(target_os = "macos")
                }
            },
            enabled: saved.enabled,
            connected: saved.connected(&self.home) || {
                #[cfg(windows)]
                {
                    saved.enabled
                        && (self.peers.connected(host)
                            || host == ExternalHost::QoderWindows
                                && self.peers.connected(ExternalHost::QoderCn))
                }
                #[cfg(not(windows))]
                {
                    false
                }
            },
        })
    }

    #[cfg(windows)]
    pub(crate) fn open_windows_desktop(
        &self,
        host: ExternalHost,
        confirmed: Option<crate::platform::connector_process::ProcessIdentity>,
    ) -> CliResult<crate::platform::windows_desktop::OpenResult> {
        use crate::platform::windows_desktop::{self, OpenResult};
        let guard = self.proofs.lock().unwrap_or_else(|e| e.into_inner());
        let mut saved = LaunchAuthorization::load(&self.home, host)?;
        if !saved.enabled || !crate::packages::official::enabled(&self.db, host.tool()) {
            return Ok(OpenResult::Direct);
        }
        let paths = match host {
            ExternalHost::Codex => windows_desktop::app_paths(),
            ExternalHost::QoderWindows => windows_desktop::qoder::app_path().into_iter().collect(),
            _ => return Err(host.access_required()),
        };
        if paths.is_empty() {
            return Err(host.access_required());
        }
        let mut instances = windows_desktop::running_instances(&paths)?;
        // Opening a URI can briefly start a second Electron process which
        // forwards the request to the existing GUI and exits.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while instances.len() > 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
            instances = windows_desktop::running_instances(&paths)?;
        }
        let name = host.app_name();
        let restart = match instances.as_slice() {
            [] => None,
            [gui] if saved.windows_gui.as_ref() == Some(gui) => return Ok(OpenResult::Direct),
            [gui] if confirmed.as_ref() == Some(gui) => Some(gui),
            [gui] => return Ok(OpenResult::Prompt(gui.clone())),
            _ if confirmed.is_some() => {
                return Err(CliError::new(
                    "desktop_instance_changed",
                    "无法确认唯一的应用实例，请重新打开会话",
                ))
            }
            _ => return Ok(OpenResult::Direct),
        };
        self.prepare_connector(host, &Default::default())?;
        if let Some(gui) = restart {
            if host == ExternalHost::QoderWindows {
                windows_desktop::qoder::verify_installation(&paths[0])?;
            }
            let current = windows_desktop::running_instances(&paths)?;
            if !current.is_empty() && current.as_slice() != std::slice::from_ref(gui) {
                return Err(CliError::new(
                    "desktop_instance_changed",
                    "应用实例已更换，请重新打开会话",
                ));
            }
            // Allow connector callbacks and changes to the switch during shutdown.
            drop(guard);
            windows_desktop::quit_instance(gui, name)?;
            // Electron helpers can briefly outlive the browser process.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < deadline
                && !windows_desktop::running_instances(&paths)?.is_empty()
            {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            return self.open_windows_desktop(host, None);
        }
        saved.launch_windows(&paths, &self.home)?;
        Ok(OpenResult::Opened(format!(
            "已启动 {name}。请选择会话，首次使用信箱时会核验身份"
        )))
    }

    pub(super) fn issue_launch_key(&self, host: ExternalHost) -> CliResult<Option<String>> {
        if host.uses_native_launch() || !crate::packages::official::enabled(&self.db, host.tool()) {
            return Ok(None);
        }
        let _proofs = self.proofs.lock().unwrap_or_else(|err| err.into_inner());
        let mut saved = LaunchAuthorization::load(&self.home, host)?;
        saved.enabled.then(|| saved.issue(&self.home)).transpose()
    }

    pub(super) fn register_launch(
        &self,
        epoch: &str,
        registration: Registration,
    ) -> CliResult<Value> {
        let mut proofs = self.proofs.lock().unwrap_or_else(|err| err.into_inner());
        let host = registration.host;
        if host.uses_native_launch() {
            return Err(host.access_required());
        }
        let mut saved = LaunchAuthorization::load(&self.home, host)?;
        if let Some(proof) = saved.register(&self.home, epoch, registration)? {
            proofs.insert((host, proof.connector_id), proof);
        }
        Ok(json!({"status":"registered"}))
    }

    fn resolve(&self, origin: &Origin) -> CliResult<Session> {
        self.db
            .find_session_by_root_native_id(origin.host, &origin.native_id)?
            .ok_or_else(|| CliError::new("not_found", "当前原生会话尚未摄入此 NoEnding Home"))
    }

    pub(crate) fn prune_disconnected(&self) {
        let mut proofs = self.proofs.lock().unwrap_or_else(|err| err.into_inner());
        proofs.retain(|_, proof| proof.presence.is_live());
        for &host in ExternalHost::ALL {
            if host.uses_native_launch() {
                continue;
            }
            if let Ok(mut saved) = LaunchAuthorization::load(&self.home, host) {
                let _ = saved.clear_disconnected(&self.home);
            }
        }
    }

    fn authorize(&self, call: &Call) -> CliResult<Session> {
        use std::collections::hash_map::Entry;

        #[cfg(windows)]
        if let Some(evidence) = &call.payload.windows_peer {
            return self.peers.authorize(self, call, evidence);
        }
        let host = ExternalHost::for_tool(call.payload.origin.host)?;
        if host.uses_native_launch() {
            return Err(host.access_required());
        }
        let access_required = || host.access_required();
        let id = call
            .payload
            .trusted_connector_id
            .ok_or_else(access_required)?;
        let mut proofs = self.proofs.lock().unwrap_or_else(|err| err.into_inner());
        let saved = LaunchAuthorization::load(&self.home, host)?;
        let proof = match proofs.entry((host, id)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(
                saved
                    .restore_proof(&self.home, id)
                    .ok_or_else(access_required)?,
            ),
        };
        if !saved.allows_proof(proof) {
            return Err(access_required());
        }
        proof.verify_proof(call, Some(id), chrono::Utc::now().timestamp())?;
        let session = self.resolve(&call.payload.origin)?;
        #[cfg(windows)]
        if host == ExternalHost::QoderWindows
            && !crate::platform::windows_desktop::qoder::owns_session(&session)
        {
            return Err(host.access_required());
        }
        if saved.excluded_sessions.contains(&session.id) {
            return Err(access_required());
        }
        if session.is_archived() {
            return Err(CliError::new("permission_denied", "归档会话不能使用信箱"));
        }
        Ok(session)
    }

    pub(crate) fn call(
        &self,
        home: &NoEndingHome,
        epoch: &str,
        call: Call,
        notice: &mut bool,
        on_mailbox_sent: impl FnOnce(),
        control: &impl Fn(ControlCommand) -> CliResult<Value>,
    ) -> CliResult<Value> {
        if call.payload.desktop_epoch != epoch {
            return Err(CliError::new(
                "invalid_session_proof",
                "会话证明属于旧的桌面连接",
            ));
        }
        let session = self.authorize(&call)?.id;
        let command = crate::cli::service::connector_command(call.payload.command)?;
        self.dispatch_with_notice(
            home,
            session,
            command,
            call.payload.request_id.as_deref(),
            (
                format!("signed-{:?}", call.payload.trusted_connector_id),
                notice,
            ),
            on_mailbox_sent,
            control,
        )
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn prepare_native_desktop(&self, host: ExternalHost) -> CliResult<()> {
        self.native_desktop
            .prepare(&self.home, host, &Default::default())
    }

    #[cfg(windows)]
    pub(crate) fn prepare_native_desktop(&self, host: ExternalHost) -> CliResult<()> {
        if !crate::platform::windows_desktop::release::release(host)
            .is_some_and(|spec| spec.present())
        {
            return Err(CliError::new(
                "missing_signed_release",
                "未找到匹配的 Windows 应用和签名安装包，未配置桌面连接器。",
            ));
        }
        self.prepare_connector(host, &Default::default())
    }

    #[cfg(windows)]
    fn prepare_connector(
        &self,
        host: ExternalHost,
        batch: &std::sync::OnceLock<CliResult<PathBuf>>,
    ) -> CliResult<()> {
        if !LaunchAuthorization::load(&self.home, host)?.enabled {
            return Err(host.access_required());
        }
        let executable = batch
            .get_or_init(|| {
                crate::platform::windows_desktop::connector::install().map_err(CliError::from)
            })
            .as_ref()
            .map_err(Clone::clone)?;
        mcp_config::prepare_config(host, &self.home, executable)
    }

    #[cfg(windows)]
    pub(crate) fn refresh_desktop_configs(&self) {
        use crate::platform::{exec_resolver::resolve_executable, paths, windows_desktop};
        // Hash the release and pin its installation only once per refresh.
        let batch = Default::default();
        let mut complete = true;
        for host in ExternalHost::NATIVE
            .into_iter()
            .chain([ExternalHost::QoderWindows])
        {
            if !crate::packages::official::enabled(&self.db, host.tool()) {
                complete = false;
                continue;
            }
            let cli = match host {
                ExternalHost::Codex => {
                    resolve_executable("codex").is_some()
                        && paths::resolve_agent_data_dir(host.tool()).is_some_and(|p| p.is_dir())
                }
                ExternalHost::Antigravity => {
                    resolve_executable("agy").is_some()
                        && paths::resolve_antigravity_cli_dir().is_some_and(|p| p.is_dir())
                }
                _ => false,
            };
            let managed = match host {
                ExternalHost::Codex => {
                    !windows_desktop::app_paths().is_empty()
                        && paths::resolve_agent_data_dir(host.tool()).is_some_and(|p| p.is_dir())
                }
                ExternalHost::QoderWindows => {
                    windows_desktop::qoder::app_path().is_some()
                        && paths::resolve_home().is_some_and(|p| p.join(".qoder").is_dir())
                }
                _ => mcp_config::managed_profile(&self.home, host),
            };
            if cli || (managed && self.launch_status(host).is_ok_and(|s| s.supported)) {
                if let Err(error) = self.prepare_connector(host, &batch) {
                    complete = false;
                    eprintln!("[noending] {host:?} connector: {error}");
                }
            }
        }
        if let (true, Some(Ok(executable))) = (complete, batch.get()) {
            windows_desktop::connector::cleanup(executable);
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn refresh_desktop_configs(&self) {
        let mut complete = true;
        let batch = native_desktop::InstallBatch::default();
        for host in ExternalHost::native_endpoints() {
            if !crate::packages::official::enabled(&self.db, host.tool()) {
                complete = false;
                continue;
            }
            // System terminals and desktop applications share the tool’s managed MCP entry.
            let cli = native_desktop::external_cli::configured(host);
            if (cli
                || ((LaunchAuthorization::path(&self.home, host).is_file()
                    || native_desktop::managed_profile(&self.home, host))
                    && native_desktop::available(host)))
                && LaunchAuthorization::load(&self.home, host).is_ok_and(|status| status.enabled)
            {
                if let Err(error) = self.native_desktop.prepare(&self.home, host, &batch) {
                    complete = false;
                    eprintln!("[noending] {host:?} desktop connector: {error}");
                }
            } else if native_desktop::managed_profile(&self.home, host) {
                // A temporarily unavailable host may still need its old command.
                complete = false;
            }
        }
        if complete {
            batch.cleanup(&self.home);
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn restore_native_desktops(&self) {
        for host in ExternalHost::native_endpoints() {
            if let Err(error) = self.native_desktop.restore(&self.home, host) {
                eprintln!(
                    "[noending] Could not restore the {host:?} desktop authorization: {error:?}"
                );
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn detach_native_desktops(&self) {
        self.native_desktop.detach(&self.home);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn serve_native_desktops(
        &self,
        on_mailbox_sent: impl Fn(),
        control: &impl Fn(ControlCommand) -> CliResult<Value>,
    ) {
        for host in ExternalHost::native_endpoints() {
            self.native_desktop.serve_pending(
                &self.home,
                host,
                |native_id, command, request_id, source, notice| {
                    if let Some(cli) = &source {
                        cli.discover(&self.db, &native_id)?;
                    }
                    let session = self.resolve_native_session(host, native_id, source.is_some())?;
                    if let Some(cli) = source {
                        cli.confirm(&self.home, &self.db, &session)?;
                    }
                    self.dispatch_with_notice(
                        &self.home,
                        session.id,
                        command,
                        request_id.as_deref(),
                        notice,
                        &on_mailbox_sent,
                        control,
                    )
                },
            );
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn resolve_native_session(
        &self,
        host: ExternalHost,
        native_id: String,
        cli: bool,
    ) -> CliResult<Session> {
        let saved = LaunchAuthorization::load(&self.home, host)?;
        let denied = || host.access_required();
        if !saved.enabled || native_id.is_empty() || native_id.len() > 256 {
            return Err(denied());
        }
        let session = self.resolve(&Origin {
            host: host.tool(),
            native_id,
        })?;
        let owns = if cli && host == ExternalHost::Antigravity {
            session.agent == AgentTool::Antigravity
                && session.source_kind == "antigravity_cli_conversation"
        } else {
            host.owns_native_session(&session)
        };
        if !owns || session.is_archived() || saved.excluded_sessions.contains(&session.id) {
            return Err(denied());
        }
        Ok(session)
    }

    #[cfg(all(test, any(windows, target_os = "macos")))]
    fn dispatch(
        &self,
        home: &NoEndingHome,
        session: String,
        command: Command,
        request_id: Option<&str>,
        notice: &mut bool,
        on_mailbox_sent: impl FnOnce(),
        control: &impl Fn(ControlCommand) -> CliResult<Value>,
    ) -> CliResult<Value> {
        self.dispatch_with_notice(
            home,
            session,
            command,
            request_id,
            ("test".into(), notice),
            on_mailbox_sent,
            control,
        )
    }

    fn dispatch_with_notice(
        &self,
        home: &NoEndingHome,
        session: String,
        command: Command,
        request_id: Option<&str>,
        (connection, notice): (String, &mut bool),
        on_mailbox_sent: impl FnOnce(),
        control: &impl Fn(ControlCommand) -> CliResult<Value>,
    ) -> CliResult<Value> {
        crate::packages::official::require_session(&self.db, &session)?;
        // Resolve only after verifying the original host call. The decoded operation
        // goes through the very same permissions and receipt path as a direct call.
        let command = match command {
            Command::Mcp { request } => match request.resolve(
                request_id,
                &crate::cli::access::Access::load(&self.db, home, &session)?,
            )? {
                crate::mcp::Resolution::Catalog(data) => return Ok(data),
                crate::mcp::Resolution::Operation(command) => command,
            },
            other => other,
        };
        if let Command::SessionControl { command } = command {
            return crate::session_control::dispatch_verified(
                home, &self.db, &session, command, request_id, control,
            );
        }
        command.check_letter_id()?;
        // Notice selection uses the verified host's session, never the
        // session, agent or path named by the tool. Never decorate receipts,
        // status probes, identity checks or mailbox operations.
        let notify = matches!(
            &command,
            Command::TaskSpaceRead { .. }
                | Command::List { .. }
                | Command::Count { .. }
                | Command::Search { .. }
                | Command::Show { .. }
                | Command::Messages(_)
                | Command::AgentGet { .. }
                | Command::ResolveProject { .. }
                | Command::ResolveSession { .. }
        );
        let db = &self.db;
        let request_id = || {
            request_id.ok_or_else(|| CliError::new("invalid_arguments", "会话写操作需要请求编号"))
        };
        let result = match command {
            Command::MailboxSend(input) => mailbox::send_as(
                db,
                home,
                &session,
                input,
                Some(request_id()?),
                on_mailbox_sent,
            ),
            Command::MailboxReply(input) => mailbox::reply_as(
                db,
                home,
                &session,
                input,
                Some(request_id()?),
                on_mailbox_sent,
            ),
            Command::MailboxPeers => crate::remote::peers::routes(db, home, &session),
            Command::MailboxList(input) => {
                if let Some(claim) = input.session.as_deref() {
                    mailbox::require_session(&session, claim)?;
                }
                mailbox::list_headers(db, &session, input)
            }
            Command::MailboxRead(input) => {
                if let Some(claim) = input.session.as_deref() {
                    mailbox::require_session(&session, claim)?;
                }
                let opened = mailbox::read_with_context(db, home, &session, &input.message_id)?;
                on_mailbox_sent();
                Ok(opened)
            }
            Command::AgentSelf => {
                let agent = crate::agent::session_agent_id(db, &session)?.ok_or_else(|| {
                    CliError::new("permission_denied", "当前会话没有智能体档案身份")
                })?;
                let identity = crate::agent::agent_identity(db, home, agent)?.ok_or_else(|| {
                    CliError::new("permission_denied", "已授权的智能体档案不存在")
                })?;
                Ok(serde_json::to_value(identity)?)
            }
            Command::Receipt { id } => receipts::show_for(db, home, &id, &session),
            command if command.available_to_external_session() => {
                // Unlike the embedded RPC writer this connection shares the
                // desktop DB. Its own commits do not advance PRAGMA data_version.
                let task_changed = matches!(
                    &command,
                    Command::TaskSpaceWrite { .. }
                        | Command::IdeaCreate(_)
                        | Command::IdeaUpdate(_)
                        | Command::MailboxReceive {}
                );
                let service = crate::cli::service::Service::from_verified_host(
                    home,
                    db.clone(),
                    session.clone(),
                )?;
                let command = if command.is_write() {
                    Command::ExecuteOnce {
                        command: Box::new(command),
                        request_id: request_id()?.to_string(),
                    }
                } else {
                    command
                };
                let value = service.dispatch_with_control(command, control)?;
                if task_changed {
                    on_mailbox_sent();
                }
                Ok(value)
            }
            _ => Err(CliError::new("permission_denied", "外部会话不支持此操作")),
        };
        if notify && result.is_ok() && !crate::platform::cancellation::requested() {
            if let Ok(ids) = crate::terminal::notifications::hint_candidates(db, &session) {
                let mut notified = self.hinted.lock().unwrap();
                // A fresh connection has not received the previous process's hint.
                let key = (session, connection);
                if ids.is_empty() {
                    notified.remove(&key);
                } else {
                    if notified.len() >= 1024 && !notified.contains_key(&key) {
                        notified.clear();
                    }
                    let previous = notified.entry(key).or_default();
                    *notice = ids.iter().any(|id| !previous.contains(id));
                    *previous = ids;
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn moved_connector_explains_reload_without_granting_access() {
        let connector = Connector::new(ExternalHost::Codex);
        let current = crate::platform::windows_desktop::process_image(std::process::id()).unwrap();
        let mut state = ConnectorState {
            launch_image: Some(current.clone()),
            ..Default::default()
        };
        assert!(connector.registration_denied(&state).details.is_none());
        state.launch_image = Some(current.with_file_name("previous-ne.exe"));
        let error = connector.registration_denied(&state);
        assert_eq!(error.code, "session_access_required");
        assert_eq!(error.details.unwrap()["reason"], "connector_image_moved");
        state.launch_image = None;
        assert!(connector.registration_denied(&state).details.is_none());
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn external_agent_home(root: &Path) -> (NoEndingHome, Arc<Db>, String) {
        use crate::{agent, workspace::wiring::WorkspaceLayer};
        let home = NoEndingHome::new(root.join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Arc::new(Db::open(&home.db_path).unwrap());
        agent::prepare_preset_profiles(&db, &home, &WorkspaceLayer::new(&home)).unwrap();
        let agent_id = db.get_setting("agent.preset.mora.id").unwrap().unwrap();
        let cwd = agent::directory(&home).join(&agent_id);
        let archive = crate::workspace::path_identity(cwd.to_str().unwrap());
        for (native, path) in [("agent", Some(archive.as_str())), ("peer", None)] {
            db.upsert_logical_session_unchecked(
                AgentTool::Codex,
                native,
                None,
                path.and_then(|_| cwd.to_str()),
                path,
                None,
                None,
                None,
            )
            .unwrap();
        }
        (home, db, agent_id)
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn external_upgrade_binds_only_the_verified_local_session_and_replays_once() {
        let root = tempfile::tempdir().unwrap();
        let (home, db, _) = external_agent_home(&root.path().canonicalize().unwrap());
        let sessions = ExternalSessions::new(db.clone(), home.clone());
        let session = sessions
            .resolve_native_session(ExternalHost::Codex, "peer".into(), false)
            .unwrap()
            .id;
        let runs = std::cell::Cell::new(0);
        let call = |args: Value, receipt: Option<&str>| {
            let request = serde_json::from_value(json!({
                "connector_revision":CONNECTOR_PROTOCOL,
                "operation":{"kind":"write","name":"upgrade_install","arguments":args}
            }))
            .unwrap();
            sessions.dispatch(
                &home,
                session.clone(),
                Command::Mcp { request },
                receipt,
                &mut false,
                || unreachable!(),
                &|control| {
                    let ControlCommand::UpgradeInstall {
                        package,
                        verified_session,
                    } = control
                    else {
                        panic!("unexpected command")
                    };
                    runs.set(runs.get() + 1);
                    assert_eq!(verified_session.as_deref(), Some(session.as_str()));
                    Ok(json!({"status":"staged","package":package}))
                },
            )
        };
        let args = json!({"package":"/local/build"});
        assert!(call(
            json!({"package":"/local/build","verified_session":"someone-else"}),
            Some("spoof")
        )
        .is_err());
        assert!(call(args.clone(), None).is_err());
        assert_eq!(runs.get(), 0);
        let first = call(args.clone(), Some("upgrade")).unwrap();
        assert_eq!(first["status"], "staged");
        assert_eq!(call(args.clone(), Some("upgrade")).unwrap(), first);
        assert!(call(json!({"package":"/other"}), Some("upgrade")).is_err());
        db.write()
            .execute("UPDATE sessions SET archived_at='x' WHERE id=?", [&session])
            .unwrap();
        assert!(call(args, Some("archived")).is_err());
        assert_eq!(runs.get(), 1);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn mailbox_hint_only_accompanies_a_successful_verified_workspace_operation() {
        let root = tempfile::tempdir().unwrap();
        let (home, db, _) = external_agent_home(&root.path().canonicalize().unwrap());
        let sessions = ExternalSessions::new(db.clone(), home.clone());
        let registry = crate::terminal::TerminalRegistry::new(None);
        let agent_id = sessions
            .resolve_native_session(ExternalHost::Codex, "agent".into(), false)
            .unwrap()
            .id;
        let old = db.mailbox_send(&agent_id, None, "old").unwrap();
        db.mailbox_mark(&agent_id, &old.id, old.revision, true)
            .unwrap();
        db.set_setting("plugins.noending.codex", "disabled")
            .unwrap();
        let denied = sessions
            .dispatch(
                &home,
                agent_id.clone(),
                Command::TaskSpaceRead {
                    name: "task_list".into(),
                    args: json!({}),
                },
                None,
                &mut false,
                || unreachable!(),
                &|_| unreachable!(),
            )
            .unwrap_err();
        assert_eq!(denied.code, "plugin_disabled");
        db.set_setting("plugins.noending.codex", "enabled").unwrap();
        registry.initialize_mailboxes(&db).unwrap();
        let call = |name: &str, command| {
            let mut hint = false;
            let who = sessions
                .resolve_native_session(ExternalHost::Codex, name.into(), false)
                .unwrap()
                .id;
            let result = sessions.dispatch_with_notice(
                &home,
                who,
                command,
                None,
                ("test".into(), &mut hint),
                || unreachable!(),
                &|_| unreachable!(),
            );
            (result, hint)
        };
        assert!(
            !call(
                "agent",
                Command::TaskSpaceRead {
                    name: "task_list".into(),
                    args: json!({})
                }
            )
            .1
        );
        let first = db.mailbox_send(&agent_id, None, "private").unwrap();
        assert!(
            !call(
                "peer",
                Command::TaskSpaceRead {
                    name: "task_list".into(),
                    args: json!({})
                }
            )
            .1
        );
        assert!(
            !call(
                "agent",
                Command::SessionControl {
                    command: ControlCommand::Identity { claimed: None }
                }
            )
            .1
        );
        let (denied, shown) = call(
            "agent",
            Command::TaskSpaceRead {
                name: "task_get".into(),
                args: json!({"task_id":"not-found"}),
            },
        );
        assert!(denied.is_err() && !shown);
        let (ordinary, hint) = call(
            "agent",
            Command::TaskSpaceRead {
                name: "task_list".into(),
                args: json!({}),
            },
        );
        assert!(hint);
        assert!(!ordinary.unwrap().to_string().contains("private"));
        assert!(
            !call(
                "agent",
                Command::TaskSpaceRead {
                    name: "task_list".into(),
                    args: json!({})
                }
            )
            .1
        );
        db.mailbox_mark(&agent_id, &first.id, first.revision, true)
            .unwrap();
        db.mailbox_send(&agent_id, None, "second").unwrap();
        assert!(
            call(
                "agent",
                Command::TaskSpaceRead {
                    name: "task_list".into(),
                    args: json!({})
                }
            )
            .1
        );
        assert_eq!(db.mailbox_unread(&agent_id).unwrap(), 1);
        let receive = |id: &str| {
            sessions
                .dispatch(
                    &home,
                    agent_id.clone(),
                    Command::MailboxReceive {},
                    Some(id),
                    &mut false,
                    || {},
                    &|_| unreachable!(),
                )
                .unwrap()
        };
        let result = receive("ext-mail");
        assert_eq!(result["items"][0]["body"], "second");
        assert_eq!(result, receive("ext-mail"));
        assert_eq!(receive("next-mail")["items"], json!([]));
        assert_eq!(db.mailbox_unread(&agent_id).unwrap(), 0);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn external_discovery_rechecks_identity_before_returning_the_schema() {
        let root = tempfile::tempdir().unwrap();
        let (home, db, _) = external_agent_home(&root.path().canonicalize().unwrap());
        let sessions = ExternalSessions::new(db, home.clone());
        let lookup = |who: &str, revision: u32, name: &str| {
            let actor = sessions.resolve_native_session(ExternalHost::Codex, who.into(), false)?;
            let request = serde_json::from_value(
                json!({"connector_revision":revision,"operation":{"kind":"discover","name":name}}),
            )?;
            sessions.dispatch(
                &home,
                actor.id,
                Command::Mcp { request },
                None,
                &mut false,
                || {},
                &|_| unreachable!(),
            )
        };
        for revision in [super::CONNECTOR_PROTOCOL, 1] {
            for who in ["agent", "peer"] {
                assert_eq!(
                    lookup(who, revision, "task_create").unwrap()["tool"]["via"],
                    "workspace_write"
                );
            }
            assert_eq!(
                lookup("agent", revision, "agent_health").unwrap()["tool"]["via"],
                "workspace_read"
            );
            assert_eq!(
                lookup("peer", revision, "agent_health").unwrap_err().code,
                "permission_denied"
            );
            assert_eq!(
                lookup("peer", revision, "task_assign").unwrap_err().code,
                "permission_denied"
            );
        }
        assert_eq!(
            lookup("agent", 0, "task_create").unwrap_err().code,
            "connector_version_mismatch"
        );
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn desktop_identity_is_resolved_for_every_call_and_mailbox_claims_are_checked() {
        let root = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(root.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Arc::new(Db::open(&home.db_path).unwrap());
        let make = |tool, id| {
            db.upsert_logical_session_unchecked(tool, id, None, None, None, None, None, None)
                .unwrap()
                .0
        };
        let first = make(AgentTool::Codex, "shared");
        let other = make(AgentTool::Codex, "second");
        let dsh = make(AgentTool::Dsh, "shared");
        let sessions = ExternalSessions::new(db.clone(), home.clone());
        let notifications = std::cell::Cell::new(0);
        let call = |host, id: &str, command, request| {
            let session = sessions.resolve_native_session(host, id.into(), false)?;
            sessions.dispatch(
                &home,
                session.id,
                command,
                request,
                &mut false,
                || notifications.set(notifications.get() + 1),
                &|_| unreachable!(),
            )
        };
        let identity = |host, id| {
            call(
                host,
                id,
                Command::SessionControl {
                    command: ControlCommand::Identity { claimed: None },
                },
                None,
            )
        };
        let codex = ExternalHost::Codex;
        assert_eq!(identity(codex, "shared").unwrap()["session_id"], first);
        assert_eq!(identity(codex, "second").unwrap()["session_id"], other);
        assert_eq!(
            identity(ExternalHost::Dsh, "shared").unwrap()["session_id"],
            dsh
        );
        assert_eq!(
            identity(ExternalHost::Dsh, "second").unwrap_err().code,
            "not_found"
        );
        let list = |session: &str| {
            Command::MailboxList(serde_json::from_value(json!({"session":session})).unwrap())
        };
        assert_eq!(
            call(codex, "shared", list(&other), None).unwrap_err().code,
            "identity_mismatch"
        );
        let send = || {
            Command::MailboxSend(mailbox::Send {
                reply_required: true,
                to: other.clone(),
                message: "desktop delivery".into(),
            })
        };
        let result = call(codex, "shared", send(), Some("desktop-send")).unwrap();
        assert_eq!(
            call(codex, "shared", send(), Some("desktop-send")).unwrap(),
            result
        );
        assert_eq!(notifications.get(), 1);
        let items = call(codex, "second", list(&other), None).unwrap();
        assert_eq!(items["items"][0]["sender_session_id"], first);
        assert_eq!(items["items"][0]["id"], result["message_id"]);
        let reply = || {
            Command::MailboxReply(mailbox::Reply {
                reply_required: false,
                feedback: None,
                reply_to: result["message_id"].as_str().unwrap().into(),
                message: "desktop reply".into(),
            })
        };
        let answer = call(codex, "second", reply(), Some("desktop-reply")).unwrap();
        assert_eq!(answer["session"], first);
        assert_eq!(
            call(codex, "second", reply(), Some("desktop-reply")).unwrap(),
            answer
        );
        assert_eq!(notifications.get(), 2);
        assert_eq!(db.mailbox_unread(&first).unwrap(), 1);
        // Load a real legacy record, including a revoked individual session.
        let mut saved = LaunchAuthorization::load(&home, codex).unwrap();
        saved.enabled = false;
        saved.excluded_sessions.insert(first);
        saved.save(&home).unwrap();
        assert!(sessions.launch_status(codex).unwrap().enabled);
        assert_eq!(
            identity(codex, "shared").unwrap_err().code,
            "session_access_required"
        );
        assert_eq!(identity(codex, "second").unwrap()["session_id"], other);
        crate::lifecycle::archive_session(&db, &other).unwrap();
        assert_eq!(
            identity(codex, "second").unwrap_err().code,
            "session_access_required"
        );
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn native_tools_reject_unrelated_sources_with_the_same_id() {
        let root = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(root.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        for host in ExternalHost::NATIVE {
            let id = db
                .upsert_logical_session_unchecked(
                    host.tool(),
                    "common-id",
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap()
                .0;
            let mut row = db.get_session(&id).unwrap().unwrap();
            match host {
                ExternalHost::QoderCn => {
                    assert!(!host.owns_native_session(&row));
                    row.source_path = "/test/.qoder-cn/transcripts/sample".into();
                }
                ExternalHost::WorkBuddy => {
                    assert!(!host.owns_native_session(&row));
                    row.source_kind = "workbuddy_transcript".into();
                }
                ExternalHost::Antigravity => {
                    row.source_path = "/test/antigravity-cli/session".into();
                    row.source_kind = "antigravity_conversation".into();
                    assert!(!host.owns_native_session(&row));
                    row.source_path = "/test/desktop/session".into();
                }
                _ => {}
            }
            for candidate in ExternalHost::NATIVE {
                assert_eq!(candidate.owns_native_session(&row), candidate == host);
            }
        }
    }

    #[test]
    fn proof_binds_origin_command_and_receipt_and_is_single_use() {
        let connector = Connector::new(ExternalHost::Codex);
        let directory = std::env::temp_dir();
        let presence = ConnectorPresence::new(&directory, file_lock::try_lock).unwrap();
        let payload = Payload {
            origin: connector.origin("test-thread".into()),
            #[cfg(windows)]
            windows_peer: None,
            desktop_epoch: "desktop".into(),
            connector_id: Some(presence.id),
            trusted_connector_id: None,
            sequence: 1,
            issued_at: 100,
            command: json!({"action":"mailbox_send","message":"test"}),
            request_id: Some("retry-id".into()),
        };
        let mut grant = ConnectorProof {
            key: connector.key.verifying_key(),
            connector_id: presence.id,
            presence: PresenceProbe::open(&directory, presence.id).unwrap(),
            last_sequence: 0,
        };
        let call = Call {
            signature: connector
                .key
                .sign(&payload.signed_bytes().unwrap())
                .to_vec(),
            payload,
        };
        let mut different_origin = call.clone();
        different_origin.payload.origin.native_id = "other-thread".into();
        let mut different_command = call.clone();
        different_command.payload.command["message"] = json!("substituted");
        let mut different_receipt = call.clone();
        different_receipt.payload.request_id = Some("other-receipt".into());
        let mut different_sequence = call.clone();
        different_sequence.payload.sequence += 1;
        for modified in [
            different_origin,
            different_command,
            different_receipt,
            different_sequence,
        ] {
            assert_eq!(
                grant
                    .verify_proof(&modified, Some(presence.id), 100)
                    .unwrap_err()
                    .code,
                "invalid_session_proof"
            );
        }
        assert_eq!(
            grant
                .verify_proof(&call, Some(presence.id), 131)
                .unwrap_err()
                .code,
            "invalid_session_proof"
        );
        grant.verify_proof(&call, Some(presence.id), 100).unwrap();
        assert_eq!(
            grant
                .verify_proof(&call, Some(presence.id), 100)
                .unwrap_err()
                .code,
            "session_proof_replayed"
        );

        let mut later_call = call.clone();
        later_call.payload.sequence += 1;
        later_call.payload.issued_at += 48 * 60 * 60;
        later_call.signature = connector
            .key
            .sign(&later_call.payload.signed_bytes().unwrap())
            .to_vec();
        grant
            .verify_proof(&later_call, Some(presence.id), later_call.payload.issued_at)
            .unwrap();
        assert_eq!(
            grant
                .verify_proof(&call, Some(presence.id), 100)
                .unwrap_err()
                .code,
            "session_proof_replayed"
        );
    }
}
