//! Desktop-approved external session grants. The connector holds its signing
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
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use trusted_launch::{LaunchAuthorization, LaunchStatus, Registration};
use uuid::Uuid;

const PAIR_LIFETIME: Duration = Duration::from_secs(5 * 60);
const PROOF_WINDOW_SECONDS: u64 = 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    host: AgentTool,
    native_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    origin: Origin,
    connector_scope: bool,
    public_key: [u8; 32],
    connector_id: Uuid,
    after_sequence: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    origin: Origin,
    desktop_epoch: String,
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
    presence: Option<ConnectorPresence>,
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

    pub(crate) fn register_launch(&self, home: &NoEndingHome) -> CliResult<()> {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.launch_key.is_none() {
            return Ok(());
        }
        let epoch = crate::session_control::external_connector_connection(home)?.token;
        let directory = trusted_launch::connector_directory(home);
        crate::cli::transport::private_dir(&directory)?;
        if state.trusted_presence.is_none() {
            let presence = ConnectorPresence::new(
                &directory,
                crate::platform::connector_process::track_connector,
            )?;
            state.trusted_presence = Some(presence);
        }
        let launch_key = state.launch_key.as_ref().unwrap();
        let presence = state.trusted_presence.as_ref().unwrap();
        let mut registration = Registration {
            epoch,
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
        )?;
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

    pub(crate) fn pair(
        &self,
        home: &NoEndingHome,
        native_id: String,
        connector_scope: bool,
    ) -> CliResult<Value> {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        crate::platform::cancellation::check()?;
        let directory = crate::session_control::external_connector_connection(home)?.directory;
        let presence = match &state.presence {
            Some(presence) if presence.path.parent() == Some(directory.as_path()) => presence,
            _ => state
                .presence
                .insert(ConnectorPresence::new(&directory, file_lock::try_lock)?),
        };
        let connector_id = presence.id;
        crate::session_control::request(
            home,
            ControlCommand::PairExternalSession {
                pair: Pair {
                    origin: self.origin(native_id),
                    connector_scope,
                    public_key: self.key.verifying_key().to_bytes(),
                    connector_id,
                    after_sequence: state.sequence,
                },
            },
            None,
        )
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
        let desktop_epoch = crate::session_control::external_connector_connection(home)?.token;
        state.sequence = state.sequence.checked_add(1).ok_or_else(access_required)?;
        let payload = Payload {
            origin: self.origin(native_id),
            desktop_epoch,
            connector_id: state.presence.as_ref().map(|presence| presence.id),
            trusted_connector_id: state.trusted_presence.as_ref().map(|presence| presence.id),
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

struct Pending {
    session_id: String,
    agent_id: Option<Uuid>,
    origin: Origin,
    connector_scope: bool,
    proof: ConnectorProof,
    expires: Instant,
}

struct Grant {
    agent_id: Option<Uuid>,
    origin: Origin,
    proof: ConnectorProof,
}

struct SendGrant {
    host: AgentTool,
    proof: ConnectorProof,
    excluded_sessions: HashSet<String>,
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

#[derive(Default)]
struct Grants {
    pending: HashMap<Uuid, Pending>,
    active: HashMap<String, Grant>,
    sending: Option<SendGrant>,
    trusted_launch: HashMap<Uuid, ConnectorProof>,
    denied_trusted_sessions: HashSet<String>,
}

pub(crate) struct ExternalSessions {
    db: Arc<Db>,
    home: NoEndingHome,
    grants: Mutex<Grants>,
}

fn access_required() -> CliError {
    CliError::new(
        "session_access_required",
        "请使用 external_session_pair 为当前会话申请授权；只需发信时也可用 external_connector_pair 在 NoEnding 设置中申请连接器授权",
    )
}

impl ExternalSessions {
    pub(crate) fn new(db: Arc<Db>, home: NoEndingHome) -> Self {
        Self {
            db,
            home,
            grants: Default::default(),
        }
    }

    pub(super) fn launch_status(&self) -> CliResult<LaunchStatus> {
        let saved = LaunchAuthorization::load(&self.home)?;
        Ok(LaunchStatus {
            supported: cfg!(target_os = "macos"),
            enabled: saved.enabled,
            connected: saved.connected(&self.home),
        })
    }

    pub(super) fn set_launch_enabled(&self, enabled: bool) -> CliResult<()> {
        let mut grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        let mut saved = if enabled {
            LaunchAuthorization::load(&self.home)?
        } else {
            LaunchAuthorization::default()
        };
        saved.enabled = enabled;
        saved.save(&self.home)?;
        if !enabled {
            grants.trusted_launch.clear();
            grants.denied_trusted_sessions.clear();
        }
        Ok(())
    }

    pub(super) fn issue_launch_key(&self) -> CliResult<Option<String>> {
        let _grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        let mut saved = LaunchAuthorization::load(&self.home)?;
        saved.enabled.then(|| saved.issue(&self.home)).transpose()
    }

    #[cfg(target_os = "macos")]
    pub(super) fn discard_launch_key(&self, key: &str) -> CliResult<()> {
        let _grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        LaunchAuthorization::load(&self.home)?.discard(&self.home, key)
    }

    pub(super) fn register_launch(
        &self,
        epoch: &str,
        registration: Registration,
    ) -> CliResult<Value> {
        let mut grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        let mut saved = LaunchAuthorization::load(&self.home)?;
        if let Some(proof) = saved.register(&self.home, epoch, registration)? {
            grants.trusted_launch.insert(proof.connector_id, proof);
        }
        Ok(json!({"status":"registered"}))
    }

    fn trusted_proof<'a>(
        &self,
        grants: &'a mut Grants,
        saved: &LaunchAuthorization,
        id: Uuid,
    ) -> Option<&'a mut ConnectorProof> {
        use std::collections::hash_map::Entry;
        let proof = match grants.trusted_launch.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(saved.restore_proof(&self.home, id)?),
        };
        saved.allows_proof(proof).then_some(proof)
    }

    fn active_session_agent(&self, session: &Session) -> CliResult<Option<Uuid>> {
        if session.archived_at.is_some() {
            return Err(CliError::new(
                "permission_denied",
                "归档会话不能使用外部授权",
            ));
        }
        Ok(crate::agent::session_agent_id(&self.db, &session.id)?)
    }

    fn resolve(&self, origin: &Origin) -> CliResult<Session> {
        self.db
            .find_session_by_root_native_id(origin.host, &origin.native_id)?
            .ok_or_else(|| CliError::new("not_found", "当前原生会话尚未摄入此 NoEnding Home"))
    }

    pub(crate) fn begin(&self, directory: &Path, pair: Pair) -> CliResult<Value> {
        let session = self.resolve(&pair.origin)?;
        let agent_id = self.active_session_agent(&session)?;
        let key = VerifyingKey::from_bytes(&pair.public_key)
            .ok()
            .filter(|key| !key.is_weak())
            .ok_or_else(|| CliError::new("invalid_arguments", "连接器公钥无效"))?;
        let now = Instant::now();
        let mut grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        let matches_connector = |proof: &ConnectorProof| {
            proof.key == key && proof.connector_id == pair.connector_id && proof.presence.is_live()
        };
        let already_paired = if pair.connector_scope {
            grants.sending.as_ref().is_some_and(|grant| {
                grant.host == pair.origin.host && matches_connector(&grant.proof)
            })
        } else {
            grants.active.get(&session.id).is_some_and(|grant| {
                grant.origin == pair.origin
                    && grant.agent_id == agent_id
                    && matches_connector(&grant.proof)
            })
        };
        if already_paired {
            return Ok(json!({"status":"paired","session_id":session.id}));
        }
        grants
            .pending
            .retain(|_, pending| pending.expires > now && pending.proof.presence.is_live());
        let code = if let Some((code, _)) = grants.pending.iter().find(|(_, pending)| {
            pending.session_id == session.id
                && pending.agent_id == agent_id
                && pending.connector_scope == pair.connector_scope
                && pending.proof.key == key
                && pending.proof.connector_id == pair.connector_id
        }) {
            *code
        } else {
            if grants.pending.len() >= 128 {
                return Err(CliError::new(
                    "pairing_busy",
                    "待确认的配对过多，请稍后重试",
                ));
            }
            let code = Uuid::new_v4();
            grants.pending.insert(
                code,
                Pending {
                    session_id: session.id.clone(),
                    agent_id,
                    origin: pair.origin,
                    connector_scope: pair.connector_scope,
                    proof: ConnectorProof {
                        key,
                        connector_id: pair.connector_id,
                        presence: PresenceProbe::open(directory, pair.connector_id)?,
                        last_sequence: pair.after_sequence,
                    },
                    expires: now + PAIR_LIFETIME,
                },
            );
            code
        };
        Ok(json!({"status":"pending","session_id":session.id,"code":code.simple().to_string()}))
    }

    fn consume_pending(
        &self,
        grants: &mut Grants,
        session_id: Option<&str>,
        code: &str,
    ) -> CliResult<Pending> {
        let invalid = || CliError::new("invalid_pairing", "配对码已失效或与当前会话不匹配");
        let code = Uuid::parse_str(code.trim()).map_err(|_| invalid())?;
        let pending = grants.pending.get(&code).ok_or_else(invalid)?;
        if session_id.is_none() != pending.connector_scope
            || session_id.is_some_and(|session_id| pending.session_id != session_id)
            || pending.expires <= Instant::now()
            || !pending.proof.presence.is_live()
        {
            return Err(invalid());
        }
        let session = self.resolve(&pending.origin)?;
        if session.id != pending.session_id
            || self.active_session_agent(&session)? != pending.agent_id
        {
            return Err(invalid());
        }
        grants.pending.remove(&code).ok_or_else(invalid)
    }

    pub(crate) fn approve(&self, session_id: &str, code: &str) -> CliResult<()> {
        let mut grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        let pending = self.consume_pending(&mut grants, Some(session_id), code)?;
        grants.active.insert(
            pending.session_id,
            Grant {
                agent_id: pending.agent_id,
                origin: pending.origin,
                proof: pending.proof,
            },
        );
        grants
            .pending
            .retain(|_, other| other.session_id != session_id || other.connector_scope);
        Ok(())
    }

    pub(crate) fn approve_connector(&self, code: &str) -> CliResult<()> {
        let mut grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        let pending = self.consume_pending(&mut grants, None, code)?;
        grants.pending.retain(|_, other| !other.connector_scope);
        grants.sending = Some(SendGrant {
            host: pending.origin.host,
            proof: pending.proof,
            excluded_sessions: HashSet::new(),
        });
        Ok(())
    }

    pub(crate) fn revoke_connector(&self) {
        let mut grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        grants.sending = None;
        grants.pending.retain(|_, pending| !pending.connector_scope);
    }

    pub(crate) fn revoke(&self, session_id: &str) {
        let mut grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        grants.active.remove(session_id);
        if let Some(grant) = &mut grants.sending {
            grant.excluded_sessions.insert(session_id.to_owned());
        }
        if let Ok(mut saved) = LaunchAuthorization::load(&self.home) {
            if saved.enabled && saved.excluded_sessions.insert(session_id.to_owned()) {
                // Keep revocation fail-closed if persistence becomes unavailable.
                if saved.save(&self.home).is_err() {
                    grants.denied_trusted_sessions.insert(session_id.to_owned());
                }
            }
        }
        grants
            .pending
            .retain(|_, pending| pending.session_id != session_id);
    }

    pub(crate) fn prune_disconnected(&self) {
        let now = Instant::now();
        let mut grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        grants
            .pending
            .retain(|_, pending| pending.proof.presence.is_live() && pending.expires > now);
        grants
            .active
            .retain(|_, grant| grant.proof.presence.is_live());
        if grants
            .sending
            .as_ref()
            .is_some_and(|grant| !grant.proof.presence.is_live())
        {
            grants.sending = None;
        }
        grants
            .trusted_launch
            .retain(|_, proof| proof.presence.is_live());
        if let Ok(mut saved) = LaunchAuthorization::load(&self.home) {
            let _ = saved.clear_disconnected(&self.home);
        }
    }

    fn authorize(&self, call: &Call, command: &Command) -> CliResult<(String, Option<Uuid>)> {
        let session = self.resolve(&call.payload.origin)?;
        let agent_id = self.active_session_agent(&session)?;
        let mut grants = self.grants.lock().unwrap_or_else(|err| err.into_inner());
        let now = chrono::Utc::now().timestamp();
        if matches!(command, Command::MailboxSend(_)) {
            if let Some(id) = call.payload.trusted_connector_id {
                let saved = LaunchAuthorization::load(&self.home)?;
                let excluded = grants.denied_trusted_sessions.contains(&session.id)
                    || saved.excluded_sessions.contains(&session.id);
                if !excluded {
                    if let Some(proof) = self.trusted_proof(&mut grants, &saved, id) {
                        proof.verify_proof(call, Some(id), now)?;
                        return Ok((session.id, agent_id));
                    }
                }
            }
            if let Some(grant) = grants.sending.as_mut().filter(|grant| {
                Some(grant.proof.connector_id) == call.payload.connector_id
                    && grant.host == call.payload.origin.host
                    && !grant.excluded_sessions.contains(&session.id)
                    && grant.proof.presence.is_live()
            }) {
                grant
                    .proof
                    .verify_proof(call, call.payload.connector_id, now)?;
                return Ok((session.id, agent_id));
            }
        }
        let grant = grants
            .active
            .get_mut(&session.id)
            .ok_or_else(access_required)?;
        if !grant.proof.presence.is_live()
            || grant.origin != call.payload.origin
            || grant.agent_id != agent_id
        {
            return Err(access_required());
        }
        grant
            .proof
            .verify_proof(call, call.payload.connector_id, now)?;
        Ok((session.id, agent_id))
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
        let (session, agent) = self.authorize(&call, &command)?;
        let db = &self.db;
        let request_id = || {
            call.payload
                .request_id
                .as_deref()
                .map(Some)
                .ok_or_else(|| CliError::new("invalid_arguments", "会话信箱写操作需要请求编号"))
        };
        match command {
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
                let agent = agent.ok_or_else(|| {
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
