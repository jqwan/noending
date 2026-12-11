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
    #[serde(default, skip_serializing_if = "ExternalHost::is_codex")]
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
                // Keep the installed Codex connector's v1 signing domain.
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
    /// Older desktop versions only recorded the approved connector.
    active: Option<Approval>,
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
    #[cfg(target_os = "macos")]
    #[serde(skip)]
    pub(crate) restart_needed: bool,
}

pub(super) fn connector_directory(home: &NoEndingHome, host: ExternalHost) -> PathBuf {
    home.runtime_dir.join(host.storage_name())
}

impl LaunchAuthorization {
    fn path(home: &NoEndingHome, host: ExternalHost) -> PathBuf {
        #[cfg(windows)]
        if host.is_codex() {
            // Process approvals belong to the OS that issued them, including in a moved Home.
            return home.data_dir.join("codex-windows-desktop-mailbox.json");
        }
        home.data_dir.join(format!("{}.json", host.storage_name()))
    }

    pub(super) fn disabled(host: ExternalHost) -> Self {
        Self {
            host,
            ..Self::default()
        }
    }

    pub(super) fn load(home: &NoEndingHome, host: ExternalHost) -> CliResult<Self> {
        let mut saved: Self = match fs::read(Self::path(home, host)) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == ErrorKind::NotFound => Self {
                enabled: match host {
                    #[cfg(windows)]
                    ExternalHost::Codex | ExternalHost::QoderWindows => true,
                    _ => cfg!(target_os = "macos"),
                },
                ..Self::default()
            },
            Err(error) => return Err(error.into()),
        };
        saved.host = host;
        Ok(saved)
    }

    pub(super) fn save(&self, home: &NoEndingHome) -> CliResult<()> {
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
        self.active = None;
        self.save(home)
    }

    #[cfg(target_os = "macos")]
    fn public_key(key: &str) -> CliResult<[u8; 32]> {
        use base64::Engine;
        let bytes: [u8; 32] = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(key)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| CliError::new("invalid_launch_key", "无效的桌面启动凭证"))?;
        Ok(ed25519_dalek::SigningKey::from_bytes(&bytes)
            .verifying_key()
            .to_bytes())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn discard(&mut self, home: &NoEndingHome, key: &str) -> CliResult<()> {
        let public_key = Self::public_key(key)?;
        if let Some(index) = self.tickets.iter().position(|ticket| *ticket == public_key) {
            self.tickets.remove(index);
            self.save(home)?;
        }
        Ok(())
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
        if self.active.as_ref().is_some_and(|active| {
            active.connector_id == request.connector_id
                && active.public_key == request.connector_key
        }) {
            return Ok(None);
        }
        let pending = self
            .tickets
            .iter()
            .position(|ticket| *ticket == request.launch_key);
        let backend = self
            .backends
            .iter_mut()
            .find(|backend| backend.launch_key == request.launch_key);
        #[cfg(windows)]
        let is_native_peer =
            self.host == ExternalHost::QoderWindows && request.launch_key == request.connector_key;
        #[cfg(not(windows))]
        let is_native_peer = false;
        if !is_native_peer && pending.is_none() && backend.is_none() {
            return Err(denied());
        }
        let launch_key = VerifyingKey::from_bytes(&request.launch_key).map_err(|_| denied())?;
        let signature = Signature::from_slice(&request.signature).map_err(|_| denied())?;
        launch_key
            .verify_strict(&request.signed_bytes()?, &signature)
            .map_err(|_| denied())?;
        let approval = Approval {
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
            let bytes = request.signed_bytes()?;
            match self.host {
                ExternalHost::QoderWindows if is_native_peer => {
                    crate::platform::windows_desktop::qoder::registered_gui(&bytes, gui)
                }
                ExternalHost::Codex => {
                    crate::platform::windows_desktop::registered_backend(&bytes, gui)
                }
                _ => None,
            }
            .ok_or_else(denied)?
        };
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

    fn approvals(&self) -> impl Iterator<Item = (&Approval, Option<&ProcessIdentity>)> {
        self.active
            .iter()
            .map(|legacy| (legacy, None))
            .chain(self.backends.iter().flat_map(|backend| {
                backend
                    .connectors
                    .iter()
                    .map(|connector| (connector, Some(&backend.process)))
            }))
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

    #[cfg(target_os = "macos")]
    pub(super) fn restart_needed(&self) -> bool {
        // Launch Services does not identify which Codex backend a URL will use.
        // Only infer lack of authorization when none of the backends could have it.
        self.enabled && self.tickets.is_empty() && self.active.is_none() && !self.has_live_backend()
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

    pub(super) fn allows_proof(&self, proof: &ConnectorProof, allow_legacy: bool) -> bool {
        self.enabled
            && self.approvals().any(|(approval, backend)| {
                (backend.is_some() || allow_legacy)
                    && approval.connector_id == proof.connector_id
                    && approval.public_key == proof.key.to_bytes()
                    && proof.presence.is_live()
                    && self.matches_backend(backend, proof)
            })
    }

    fn matches_backend(&self, backend: Option<&ProcessIdentity>, proof: &ConnectorProof) -> bool {
        #[cfg(windows)]
        {
            let _ = proof;
            backend.is_some_and(ProcessIdentity::is_live)
                && self
                    .windows_gui
                    .as_ref()
                    .is_some_and(ProcessIdentity::is_live)
        }
        #[cfg(not(windows))]
        backend.is_none_or(|backend| {
            connector_process::connector_parent(&proof.presence.file).as_ref() == Some(backend)
        })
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
        if self
            .active
            .as_ref()
            .is_some_and(|active| Self::open_proof(home, host, active).is_none())
        {
            self.active = None;
            changed = true;
        }
        let previous_backends = self.backends.len();
        self.backends.retain_mut(|backend| {
            let live = backend.process.is_live();
            let previous_connectors = backend.connectors.len();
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
            if host == ExternalHost::QoderWindows && backend.connectors.is_empty() {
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

pub(crate) fn write_private_atomic(path: &std::path::Path, content: &str) -> CliResult<()> {
    let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    transport::private_write(&tmp, content)?;
    let result = fs::rename(&tmp, path);
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn prepare_codex_config(home: &NoEndingHome) -> CliResult<()> {
    let root = crate::platform::paths::resolve_agent_data_dir(crate::domain::AgentTool::Codex)
        .ok_or_else(|| CliError::new("codex_config_missing", "找不到 Codex 配置目录"))?;
    fs::create_dir_all(&root)?;
    configure_codex(&root.join("config.toml"), &crate::cli::executable()?, home)
}

#[cfg(any(test, windows, target_os = "macos"))]
pub(super) fn managed_connector_path(path: &str) -> bool {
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
            "Codex 的 noending_mailbox 配置与当前 NoEnding 数据目录冲突",
        )
    };
    let mut config = before
        .parse::<Document>()
        .map_err(|e| CliError::new("codex_config_invalid", e))?;
    let server = config
        .entry("mcp_servers")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(invalid)?
        .entry("noending_mailbox")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(invalid)?;
    let home_root = home.root_str();
    let expected_args = ["mcp", "serve", "--home", home_root.as_str()];
    let cli_path = cli.to_string_lossy();
    if server.is_empty() {
        server.insert("command", value(cli_path.as_ref()));
        server.insert("args", value(expected_args.into_iter().collect::<Array>()));
    } else {
        let old_command = server.get("command").and_then(Item::as_str);
        if !server
            .get("args")
            .and_then(Item::as_array)
            .is_some_and(|args| {
                args.iter()
                    .map(toml_edit::Value::as_str)
                    .eq(expected_args.iter().copied().map(Some))
            })
        {
            return Err(invalid());
        }
        if old_command != Some(cli_path.as_ref()) {
            // Repair only the managed entry for this Home, not an unrelated server.
            let managed = old_command.is_some_and(managed_connector_path)
                && server
                    .get("env")
                    .and_then(Item::as_table_like)
                    .and_then(|env| env.get("NOENDING_EXTERNAL_HOST"))
                    .and_then(Item::as_str)
                    == Some("codex")
                && server
                    .get("env_vars")
                    .and_then(Item::as_array)
                    .is_some_and(|names| {
                        names
                            .iter()
                            .any(|name| name.as_str() == Some(LAUNCH_KEY_ENV))
                    });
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

    #[test]
    fn existing_codex_registration_keeps_its_wire_shape_and_signature_domain() {
        let mut registration = Registration {
            host: ExternalHost::Codex,
            epoch: "fixture-epoch".into(),
            connector_id: Uuid::new_v4(),
            connector_key: [1; 32],
            launch_key: [2; 32],
            signature: Vec::new(),
        };
        let legacy_request = serde_json::to_value(&registration).unwrap();
        assert!(legacy_request.get("host").is_none());
        let decoded: Registration = serde_json::from_value(legacy_request).unwrap();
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

    #[cfg(target_os = "macos")]
    #[test]
    fn restart_is_suggested_only_when_existing_authorization_can_be_ruled_out() {
        let mut launch = LaunchAuthorization::default();
        assert!(!launch.restart_needed());
        launch.enabled = true;
        assert!(launch.restart_needed());

        let key = super::super::new_signing_key().verifying_key().to_bytes();
        launch.tickets.push(key);
        assert!(!launch.restart_needed());
        launch.tickets.clear();

        launch.backends.push(BackendApproval {
            launch_key: key,
            process: ProcessIdentity::current().unwrap(),
            connectors: Vec::new(),
        });
        assert!(
            !launch.restart_needed(),
            "a live backend can register a connector later"
        );
        launch.backends.clear();

        launch.active = Some(Approval {
            connector_id: Uuid::new_v4(),
            public_key: key,
        });
        assert!(!launch.restart_needed());
        launch.active = None;
        assert!(launch.restart_needed());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn retry_replaces_an_unclaimed_launch_key_and_failure_discards_only_its_own_key() {
        let root = std::env::temp_dir().join(format!("noending-codex-launch-{}", Uuid::new_v4()));
        let _cleanup = Cleanup(root.clone());
        let home = NoEndingHome::new(&root.to_string_lossy(), None).unwrap();
        home.ensure_dirs().unwrap();
        let mut launch = LaunchAuthorization::default();
        let earlier = launch.issue(&home).unwrap();
        let latest = launch.issue(&home).unwrap();
        assert_ne!(earlier, latest);
        launch.discard(&home, &earlier).unwrap();
        assert_eq!(
            LaunchAuthorization::load(&home, ExternalHost::Codex)
                .unwrap()
                .tickets
                .len(),
            1
        );
        launch.discard(&home, &latest).unwrap();
        assert!(LaunchAuthorization::load(&home, ExternalHost::Codex)
            .unwrap()
            .tickets
            .is_empty());
    }

    #[test]
    fn codex_config_forwards_only_the_launch_variable_name_and_preserves_unrelated_settings() {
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
        assert!(once.contains("exclude = [\"EXISTING\", \"NOENDING_CODEX_LAUNCH_KEY\"]"));
        assert!(once.contains("env_vars = [\"NOENDING_CODEX_LAUNCH_KEY\"]"));
        configure_codex(&path, &cli, &home).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), once);

        let replacement = root
            .join("installed")
            .join(format!("noending{}", std::env::consts::EXE_SUFFIX));
        configure_codex(&path, &replacement, &home).unwrap();
        let migrated = fs::read_to_string(&path).unwrap();
        let mut document = migrated.parse::<toml_edit::Document>().unwrap();
        let command = &mut document["mcp_servers"]["noending_mailbox"]["command"];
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
}
