//! Desktop access to the personal HTTPS API. No cookies, ambient proxies,
//! general-purpose HTTP bridge or credentials in the webview.
use super::{tailscale, RemoteState, API_PREFIX, MAX_BODY, MAX_RESPONSE};
use crate::{
    cli::{transport, CliResult},
    workspace::{home::NoEndingHome, vault},
};
use reqwest::{header, Client, RequestBuilder, Response};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tauri::State;
use tokio::sync::{OnceCell, RwLock};

const INVALID: &str = "无效的工作区地址或接口。";
const OFFLINE: &str = "无法连接该工作区，请检查 Tailscale 和对方的远程联机状态。";
const STORE_ERROR: &str = "无法安全访问此工作区的本地授权。";
const BAD_REPLY: &str = "工作区响应无效或超过大小上限。";

fn host(origin: &str) -> Result<&str, String> {
    origin
        .strip_prefix("https://")
        .filter(|h| tailscale::valid_dns(h))
        .ok_or_else(|| INVALID.into())
}

// Exact API routes only. Never join user-controlled text as a URL or allow
// encoded separators / dot segments to be interpreted by a proxy.
fn validate(path: &str, post: bool) -> Result<(), String> {
    if path.len() > 8192
        || !path
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'#' | b'\\'))
    {
        return Err(INVALID.into());
    }
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    let parts: Vec<_> = route.strip_prefix('/').ok_or(INVALID)?.split('/').collect();
    if parts.iter().any(|p| {
        p.is_empty()
            || p.len() > 128
            || !p
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    }) {
        return Err(INVALID.into());
    }
    let keys: &[&str] = match (post, parts.as_slice()) {
        (false, ["sessions"]) => &["project_id", "limit"],
        (false, ["tasks"]) => &["project_id"],
        (false, ["sessions", _, "messages"]) => &["before_ordinal", "after_ordinal", "limit"],
        (false, ["sessions", _, "mailbox"]) => &["cursor", "limit"],
        (false, ["status" | "hosts" | "running" | "agents" | "projects"])
        | (false, ["sessions" | "projects" | "tasks" | "requests", _])
        | (true, ["pair" | "logout"])
        | (true, ["sessions", _, "mailbox" | "terminal-message" | "resume"])
        | (true, ["projects", _, "files"]) => &[],
        _ => return Err(INVALID.into()),
    };
    if path.contains('?')
        && (query.is_empty()
            || query.split('&').any(|pair| {
                !pair.split_once('=').is_some_and(|(k, v)| {
                    keys.contains(&k)
                        && !v.is_empty()
                        && v.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                })
            }))
    {
        return Err(INVALID.into());
    }
    Ok(())
}

fn valid_token(secret: &str) -> bool {
    secret.len() == 64
        && secret
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

enum Credential {
    Read,
    Save(String),
    Forget,
}

// The desktop is the only writer. Serialize the short read/modify/publish
// step, never unrelated network operations. Resolve only the known vault alias.
fn credentials(home: &NoEndingHome, origin: &str, op: Credential) -> CliResult<Option<String>> {
    static STORE: Mutex<()> = Mutex::new(());
    let denied = || super::fail("client_store", STORE_ERROR);
    let _guard = STORE.lock().map_err(|_| denied())?;
    let _access = home.acquire_access()?;
    let root = home.root.canonicalize()?;
    let dir = vault::physical(&root, Path::new("runtime/remote"));
    let parent = dir.parent().ok_or_else(denied)?;
    if parent.canonicalize()? != parent {
        return Err(denied());
    }
    if !dir.try_exists()? {
        if !matches!(op, Credential::Save(_)) {
            return Ok(None);
        }
        std::fs::create_dir(&dir).or_else(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Ok(())
            } else {
                Err(e)
            }
        })?;
    }
    if dir.canonicalize()? != dir || !dir.symlink_metadata()?.is_dir() {
        return Err(denied());
    }
    let path = dir.join("clients.json");
    #[cfg(windows)]
    let _pin = crate::platform::file_lock::pin_store(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if dir.metadata()?.mode() & 0o077 != 0 {
            transport::private_dir(&dir)?;
        }
    }
    let mut records: BTreeMap<String, String> = match path.symlink_metadata() {
        Ok(meta) => {
            if !meta.is_file() || meta.len() > 1024 * 1024 {
                return Err(denied());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
                    return Err(denied());
                }
            }
            #[cfg(target_os = "macos")]
            let bytes = {
                use std::{
                    io::Read,
                    os::unix::fs::{MetadataExt, OpenOptionsExt},
                };
                let file = std::fs::File::options()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(&path)?;
                let current = file.metadata()?;
                if current.dev() != meta.dev()
                    || current.ino() != meta.ino()
                    || current.nlink() != 1
                    || current.mode() & 0o077 != 0
                {
                    return Err(denied());
                }
                let mut bytes = vec![];
                file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
                if bytes.len() > 1024 * 1024 {
                    return Err(denied());
                }
                bytes
            };
            #[cfg(not(target_os = "macos"))]
            let bytes = crate::platform::file_lock::read_control(&path)?;
            serde_json::from_slice(&bytes)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e.into()),
    };
    if records
        .iter()
        .any(|(key, value)| host(key).is_err() || !valid_token(value))
    {
        return Err(denied());
    }
    let previous = records.remove(origin);
    match op {
        Credential::Read => return Ok(previous),
        Credential::Forget if previous.is_none() => return Ok(None),
        Credential::Forget => {}
        Credential::Save(secret) => {
            if !valid_token(&secret) {
                return Err(denied());
            }
            records.insert(origin.to_owned(), secret);
        }
    }
    let encoded = serde_json::to_string(&records)?;
    if encoded.len() > 1024 * 1024 {
        return Err(denied());
    }
    transport::publish_private(&path, &encoded)?;
    Ok(previous)
}

// A late pairing must not restore a forgotten token. Reads for the same
// workspace run concurrently, and a slow peer never holds another peer's gate.
fn gate(origin: &str) -> Result<Arc<RwLock<()>>, String> {
    static GATES: Mutex<BTreeMap<String, Weak<RwLock<()>>>> = Mutex::new(BTreeMap::new());
    let mut gates = GATES.lock().map_err(|_| STORE_ERROR)?;
    gates.retain(|_, v| v.strong_count() != 0);
    if let Some(lock) = gates.get(origin).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(RwLock::new(()));
    gates.insert(origin.to_owned(), Arc::downgrade(&lock));
    Ok(lock)
}

async fn network() -> Result<tailscale::Status, String> {
    // Aggregate views can issue several reads at once. Share their in-flight
    // CLI probe, but do not cache a completed route after the callers leave.
    type Probe = OnceCell<Result<tailscale::Status, String>>;
    static ACTIVE: Mutex<Weak<Probe>> = Mutex::new(Weak::new());
    let probe = {
        let mut active = ACTIVE.lock().map_err(|_| OFFLINE)?;
        let probe = active.upgrade().unwrap_or_default();
        *active = Arc::downgrade(&probe);
        probe
    };
    probe
        .get_or_init(|| async {
            tokio::time::timeout(
                Duration::from_secs(6),
                tokio::task::spawn_blocking(tailscale::client_network),
            )
            .await
            .map_err(|_| OFFLINE)?
            .map_err(|_| OFFLINE)?
        })
        .await
        .clone()
}

fn request(
    status: &tailscale::Status,
    origin: &str,
    path: &str,
    body: Option<Vec<u8>>,
    token: Option<&str>,
) -> Result<RequestBuilder, String> {
    let addresses: Vec<_> = status
        .client_addresses(origin)
        .ok_or(OFFLINE)?
        .iter()
        .map(|ip| SocketAddr::new(*ip, 443))
        .collect();
    if addresses.is_empty() {
        return Err(OFFLINE.into());
    }
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .resolve_to_addrs(host(origin)?, &addresses)
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| OFFLINE)?;
    let url = format!("{origin}{API_PREFIX}{}", &path[1..]);
    let mut builder = match body {
        None => client.get(url),
        Some(bytes) => client
            .post(url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(bytes),
    }
    .header(header::ORIGIN, "tauri://localhost")
    .header("X-NoEnding-Client", "v1");
    if let Some(token) = token {
        builder = builder.bearer_auth(token);
    }
    Ok(builder)
}

async fn envelope(mut response: Response) -> Result<Value, String> {
    let status = response.status();
    if status.is_redirection()
        || response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE as u64)
        || !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.split(';').next() == Some("application/json"))
    {
        return Err(BAD_REPLY.into());
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| OFFLINE)? {
        if chunk.len() > MAX_RESPONSE - data.len() {
            return Err(BAD_REPLY.into());
        }
        data.extend_from_slice(&chunk);
    }
    let reply: Value = serde_json::from_slice(&data).map_err(|_| BAD_REPLY)?;
    match reply["ok"].as_bool() {
        Some(true) if status.is_success() && reply.get("data").is_some() => Ok(reply),
        Some(false)
            if reply["error"]["code"].is_string() && reply["error"]["message"].is_string() =>
        {
            Ok(reply)
        }
        _ => Err(BAD_REPLY.into()),
    }
}

async fn perform<F: Future<Output = Result<Response, String>>>(
    home: &NoEndingHome,
    origin: &str,
    path: &str,
    body: Option<Value>,
    device_id: Option<&str>,
    discover: impl Future<Output = Result<tailscale::Status, String>>,
    send: impl FnOnce(RequestBuilder) -> F,
) -> Result<Value, String> {
    host(origin)?;
    validate(path, body.is_some())?;
    if device_id.is_some_and(|id| !uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)) {
        return Err(INVALID.into());
    }
    let bytes = body
        .map(|v| serde_json::to_vec(&v))
        .transpose()
        .map_err(|_| INVALID)?;
    if bytes.as_ref().is_some_and(|v| v.len() > MAX_BODY) {
        return Err(INVALID.into());
    }
    let lock = gate(origin)?;
    let pairing = path == "/pair";
    let logout = path == "/logout";
    let (_write, _read) = if pairing || logout {
        (Some(lock.write().await), None)
    } else {
        (None, Some(lock.read().await))
    };
    // An old page cannot remove a replacement device's local grant. If it
    // specifies the device, wait for the server to confirm before detaching.
    let token = if pairing {
        None
    } else {
        credentials(
            home,
            origin,
            if logout && device_id.is_none() {
                Credential::Forget
            } else {
                Credential::Read
            },
        )
        .map_err(|_| STORE_ERROR)?
    };
    if !pairing && path != "/status" && token.is_none() {
        return Ok(
            json!({"ok":false,"error":{"code":"unauthorized","message":"请先完成桌面设备授权。"}}),
        );
    }
    let mut builder = request(&discover.await?, origin, path, bytes, token.as_deref())?;
    if let Some(id) = device_id {
        builder = builder.header("X-NoEnding-Device", id);
    }
    let reply = envelope(send(builder).await?).await?;
    if pairing && reply["ok"] == true {
        let secret = reply["data"]["token"]
            .as_str()
            .filter(|s| valid_token(s))
            .ok_or(BAD_REPLY)?;
        if reply["data"]["state"] != "pending" {
            return Err(BAD_REPLY.into());
        }
        credentials(home, origin, Credential::Save(secret.into())).map_err(|_| STORE_ERROR)?;
        return Ok(json!({"ok":true,"data":{"state":"pending"}}));
    }
    if reply.get("token").is_some()
        || reply["data"].get("token").is_some()
        || token
            .as_ref()
            .is_some_and(|secret| reply.to_string().contains(secret))
    {
        return Err(BAD_REPLY.into());
    }
    if logout && device_id.is_some() && reply["ok"] == true && reply["data"]["logged_out"] == true {
        credentials(home, origin, Credential::Forget).map_err(|_| STORE_ERROR)?;
    }
    Ok(reply)
}

#[tauri::command]
pub(crate) async fn remote_client_hosts() -> Result<Vec<String>, String> {
    Ok(network().await?.client_origins())
}

#[tauri::command]
pub(crate) async fn remote_client_request(
    remote: State<'_, RemoteState>,
    origin: String,
    path: String,
    body: Option<Value>,
    device_id: Option<String>,
) -> Result<Value, String> {
    perform(
        &remote.home,
        &origin,
        &path,
        body,
        device_id.as_deref(),
        network(),
        |request| async { request.send().await.map_err(|_| OFFLINE.to_owned()) },
    )
    .await
}

#[tauri::command]
pub(crate) async fn remote_client_forget(
    remote: State<'_, RemoteState>,
    origin: String,
) -> Result<(), String> {
    forget(&remote.home, &origin).await
}

async fn forget(home: &NoEndingHome, origin: &str) -> Result<(), String> {
    host(origin)?;
    let lock = gate(origin)?;
    let _write = lock.write().await;
    credentials(home, origin, Credential::Forget).map_err(|_| STORE_ERROR)?;
    Ok(())
}

#[cfg(test)]
mod tests;
