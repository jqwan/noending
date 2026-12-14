//! Optional desktop-owned, loopback-only HTTP service for the mobile PWA.
//! Tailscale Serve terminates HTTPS; the HTTP boundary stays separate from IPC.
pub(crate) mod api;
mod auth;
pub(crate) mod client;
pub(crate) mod peers;
mod personal;
mod tailscale;

use crate::{
    cli::{CliError, CliResult},
    commands::AppState,
    storage::Db,
    workspace::home::NoEndingHome,
};
use auth::{Auth, DeviceView, PairingCode, PairingView};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::{Ipv4Addr, TcpListener},
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Manager, State};

const PORT: u16 = 17863;
const MAX_BODY: usize = 32 * 1024;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const COOKIE: &str = "__Host-noending_remote";
const API_PREFIX: &str = "/api/v1/";
const START_ON_LAUNCH: &str = "remote.start_on_launch";

#[derive(Clone, Serialize)]
pub(crate) struct RemoteStatus {
    enabled: bool,
    start_on_launch: bool,
    local_port: Option<u16>,
    access_url: Option<String>,
    tailscale: tailscale::Status,
    pairing: Option<PairingView>,
    devices: Vec<DeviceView>,
    error: Option<String>,
}

struct Running {
    port: u16,
    stop: tokio::sync::watch::Sender<bool>,
    stopped: std::sync::mpsc::Receiver<()>,
}
struct Inner {
    running: Option<Running>,
    start_on_launch: bool,
    epoch: u64,
    origin: Option<String>,
    tailscale: tailscale::Status,
    auth: Option<Auth>,
    error: Option<String>,
}
#[derive(Clone)]
pub(crate) struct RemoteState {
    inner: Arc<Mutex<Inner>>,
    probe_guard: Arc<Mutex<()>>,
    home: NoEndingHome,
}

fn fail(code: &str, message: &str) -> CliError {
    CliError::new(code, message)
}
fn unavailable() -> CliError {
    fail(
        "remote_unavailable",
        "远程联机尚未启用或私有 HTTPS 尚未确认。",
    )
}

impl RemoteState {
    pub(crate) fn new(home: &NoEndingHome, db: &Db) -> Self {
        let (start_on_launch, settings_error) = match db.get_setting(START_ON_LAUNCH) {
            Ok(value) => (value.as_deref() == Some("true"), None),
            Err(error) => {
                eprintln!("[noending] could not read remote launch preference: {error}");
                (false, Some("无法读取远程联机的启动设置。".into()))
            }
        };
        #[cfg(windows)]
        let remote =
            crate::workspace::vault::physical(&home.root, std::path::Path::new("runtime/remote"));
        #[cfg(not(windows))]
        let remote = home.runtime_dir.join("remote");
        let (auth, error) = match Auth::load(&remote.join("devices.json")) {
            Ok(auth) => (Some(auth), None),
            Err(_) => (None, Some("设备授权记录无法读取；远程联机已禁用。".into())),
        };
        Self {
            home: home.clone(),
            probe_guard: Arc::new(Mutex::new(())),
            inner: Arc::new(Mutex::new(Inner {
                running: None,
                start_on_launch,
                epoch: 0,
                origin: None,
                tailscale: tailscale::Status::new("unknown", "尚未检测 Tailscale。"),
                auth,
                error: error.or(settings_error),
            })),
        }
    }
    fn lock(&self) -> CliResult<std::sync::MutexGuard<'_, Inner>> {
        self.inner
            .lock()
            .map_err(|_| fail("internal_error", "远程联机不可用。"))
    }

    pub(crate) fn restore_on_launch(&self, app: AppHandle) {
        if !self.lock().is_ok_and(|inner| inner.start_on_launch) {
            return;
        }
        if let Err(error) = self.start(app) {
            if let Ok(mut inner) = self.lock() {
                inner.error = Some(format!("未能自动恢复远程联机。{}", error.message));
            }
        }
    }

    fn set_start_on_launch(&self, db: &Db, enabled: bool) -> CliResult<RemoteStatus> {
        let mut inner = self.lock()?;
        db.set_setting(START_ON_LAUNCH, if enabled { "true" } else { "false" })?;
        inner.start_on_launch = enabled;
        Ok(inner.status())
    }

    fn start(&self, app: AppHandle) -> CliResult<RemoteStatus> {
        let mut inner = self.lock()?;
        if inner.auth.is_none() {
            return Err(fail("invalid_device_store", "设备授权记录不可用。"));
        }
        if inner.running.is_some() {
            return Ok(inner.status());
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, PORT))
            .map_err(|_| fail("port_unavailable", "本地远程联机端口不可用。"))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let (stop, rx) = tokio::sync::watch::channel(false);
        let (finished, stopped) = std::sync::mpsc::channel();
        inner.epoch = inner.epoch.wrapping_add(1);
        inner.origin = None;
        inner.tailscale = tailscale::Status::new("unknown", "请检测私有 HTTPS Serve 配置。");
        inner.error = None;
        let epoch = inner.epoch;
        inner.running = Some(Running {
            port,
            stop,
            stopped,
        });
        let remote = self.clone();
        tauri::async_runtime::spawn(async move {
            serve(listener, remote.clone(), app, epoch, rx).await;
            let _ = finished.send(());
            if let Ok(mut inner) = remote.lock() {
                if inner.epoch == epoch && inner.running.is_some() {
                    inner.running = None;
                    inner.origin = None;
                    inner.tailscale = tailscale::Status::new("unknown", "远程服务意外停止。");
                    if let Some(auth) = inner.auth.as_mut() {
                        auth.clear_pairing();
                    }
                    inner.error = Some("远程服务意外停止。".into());
                }
            }
        });
        Ok(inner.status())
    }
    pub(crate) fn stop(&self) -> CliResult<RemoteStatus> {
        let running = {
            let mut inner = self.lock()?;
            let running = inner.running.take();
            if let Some(running) = &running {
                let _ = running.stop.send(true);
                peers::pause(&self.home);
            }
            inner.epoch = inner.epoch.wrapping_add(1);
            inner.origin = None;
            inner.tailscale = tailscale::Status::new("unknown", "远程联机已停止。");
            if let Some(auth) = inner.auth.as_mut() {
                auth.clear_pairing();
            }
            running
        };
        // Epoch invalidation blocks requests immediately; wait briefly for
        // listener release so an ordinary Stop -> Start is reliable.
        if let Some(running) = running {
            let _ = running.stopped.recv_timeout(Duration::from_secs(2));
        }
        self.lock().map(|i| i.status())
    }
    fn probe(&self, expected_epoch: Option<u64>) -> CliResult<RemoteStatus> {
        // Serial probes so a slower result cannot replace a newer observation.
        let _guard = self.probe_guard.lock().map_err(|_| unavailable())?;
        let (epoch, port) = {
            let inner = self.lock()?;
            if expected_epoch.is_some_and(|epoch| epoch != inner.epoch || inner.running.is_none()) {
                return Ok(inner.status());
            }
            (inner.epoch, inner.running.as_ref().map(|r| r.port))
        };
        let (status, origin) = tailscale::probe(port);
        let mut inner = self.lock()?;
        if inner.epoch == epoch {
            if inner.origin != origin {
                if let Some(auth) = inner.auth.as_mut() {
                    auth.clear_pairing();
                }
            }
            inner.tailscale = status;
            inner.origin = origin;
        }
        Ok(inner.status())
    }
}
impl Inner {
    fn status(&self) -> RemoteStatus {
        RemoteStatus {
            enabled: self.running.is_some(),
            start_on_launch: self.start_on_launch,
            local_port: self.running.as_ref().map(|r| r.port),
            access_url: self.origin.as_ref().map(|url| format!("{url}/mobile/")),
            tailscale: self.tailscale.clone(),
            pairing: self.auth.as_ref().and_then(Auth::pairing),
            devices: self.auth.as_ref().map(Auth::devices).unwrap_or_default(),
            error: self.error.clone(),
        }
    }
    fn approve(&mut self, id: &str, allow_project_files: bool) -> CliResult<()> {
        if !self.active() {
            return Err(unavailable());
        }
        let auth = self.auth.as_mut().ok_or_else(unavailable)?;
        if auth
            .pairing()
            .and_then(|p| p.client_origin)
            .is_some_and(|origin| !personal::verified(&origin, &self.tailscale))
        {
            return Err(fail("forbidden", "配对来源已不在当前私网中。"));
        }
        auth.approve(id, allow_project_files)
    }

    fn active(&self) -> bool {
        self.running.is_some() && self.origin.is_some()
    }
}

async fn desktop_work<T: Send + 'static>(
    remote: State<'_, RemoteState>,
    work: impl FnOnce(RemoteState) -> CliResult<T> + Send + 'static,
) -> Result<T, String> {
    let remote = remote.inner().clone();
    tauri::async_runtime::spawn_blocking(move || work(remote).map_err(|e| e.message))
        .await
        .map_err(|_| "远程联机操作失败。".to_string())?
}
#[tauri::command]
pub(crate) async fn remote_status(remote: State<'_, RemoteState>) -> Result<RemoteStatus, String> {
    desktop_work(remote, |remote| remote.lock().map(|i| i.status())).await
}
#[tauri::command]
pub(crate) async fn remote_set_start_on_launch(
    state: State<'_, AppState>,
    remote: State<'_, RemoteState>,
    enabled: bool,
) -> Result<RemoteStatus, String> {
    let db = state.db.clone();
    desktop_work(remote, move |remote| {
        remote.set_start_on_launch(&db, enabled)
    })
    .await
}
#[tauri::command]
pub(crate) async fn remote_start(
    app: AppHandle,
    remote: State<'_, RemoteState>,
) -> Result<RemoteStatus, String> {
    desktop_work(remote, move |remote| remote.start(app)).await
}
#[tauri::command]
pub(crate) async fn remote_stop(remote: State<'_, RemoteState>) -> Result<RemoteStatus, String> {
    desktop_work(remote, |remote| remote.stop()).await
}
#[tauri::command]
pub(crate) async fn remote_probe_tailscale(
    remote: State<'_, RemoteState>,
) -> Result<RemoteStatus, String> {
    desktop_work(remote, |remote| remote.probe(None)).await
}
#[tauri::command]
pub(crate) async fn remote_create_pairing(
    remote: State<'_, RemoteState>,
) -> Result<PairingCode, String> {
    desktop_work(remote, |remote| {
        let mut inner = remote.lock()?;
        if !inner.active() {
            return Err(unavailable());
        }
        Ok(inner.auth.as_mut().ok_or_else(unavailable)?.create())
    })
    .await
}
#[tauri::command]
pub(crate) async fn remote_approve_pairing(
    remote: State<'_, RemoteState>,
    pairing_id: String,
    allow_project_files: Option<bool>,
) -> Result<RemoteStatus, String> {
    desktop_work(remote, move |remote| {
        let mut inner = remote.lock()?;
        inner.approve(&pairing_id, allow_project_files.unwrap_or(false))?;
        Ok(inner.status())
    })
    .await
}
#[tauri::command]
pub(crate) async fn remote_cancel_pairing(
    remote: State<'_, RemoteState>,
    pairing_id: String,
) -> Result<RemoteStatus, String> {
    desktop_work(remote, move |remote| {
        let mut inner = remote.lock()?;
        inner
            .auth
            .as_mut()
            .ok_or_else(unavailable)?
            .cancel(&pairing_id)?;
        Ok(inner.status())
    })
    .await
}
#[tauri::command]
pub(crate) async fn remote_revoke_device(
    remote: State<'_, RemoteState>,
    device_id: String,
) -> Result<RemoteStatus, String> {
    desktop_work(remote, move |remote| {
        let mut inner = remote.lock()?;
        inner
            .auth
            .as_mut()
            .ok_or_else(unavailable)?
            .revoke(&device_id)?;
        Ok(inner.status())
    })
    .await
}

async fn serve(
    listener: TcpListener,
    remote: RemoteState,
    app: AppHandle,
    epoch: u64,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    // Detect changes made outside NoEnding without ever writing Tailscale
    // settings. A failed or conflicting observation withdraws the origin.
    let monitor_remote = remote.clone();
    let monitor = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let remote = monitor_remote.clone();
            let _ = tokio::task::spawn_blocking(move || remote.probe(Some(epoch))).await;
        }
    });
    let exchange = tokio::spawn(peers::transport::poll(remote.clone(), app.clone(), epoch));
    accept_loop(listener, stop, move |req| {
        handle(req, remote.clone(), app.clone(), epoch)
    })
    .await;
    monitor.abort();
    exchange.abort();
}

async fn accept_loop<F, Fut>(
    listener: TcpListener,
    mut stop: tokio::sync::watch::Receiver<bool>,
    route: F,
) where
    F: Fn(Request<Incoming>) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<HttpResponse, Infallible>> + Send + 'static,
{
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
        return;
    };
    if !listener.local_addr().is_ok_and(|a| a.ip().is_loopback()) {
        return;
    }
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _=stop.changed()=>break,
            _=connections.join_next(),if !connections.is_empty()=>{},
            accepted=listener.accept(),if connections.len()<16=>{
                let Ok((stream,peer))=accepted else{break};
                if !peer.ip().is_loopback(){continue;}
                let route=route.clone();
                connections.spawn(async move{
                    let service=service_fn(route);
                    let mut http=http1::Builder::new();
                    http.timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(5))
                        .max_buf_size(16*1024).keep_alive(false);
                    let _=tokio::time::timeout(Duration::from_secs(30),http.serve_connection(TokioIo::new(stream),service)).await;
                });
            }
        }
    }
    connections.abort_all();
}

type HttpResponse = Response<Full<Bytes>>;
fn response(status: StatusCode, content_type: &str, body: impl Into<Bytes>) -> HttpResponse {
    Response::builder().status(status)
        .header(header::CONTENT_TYPE,content_type)
        .header(header::CACHE_CONTROL,"no-store")
        .header("X-Content-Type-Options","nosniff")
        .header("Referrer-Policy","no-referrer")
        .header("X-Frame-Options","DENY")
        .header("Content-Security-Policy","default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; worker-src 'self'; manifest-src 'self'; font-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'")
        .body(Full::new(body.into())).expect("fixed response headers")
}
fn json_response(r: CliResult<Value>) -> HttpResponse {
    let (status, payload) = match r {
        Ok(v) => (StatusCode::OK, json!({"ok":true,"data":v})),
        Err(e) => {
            let status = match e.code.as_str() {
                "unauthorized" | "device_mismatch" => StatusCode::UNAUTHORIZED,
                "forbidden" | "remote_unavailable" | "pairing_invalid" | "pairing_expired" => {
                    StatusCode::FORBIDDEN
                }
                "not_found" => StatusCode::NOT_FOUND,
                "request_running"
                | "request_conflict"
                | "request_interrupted"
                | "operation_rejected" => StatusCode::CONFLICT,
                "invalid_arguments" | "invalid_json" => StatusCode::BAD_REQUEST,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            let message = if status.is_server_error() {
                "远程请求未能确认，请在桌面检查。".into()
            } else {
                e.message
            };
            (
                status,
                json!({"ok":false,"error":{"code":e.code,"message":message}}),
            )
        }
    };
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    if bytes.len() > MAX_RESPONSE {
        return json_response(Err(fail(
            "invalid_arguments",
            "响应超过上限，请缩小查询范围。",
        )));
    }
    response(status, "application/json; charset=utf-8", bytes)
}
fn with_cookie(mut r: HttpResponse, value: &str, max_age: u64) -> HttpResponse {
    if let Ok(v) = header::HeaderValue::from_str(&format!(
        "{COOKIE}={value}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age={max_age}"
    )) {
        r.headers_mut().insert(header::SET_COOKIE, v);
    }
    r
}
fn cookie(headers: &header::HeaderMap) -> Option<String> {
    let mut result = None;
    for value in headers.get_all(header::COOKIE) {
        for part in value.to_str().ok()?.split(';') {
            let Some((key, value)) = part.trim().split_once('=') else {
                continue;
            };
            if key == COOKIE {
                if result.is_some()
                    || value.len() != 64
                    || !value.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return None;
                }
                result = Some(value.to_owned());
            }
        }
    }
    result
}
fn private_host(headers: &header::HeaderMap, expected: &str) -> bool {
    if headers.get_all(header::HOST).iter().count() != 1
        || headers.get_all("tailscale-user-login").iter().count() != 1
        || headers.get_all(header::ORIGIN).iter().count() > 1
        || headers.get_all("sec-fetch-site").iter().count() > 1
    {
        return false;
    }
    let Some(host) = expected.strip_prefix("https://") else {
        return false;
    };
    let Some(request_host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if request_host != host && request_host != format!("{host}:443") {
        return false;
    }
    // Serve includes tailnet-user identity metadata on private requests.
    // It is an additional transport gate, never the application credential.
    headers
        .get("tailscale-user-login")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty())
}

fn allowed_origin(headers: &header::HeaderMap, expected: &str, method: &Method) -> bool {
    if !private_host(headers, expected)
        || headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(personal::CLIENT)
        || method == Method::OPTIONS
    {
        return false;
    }
    if headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !matches!(v, "same-origin" | "none"))
    {
        return false;
    }
    match headers.get(header::ORIGIN) {
        Some(origin) => origin.to_str().ok() == Some(expected),
        None => method == Method::GET,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    code: String,
    name: String,
}

async fn handle(
    req: Request<Incoming>,
    remote: RemoteState,
    app: AppHandle,
    epoch: u64,
) -> Result<HttpResponse, Infallible> {
    if req.uri().path() == peers::transport::PATH {
        if req.headers().contains_key(personal::CLIENT)
            || req.headers().contains_key(personal::DEVICE)
        {
            return Ok(json_response(Err(fail("forbidden", "请求来源未获授权。"))));
        }
        let db = app.state::<AppState>().db.clone();
        let (reply, arrived) = peers::transport::handle(req, remote, db, epoch).await;
        if arrived {
            crate::commands::notify_mailbox_changed(&app);
        }
        return Ok(reply);
    }
    mobile_request(req, move |method, path, headers, q, body| {
        route(&remote, &app, epoch, method, path, headers, q, body)
    })
    .await
}

async fn mobile_request(
    req: Request<Incoming>,
    dispatch: impl FnOnce(&Method, &str, &header::HeaderMap, &HashMap<String, String>, &[u8]) -> HttpResponse
        + Send
        + 'static,
) -> Result<HttpResponse, Infallible> {
    let (parts, body) = req.into_parts();
    let method = parts.method;
    let path = parts.uri.path().to_owned();
    let headers = parts.headers;
    if method != Method::GET && method != Method::POST && method != Method::OPTIONS {
        return Ok(json_response(Err(fail("not_found", "未知接口。"))));
    }
    if method == Method::POST
        && (headers.get_all(header::CONTENT_TYPE).iter().count() != 1
            || !headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.split(';').next() == Some("application/json")))
    {
        return Ok(json_response(Err(fail(
            "invalid_arguments",
            "需要 JSON 请求。",
        ))));
    }
    let bytes = match tokio::time::timeout(
        Duration::from_secs(5),
        Limited::new(body, MAX_BODY).collect(),
    )
    .await
    {
        Ok(Ok(data)) => data.to_bytes(),
        _ => {
            return Ok(json_response(Err(fail(
                "invalid_arguments",
                "请求正文过大或读取失败。",
            ))))
        }
    };
    let query = parts.uri.query().unwrap_or("");
    let mut q = HashMap::new();
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if q.insert(key.into_owned(), value.into_owned()).is_some() {
            return Ok(json_response(Err(fail(
                "invalid_arguments",
                "重复的请求参数。",
            ))));
        }
    }
    let res = tokio::task::spawn_blocking(move || dispatch(&method, &path, &headers, &q, &bytes))
        .await
        .unwrap_or_else(|_| json_response(Err(fail("internal_error", "远程请求失败。"))));
    Ok(res)
}

fn route(
    remote: &RemoteState,
    app: &AppHandle,
    epoch: u64,
    method: &Method,
    path: &str,
    headers: &header::HeaderMap,
    q: &HashMap<String, String>,
    body: &[u8],
) -> HttpResponse {
    route_with(
        remote,
        epoch,
        method,
        path,
        headers,
        q,
        body,
        |device, segments| {
            api::dispatch(
                app,
                &remote.home,
                device,
                method.as_str(),
                segments,
                q,
                body,
            )
        },
        |path| asset(app, path),
    )
}

#[allow(clippy::too_many_arguments)]
fn route_with(
    remote: &RemoteState,
    epoch: u64,
    method: &Method,
    path: &str,
    headers: &header::HeaderMap,
    q: &HashMap<String, String>,
    body: &[u8],
    dispatch: impl FnOnce(&str, &[&str]) -> CliResult<Value>,
    asset: impl FnOnce(&str) -> HttpResponse,
) -> HttpResponse {
    // Hold the desktop-owned authorization lock through each bounded business
    // operation. A revoke/stop that has returned cannot race later dispatch.
    let Ok(mut inner) = remote.lock() else {
        return json_response(Err(unavailable()));
    };
    if inner.epoch != epoch || !inner.active() {
        return json_response(Err(unavailable()));
    }
    let expected = inner.origin.as_deref().unwrap_or_default();
    let forbidden = || json_response(Err(fail("forbidden", "请求来源未获授权。")));
    if headers.contains_key(personal::CLIENT) || method == Method::OPTIONS {
        let Some(rest) = path.strip_prefix(API_PREFIX) else {
            return forbidden();
        };
        if !private_host(headers, expected) {
            return forbidden();
        }
        let Some(origin) = personal::origin(headers, method, &inner.tailscale) else {
            return forbidden();
        };
        if method == Method::OPTIONS {
            return personal::cors(personal::options(), origin);
        }
        // Never downgrade a missing/malformed credential to cookie mode.
        let secret = personal::bearer(headers);
        let reply = if headers.contains_key(header::AUTHORIZATION)
            && (rest == "pair" || secret.is_none())
        {
            json_response(Err(fail("unauthorized", "个人设备凭证无效。")))
        } else {
            route_api(
                &mut inner,
                method,
                rest,
                q,
                body,
                Some(origin),
                headers,
                secret,
                dispatch,
            )
        };
        return personal::cors(reply, origin);
    }
    if !allowed_origin(headers, expected, method) {
        return forbidden();
    }
    if method == Method::GET && path == "/" {
        return Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, "/mobile/")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Full::new(Bytes::new()))
            .unwrap();
    }
    if method == Method::GET && path.starts_with("/mobile/") {
        let reply = asset(path);
        return personal::mobile_policy(reply, expected);
    }
    let Some(rest) = path.strip_prefix(API_PREFIX) else {
        return json_response(Err(fail("not_found", "未知接口。")));
    };
    route_api(
        &mut inner,
        method,
        rest,
        q,
        body,
        None,
        headers,
        cookie(headers).as_deref(),
        dispatch,
    )
}

#[allow(clippy::too_many_arguments)]
fn route_api(
    inner: &mut Inner,
    method: &Method,
    rest: &str,
    q: &HashMap<String, String>,
    body: &[u8],
    client_origin: Option<&str>,
    headers: &header::HeaderMap,
    secret: Option<&str>,
    dispatch: impl FnOnce(&str, &[&str]) -> CliResult<Value>,
) -> HttpResponse {
    let Some(auth) = inner.auth.as_mut() else {
        return json_response(Err(unavailable()));
    };
    let device = auth.authenticate(secret, client_origin);
    match (method.as_str(), rest) {
        ("GET", "status") => {
            if !q.is_empty() {
                return json_response(Err(fail("invalid_arguments", "请求参数无效。")));
            }
            let r = json_response(Ok(
                json!({"authorized":device.is_some(),"pairing_state":auth.state_for(secret,client_origin),
                    "device_id":device.as_ref().map(|d|&d.id),
                    "device_name":device.as_ref().map(|d|&d.name),
                    "allow_project_files":device.as_ref().is_some_and(|d|d.allow_project_files)}),
            ));
            if device.is_some() && client_origin.is_none() {
                return with_cookie(r, secret.unwrap_or_default(), 30 * 86400);
            }
            r
        }
        ("POST", "pair") => {
            if device.is_some() || !q.is_empty() {
                return json_response(Err(fail(
                    "operation_rejected",
                    "当前设备已授权或请求参数无效。",
                )));
            }
            let p: Pair = match serde_json::from_slice(body) {
                Ok(p) => p,
                Err(_) => return json_response(Err(fail("invalid_arguments", "配对参数无效。"))),
            };
            match auth.pair(&p.code, &p.name, client_origin) {
                Ok(secret) if client_origin.is_some() => {
                    json_response(Ok(json!({"state":"pending","token":secret})))
                }
                Ok(secret) => {
                    with_cookie(json_response(Ok(json!({"state":"pending"}))), &secret, 300)
                }
                Err(e) => json_response(Err(e)),
            }
        }
        _ => {
            let Some(device) = device else {
                return json_response(Err(fail("unauthorized", "请先完成桌面设备授权。")));
            };
            if !personal::matches_device(headers, &device.id) {
                return json_response(Err(fail(
                    "device_mismatch",
                    "设备授权已变更，请刷新后重试。",
                )));
            }
            if method == Method::GET && rest == "hosts" {
                if !q.is_empty() {
                    return json_response(Err(fail("invalid_arguments", "请求参数无效。")));
                }
                return json_response(Ok(json!(inner.tailscale.client_origins())));
            }
            if method == Method::POST && rest == "logout" {
                if !q.is_empty() {
                    return json_response(Err(fail("invalid_arguments", "请求参数无效。")));
                }
                return match auth.revoke(&device.id) {
                    Ok(()) if client_origin.is_some() => {
                        json_response(Ok(json!({"logged_out":true})))
                    }
                    Ok(()) => with_cookie(json_response(Ok(json!({"logged_out":true}))), "", 0),
                    Err(e) => json_response(Err(e)),
                };
            }
            let segments: Vec<_> = rest.split('/').collect();
            if segments.iter().any(|s| {
                s.is_empty()
                    || s.len() > 128
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            }) {
                return json_response(Err(fail("not_found", "未知接口。")));
            }
            if matches!(segments.as_slice(), ["projects", _, "files", ..])
                && !device.allow_project_files
            {
                return json_response(Err(fail("forbidden", "该设备未获项目文件访问权限。")));
            }
            json_response(dispatch(&device.id, &segments))
        }
    }
}

fn asset(app: &AppHandle, path: &str) -> HttpResponse {
    let name = if path == "/mobile/" {
        "mobile/index.html"
    } else {
        path.trim_start_matches('/')
    };
    if name.split('/').any(|part| {
        part.is_empty()
            || part == "."
            || part == ".."
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }) {
        return json_response(Err(fail("not_found", "资源不存在。")));
    }
    let mime = match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("webmanifest") => "application/manifest+json",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        _ => return json_response(Err(fail("not_found", "资源不存在。"))),
    };
    // AssetResolver::get has a fallback to the desktop index in production.
    // Require an exact enumerated mobile asset to avoid that fallback.
    let resolver = app.asset_resolver();
    // EmbeddedAssets::iter exposes the stored (Brotli-compressed in release)
    // bytes. Use it only to check membership; get resolves and decompresses.
    let embedded = resolver
        .iter()
        .any(|(key, _)| key.trim_start_matches('/') == name)
        .then(|| resolver.get(name.to_owned()))
        .flatten()
        .map(|asset| asset.bytes);
    #[cfg(debug_assertions)]
    let embedded = embedded.or_else(|| {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../dist/mobile");
        let root = root.canonicalize().ok()?;
        let requested = root
            .join(name.strip_prefix("mobile/")?)
            .canonicalize()
            .ok()?;
        if !requested.starts_with(&root) {
            return None;
        }
        std::fs::read(requested).ok()
    });
    match embedded {
        Some(bytes) if bytes.len() <= MAX_RESPONSE => response(StatusCode::OK, mime, bytes),
        _ => json_response(Err(fail("not_found", "移动端资源尚未构建。"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_start_on_launch_is_saved_separately_from_running_state() {
        let root =
            std::env::temp_dir().join(format!("noending-remote-launch-{}", uuid::Uuid::new_v4()));
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        {
            let db = Db::open(&home.db_path).unwrap();
            let remote = RemoteState::new(&home, &db);
            assert!(!remote.lock().unwrap().status().start_on_launch);
            let saved = remote.set_start_on_launch(&db, true).unwrap();
            assert!(saved.start_on_launch);
            assert!(!saved.enabled);
            assert!(remote.stop().unwrap().start_on_launch);
        }
        {
            let db = Db::open(&home.db_path).unwrap();
            let remote = RemoteState::new(&home, &db);
            assert!(remote.lock().unwrap().status().start_on_launch);
            assert!(
                !remote
                    .set_start_on_launch(&db, false)
                    .unwrap()
                    .start_on_launch
            );
        }
        let db = Db::open(&home.db_path).unwrap();
        let remote = RemoteState::new(&home, &db);
        assert!(!remote.lock().unwrap().status().start_on_launch);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn synthetic_loopback_listener_serves_then_releases_port() {
        // Ephemeral loopback only; no real network/account/Tailscale settings.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        assert!(address.ip().is_loopback());
        let (stop, rx) = tokio::sync::watch::channel(false);
        let worker = tokio::spawn(accept_loop(listener, rx, |_req| async {
            Ok(json_response(Ok(json!({"synthetic":true}))))
        }));
        let result = tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            let mut client = std::net::TcpStream::connect(address).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            client
                .write_all(
                    b"GET /api/v1/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            let mut text = String::new();
            client.read_to_string(&mut text).unwrap();
            text
        })
        .await
        .unwrap();
        assert!(result.starts_with("HTTP/1.1 200"));
        assert!(result.contains("cache-control: no-store"));
        assert!(result.contains("synthetic"));
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(3), worker)
            .await
            .unwrap()
            .unwrap();
        assert!(
            std::net::TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err()
        );
    }

    #[test]
    fn pairing_confirmation_and_revocation_guard_all_business_dispatch() {
        let root =
            std::env::temp_dir().join(format!("noending-remote-route-{}", uuid::Uuid::new_v4()));
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        #[cfg(windows)]
        crate::workspace::vault::windows::prepare(&home).unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let remote = RemoteState::new(&home, &db);
        assert!(!remote.lock().unwrap().status().enabled);
        let (tx, _rx) = tokio::sync::watch::channel(false);
        let (done, stopped) = std::sync::mpsc::channel();
        done.send(()).unwrap();
        let code = {
            let mut state = remote.lock().unwrap();
            state.running = Some(Running {
                port: 17863,
                stop: tx,
                stopped,
            });
            state.epoch = 1;
            state.origin = Some("https://demo.tail.ts.net".into());
            state.tailscale = tailscale::detect(
                &json!({"BackendState":"Running",
                "Self":{"DNSName":"demo.tail.ts.net.","TailscaleIPs":["100.65.0.1"]}}),
                Some(17863),
                || Some(json!({})),
            )
            .0;
            assert_eq!(
                state.tailscale.addresses("demo.tail.ts.net").unwrap().len(),
                1
            );
            state.auth.as_mut().unwrap().create().code
        };
        let mut headers = header::HeaderMap::new();
        headers.insert(header::HOST, "demo.tail.ts.net".parse().unwrap());
        headers.insert(
            "tailscale-user-login",
            "sample@example.invalid".parse().unwrap(),
        );
        headers.insert(header::ORIGIN, "https://demo.tail.ts.net".parse().unwrap());
        let called = std::cell::Cell::new(0);
        let call =
            |headers: &header::HeaderMap, method: &Method, path: &str, body: &[u8], epoch: u64| {
                route_with(
                    &remote,
                    epoch,
                    method,
                    path,
                    headers,
                    &HashMap::new(),
                    body,
                    |_, _| {
                        called.set(called.get() + 1);
                        Ok(json!({"synthetic":true}))
                    },
                    |_| panic!("asset route was not requested"),
                )
            };
        assert_eq!(
            call(&headers, &Method::GET, "/api/v1/sessions", b"", 1).status(),
            StatusCode::UNAUTHORIZED
        );
        let paired = call(
            &headers,
            &Method::POST,
            "/api/v1/pair",
            serde_json::to_vec(&json!({"code":code,"name":"合成手机"}))
                .unwrap()
                .as_slice(),
            1,
        );
        assert_eq!(paired.status(), StatusCode::OK);
        let set_cookie = paired.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(set_cookie.contains("HttpOnly; Secure; SameSite=Strict"));
        headers.insert(
            header::COOKIE,
            set_cookie.split(';').next().unwrap().parse().unwrap(),
        );
        assert_eq!(
            call(&headers, &Method::GET, "/api/v1/sessions", b"", 1).status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(called.get(), 0);
        let id = {
            let mut state = remote.lock().unwrap();
            let auth = state.auth.as_mut().unwrap();
            let id = auth.pairing().unwrap().id;
            auth.approve(&id, false).unwrap();
            id
        };
        let ok = call(&headers, &Method::GET, "/api/v1/sessions", b"", 1);
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(ok.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(called.get(), 1);
        remote
            .lock()
            .unwrap()
            .auth
            .as_mut()
            .unwrap()
            .revoke(&id)
            .unwrap();
        assert_eq!(
            call(&headers, &Method::GET, "/api/v1/sessions", b"", 1).status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(called.get(), 1);
        let stopped = remote.stop().unwrap();
        assert!(stopped.tailscale.addresses("demo.tail.ts.net").is_none());
        assert_eq!(
            call(&headers, &Method::GET, "/api/v1/sessions", b"", 1).status(),
            StatusCode::FORBIDDEN
        );
        assert!(!remote.lock().unwrap().status().enabled);
        drop(remote);
        drop(db);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn origin_requires_exact_private_host_and_same_origin_for_writes() {
        let mut headers = header::HeaderMap::new();
        headers.insert(header::HOST, "demo.tail.ts.net".parse().unwrap());
        headers.insert(
            "tailscale-user-login",
            "sample@example.invalid".parse().unwrap(),
        );
        let expected = "https://demo.tail.ts.net";
        assert!(allowed_origin(&headers, expected, &Method::GET));
        assert!(!allowed_origin(&headers, expected, &Method::POST));
        headers.insert(header::ORIGIN, expected.parse().unwrap());
        assert!(allowed_origin(&headers, expected, &Method::POST));
        headers.insert("sec-fetch-site", "cross-site".parse().unwrap());
        assert!(!allowed_origin(&headers, expected, &Method::GET));
    }
}
