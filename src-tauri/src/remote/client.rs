//! Desktop access to the personal HTTPS API. No cookies, ambient proxies,
//! general-purpose HTTP bridge or credentials in the webview.
use super::{tailscale, API_PREFIX, MAX_BODY, MAX_RESPONSE};
use reqwest::{header, Client, RequestBuilder, Response};
use serde_json::Value;
use std::{
    future::Future,
    net::SocketAddr,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::OnceCell;

const INVALID: &str = "无效的工作区地址或接口。";
const OFFLINE: &str = "无法连接该工作区，请检查 Tailscale 和对方的远程联机状态。";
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
        (false, ["history-search"]) => &["q", "session_id", "before_ordinal"],
        (false, ["sessions"]) => &["project_id", "limit", "offset", "resume"],
        (false, ["tasks"]) => &["project_id"],
        (false, ["sessions", _, "task-work" | "dispatch-status"]) => &[],
        (false, ["sessions", _, "messages"]) => &["before_ordinal", "after_ordinal", "limit"],
        (false, ["sessions", _, "mailbox"]) => &["cursor", "limit", "filter"],
        (
            false,
            ["directory-version" | "discover" | "status" | "hosts" | "running" | "agents"
            | "projects"],
        )
        | (false, ["sessions" | "projects" | "tasks" | "requests", _])
        | (true, ["access"])
        | (true, ["sessions", _, "mailbox" | "terminal-message" | "resume"]) => &[],
        _ => return Err(INVALID.into()),
    };
    if path.contains('?')
        && (query.is_empty()
            || query.split('&').any(|pair| {
                !pair.split_once('=').is_some_and(|(k, v)| {
                    keys.contains(&k)
                        && !v.is_empty()
                        && if k == "q" {
                            // Only URLSearchParams-encoded search text can use % escapes.
                            url::form_urlencoded::parse(pair.as_bytes())
                                .next()
                                .is_some_and(|(_, text)| {
                                    !text.chars().any(char::is_control)
                                        && url::form_urlencoded::Serializer::new(String::new())
                                            .append_pair("q", &text)
                                            .finish()
                                            == pair
                                })
                        } else {
                            v.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                        }
                })
            }))
    {
        return Err(INVALID.into());
    }
    Ok(())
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

pub(super) fn request(
    status: &tailscale::Status,
    origin: &str,
    path: &str,
    body: Option<Vec<u8>>,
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
    let handshake = matches!(path, "/discover" | "/status");
    // A cold terminal start waits for the original thread to load and
    // acknowledge its first turn. A timeout must never cause a replay.
    let timeout = if body.is_some() && path.ends_with("/terminal-message") {
        30
    } else if handshake {
        15
    } else {
        10
    };
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .resolve_to_addrs(host(origin)?, &addresses)
        .connect_timeout(Duration::from_secs(if handshake { 12 } else { 4 }))
        .timeout(Duration::from_secs(timeout))
        .build()
        .map_err(|_| OFFLINE)?;
    let url = format!("{origin}{API_PREFIX}{}", &path[1..]);
    let builder = match body {
        None => client.get(url),
        Some(bytes) => client
            .post(url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(bytes),
    }
    .header(header::ORIGIN, "tauri://localhost")
    .header("X-NoEnding-Client", "v1");
    Ok(builder)
}

pub(super) async fn envelope(mut response: Response) -> Result<Value, String> {
    let status = response.status();
    match status.as_u16() {
        502 | 503 => return Err("已连接到电脑的私网入口，NoEnding 暂时没有响应。".into()),
        504 => return Err("等待电脑响应超时。".into()),
        _ => {}
    }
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
    let net = discover.await?;
    if !net.network.has_site(origin) {
        return Err(OFFLINE.into());
    }
    let mut builder = request(&net, origin, path, bytes)?;
    if let Some(id) = device_id {
        builder = builder.header("X-NoEnding-Device", id);
    }
    let reply = envelope(send(builder).await?).await?;
    if reply.get("token").is_some() || reply["data"].get("token").is_some() {
        return Err(BAD_REPLY.into());
    }
    Ok(reply)
}

#[tauri::command]
pub(crate) async fn remote_client_hosts() -> Result<Vec<String>, String> {
    Ok(network().await?.network.candidates())
}

#[tauri::command]
pub(crate) async fn remote_client_request(
    origin: String,
    path: String,
    body: Option<Value>,
    device_id: Option<String>,
) -> Result<Value, String> {
    perform(
        &origin,
        &path,
        body,
        device_id.as_deref(),
        network(),
        |request| async { request.send().await.map_err(|_| OFFLINE.to_owned()) },
    )
    .await
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod user_mail_tests {
    use super::*;
    #[test]
    fn user_mail_post_only_allows_the_exact_session_route() {
        assert!(validate("/sessions/session-1/mailbox", true).is_ok());
        assert!(validate(
            "/sessions/session-1/mailbox?filter=task&cursor=8&limit=50",
            false
        )
        .is_ok());
        for path in [
            "/sessions/session-1/mailbox?sender=user",
            "/sessions/session-1/mailbox/extra",
            "/sessions/a%2fb/mailbox",
        ] {
            assert!(validate(path, true).is_err(), "{path}");
        }
    }
}
