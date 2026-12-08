//! Trusted Codex mailbox access. The connector holds its signing
//! key and an OS lock that the desktop checks before accepting its proof.
pub(crate) mod trusted_launch;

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

const PROOF_WINDOW_SECONDS: u64 = 30;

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
    host: AgentTool,
    key: SigningKey,
    state: Mutex<ConnectorState>,
}

#[derive(Default)]
struct ConnectorState {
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
    pub(crate) fn new(host: AgentTool) -> Self {
        Self {
            host,
            key: new_signing_key(),
            state: Default::default(),
        }
    }

    pub(crate) fn from_launch(host: AgentTool) -> Self {
        let connector = Self::new(host);
        let key = std::env::var(trusted_launch::LAUNCH_KEY_ENV)
            .ok()
            .and_then(|value| {
                base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, value)
                    .ok()
            })
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .map(|seed| SigningKey::from_bytes(&seed));
        connector
            .state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .launch_key = key;
        connector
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
        let directory = trusted_launch::connector_directory(home);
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
            epoch: epoch.to_owned(),
            connector_id: presence.id,
            connector_key: self.key.verifying_key().to_bytes(),
            launch_key: launch_key.verifying_key().to_bytes(),
            signature: Vec::new(),
        };
        registration.signature = launch_key.sign(&registration.signed_bytes()?).to_vec();
        crate::session_control::request(
            home,
            ControlCommand::RegisterCodexLaunch { registration },
            None,
        )
        .map_err(|error| {
            if error.code == "untrusted_codex_launch" {
                access_required()
            } else {
                error
            }
        })?;
        state.launch_key = None;
        Ok(())
    }

    pub(crate) fn host(&self) -> AgentTool {
        self.host
    }

    fn origin(&self, native_id: String) -> Origin {
        Origin {
            host: self.host,
            native_id,
        }
    }

    pub(crate) fn call(
        &self,
        home: &NoEndingHome,
        native_id: String,
        command: Command,
        request_id: Option<String>,
    ) -> CliResult<Value> {
        // A synchronous request under this lock keeps the signed sequence in
        // delivery order even if the MCP client dispatches tools concurrently.
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        crate::platform::cancellation::check()?;
        if state.trusted_presence.is_none() && state.launch_key.is_none() {
            return Err(access_required());
        }
        let desktop_epoch = crate::session_control::external_connector_connection(home)?.token;
        // Catalog discovery never reaches this path or consumes the launch key.
        self.register_launch(home, &desktop_epoch, &mut state)?;
        let connector_id = state
            .trusted_presence
            .as_ref()
            .ok_or_else(access_required)?
            .id;
        state.sequence = state.sequence.checked_add(1).ok_or_else(access_required)?;
        let payload = Payload {
            origin: self.origin(native_id),
            desktop_epoch,
            connector_id: None,
            trusted_connector_id: Some(connector_id),
            sequence: state.sequence,
            issued_at: chrono::Utc::now().timestamp(),
            command: serde_json::to_value(command)?,
            request_id,
        };
        let signature = self.key.sign(&payload.signed_bytes()?).to_vec();
        crate::session_control::request(
            home,
            ControlCommand::CallExternalSession {
                call: Call { payload, signature },
            },
            None,
        )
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
    home: NoEndingHome,
    proofs: Mutex<HashMap<Uuid, ConnectorProof>>,
}

fn access_required() -> CliError {
    CliError::new(
        "session_access_required",
        "请在 NoEnding 设置中启用 Codex 桌面会话授权，再从会话的「在桌面应用中继续」启动 ChatGPT",
    )
}

impl ExternalSessions {
    pub(crate) fn new(db: Arc<Db>, home: NoEndingHome) -> Self {
        Self {
            db,
            home,
            proofs: Default::default(),
        }
    }

    pub(super) fn launch_status(&self) -> CliResult<LaunchStatus> {
        let saved = LaunchAuthorization::load(&self.home)?;
        Ok(LaunchStatus {
            supported: cfg!(target_os = "macos"),
            enabled: saved.enabled,
            connected: saved.connected(&self.home),
            #[cfg(target_os = "macos")]
            restart_needed: saved.restart_needed(),
        })
    }

    pub(super) fn set_launch_enabled(&self, enabled: bool) -> CliResult<()> {
        let mut proofs = self.proofs.lock().unwrap_or_else(|err| err.into_inner());
        let mut saved = if enabled {
            LaunchAuthorization::load(&self.home)?
        } else {
            LaunchAuthorization::default()
        };
        saved.enabled = enabled;
        saved.save(&self.home)?;
        if !enabled {
            proofs.clear();
        }
        Ok(())
    }

    pub(super) fn issue_launch_key(&self) -> CliResult<Option<String>> {
        let _proofs = self.proofs.lock().unwrap_or_else(|err| err.into_inner());
        let mut saved = LaunchAuthorization::load(&self.home)?;
        saved.enabled.then(|| saved.issue(&self.home)).transpose()
    }

    #[cfg(target_os = "macos")]
    pub(super) fn discard_launch_key(&self, key: &str) -> CliResult<()> {
        let _proofs = self.proofs.lock().unwrap_or_else(|err| err.into_inner());
        LaunchAuthorization::load(&self.home)?.discard(&self.home, key)
    }

    pub(super) fn register_launch(
        &self,
        epoch: &str,
        registration: Registration,
    ) -> CliResult<Value> {
        let mut proofs = self.proofs.lock().unwrap_or_else(|err| err.into_inner());
        let mut saved = LaunchAuthorization::load(&self.home)?;
        if let Some(proof) = saved.register(&self.home, epoch, registration)? {
            proofs.insert(proof.connector_id, proof);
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
        if let Ok(mut saved) = LaunchAuthorization::load(&self.home) {
            let _ = saved.clear_disconnected(&self.home);
        }
    }

    fn authorize(&self, call: &Call, command: &Command) -> CliResult<Session> {
        use std::collections::hash_map::Entry;

        let id = call
            .payload
            .trusted_connector_id
            .ok_or_else(access_required)?;
        let mut proofs = self.proofs.lock().unwrap_or_else(|err| err.into_inner());
        let saved = LaunchAuthorization::load(&self.home)?;
        let proof = match proofs.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(
                saved
                    .restore_proof(&self.home, id)
                    .ok_or_else(access_required)?,
            ),
        };
        // Older trusted launches recorded only the connector's signing key and
        // lifetime lock. Preserve their send access without granting mailbox reads.
        if !saved.allows_proof(proof, matches!(command, Command::MailboxSend(_))) {
            return Err(access_required());
        }
        proof.verify_proof(call, Some(id), chrono::Utc::now().timestamp())?;
        let session = self.resolve(&call.payload.origin)?;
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
        on_mailbox_sent: impl FnOnce(),
    ) -> CliResult<Value> {
        if call.payload.desktop_epoch != epoch {
            return Err(CliError::new(
                "invalid_session_proof",
                "会话证明属于旧的桌面连接",
            ));
        }
        let command: Command = serde_json::from_value(call.payload.command.clone())?;
        let session = self.authorize(&call, &command)?.id;
        let db = &self.db;
        let request_id = || {
            call.payload
                .request_id
                .as_deref()
                .map(Some)
                .ok_or_else(|| CliError::new("invalid_arguments", "会话信箱写操作需要请求编号"))
        };
        match command {
            Command::SessionControl {
                command: ControlCommand::Identity { claimed: None },
            } => Ok(json!({"session_id":session})),
            Command::MailboxSend(input) => {
                mailbox::send_as(db, home, &session, input, request_id()?, on_mailbox_sent)
            }
            Command::MailboxMark(input) => {
                mailbox::mark_as(db, home, &session, input, request_id()?)
            }
            Command::MailboxList(input) => {
                mailbox::require_session(&session, &input.session)?;
                Ok(serde_json::to_value(db.mailbox_list(
                    &session,
                    &input.state,
                    input.cursor,
                    input.limit,
                )?)?)
            }
            Command::MailboxRead(input) => {
                mailbox::require_session(&session, &input.session)?;
                Ok(serde_json::to_value(
                    db.mailbox_read(&session, &input.message_id)?,
                )?)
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
            Command::Receipt { id } => receipts::show_for(home, &id, Some(&session)),
            _ => Err(CliError::new(
                "permission_denied",
                "外部会话凭证仅用于信箱及身份确认",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_binds_origin_command_and_receipt_and_is_single_use() {
        let connector = Connector::new(AgentTool::Codex);
        let directory = std::env::temp_dir();
        let presence = ConnectorPresence::new(&directory, file_lock::try_lock).unwrap();
        let payload = Payload {
            origin: connector.origin("test-thread".into()),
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
