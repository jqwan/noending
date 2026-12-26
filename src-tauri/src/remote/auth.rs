//! Personal access is tied to a verified Tailscale node and account, not a
//! reusable web token. The opaque id is an authorization generation for writes.
use super::{fail, identity::Node};
use crate::{
    cli::{transport, CliResult},
    platform::file_lock,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub(super) fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(super) enum Access {
    Pending,
    Approved,
    Blocked,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Device {
    pub id: String,
    pub name: String,
    pub account: String,
    pub created_at: String,
    pub own: bool,
    pub access: Access,
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    owner: Option<String>,
    auto: bool,
    devices: std::collections::BTreeMap<String, Device>,
}
pub(super) struct Auth {
    path: PathBuf,
    policy: Policy,
}
fn read(path: &Path) -> CliResult<Option<Vec<u8>>> {
    if let Some(parent) = path.parent() {
        if parent.try_exists()? && std::fs::symlink_metadata(parent)?.file_type().is_symlink() {
            return Err(fail("invalid_device_store", "授权目录不能重定向。"));
        }
    }
    if let Ok(info) = std::fs::symlink_metadata(path) {
        if !info.is_file() {
            return Err(fail("invalid_device_store", "设备记录必须是普通文件。"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if info.nlink() != 1 {
                return Err(fail("invalid_device_store", "设备记录不能有硬链接。"));
            }
        }
    }
    match file_lock::read_control(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
impl Auth {
    pub fn load(path: &Path) -> CliResult<Self> {
        // Erase the two retired personal credential stores. The peer mailbox
        // uses separate records and is never read or modified here.
        let legacy = path.with_file_name("clients.json");
        if read(&legacy)?.is_some() {
            std::fs::remove_file(legacy)?;
        }
        let mut result = Self {
            path: path.into(),
            policy: Policy::default(),
        };
        if let Some(bytes) = read(path)? {
            let saved = serde_json::from_slice::<serde_json::Value>(&bytes)?;
            if saved.is_array() {
                result.commit(Policy::default())?;
            } else {
                let policy = serde_json::from_slice(&bytes)?;
                // Drop retired grants on upgrade so rolling back cannot revive them.
                if saved["devices"].as_object().is_some_and(|devices| {
                    devices.values().any(|d| {
                        d.get("allow_terminal_control").is_some()
                            || d.get("allow_project_files").is_some()
                    })
                }) {
                    result.commit(policy)?;
                } else {
                    result.policy = policy;
                }
            }
        }
        Ok(result)
    }
    fn commit(&mut self, policy: Policy) -> CliResult<()> {
        let dir = self.path.parent().unwrap();
        if dir.try_exists()? && std::fs::symlink_metadata(dir)?.file_type().is_symlink() {
            return Err(super::unavailable());
        }
        transport::private_dir(dir)?;
        #[cfg(windows)]
        let _store = file_lock::pin_store(&self.path)?;
        transport::publish_private(&self.path, &serde_json::to_string(&policy)?)?;
        self.policy = policy;
        Ok(())
    }
    fn scoped(&self, owner: &Node) -> Policy {
        if self.policy.owner.as_deref() == Some(&owner.key) {
            self.policy.clone()
        } else {
            Policy {
                owner: Some(owner.key.clone()),
                ..Default::default()
            }
        }
    }
    pub fn summary(&self, owner: &Node) -> (bool, Vec<Device>) {
        let p = self.scoped(owner);
        (p.auto, p.devices.into_values().collect())
    }
    pub fn set_auto(&mut self, owner: &Node, enabled: bool) -> CliResult<()> {
        let mut p = self.scoped(owner);
        p.auto = enabled;
        // Disabling must also stop previously connected owner devices.
        if !enabled {
            p.devices
                .retain(|_, d| !d.own || d.access == Access::Blocked);
        }
        self.commit(p)
    }
    pub fn change(&mut self, owner: &Node, id: &str, access: Access) -> CliResult<()> {
        let mut p = self.scoped(owner);
        let d = p
            .devices
            .values_mut()
            .find(|v| v.id == id)
            .ok_or_else(super::unavailable)?;
        if access == Access::Pending || (d.own && !p.auto && access == Access::Approved) {
            return Err(super::unavailable());
        }
        d.id = Uuid::new_v4().to_string();
        d.access = access;
        self.commit(p)
    }
    pub fn current(&self, owner: &Node, node: &Node) -> Option<Device> {
        if self.policy.owner.as_deref() != Some(&owner.key) {
            return None;
        }
        self.policy
            .devices
            .get(&node.key)
            .filter(|d| {
                d.access == Access::Blocked
                    || (d.account == node.login
                        && d.own == (owner.user == node.user)
                        && (!d.own || self.policy.auto))
            })
            .cloned()
    }
    pub fn visit(&mut self, owner: &Node, node: &Node, request: bool) -> CliResult<Option<Device>> {
        if let Some(d) = self.current(owner, node) {
            return Ok(Some(d));
        }
        let own = owner.user == node.user;
        let mut p = self.scoped(owner);
        if (own && !p.auto) || (!own && !request) {
            return Ok(None);
        }
        if p.devices.len() >= 256
            || (!own
                && p.devices
                    .values()
                    .filter(|v| v.access == Access::Pending)
                    .count()
                    >= 24)
        {
            return Err(fail("device_limit", "设备记录已满。"));
        }
        let d = Device {
            id: Uuid::new_v4().to_string(),
            name: node.name.clone(),
            account: node.login.clone(),
            created_at: chrono::Utc::now().to_rfc3339(),
            own,
            access: if own {
                Access::Approved
            } else {
                Access::Pending
            },
        };
        p.devices.insert(node.key.clone(), d.clone());
        self.commit(p)?;
        Ok(Some(d))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn credential_cleanup_drops_all_old_grants_without_touching_links() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let out = dir.path().join("clients.json");
        let peers = dir.path().join("peers.json");
        fs::write(
            &path,
            r#"[{"token_hash":"retired","allow_project_files":true}]"#,
        )
        .unwrap();
        fs::write(&out, b"retired").unwrap();
        fs::write(&peers, b"keep").unwrap();
        let auth = Auth::load(&path).unwrap();
        assert!(auth.policy.devices.is_empty() && !auth.policy.auto && auth.policy.owner.is_none());
        assert!(!fs::read_to_string(&path).unwrap().contains("retired"));
        assert!(!out.exists());
        assert_eq!(fs::read(&peers).unwrap(), b"keep");
        assert!(Auth::load(&path).unwrap().policy.devices.is_empty());
    }
    #[test]
    fn upgrade_removes_retired_grants_and_preserves_device_access() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let mut old = serde_json::json!({"owner":"owner","auto":true,"devices":{
            "node":{"id":"device","name":"desktop","account":"a","created_at":"now",
            "own":true,"access":"approved","allow_project_files":true,"allow_terminal_control":true}
        }});
        fs::write(&path, old.to_string()).unwrap();
        let auth = Auth::load(&path).unwrap();
        old["devices"]["node"]
            .as_object_mut()
            .unwrap()
            .remove("allow_terminal_control");
        old["devices"]["node"]
            .as_object_mut()
            .unwrap()
            .remove("allow_project_files");
        assert_eq!(serde_json::to_value(auth.policy).unwrap(), old);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap()).unwrap(),
            old
        );
        assert_eq!(
            serde_json::to_value(Auth::load(&path).unwrap().policy).unwrap(),
            old
        );
    }

    #[test]
    #[cfg_attr(all(windows, feature = "embedded-tests"), ignore = "hard links")]
    fn linked_device_store_is_never_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let original = dir.path().join("original");
        fs::write(&original, b"[]").unwrap();
        fs::hard_link(&original, &path).unwrap();
        assert!(Auth::load(&path).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"[]");
    }

    #[test]
    fn invalid_device_store_is_never_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        fs::write(&path, b"broken").unwrap();
        assert!(Auth::load(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"broken");
    }
    #[test]
    fn account_switch_and_disabling_invalidate_grants_but_blocks_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let mut auth = Auth::load(&path).unwrap();
        let node = |key: &str| Node {
            key: key.into(),
            name: key.into(),
            login: "me".into(),
            user: 1,
        };
        let owner = node("owner");
        let mut a = node("a");
        let b = node("b");
        auth.set_auto(&owner, true).unwrap();
        let id = auth.visit(&owner, &a, false).unwrap().unwrap().id;
        let old = auth.visit(&owner, &b, false).unwrap().unwrap().id;
        assert!(auth.current(&node("other"), &a).is_none());
        auth.change(&owner, &id, Access::Blocked).unwrap();
        assert!(auth.change(&owner, &id, Access::Approved).is_err());
        auth.set_auto(&owner, false).unwrap();
        assert!(auth.visit(&owner, &b, true).unwrap().is_none());
        auth.set_auto(&owner, true).unwrap();
        a.login = "renamed".into();
        assert_eq!(
            auth.visit(&owner, &a, true).unwrap().unwrap().access,
            Access::Blocked
        );
        assert_ne!(old, auth.visit(&owner, &b, false).unwrap().unwrap().id);
    }
}
