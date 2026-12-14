//! Desktop-owned device records; clear-text credentials never enter persistence.
use crate::cli::{transport, CliError, CliResult};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const PAIRING_MINUTES: i64 = 5;
const MAX_DEVICES: usize = 16;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Device {
    pub id: String,
    pub name: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_origin: Option<String>,
    #[serde(default)]
    allow_project_files: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    token_hash: String,
}

#[derive(Clone, Serialize)]
pub(super) struct DeviceView {
    pub id: String,
    pub name: String,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_origin: Option<String>,
    pub allow_project_files: bool,
}
impl Device {
    fn view(&self) -> DeviceView {
        DeviceView {
            id: self.id.clone(),
            name: self.name.clone(),
            created_at: self.created_at.clone(),
            client_origin: self.client_origin.clone(),
            allow_project_files: self.allow_project_files,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct PairingCode {
    pub code: String,
    pub pairing_id: String,
    pub expires_at: DateTime<Utc>,
}
#[derive(Clone, Serialize)]
pub(super) struct PairingView {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_origin: Option<String>,
    pub expires_at: DateTime<Utc>,
}
struct Pairing {
    id: String,
    code: Option<String>,
    expires_at: DateTime<Utc>,
    attempts: u8,
    pending: Option<Pending>,
}
struct Pending {
    id: String,
    name: String,
    token_hash: String,
    client_origin: Option<String>,
    denied: bool,
}

pub(super) struct Auth {
    path: PathBuf,
    devices: Vec<Device>,
    pairing: Option<Pairing>,
}

fn reject(code: &str, text: &str) -> CliError {
    CliError::new(code, text)
}
fn token() -> String {
    // Two OS-random UUIDs, generated independently.
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
pub(super) fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
// Separate the two credential formats even for older builds that ignore
// client_origin when decoding a device record.
fn device_digest(secret: &str, origin: Option<&str>) -> String {
    match origin {
        None => digest(secret),
        Some(origin) => digest(&format!("noending-client-v1\0{origin}\0{secret}")),
    }
}
fn matches_digest(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}
impl Auth {
    pub fn load(path: &Path) -> CliResult<Self> {
        let devices: Vec<Device> = match crate::platform::file_lock::read_control(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        if devices.len() > MAX_DEVICES
            || devices
                .iter()
                .any(|d| uuid::Uuid::parse_str(&d.id).is_err() || d.token_hash.len() != 64)
        {
            return Err(reject(
                "invalid_device_store",
                "设备授权记录不可用，请检查桌面数据。",
            ));
        }
        Ok(Self {
            path: path.into(),
            devices,
            pairing: None,
        })
    }

    fn commit(&mut self, devices: Vec<Device>) -> CliResult<()> {
        transport::private_dir(self.path.parent().unwrap())?;
        #[cfg(windows)]
        let _store = crate::platform::file_lock::pin_store(&self.path)?;
        transport::publish_private(&self.path, &serde_json::to_string(&devices)?)?;
        self.devices = devices;
        Ok(())
    }
    pub fn devices(&self) -> Vec<DeviceView> {
        self.devices.iter().map(Device::view).collect()
    }
    pub fn clear_pairing(&mut self) {
        self.pairing = None;
    }
    pub fn pairing(&self) -> Option<PairingView> {
        let p = self.pairing.as_ref()?;
        if p.expires_at <= Utc::now() {
            return None;
        }
        let d = p.pending.as_ref().filter(|d| !d.denied)?;
        Some(PairingView {
            id: d.id.clone(),
            name: d.name.clone(),
            client_origin: d.client_origin.clone(),
            expires_at: p.expires_at,
        })
    }
    pub fn create(&mut self) -> PairingCode {
        let code = uuid::Uuid::new_v4().simple().to_string()[..8].to_uppercase();
        let expires_at = Utc::now() + Duration::minutes(PAIRING_MINUTES);
        let pairing_id = uuid::Uuid::new_v4().to_string();
        self.pairing = Some(Pairing {
            id: pairing_id.clone(),
            code: Some(code.clone()),
            expires_at,
            attempts: 0,
            pending: None,
        });
        PairingCode {
            code,
            expires_at,
            pairing_id,
        }
    }
    pub fn pair(&mut self, code: &str, name: &str, origin: Option<&str>) -> CliResult<String> {
        let p = self
            .pairing
            .as_mut()
            .ok_or_else(|| reject("pairing_expired", "请在桌面生成新的配对码。"))?;
        if p.expires_at <= Utc::now() || p.code.is_none() || p.attempts >= 8 {
            return Err(reject(
                "pairing_expired",
                "配对码已失效，请在桌面重新生成。",
            ));
        }
        p.attempts += 1;
        if !matches_digest(
            p.code.as_deref().unwrap_or_default(),
            &code.trim().to_uppercase(),
        ) {
            return Err(reject("pairing_invalid", "配对码不正确。"));
        }
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(reject("invalid_arguments", "设备名称需为 1～64 个字符。"));
        }
        let secret = token();
        p.code = None;
        p.pending = Some(Pending {
            id: p.id.clone(),
            name: name.into(),
            token_hash: device_digest(&secret, origin),
            client_origin: origin.map(str::to_owned),
            denied: false,
        });
        Ok(secret)
    }
    pub fn approve(&mut self, id: &str, allow_project_files: bool) -> CliResult<()> {
        let p = self
            .pairing
            .as_ref()
            .filter(|p| p.expires_at > Utc::now())
            .and_then(|p| p.pending.as_ref())
            .filter(|p| !p.denied && p.id == id)
            .ok_or_else(|| reject("pairing_expired", "配对请求已失效。"))?;
        if self.devices.len() >= MAX_DEVICES {
            return Err(reject("device_limit", "已达到授权设备上限。"));
        }
        let mut devices = self.devices.clone();
        devices.push(Device {
            id: p.id.clone(),
            name: p.name.clone(),
            created_at: Utc::now().to_rfc3339(),
            token_hash: p.token_hash.clone(),
            client_origin: p.client_origin.clone(),
            allow_project_files,
        });
        self.commit(devices)?;
        self.pairing = None;
        Ok(())
    }
    pub fn cancel(&mut self, id: &str) -> CliResult<()> {
        let p = self
            .pairing
            .as_mut()
            .filter(|p| p.id == id)
            .ok_or_else(|| reject("pairing_expired", "配对请求已失效。"))?;
        p.code = None;
        if let Some(pending) = p.pending.as_mut() {
            pending.denied = true;
        }
        Ok(())
    }
    pub fn revoke(&mut self, id: &str) -> CliResult<()> {
        let devices: Vec<_> = self
            .devices
            .iter()
            .filter(|d| d.id != id)
            .cloned()
            .collect();
        self.commit(devices)
    }
    pub fn authenticate(&self, secret: Option<&str>, origin: Option<&str>) -> Option<DeviceView> {
        let hash = device_digest(secret.filter(|s| s.len() == 64)?, origin);
        self.devices
            .iter()
            .find(|d| d.client_origin.as_deref() == origin && matches_digest(&d.token_hash, &hash))
            .map(Device::view)
    }
    pub fn state_for(&self, secret: Option<&str>, origin: Option<&str>) -> &'static str {
        if self.authenticate(secret, origin).is_some() {
            return "approved";
        }
        let Some(secret) = secret else {
            return "none";
        };
        let Some(p) = self.pairing.as_ref() else {
            return "expired";
        };
        let Some(d) = p.pending.as_ref() else {
            return "expired";
        };
        if d.client_origin.as_deref() != origin
            || !matches_digest(&d.token_hash, &device_digest(secret, origin))
            || p.expires_at <= Utc::now()
        {
            return "expired";
        }
        if d.denied {
            "denied"
        } else {
            "pending"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_expiry_and_attempt_limit_do_not_grant_access() {
        let root =
            std::env::temp_dir().join(format!("noending-remote-cancel-{}", uuid::Uuid::new_v4()));
        let mut auth = Auth::load(&root.join("devices.json")).unwrap();
        let ticket = auth.create();
        auth.cancel(&ticket.pairing_id).unwrap();
        assert!(auth.pair(&ticket.code, "手机", None).is_err());
        let ticket = auth.create();
        let secret = auth.pair(&ticket.code, "手机", None).unwrap();
        auth.cancel(&ticket.pairing_id).unwrap();
        assert_eq!(auth.state_for(Some(&secret), None), "denied");
        assert!(auth.approve(&ticket.pairing_id, false).is_err());
        let ticket = auth.create();
        auth.pairing.as_mut().unwrap().expires_at = Utc::now() - Duration::seconds(1);
        assert!(auth.pair(&ticket.code, "手机", None).is_err());
        let ticket = auth.create();
        for _ in 0..8 {
            assert!(auth.pair("invalid", "手机", None).is_err());
        }
        assert!(auth.pair(&ticket.code, "手机", None).is_err());
        assert!(auth.devices().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn linked_device_stores_cannot_supply_or_receive_approvals() {
        let root = tempfile::tempdir().unwrap();
        let store = root.path().join("remote");
        let file = store.join("devices.json");
        let mut auth = Auth::load(&file).unwrap();
        let other = root.path().join("outside");
        std::fs::create_dir(&other).unwrap();
        let original = other.join("devices.json");
        std::fs::write(&original, "[]").unwrap();
        junction::create(&other, &store).unwrap();
        assert!(Auth::load(&file).is_err());
        assert!(auth.commit(vec![]).is_err());
        junction::delete(&store).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::hard_link(&original, &file).unwrap();
        assert!(Auth::load(&file).is_err());
        assert_eq!(std::fs::read(&original).unwrap(), b"[]");
    }

    #[cfg(windows)]
    #[test]
    fn locked_device_store_keeps_memory_and_disk_in_sync_until_revoke_succeeds() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("devices.json");
        let mut auth = Auth::load(&file).unwrap();
        let code = auth.create().code;
        let secret = auth.pair(&code, "phone", None).unwrap();
        let id = auth.pairing().unwrap().id;
        auth.approve(&id, false).unwrap();
        let lock = std::fs::File::options()
            .read(true)
            .share_mode(1)
            .open(&file)
            .unwrap();
        assert!(auth.revoke(&id).is_err());
        assert!(auth.authenticate(Some(&secret), None).is_some());
        assert!(Auth::load(&file)
            .unwrap()
            .authenticate(Some(&secret), None)
            .is_some());
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
        drop(lock);
        auth.revoke(&id).unwrap();
        assert!(Auth::load(&file)
            .unwrap()
            .authenticate(Some(&secret), None)
            .is_none());
    }

    #[test]
    fn legacy_devices_keep_cookie_access_only_and_default_to_no_project_files() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("devices.json");
        let cookie = token();
        let saved = serde_json::json!([{
            "id":uuid::Uuid::new_v4().to_string(),"name":"original","created_at":"2026-01-01",
            "token_hash":digest(&cookie)
        }]);
        transport::publish_private(&file, &saved.to_string()).unwrap();
        let mut auth = Auth::load(&file).unwrap();
        let original = auth.authenticate(Some(&cookie), None).unwrap();
        assert!(!original.allow_project_files);
        assert!(auth
            .authenticate(Some(&cookie), Some("tauri://localhost"))
            .is_none());
        let ticket = auth.create();
        let other = auth
            .pair(&ticket.code, "new", Some("tauri://localhost"))
            .unwrap();
        auth.approve(&ticket.pairing_id, true).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(!saved.contains(&other));
        assert!(!saved.contains(&digest(&other)));
        let auth = Auth::load(&file).unwrap();
        assert!(
            !auth
                .authenticate(Some(&cookie), None)
                .unwrap()
                .allow_project_files
        );
        assert!(
            auth.authenticate(Some(&other), Some("tauri://localhost"))
                .unwrap()
                .allow_project_files
        );
    }

    #[test]
    fn pairing_requires_approval_and_devices_survive_restart_until_revoked() {
        let root =
            std::env::temp_dir().join(format!("noending-remote-auth-{}", uuid::Uuid::new_v4()));
        let file = root.join("devices.json");
        let mut auth = Auth::load(&file).unwrap();
        let code = auth.create().code;
        let secret = auth.pair(&code, "手机", None).unwrap();
        assert!(auth.pair(&code, "其他", None).is_err());
        assert!(auth.authenticate(Some(&secret), None).is_none());
        assert_eq!(auth.state_for(Some(&secret), None), "pending");
        let id = auth.pairing().unwrap().id;
        auth.approve(&id, false).unwrap();
        assert!(auth.authenticate(Some(&secret), None).is_some());
        assert!(!std::fs::read_to_string(&file).unwrap().contains(&secret));
        let mut reopened = Auth::load(&file).unwrap();
        assert!(reopened.authenticate(Some(&secret), None).is_some());
        reopened.revoke(&id).unwrap();
        assert!(Auth::load(&file)
            .unwrap()
            .authenticate(Some(&secret), None)
            .is_none());
        let _ = std::fs::remove_dir_all(root);
    }
}
