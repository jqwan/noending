//! The desktop binds a launch key to the actual backend process.
//! Its connectors register their own signing keys and lifetime locks.
use super::{ConnectorProof, ExternalHost, PresenceProbe};
#[cfg(not(windows))]
use crate::platform::connector_process;
use crate::{
    cli::{transport, CliError, CliResult},
    platform::connector_process::ProcessIdentity,
    workspace::home::NoEndingHome,
};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, io::ErrorKind, path::PathBuf};
use uuid::Uuid;

pub(crate) const LAUNCH_KEY_ENV: &str = "NOENDING_CODEX_LAUNCH_KEY";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub(super) host: ExternalHost,
    pub epoch: String,
    pub connector_id: Uuid,
    pub connector_key: [u8; 32],
    pub launch_key: [u8; 32],
    pub signature: Vec<u8>,
}

impl Registration {
    pub(super) fn signed_bytes(&self) -> CliResult<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            match self.host {
                ExternalHost::Codex => "noending.codex-launch/v1",
                #[cfg(windows)]
                ExternalHost::QoderWindows => "noending.qoder-windows-connector/v1",
                ExternalHost::Dsh => "noending.dsh-launch/v1",
                _ => return Err(self.host.access_required()),
            },
            &self.epoch,
            self.connector_id,
            self.connector_key,
            self.launch_key,
        ))?)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Approval {
    #[serde(default)]
    revision: u32,
    connector_id: Uuid,
    public_key: [u8; 32],
}

#[derive(Clone, Serialize, Deserialize)]
struct BackendApproval {
    launch_key: [u8; 32],
    process: ProcessIdentity,
    connectors: Vec<Approval>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LaunchAuthorization {
    #[serde(skip)]
    host: ExternalHost,
    pub enabled: bool,
    tickets: Vec<[u8; 32]>,
    #[cfg(windows)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) windows_gui: Option<ProcessIdentity>,
    // Discard obsolete key-only grants while retaining individual revocations.
    #[serde(default, rename = "active", skip_serializing)]
    _discarded: Option<serde::de::IgnoredAny>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    backends: Vec<BackendApproval>,
    // Honor per-session revocations saved by earlier desktop versions.
    pub excluded_sessions: HashSet<String>,
}

#[derive(Serialize)]
pub struct LaunchStatus {
    pub supported: bool,
    pub enabled: bool,
    pub connected: bool,
}

pub(super) fn connector_directory(home: &NoEndingHome, host: ExternalHost) -> PathBuf {
    home.runtime_dir.join(host.storage_name())
}

impl LaunchAuthorization {
    pub(super) fn path(home: &NoEndingHome, host: ExternalHost) -> PathBuf {
        #[cfg(windows)]
        let data = crate::workspace::vault::physical(&home.root, std::path::Path::new("data"));
        #[cfg(not(windows))]
        let data = &home.data_dir;
        #[cfg(windows)]
        if host.is_codex() {
            // Process approvals belong to the OS that issued them, including in a moved Home.
            return data.join("codex-windows-desktop-mailbox.json");
        }
        data.join(format!("{}.json", host.storage_name()))
    }

    pub(super) fn load(home: &NoEndingHome, host: ExternalHost) -> CliResult<Self> {
        let enabled = cfg!(any(target_os = "macos", windows));
        let mut saved: Self =
            match crate::platform::file_lock::read_control(&Self::path(home, host)) {
                Ok(bytes) => serde_json::from_slice(&bytes)?,
                Err(error) if error.kind() == ErrorKind::NotFound => Self::default(),
                Err(error) => return Err(error.into()),
            };
        // The old tool-wide switch is retired. Never resurrect a ticket or
        // process approval from a disabled profile. Individual revocations
        // still apply, including when an earlier build wrote the profile.
        if !saved.enabled {
            saved = Self {
                excluded_sessions: saved.excluded_sessions,
                ..Self::default()
            };
        }
        for backend in &mut saved.backends {
            backend.connectors.retain(|approval| {
                #[cfg(windows)]
                {
                    crate::platform::windows_desktop::connector::supported(approval.revision)
                }
                #[cfg(not(windows))]
                {
                    approval.revision == super::TOOL_REVISION
                }
            });
        }
        saved.host = host;
        saved.enabled = enabled;
        Ok(saved)
    }

    pub(super) fn save(&self, home: &NoEndingHome) -> CliResult<()> {
        #[cfg(windows)]
        let _store = crate::platform::file_lock::pin_store(&Self::path(home, self.host))?;
        write_private_atomic(&Self::path(home, self.host), &serde_json::to_string(self)?)
    }

    pub(super) fn issue(&mut self, home: &NoEndingHome) -> CliResult<String> {
        let key = self.new_ticket();
        self.save(home)?;
        Ok(key)
    }

    fn new_ticket(&mut self) -> String {
        // A confirmed cold launch supersedes any earlier unclaimed ticket.
        // Backends that have already registered keep their approvals.
        let key = super::new_signing_key();
        self.tickets.clear();
        self.tickets.push(key.verifying_key().to_bytes());
        base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            key.to_bytes(),
        )
    }

    #[cfg(windows)]
    pub(super) fn launch_windows(
        &mut self,
        apps: &[std::path::PathBuf],
        home: &NoEndingHome,
    ) -> CliResult<()> {
        self.windows_gui = Some(match self.host {
            ExternalHost::QoderWindows => crate::platform::windows_desktop::qoder::launch(
                apps.first().ok_or_else(|| self.host.access_required())?,
            )?,
            ExternalHost::Codex => {
                crate::platform::windows_desktop::launch(apps, &self.new_ticket())?
            }
            _ => return Err(self.host.access_required()),
        });
        self.backends.clear();
        self.save(home)
    }

    pub(super) fn register(
        &mut self,
        home: &NoEndingHome,
        epoch: &str,
        request: Registration,
    ) -> CliResult<Option<ConnectorProof>> {
        let denied = || {
            CliError::new(
                if self.host.is_codex() {
                    "untrusted_codex_launch"
                } else {
                    "untrusted_external_launch"
                },
                "启动凭证无效或属于另一个宿主或后台",
            )
        };
        if !self.enabled || request.host != self.host || request.epoch != epoch {
            return Err(denied());
        }
        let launch_key = VerifyingKey::from_bytes(&request.launch_key).map_err(|_| denied())?;
        let signature = Signature::from_slice(&request.signature).map_err(|_| denied())?;
        launch_key
            .verify_strict(&request.signed_bytes()?, &signature)
            .map_err(|_| denied())?;
        // A signature made by the connector alone is never a launch ticket.
        // An external GUI must independently prove its publisher, runtime and
        // registration pipe ownership before replacing any stale launch.
        #[cfg(windows)]
        let peer =
            crate::platform::windows_desktop::RegistrationPeer::open(&request.signed_bytes()?)
                .ok_or_else(denied)?;
        #[cfg(windows)]
        let native_peer = if request.launch_key == request.connector_key {
            use crate::platform::windows_desktop;
            let (gui, backend) = match self.host {
                ExternalHost::Codex => peer.store(),
                ExternalHost::QoderWindows => {
                    let gui = match self.windows_gui.as_ref().filter(|gui| gui.is_live()) {
                        Some(gui) => windows_desktop::qoder::registered_gui(&peer, gui),
                        None => windows_desktop::qoder::registered_peer(&peer),
                    }
                    .ok_or_else(denied)?;
                    Some((gui.clone(), gui))
                }
                _ => None,
            }
            .ok_or_else(denied)?;
            if self.windows_gui.as_ref() != Some(&gui) {
                if self
                    .windows_gui
                    .as_ref()
                    .is_some_and(ProcessIdentity::is_live)
                {
                    return Err(denied());
                }
                self.tickets.clear();
                self.backends.clear();
                self.windows_gui = Some(gui);
            }
            Some(backend)
        } else {
            None
        };
        let pending = self
            .tickets
            .iter()
            .position(|ticket| *ticket == request.launch_key);
        let backend = self
            .backends
            .iter_mut()
            .find(|backend| backend.launch_key == request.launch_key);
        #[cfg(windows)]
        let is_native_peer = native_peer.is_some();
        #[cfg(not(windows))]
        let is_native_peer = false;
        if !is_native_peer && pending.is_none() && backend.is_none() {
            return Err(denied());
        }
        let approval = Approval {
            #[cfg(windows)]
            revision: peer.revision,
            #[cfg(not(windows))]
            revision: super::TOOL_REVISION,
            connector_id: request.connector_id,
            public_key: request.connector_key,
        };
        let proof = Self::open_proof(home, self.host, &approval).ok_or_else(denied)?;
        #[cfg(not(windows))]
        let parent =
            connector_process::connector_parent(&proof.presence.file).ok_or_else(denied)?;
        #[cfg(windows)]
        let parent = {
            let gui = self.windows_gui.as_ref().ok_or_else(denied)?;
            match self.host {
                ExternalHost::QoderWindows => native_peer,
                ExternalHost::Codex => native_peer.or_else(|| peer.backend(gui)),
                _ => None,
            }
            .ok_or_else(denied)?
        };
        #[cfg(windows)]
        if !peer.live() {
            return Err(denied());
        }
        if let Some(backend) = backend {
            if backend.process != parent {
                return Err(denied());
            }
            if let Some(previous) = backend
                .connectors
                .iter()
                .find(|previous| previous.connector_id == approval.connector_id)
            {
                return (previous.public_key == approval.public_key)
                    .then_some(None)
                    .ok_or_else(denied);
            }
            backend.connectors.push(approval);
        } else {
            if let Some(ticket) = pending {
                self.tickets.remove(ticket);
            }
            self.backends.push(BackendApproval {
                launch_key: request.launch_key,
                process: parent,
                connectors: vec![approval],
            });
        }
        self.save(home)?;
        Ok(Some(proof))
    }

    fn approvals(&self) -> impl Iterator<Item = (&Approval, &ProcessIdentity)> {
        self.backends.iter().flat_map(|backend| {
            backend
                .connectors
                .iter()
                .map(|connector| (connector, &backend.process))
        })
    }

    pub(super) fn connected(&self, home: &NoEndingHome) -> bool {
        self.enabled
            && if self.host == ExternalHost::Dsh {
                // The Cordis bridge starts a connector for each tool invocation.
                self.has_live_backend()
            } else {
                self.approvals().any(|(approval, backend)| {
                    Self::open_proof(home, self.host, approval)
                        .is_some_and(|proof| self.matches_backend(backend, &proof))
                })
            }
    }

    fn has_live_backend(&self) -> bool {
        self.backends
            .iter()
            .any(|backend| backend.process.is_live())
    }

    pub(super) fn restore_proof(&self, home: &NoEndingHome, id: Uuid) -> Option<ConnectorProof> {
        if !self.enabled {
            return None;
        }
        let (approval, backend) = self
            .approvals()
            .find(|(approval, _)| approval.connector_id == id)?;
        let proof = Self::open_proof(home, self.host, approval)?;
        self.matches_backend(backend, &proof).then_some(proof)
    }

    pub(super) fn allows_proof(&self, proof: &ConnectorProof) -> bool {
        self.enabled
            && self.approvals().any(|(approval, backend)| {
                approval.connector_id == proof.connector_id
                    && approval.public_key == proof.key.to_bytes()
                    && proof.presence.is_live()
                    && self.matches_backend(backend, proof)
            })
    }

    fn matches_backend(&self, backend: &ProcessIdentity, proof: &ConnectorProof) -> bool {
        #[cfg(windows)]
        {
            let _ = proof;
            backend.is_live()
                && self
                    .windows_gui
                    .as_ref()
                    .is_some_and(ProcessIdentity::is_live)
        }
        #[cfg(not(windows))]
        {
            connector_process::connector_parent(&proof.presence.file).as_ref() == Some(backend)
        }
    }

    fn open_proof(
        home: &NoEndingHome,
        host: ExternalHost,
        approval: &Approval,
    ) -> Option<ConnectorProof> {
        let key = VerifyingKey::from_bytes(&approval.public_key)
            .ok()
            .filter(|key| !key.is_weak())?;
        Some(ConnectorProof {
            key,
            connector_id: approval.connector_id,
            presence: PresenceProbe::open(&connector_directory(home, host), approval.connector_id)
                .ok()?,
            last_sequence: 0,
        })
    }

    pub(super) fn clear_disconnected(&mut self, home: &NoEndingHome) -> CliResult<()> {
        let host = self.host;
        let mut changed = false;
        let previous_backends = self.backends.len();
        self.backends.retain_mut(|backend| {
            let live = backend.process.is_live();
            let previous_connectors = backend.connectors.len();
            #[cfg(windows)]
            let native_peer = backend
                .connectors
                .iter()
                .any(|a| a.public_key == backend.launch_key);
            backend.connectors.retain(|approval| {
                Self::open_proof(home, host, approval).is_some_and(|proof| {
                    #[cfg(windows)]
                    {
                        live && proof.presence.is_live()
                    }
                    #[cfg(not(windows))]
                    {
                        live && connector_process::connector_parent(&proof.presence.file).as_ref()
                            == Some(&backend.process)
                    }
                })
            });
            changed |= previous_connectors != backend.connectors.len();
            #[cfg(windows)]
            if backend.connectors.is_empty() && (host == ExternalHost::QoderWindows || native_peer)
            {
                return false;
            }
            live
        });
        if changed || previous_backends != self.backends.len() {
            self.save(home)?;
        }
        Ok(())
    }
}

/// Keep user revocations without writing old launch tickets or process
/// approvals to the target, even if staging is interrupted.
#[cfg(test)]
pub(crate) fn relocated_authorization(
    home: &NoEndingHome,
    rel: &std::path::Path,
    source: &fs::File,
) -> crate::error::Result<Option<Vec<u8>>> {
    let path = home.root.join(rel);
    for host in [
        ExternalHost::Codex,
        ExternalHost::Dsh,
        ExternalHost::ZCode,
        ExternalHost::QoderCn,
        #[cfg(windows)]
        ExternalHost::QoderWindows,
        ExternalHost::Antigravity,
        ExternalHost::WorkBuddy,
    ] {
        if path != LaunchAuthorization::path(home, host) {
            continue;
        }
        let previous: LaunchAuthorization = serde_json::from_reader(source)?;
        let clean = LaunchAuthorization {
            enabled: previous.enabled,
            excluded_sessions: previous.excluded_sessions,
            ..Default::default()
        };
        return Ok(Some(serde_json::to_vec(&clean)?));
    }
    Ok(None)
}

pub(crate) fn write_private_atomic(path: &std::path::Path, content: &str) -> CliResult<()> {
    transport::publish_private(path, content)
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn prepare_codex_config(home: &NoEndingHome, cli: &std::path::Path) -> CliResult<()> {
    let root = crate::platform::paths::resolve_agent_data_dir(crate::domain::AgentTool::Codex)
        .ok_or_else(|| CliError::new("codex_config_missing", "找不到 Codex 配置目录"))?;
    fs::create_dir_all(&root)?;
    configure_codex(&root.join("config.toml"), cli, home)
}

#[cfg(any(test, windows, target_os = "macos"))]
pub(super) fn relocated_command(
    origin: &crate::workspace::home::relocation::connectors::Origin,
    command: &str,
    next: &std::path::Path,
) -> bool {
    #[cfg(target_os = "macos")]
    if let Some(base) = std::path::Path::new(command)
        .ancestors()
        .nth(2)
        .filter(|dir| {
            dir.ends_with("desktop-connector")
                && super::native_desktop::managed_path(dir, std::path::Path::new(command))
        })
    {
        return base
            .join("ne")
            .to_str()
            .is_some_and(|old| origin.command_matches(old, next));
    }
    origin.command_matches(command, next)
}

#[cfg(any(test, windows, target_os = "macos"))]
pub(super) const OLD_CODEX_SERVER: &str = "noending_mailbox";

pub(crate) fn managed_connector_path(path: &str) -> bool {
    let path = std::path::Path::new(path);
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    #[cfg(windows)]
    let managed = name.eq_ignore_ascii_case("ne.exe") || name.eq_ignore_ascii_case("noending.exe");
    #[cfg(not(windows))]
    let managed = matches!(name, "ne" | "noending");
    path.is_absolute() && managed
}

#[cfg(any(test, windows, target_os = "macos"))]
fn configure_codex(
    path: &std::path::Path,
    cli: &std::path::Path,
    home: &NoEndingHome,
) -> CliResult<()> {
    use toml_edit::{value, Array, Document, Item, Table};

    let path = if path.is_symlink() {
        fs::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let before = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let invalid = || {
        CliError::new(
            "codex_config_conflict",
            "Codex 中的 noending 连接器与已有配置或工作区冲突，已保留原配置",
        )
    };
    let mut config = before
        .parse::<Document>()
        .map_err(|e| CliError::new("codex_config_invalid", e))?;
    let servers = config
        .entry("mcp_servers")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(invalid)?;
    // Only rename a host-managed entry. Keep its enabled state, tool
    // overrides and comments; never merge two different permission sets.
    if let Some(old) = servers.remove(OLD_CODEX_SERVER) {
        if servers.contains_key(super::MCP_SERVER) {
            return Err(invalid());
        }
        servers.insert(super::MCP_SERVER, old);
    }
    let fresh = !servers.contains_key(super::MCP_SERVER);
    let server = servers
        .entry(super::MCP_SERVER)
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(invalid)?;
    let home_root = home.root_str();
    let expected_args = ["mcp", "serve", "--home", home_root.as_str()];
    let cli_path = cli.to_string_lossy();
    if fresh {
        server.insert("command", value(cli_path.as_ref()));
        server.insert("args", value(expected_args.into_iter().collect::<Array>()));
    } else {
        if server
            .get("env")
            .and_then(Item::as_table_like)
            .and_then(|env| env.get("NOENDING_EXTERNAL_HOST"))
            .and_then(Item::as_str)
            != Some("codex")
            || server.get("url").is_some()
        {
            return Err(invalid());
        }
        let old_command = server.get("command").and_then(Item::as_str);
        let args = server
            .get("args")
            .and_then(Item::as_array)
            .ok_or_else(invalid)?;
        let exact = |args: &Array, home: &str| {
            args.iter()
                .map(toml_edit::Value::as_str)
                .eq(["mcp", "serve", "--home", home].into_iter().map(Some))
        };
        if !exact(args, &home_root) {
            // Cross-Home repair is stricter than a same-Home executable upgrade:
            // the entire old definition must be one the desktop would generate.
            let env = server
                .get("env")
                .and_then(Item::as_table_like)
                .ok_or_else(invalid)?;
            let fields = if cfg!(target_os = "macos") {
                server.len() == 3
            } else {
                server.len() == 4
                    && server
                        .get("env_vars")
                        .and_then(Item::as_array)
                        .is_some_and(|names| {
                            names
                                .iter()
                                .map(toml_edit::Value::as_str)
                                .eq([Some(LAUNCH_KEY_ENV)])
                        })
            };
            if !fields
                || env.len() != 1
                || env.get("NOENDING_EXTERNAL_HOST").and_then(Item::as_str) != Some("codex")
                || !crate::workspace::home::relocation::connectors::origins(&home_root)
                    .iter()
                    .any(|origin| {
                        exact(args, &origin.root)
                            && old_command.is_some_and(|cmd| relocated_command(origin, cmd, cli))
                    })
            {
                return Err(invalid());
            }
            server.insert("args", value(expected_args.into_iter().collect::<Array>()));
            server.insert("command", value(cli_path.as_ref()));
        } else if old_command != Some(cli_path.as_ref()) {
            // Repair only the managed entry for this Home, not an unrelated server.
            let managed = old_command.is_some_and(managed_connector_path)
                && (cfg!(target_os = "macos")
                    || server
                        .get("env_vars")
                        .and_then(Item::as_array)
                        .is_some_and(|names| {
                            names
                                .iter()
                                .any(|name| name.as_str() == Some(LAUNCH_KEY_ENV))
                        }));
            if !managed {
                return Err(invalid());
            }
            server.insert("command", value(cli_path.as_ref()));
        }
    }
    let env = server
        .entry("env")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(invalid)?;
    match env.get("NOENDING_EXTERNAL_HOST") {
        Some(item) if item.as_str() != Some("codex") => return Err(invalid()),
        Some(_) => {}
        None => {
            env.insert("NOENDING_EXTERNAL_HOST", value("codex"));
        }
    }

    #[cfg(target_os = "macos")]
    if let Some(names) = server.get_mut("env_vars").and_then(Item::as_array_mut) {
        names.retain(|v| v.as_str() != Some(LAUNCH_KEY_ENV));
        if names.is_empty() {
            server.remove("env_vars");
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        fn append_env_name(table: &mut dyn toml_edit::TableLike, field: &str) -> CliResult<()> {
            let array = table
                .entry(field)
                .or_insert(value(Array::new()))
                .as_array_mut()
                .ok_or_else(|| {
                    CliError::new(
                        "codex_config_invalid",
                        format!("Codex 的 {field} 必须为数组"),
                    )
                })?;
            if !array
                .iter()
                .any(|value| value.as_str() == Some(LAUNCH_KEY_ENV))
            {
                array.push(LAUNCH_KEY_ENV);
            }
            Ok(())
        }
        append_env_name(server, "env_vars")?;
        let policy = config
            .entry("shell_environment_policy")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or_else(invalid)?;
        append_env_name(policy, "exclude")?;
    }

    let after = config.to_string();
    if after != before {
        let current = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        if current != before {
            return Err(CliError::new(
                "codex_config_changed",
                "Codex 配置已变化，请重试",
            ));
        }
        write_private_atomic(&path, &after)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Cleanup(PathBuf);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn retired_switch_does_not_restore_old_proofs_or_remove_individual_revocations() {
        let dir = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let mut legacy = LaunchAuthorization {
            host: ExternalHost::Codex,
            enabled: false,
            excluded_sessions: HashSet::from(["blocked".to_string()]),
            ..Default::default()
        };
        legacy.new_ticket();
        let mut record = serde_json::to_value(&legacy).unwrap();
        record["active"] = serde_json::json!({"connector_id":Uuid::new_v4(),"public_key": [1,2]});
        fs::write(
            LaunchAuthorization::path(&home, legacy.host),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        #[cfg(windows)]
        crate::workspace::vault::windows::prepare(&home).unwrap();

        let current = LaunchAuthorization::load(&home, legacy.host).unwrap();
        assert!(current.enabled);
        assert!(current.tickets.is_empty());
        assert!(current.approvals().next().is_none());
        assert_eq!(current.excluded_sessions, legacy.excluded_sessions);

        // Never treat an unreadable exclusion list as an empty one.
        fs::write(LaunchAuthorization::path(&home, legacy.host), b"{").unwrap();
        assert!(LaunchAuthorization::load(&home, legacy.host).is_err());
    }

    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn current_profile_discards_key_only_and_obsolete_grants_but_keeps_exclusions() {
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(tmp.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        #[cfg(windows)]
        crate::workspace::vault::windows::prepare(&home).unwrap();
        let host = ExternalHost::Codex;
        let current = Approval {
            revision: crate::external_session::TOOL_REVISION,
            connector_id: Uuid::new_v4(),
            public_key: [1; 32],
        };
        let mut old = current.clone();
        old.revision += 1;
        old.connector_id = Uuid::new_v4();
        let profile = LaunchAuthorization {
            host,
            enabled: true,
            excluded_sessions: HashSet::from(["blocked".to_string()]),
            backends: vec![BackendApproval {
                launch_key: [2; 32],
                process: ProcessIdentity::for_pid(std::process::id()).unwrap(),
                connectors: vec![old.clone(), current.clone()],
            }],
            ..Default::default()
        };
        let mut record = serde_json::to_value(profile).unwrap();
        record["active"] = serde_json::to_value(old).unwrap();
        fs::write(
            LaunchAuthorization::path(&home, host),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        let saved = LaunchAuthorization::load(&home, host).unwrap();
        assert_eq!(
            saved
                .approvals()
                .map(|(a, _)| a.connector_id)
                .collect::<Vec<_>>(),
            [current.connector_id]
        );
        assert!(saved.excluded_sessions.contains("blocked"));
        assert!(serde_json::to_value(saved).unwrap().get("active").is_none());
    }

    #[test]
    #[cfg(windows)]
    fn a_self_signed_connector_with_a_real_pipe_does_not_prove_a_store_launch() {
        use ed25519_dalek::Signer;
        let dir = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let host = ExternalHost::Codex;
        let mut saved = LaunchAuthorization::load(&home, host).unwrap();
        let directory = connector_directory(&home, host);
        transport::private_dir(&directory).unwrap();
        let presence = super::super::ConnectorPresence::new(
            &directory,
            crate::platform::connector_process::track_connector,
        )
        .unwrap();
        let key = super::super::new_signing_key();
        let public = key.verifying_key().to_bytes();
        let mut registration = Registration {
            host,
            epoch: "test-epoch".into(),
            connector_id: presence.id,
            connector_key: public,
            launch_key: public,
            signature: Vec::new(),
        };
        let bytes = registration.signed_bytes().unwrap();
        registration.signature = key.sign(&bytes).to_vec();
        let _pipe = crate::platform::windows_desktop::registration_pipe(&bytes).unwrap();
        let result = saved.register(&home, "test-epoch", registration);
        assert_eq!(result.err().unwrap().code, "untrusted_codex_launch");
        assert!(saved.windows_gui.is_none());
        assert!(!saved.connected(&home));
    }

    #[test]
    fn registration_requires_an_explicit_host_with_its_own_signature_domain() {
        let mut registration = Registration {
            host: ExternalHost::Codex,
            epoch: "fixture-epoch".into(),
            connector_id: Uuid::new_v4(),
            connector_key: [1; 32],
            launch_key: [2; 32],
            signature: Vec::new(),
        };
        let mut request = serde_json::to_value(&registration).unwrap();
        let decoded: Registration = serde_json::from_value(request.clone()).unwrap();
        request.as_object_mut().unwrap().remove("host");
        assert!(serde_json::from_value::<Registration>(request).is_err());
        assert_eq!(decoded.host, ExternalHost::Codex);
        let codex_signature_payload = serde_json::to_vec(&(
            "noending.codex-launch/v1",
            &registration.epoch,
            registration.connector_id,
            registration.connector_key,
            registration.launch_key,
        ))
        .unwrap();
        assert_eq!(decoded.signed_bytes().unwrap(), codex_signature_payload);

        registration.host = ExternalHost::Dsh;
        assert_ne!(
            registration.signed_bytes().unwrap(),
            codex_signature_payload
        );
        assert_eq!(serde_json::to_value(&registration).unwrap()["host"], "dsh");
    }

    #[test]
    fn codex_config_preserves_unrelated_settings_and_limits_launch_variables_to_ticketed_hosts() {
        let root = std::env::temp_dir().join(format!("noending-codex-config-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let _cleanup = Cleanup(root.clone());
        let path = root.join("config.toml");
        let cli = root.join(format!("ne{}", std::env::consts::EXE_SUFFIX));
        let home = NoEndingHome::new(&root.join("noending").to_string_lossy(), None).unwrap();
        fs::write(
            &path,
            "# existing configuration\n[shell_environment_policy]\nexclude = [\"EXISTING\"]\n[mcp_servers.custom]\ncommand = \"keep-me\"\n",
        ).unwrap();

        configure_codex(&path, &cli, &home).unwrap();
        let once = fs::read_to_string(&path).unwrap();
        assert!(once.contains("# existing configuration"));
        assert!(once.contains("command = \"keep-me\""));
        #[cfg(not(target_os = "macos"))]
        assert!(once.contains("exclude = [\"EXISTING\", \"NOENDING_CODEX_LAUNCH_KEY\"]"));
        #[cfg(target_os = "macos")]
        assert!(!once.contains(LAUNCH_KEY_ENV));
        #[cfg(not(target_os = "macos"))]
        assert!(once.contains("env_vars = [\"NOENDING_CODEX_LAUNCH_KEY\"]"));
        configure_codex(&path, &cli, &home).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), once);

        let old = once
            .replace("mcp_servers.noending", "mcp_servers.noending_mailbox")
            .replace(
                "[mcp_servers.noending_mailbox]",
                "[mcp_servers.noending_mailbox]\nenabled = false",
            );
        for conflict in [
            format!("{old}\n[mcp_servers.noending]\ncommand='other'\n"),
            old.replace("NOENDING_EXTERNAL_HOST", "OTHER_HOST"),
        ] {
            fs::write(&path, &conflict).unwrap();
            assert!(configure_codex(&path, &cli, &home).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), conflict);
        }
        fs::write(&path, &old).unwrap();
        configure_codex(&path, &cli, &home).unwrap();
        let updated = fs::read_to_string(&path).unwrap();
        assert!(!updated.contains("noending_mailbox"));
        assert_eq!(
            updated.parse::<toml_edit::Document>().unwrap()["mcp_servers"]["noending"]["enabled"]
                .as_bool(),
            Some(false)
        );

        let replacement = root
            .join("installed")
            .join(format!("noending{}", std::env::consts::EXE_SUFFIX));
        configure_codex(&path, &replacement, &home).unwrap();
        let migrated = fs::read_to_string(&path).unwrap();
        let mut document = migrated.parse::<toml_edit::Document>().unwrap();
        let command = &mut document["mcp_servers"]["noending"]["command"];
        assert_eq!(command.as_str(), replacement.to_str());
        assert!(migrated.contains("command = \"keep-me\""));
        *command = toml_edit::value("/fixture/custom");
        let unrelated = document.to_string();
        fs::write(&path, &unrelated).unwrap();
        assert_eq!(
            configure_codex(&path, &cli, &home).unwrap_err().code,
            "codex_config_conflict"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), unrelated);
        fs::write(&path, &migrated).unwrap();

        let other = NoEndingHome::new(&root.join("other").to_string_lossy(), None).unwrap();
        assert_eq!(
            configure_codex(&path, &cli, &other).unwrap_err().code,
            "codex_config_conflict"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), migrated);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn completed_home_move_updates_only_exact_managed_connectors_and_retires_old_approvals() {
        use crate::{
            external_session::{dsh_desktop, mcp_config, native_desktop},
            workspace::home::{migrate_data_root, BootstrapPointer, PendingMigration},
        };
        use serde_json::Value;
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let from = NoEndingHome::new(base.join("old").to_str().unwrap(), None).unwrap();
        let to = NoEndingHome::new(base.join("new").to_str().unwrap(), None).unwrap();
        from.ensure_dirs().unwrap();
        drop(crate::storage::Db::open(&from.db_path).unwrap());
        crate::workspace::vault::mac::migrate(&from).unwrap();
        let old = from.root.join("vault/data/desktop-connector/v4/ne");
        let next = native_desktop::connector_path(&to.data_dir.join("desktop-connector"));
        let mut previous = LaunchAuthorization {
            enabled: true,
            tickets: vec![[12; 32]],
            ..Default::default()
        };
        previous.excluded_sessions.insert("revoked".into());
        previous.save(&from).unwrap();
        let config = base.join("config.toml");
        fs::write(
            &config,
            "# preserve\n[mcp_servers.elsewhere]\ncommand = 'custom'\n",
        )
        .unwrap();
        configure_codex(&config, &old, &from).unwrap();
        let saved = fs::read_to_string(&config).unwrap();
        let other = base.join("settings.json");
        mcp_config::update_servers(&other, ExternalHost::WorkBuddy, &from, &old).unwrap();
        let profile = base.join("profile");
        dsh_desktop::ensure_endpoint(&profile, &old, &from.root_str()).unwrap();
        let plugins = base.join("plugins.json");
        crate::external_session::mcp_config::configure_zcode(
            &plugins,
            &from.data_dir.join("zcode-mailbox-plugin"),
            &old,
            &from.root_str(),
        )
        .unwrap();
        let pending = PendingMigration {
            from: from.root.clone(),
            to: to.root.clone(),
            pointer_path: base.join("pointer.json"),
        };
        BootstrapPointer {
            current_home: Some(from.root_str()),
            pending_home: Some(to.root_str()),
        }
        .save(&pending.pointer_path)
        .unwrap();
        assert!(configure_codex(&config, &next, &to).is_err());
        assert_eq!(fs::read_to_string(&config).unwrap(), saved);
        migrate_data_root(&pending).unwrap();
        let origins = crate::workspace::home::relocation::connectors::origins(&to.root_str());
        let base = from.data_dir.join("desktop-connector");
        for path in [
            base.join("ne"),
            base.join("v17/ne"),
            native_desktop::connector_path(&base),
        ] {
            assert!(origins.iter().any(|origin| relocated_command(
                origin,
                path.to_str().unwrap(),
                &next
            )));
        }
        let clean = LaunchAuthorization::load(&to, ExternalHost::Codex).unwrap();
        assert!(clean.tickets.is_empty() && clean.excluded_sessions.contains("revoked"));
        for bad in [
            saved.replace(old.to_str().unwrap(), "/somewhere/else/ne"),
            saved.replace("NOENDING_EXTERNAL_HOST", "UNRELATED"),
            saved.replace("\"--home\"", "\"--extra\", \"--home\""),
            saved.replace("command = \"", "extra = true\ncommand = \""),
            saved.replace(&from.root_str(), "/other-home"),
        ] {
            assert_ne!(bad, saved);
            fs::write(&config, &bad).unwrap();
            assert_eq!(
                configure_codex(&config, &next, &to).unwrap_err().code,
                "codex_config_conflict"
            );
            assert_eq!(fs::read_to_string(&config).unwrap(), bad);
        }
        fs::write(&config, &saved).unwrap();
        configure_codex(&config, &next, &to).unwrap();
        let after = fs::read_to_string(&config).unwrap();
        assert!(
            after.contains("preserve")
                && after.contains("custom")
                && after.contains(&to.root_str())
        );
        assert!(!after.contains(&from.root_str()));
        mcp_config::update_servers(&other, ExternalHost::WorkBuddy, &to, &next).unwrap();
        dsh_desktop::ensure_endpoint(&profile, &next, &to.root_str()).unwrap();
        crate::external_session::mcp_config::configure_zcode(
            &plugins,
            &to.data_dir.join("zcode-mailbox-plugin"),
            &next,
            &to.root_str(),
        )
        .unwrap();
        for path in [other, profile.join("noending-connector.json"), plugins] {
            let updated: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert!(updated.to_string().contains(&to.root_str()));
            assert!(!updated.to_string().contains(&from.root_str()));
        }
        // A copied target cannot authorize another Home and a rolled-back
        // bootstrap must not keep authorizing this repair either.
        fs::write(&config, &saved).unwrap();
        BootstrapPointer::default()
            .save(&pending.pointer_path)
            .unwrap();
        assert!(configure_codex(&config, &next, &to).is_err());
        assert_eq!(fs::read_to_string(&config).unwrap(), saved);
    }
}
