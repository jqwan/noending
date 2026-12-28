//! Optional desktop-owned, loopback-only HTTP service for the mobile PWA.
//! Tailscale Serve terminates HTTPS; the HTTP boundary stays separate from IPC.
pub(crate) mod api;
mod auth;
pub(crate) mod client;
mod history_search;
mod identity;
pub(crate) mod peers;
mod personal;
#[cfg(target_os = "macos")]
mod serve_macos;
#[cfg(windows)]
pub(crate) mod serve_windows;
mod tailscale;

use crate::{
    cli::{CliError, CliResult},
    commands::AppState,
    storage::Db,
    workspace::home::NoEndingHome,
};
use auth::{Access, Auth, Device};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::{Ipv4Addr, TcpListener},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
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
    account: Option<String>,
    auto_connect: bool,
    devices: Vec<Device>,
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
    // Serialize probes and coalesce retries from concurrent mobile requests.
    probe_guard: Arc<Mutex<Option<(u64, Instant)>>>,
    home: NoEndingHome,
    task_db: Arc<std::sync::OnceLock<std::sync::Weak<Db>>>,
}

#[derive(Clone, Copy)]
enum Probe {
    Manual,
    Monitor(u64),
    Incoming(u64),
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
        let _ = crate::workspace::linked_tasks::invalidate(db, None);
        let (start_on_launch, settings_error) = match db.get_setting(START_ON_LAUNCH) {
            Ok(value) => (value.as_deref() == Some("true"), None),
            Err(error) => {
                eprintln!("[noending] could not read remote launch preference: {error}");
                (false, Some("无法读取远程联机的启动设置。".into()))
            }
        };
        let remote = home.remote_dir.clone();
        let (auth, error) = match Auth::load(&remote.join("devices.json")) {
            Ok(auth) => (Some(auth), None),
            Err(_) => (None, Some("设备授权记录无法读取；远程联机已禁用。".into())),
        };
        Self {
            home: home.clone(),
            task_db: Default::default(),
            probe_guard: Arc::new(Mutex::new(None)),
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
        if let Some(state) = app.try_state::<AppState>() {
            let _ = self.task_db.set(Arc::downgrade(&state.db));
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
                if let Some(db) = self.task_db.get().and_then(|db| db.upgrade()) {
                    crate::workspace::linked_tasks::invalidate(&db, None)?;
                }
                peers::pause(&self.home);
            }
            inner.epoch = inner.epoch.wrapping_add(1);
            inner.origin = None;
            inner.tailscale = tailscale::Status::new("unknown", "远程联机已停止。");
            running
        };
        // Epoch invalidation blocks requests immediately; wait briefly for
        // listener release so an ordinary Stop -> Start is reliable.
        if let Some(running) = running {
            let _ = running.stopped.recv_timeout(Duration::from_secs(2));
        }
        self.lock().map(|i| i.status())
    }
    fn check_incoming(
        &self,
        epoch: u64,
        api_request: bool,
        trusted: impl FnOnce() -> bool,
        detect: impl FnOnce(Option<u16>) -> (tailscale::Status, Option<String>),
    ) -> bool {
        let recover = self
            .lock()
            .is_ok_and(|i| i.epoch == epoch && i.running.is_some() && !i.active());
        if (api_request || recover) && !trusted() {
            return false;
        }
        if recover {
            // The route still checks epoch, origin and device authorization.
            let _ = self.probe(Probe::Incoming(epoch), detect);
        }
        true
    }

    fn probe(
        &self,
        trigger: Probe,
        detect: impl FnOnce(Option<u16>) -> (tailscale::Status, Option<String>),
    ) -> CliResult<RemoteStatus> {
        // Serial probes so a slower result cannot replace a newer observation.
        let mut last_retry = self.probe_guard.lock().map_err(|_| unavailable())?;
        let (epoch, port) = {
            let inner = self.lock()?;
            if let Probe::Monitor(epoch) | Probe::Incoming(epoch) = trigger {
                if epoch != inner.epoch || inner.running.is_none() {
                    return Ok(inner.status());
                }
            }
            if matches!(trigger, Probe::Incoming(_))
                && (inner.active()
                    || last_retry.is_some_and(|(epoch, at)| {
                        epoch == inner.epoch && at.elapsed() < Duration::from_secs(2)
                    }))
            {
                return Ok(inner.status());
            }
            (inner.epoch, inner.running.as_ref().map(|r| r.port))
        };
        let (status, origin) = detect(port);
        let mut inner = self.lock()?;
        if inner.epoch == epoch {
            if origin.is_some() {
                *last_retry = None;
            } else if matches!(trigger, Probe::Incoming(_)) {
                *last_retry = Some((epoch, Instant::now()));
            }
            inner.tailscale = status;
            inner.origin = origin;
        }
        Ok(inner.status())
    }
}
impl Inner {
    fn status(&self) -> RemoteStatus {
        let owner = self.tailscale.network.owner.as_ref();
        let (auto_connect, devices) = self
            .auth
            .as_ref()
            .zip(owner)
            .map(|(a, o)| a.summary(o))
            .unwrap_or_default();
        RemoteStatus {
            enabled: self.running.is_some(),
            start_on_launch: self.start_on_launch,
            local_port: self.running.as_ref().map(|r| r.port),
            access_url: self.origin.as_ref().map(|url| format!("{url}/mobile/")),
            tailscale: self.tailscale.clone(),
            account: owner.map(|n| n.login.clone()),
            auto_connect,
            devices,
            error: self.error.clone(),
        }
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
    desktop_work(remote, |remote| {
        remote.probe(Probe::Manual, tailscale::probe)
    })
    .await
}
#[tauri::command]
pub(crate) async fn remote_set_access(
    remote: State<'_, RemoteState>,
    account: String,
    enabled: bool,
    device_id: Option<String>,
) -> Result<RemoteStatus, String> {
    desktop_work(remote, move |remote| {
        remote.probe(Probe::Manual, tailscale::probe)?;
        let mut inner = remote.lock()?;
        let owner = inner
            .tailscale
            .network
            .owner
            .clone()
            .filter(|o| o.login == account && inner.active())
            .ok_or_else(unavailable)?;
        let auth = inner.auth.as_mut().ok_or_else(unavailable)?;
        if let Some(id) = device_id {
            if !enabled {
                if let Some(db) = remote.task_db.get().and_then(|db| db.upgrade()) {
                    crate::workspace::linked_tasks::invalidate(&db, Some(&id))?;
                }
            }
            auth.change(
                &owner,
                &id,
                if enabled {
                    Access::Approved
                } else {
                    Access::Blocked
                },
            )?;
        } else {
            auth.set_auto(&owner, enabled)?;
        }
        peers::personal::prune(&remote.home, &auth.summary(&owner).1)?;
        Ok(inner.status())
    })
    .await
}

#[derive(Clone, Copy)]
struct Endpoint(std::net::SocketAddr, std::net::SocketAddr);
impl Endpoint {
    fn trusted(self) -> bool {
        #[cfg(target_os = "macos")]
        {
            serve_macos::trusted_proxy(self.0, self.1)
        }
        #[cfg(windows)]
        {
            serve_windows::trusted_proxy(self.0, self.1)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            false
        }
    }
}

const MONITOR_INTERVAL: Duration = Duration::from_secs(30);

fn next_probe_delay(ready: bool, retry: &mut Duration) -> Duration {
    if ready {
        *retry = Duration::from_secs(1);
        MONITOR_INTERVAL
    } else {
        let delay = *retry;
        *retry = (delay * 2).min(MONITOR_INTERVAL);
        delay
    }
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
        let mut retry = Duration::from_secs(1);
        loop {
            let remote = monitor_remote.clone();
            let result = tokio::task::spawn_blocking(move || {
                remote.probe(Probe::Monitor(epoch), tailscale::probe)
            })
            .await;
            let ready = matches!(result, Ok(Ok(status)) if status.access_url.is_some());
            tokio::time::sleep(next_probe_delay(ready, &mut retry)).await;
        }
    });
    let mail = tokio::spawn(peers::personal::poll(remote.clone(), app.clone(), epoch));
    let exchange = tokio::spawn(peers::transport::poll(remote.clone(), app.clone(), epoch));
    accept_loop(listener, stop, move |req| {
        handle(req, remote.clone(), app.clone(), epoch)
    })
    .await;
    monitor.abort();
    mail.abort();
    exchange.abort();
}

pub(crate) async fn accept_loop<F, Fut>(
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
                    let Ok(local)=stream.local_addr() else {return};
                    let service=service_fn(move |mut req:Request<Incoming>|{req.extensions_mut().insert(Endpoint(peer,local));route(req)});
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
    let path = req.uri().path();
    let api_request = path.starts_with(API_PREFIX);
    // A cold browser has no retry timer until it can load the page itself.
    // Only a live Serve connection may request an early configuration check.
    if api_request || matches!(path, "/" | "/mobile/" | "/mobile/index.html") {
        let endpoint = req.extensions().get::<Endpoint>().copied();
        let state = remote.clone();
        let valid = tokio::task::spawn_blocking(move || {
            state.check_incoming(
                epoch,
                api_request,
                || endpoint.is_some_and(Endpoint::trusted),
                tailscale::probe,
            )
        })
        .await
        .unwrap_or(false);
        if !valid {
            return Ok(json_response(Err(fail(
                "forbidden",
                "无法核验 Tailscale 转发进程。",
            ))));
        }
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
    // The 30-second Serve monitor is for settings and connection health.
    // Do not use that stale identity map to authorize a network request.
    let snapshot = if path.starts_with(API_PREFIX) {
        match tailscale::client_network() {
            Ok(status) => Some(status),
            Err(_) => return json_response(Err(unavailable())),
        }
    } else {
        None
    };
    route_with(
        remote,
        snapshot.as_ref(),
        epoch,
        method,
        path,
        headers,
        q,
        body,
        |device, segments, own| {
            api::dispatch(
                app,
                &remote.home,
                device,
                own,
                method.as_str(),
                segments,
                q,
                body,
                headers
                    .get(peers::personal::CONTACTS_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix(peers::personal::CONTACTS_PREFIX))
                    .map(|known| {
                        (
                            known,
                            headers
                                .get(peers::personal::EXCLUSIONS_HEADER)
                                .is_some_and(|v| v == "1"),
                            headers
                                .get(peers::personal::STOP_CHECK_HEADER)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default(),
                        )
                    }),
            )
        },
        |path| asset(app, path),
    )
}

#[allow(clippy::too_many_arguments)]
fn route_with(
    remote: &RemoteState,
    snapshot: Option<&tailscale::Status>,
    epoch: u64,
    method: &Method,
    path: &str,
    headers: &header::HeaderMap,
    q: &HashMap<String, String>,
    body: &[u8],
    dispatch: impl FnOnce(&str, &[&str], bool) -> CliResult<Value>,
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
    let network = snapshot.unwrap_or(&inner.tailscale).network.clone();
    if path.starts_with(API_PREFIX)
        && network.owner.as_ref().map(|node| &node.key)
            != inner.tailscale.network.owner.as_ref().map(|node| &node.key)
    {
        return json_response(Err(unavailable()));
    }
    let forbidden = || json_response(Err(fail("forbidden", "请求来源未获授权。")));
    if headers.contains_key(personal::CLIENT) || method == Method::OPTIONS {
        let Some(rest) = path.strip_prefix(API_PREFIX) else {
            return forbidden();
        };
        if !private_host(headers, expected) {
            return forbidden();
        }
        let Some(origin) = personal::origin(headers, method, snapshot.unwrap_or(&inner.tailscale))
        else {
            return forbidden();
        };
        if headers.contains_key(header::AUTHORIZATION)
            || network.verify(headers, expected, Some(origin)).is_none()
        {
            return forbidden();
        }
        if method == Method::OPTIONS {
            return personal::cors(personal::options(), origin);
        }
        let reply = route_api(
            &mut inner,
            &network,
            method,
            rest,
            q,
            body,
            Some(origin),
            headers,
            dispatch,
        );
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
    let reply = route_api(
        &mut inner, &network, method, rest, q, body, None, headers, dispatch,
    );
    if headers.contains_key(header::COOKIE) {
        with_cookie(reply, "", 0)
    } else {
        reply
    }
}

#[allow(clippy::too_many_arguments)]
fn route_api(
    inner: &mut Inner,
    network: &identity::Network,
    method: &Method,
    rest: &str,
    q: &HashMap<String, String>,
    body: &[u8],
    client_origin: Option<&str>,
    headers: &header::HeaderMap,
    dispatch: impl FnOnce(&str, &[&str], bool) -> CliResult<Value>,
) -> HttpResponse {
    let Some(owner) = network.owner.as_ref() else {
        return json_response(Err(unavailable()));
    };
    let Some(node) = network.verify(
        headers,
        inner.origin.as_deref().unwrap_or_default(),
        client_origin,
    ) else {
        return json_response(Err(fail("forbidden", "无法核验设备的 Tailscale 账号。")));
    };
    let Some(auth) = inner.auth.as_mut() else {
        return json_response(Err(unavailable()));
    };
    let invalid = || json_response(Err(fail("invalid_arguments", "请求参数无效。")));
    let request = rest == "access" && method == Method::POST;
    if rest == "discover" && method == Method::GET {
        if !q.is_empty() {
            return invalid();
        }
        return json_response(Ok(json!({"service":"noending","version":1})));
    }
    if rest == "status" && method == Method::GET || request {
        if !q.is_empty() || request && serde_json::from_slice::<Value>(body).ok() != Some(json!({}))
        {
            return invalid();
        }
        let d = match auth.visit(owner, node, request) {
            Ok(v) => v,
            Err(e) => return json_response(Err(e)),
        };
        let grant = d.as_ref().filter(|d| d.access == Access::Approved);
        let state = match d.as_ref().map(|d| d.access) {
            Some(Access::Blocked) => "denied",
            Some(Access::Pending) => "pending",
            Some(Access::Approved) => "approved",
            None if owner.user == node.user => "disabled",
            None => "none",
        };
        return json_response(Ok(
            json!({"authorized":grant.is_some(),"pairing_state":state,
            "history_search":true,
            "device_id":grant.map(|v|&v.id),"device_name":node.name}),
        ));
    }
    let Some(device) = auth
        .current(owner, node)
        .filter(|d| d.access == Access::Approved)
    else {
        return json_response(Err(fail("unauthorized", "当前设备没有访问权限。")));
    };
    if !personal::matches_device(headers, &device.id)
        || (method == Method::POST && !headers.contains_key(personal::DEVICE))
    {
        return json_response(Err(fail(
            "device_mismatch",
            "设备授权已变更，请刷新后重试。",
        )));
    }
    // Only a previously approved device belonging to the same account can
    // pull this computer's outbox. There is no client-supplied sender.
    if rest == "personal-mail"
        && (method != Method::GET
            || !device.own
            || owner.user != node.user
            || owner.key == node.key
            || client_origin != Some("tauri://localhost"))
    {
        return json_response(Err(fail("forbidden", "此设备不能同步个人信箱。")));
    }
    if method == Method::GET && rest == "hosts" {
        if !q.is_empty() {
            return invalid();
        }
        return json_response(Ok(json!(network.candidates())));
    }
    let segments: Vec<_> = rest.split('/').collect();
    if matches!(rest, "pair" | "logout")
        || segments.iter().any(|s| {
            s.is_empty()
                || s.len() > 128
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        return json_response(Err(fail("not_found", "未知接口。")));
    }
    if matches!(segments.as_slice(), ["projects", _, "files", ..]) {
        return json_response(Err(fail("not_found", "未知接口。")));
    }
    json_response(dispatch(
        &device.id,
        &segments,
        device.own && owner.user == node.user,
    ))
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
