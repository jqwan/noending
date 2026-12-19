//! Each request is bound to a single-use pipe owned by the bundled connector.
//! A caller-provided PID, MCP metadata or a signature alone cannot authorize it.
use super::*;
use crate::platform::{
    paths,
    windows_desktop::{
        self,
        trust::{self, Link},
    },
};
use turn::Turn;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Evidence {
    host: ExternalHost,
    key: [u8; 32],
    turn: Option<Turn>,
}

pub(super) fn call(
    connector: &Connector,
    state: &ConnectorState,
    home: &NoEndingHome,
    native_id: String,
    turn: Option<Turn>,
    command: Command,
    request_id: Option<String>,
    notice: &mut bool,
) -> CliResult<Value> {
    let host = connector.host;
    let denied = || host.access_required();
    let link = state.peer.as_ref().ok_or_else(denied)?;
    if !link.live() {
        return Err(denied());
    }
    if link.desktop(host).is_none() {
        if !*state
            .verified_cli
            .get_or_init(|| trust::cli_image(host, &link.image))
        {
            return Err(denied());
        }
        if turn.is_none() {
            return Err(turn::missing_turn(host));
        }
    }
    crate::background::service::ensure_for_connector(home, &command)?;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let payload = Payload {
        origin: connector.origin(native_id),
        desktop_epoch: crate::session_control::external_connector_connection(home)?.token,
        connector_id: Some(Uuid::new_v4()),
        trusted_connector_id: None,
        windows_peer: Some(Evidence {
            host,
            key: connector.key.verifying_key().to_bytes(),
            turn,
        }),
        issued_at: chrono::Utc::now().timestamp(),
        sequence: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        command: serde_json::to_value(command)?,
        request_id,
    };
    let bytes = payload.signed_bytes()?;
    let signature = connector.key.sign(&bytes).to_vec();
    let _pipe = windows_desktop::registration_pipe(&bytes)?;
    crate::session_control::external_request(home, Call { payload, signature }, notice)
}

#[derive(Default)]
pub(super) struct Peers(Mutex<HashMap<[u8; 32], Peer>>);

struct Peer {
    host: ExternalHost,
    link: Link,
    desktop: Option<trust::Desktop>,
    sequence: u64,
}

impl Peers {
    pub(super) fn connected(&self, host: ExternalHost) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|p| {
                p.host == host
                    && p.desktop.is_some()
                    && (p.link.desktop(host) == p.desktop
                        || (host == ExternalHost::Dsh && p.link.worker.is_live()))
            })
    }

    pub(super) fn authorize(
        &self,
        sessions: &ExternalSessions,
        call: &Call,
        e: &Evidence,
    ) -> CliResult<Session> {
        let host = e.host;
        let denied = || host.access_required();
        let p = &call.payload;
        if p.origin.host != host.tool()
            || p.connector_id.is_none()
            || p.trusted_connector_id.is_some()
            || p.issued_at.abs_diff(chrono::Utc::now().timestamp()) > PROOF_WINDOW_SECONDS
            || !LaunchAuthorization::load(&sessions.home, host)?.enabled
        {
            return Err(denied());
        }
        let bytes = p.signed_bytes()?;
        let sig = Signature::from_slice(&call.signature).map_err(|_| denied())?;
        VerifyingKey::from_bytes(&e.key)
            .and_then(|k| k.verify_strict(&bytes, &sig))
            .map_err(|_| denied())?;
        let (_pipe, link) = Link::attest(&bytes).ok_or_else(denied)?;
        let desktop = link.desktop(host);
        // Cordis creates one connector per invocation. The release belongs
        // to the live worker, while transport and replay checks stay per call.
        let known = self
            .0
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .values()
            .any(|peer| {
                peer.host == host
                    && peer.desktop == desktop
                    && (peer.link == link
                        || (desktop.is_some()
                            && peer.link.worker == link.worker
                            && peer.link.image == link.image))
            });
        if !known {
            if let Some(ref app) = desktop {
                windows_desktop::release::release(host)
                    .and_then(|spec| spec.verify(app))
                    .ok_or_else(denied)?;
            } else if !trust::cli_image(host, &link.image) {
                return Err(denied());
            }
        }
        if !link.live() {
            return Err(denied());
        }
        {
            let mut peers = self.0.lock().unwrap_or_else(|err| err.into_inner());
            peers.retain(|_, peer| {
                peer.link.live()
                    || (peer.host == ExternalHost::Dsh
                        && peer.link.worker.is_live()
                        && peer.link.worker != link.worker)
            });
            if let Some(prior) = peers.get(&e.key) {
                if prior.host != host
                    || prior.link != link
                    || prior.desktop != desktop
                    || prior.sequence >= p.sequence
                {
                    return Err(denied());
                }
            }
            peers.insert(
                e.key,
                Peer {
                    host,
                    link: link.clone(),
                    desktop: desktop.clone(),
                    sequence: p.sequence,
                },
            );
        }
        if let Some(app) = desktop {
            if link.desktop(host).as_ref() != Some(&app) {
                return Err(denied());
            }
            return sessions.resolve_native_session(host, p.origin.native_id.clone(), false);
        }
        let turn = e.turn.as_ref().ok_or_else(|| turn::missing_turn(host))?;
        let id = &p.origin.native_id;
        let path = record(host, turn, id).ok_or_else(denied)?;
        let db = &sessions.db;
        if !db
            .list_ingest_sources()?
            .iter()
            .filter(|s| s.agent == host.tool())
            .flat_map(crate::adapters::source_discovery_roots)
            .any(|p| p.canonicalize().is_ok_and(|root| path.starts_with(root)))
        {
            return Err(denied());
        }
        let active = || {
            let file = trust::live_record(&path, &link.worker).ok_or_else(denied)?;
            match turn {
                Turn::Codex(proof) => turn::live_turn(file, id, proof),
                Turn::Antigravity { .. } => {
                    use crate::adapters::antigravity;
                    let root = path.parent().and_then(Path::parent).ok_or_else(denied)?;
                    if !antigravity::is_root_conversation(root, id) {
                        return Err(turn::pending());
                    }
                    antigravity::terminal_root_cwd(root, id)
                        .ok()
                        .flatten()
                        .map(PathBuf::from)
                        .ok_or_else(turn::pending)
                }
            }
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let cwd = loop {
            match active() {
                Err(err) if err.code == "pending_native_record" => {
                    if std::time::Instant::now() >= deadline {
                        return Err(turn::record_timeout(host));
                    }
                    crate::platform::cancellation::check()?;
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                result => break result?,
            }
        };
        if db
            .find_session_by_root_native_id(host.tool(), id)?
            .is_none()
        {
            let plain = paths::normalize_external_path(&path);
            crate::ingestion::reconcile_native(db, host.tool(), id, plain.to_str(), &|_| {})?;
        }
        let s = sessions.resolve_native_session(host, id.clone(), true)?;
        let registered = db
            .get_workspace_path(s.workspace_path_id.as_deref().ok_or_else(denied)?)?
            .ok_or_else(denied)?;
        let actual = cwd.canonicalize().map_err(|_| denied())?;
        if s.project_id.as_ref() != Some(&registered.project_id)
            || Path::new(&registered.canonical_path)
                .canonicalize()
                .ok()
                .as_ref()
                != Some(&actual)
            || s.cwd
                .as_ref()
                .and_then(|p| Path::new(p).canonicalize().ok())
                .as_ref()
                != Some(&actual)
            || Path::new(&s.source_path).canonicalize().ok().as_ref() != Some(&path)
            || record(host, turn, id).as_ref() != Some(&path)
            || active().ok().as_ref() != Some(&cwd)
            || !link.live()
        {
            return Err(denied());
        }
        Ok(s)
    }
}

fn record(host: ExternalHost, proof: &Turn, id: &str) -> Option<PathBuf> {
    if Uuid::parse_str(id).ok()?.to_string() != id {
        return None;
    }
    let path = match (host, proof) {
        (ExternalHost::Codex, Turn::Codex(_)) => {
            let root = paths::resolve_agent_data_dir(AgentTool::Codex)?
                .canonicalize()
                .ok()?;
            let active = crate::adapters::codex::native_handoff_head(&root, id).ok()??;
            if !paths::normalize_external_path(&active)
                .starts_with(paths::normalize_external_path(&root).join("sessions"))
            {
                return None;
            }
            active
        }
        (ExternalHost::Antigravity, Turn::Antigravity { artifacts }) => {
            let root = paths::resolve_antigravity_cli_dir()?.canonicalize().ok()?;
            if paths::normalize_external_path(artifacts)
                != paths::normalize_external_path(&root).join("brain").join(id)
            {
                return None;
            }
            root.join("conversations").join(format!("{id}.db"))
        }
        _ => return None,
    };
    let canonical = path.canonicalize().ok()?;
    (paths::normalize_external_path(&canonical) == paths::normalize_external_path(&path))
        .then_some(canonical)
}
