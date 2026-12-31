//! Local workbench resources. Only the native desktop invokes this command.
//! App arguments come exclusively from trusted_app, never from panel content.
mod process;
mod shell;
mod site;

use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};

const GRACE: Duration = Duration::from_secs(300);
const SHELL_GRACE: Duration = Duration::from_secs(60);
const LIMIT: usize = 512 * 1024;
type Reply = Result<Value, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn private_env() -> impl Iterator<Item = std::ffi::OsString> {
    std::env::vars_os().map(|(k, _)| k).filter(|k| {
        k.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("NOENDING_")
    })
}

fn directory(raw: &str) -> Result<PathBuf, String> {
    fn local(path: &Path) -> bool {
        #[cfg(windows)]
        {
            use std::path::{Component, Prefix};
            path.is_absolute()
                && matches!(path.components().next(),
                Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        }
        #[cfg(unix)]
        {
            path.is_absolute() && !path.as_os_str().as_encoded_bytes().starts_with(b"//")
        }
    }
    let path = Path::new(raw);
    if !local(path) {
        return Err("需要本机绝对目录".into());
    }
    path.canonicalize()
        .ok()
        .filter(|p| local(p) && p.is_dir())
        .map(|p| crate::platform::paths::normalize_external_path(&p))
        .ok_or_else(|| "本机目录不可用".into())
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("缺少 {key}"))
}

#[derive(Default)]
struct Tail {
    data: VecDeque<u8>,
    end: u64,
    eof: bool,
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Tail>>);
impl Buffer {
    fn append(&self, bytes: &[u8]) {
        let mut tail = self.0.lock().unwrap();
        tail.end += bytes.len() as u64;
        tail.data.extend(bytes);
        let extra = tail.data.len().saturating_sub(LIMIT);
        tail.data.drain(..extra);
    }
    fn drain(&self, mut reader: impl Read + Send + 'static) {
        let output = self.clone();
        thread::spawn(move || {
            let mut chunk = [0; 8192];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => output.append(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            output.0.lock().unwrap().eof = true;
        });
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(self.0.lock().unwrap().data.make_contiguous()).into_owned()
    }
}

#[derive(Deserialize, PartialEq)]
struct Config {
    id: String,
    kind: String,
    directory: String,
    start: Option<Vec<String>>,
    url: Option<String>,
}

struct App {
    config: Config,
    panels: HashSet<String>,
    released: Option<Instant>,
    log: Buffer,
    url: String,
    addresses: Vec<SocketAddr>,
    site: Option<site::Site>,
    service: Option<process::Service>,
}

impl App {
    fn start(config: Config) -> Result<Self, String> {
        let cwd = directory(&config.directory)?;
        let log = Buffer::default();
        let (url, addresses, site, service) = match config.kind.as_str() {
            "static" => {
                let (url, site) = site::serve(&cwd)?;
                (url, vec![], Some(site), None)
            }
            "service" => {
                let pattern = config.url.as_deref().ok_or("没有设置本机服务地址")?;
                let args = config.start.as_deref().ok_or("没有设置启动命令")?;
                let (url, args) = process::resolve_port(pattern, args)?;
                let addresses = process::addresses(&url)?;
                if process::listening(&addresses) {
                    return Err("端口已被占用，请检查本机服务地址".into());
                }
                let service = process::Service::start(&cwd, &args, &log)?;
                (url, addresses, None, Some(service))
            }
            _ => return Err("仅支持已信任的本机服务和静态目录".into()),
        };
        Ok(Self {
            config,
            panels: HashSet::new(),
            released: None,
            log,
            url,
            addresses,
            site,
            service,
        })
    }

    fn running(&mut self) -> bool {
        if self.service.as_mut().is_some_and(|s| s.exited(&self.log)) {
            self.service = None;
        }
        self.site.is_some() || self.service.is_some()
    }
    fn release(&mut self, panel: &str) {
        if self.panels.remove(panel) && self.panels.is_empty() {
            self.released = Some(Instant::now());
        }
    }
}

#[derive(Default)]
struct Runtime {
    apps: HashMap<String, App>,
    shells: HashMap<String, shell::Shell>,
    closed: bool,
}

impl Runtime {
    fn sweep(&mut self, now: Instant) {
        let expired = |time: Option<Instant>, grace| {
            time.is_some_and(|t| now.saturating_duration_since(t) >= grace)
        };
        self.apps.retain(|_, app| {
            app.running();
            !expired(app.released, GRACE)
        });
        // A view may unmount simply because its conversation is no longer
        // on screen. Only reap a detached PTY once its persisted tab is gone.
        self.shells.retain(|id, shell| {
            if !expired(shell.released, SHELL_GRACE) {
                return true;
            }
            shell.released = Some(now);
            crate::workbench::has_shell_tab(id)
        });
    }

    fn acquire(&mut self, id: &str, panel: &str, config: Config) -> Result<Buffer, String> {
        if config.id != id {
            return Err("应用配置不匹配".into());
        }
        if !self
            .apps
            .get_mut(id)
            .is_some_and(|app| app.config == config && app.running())
        {
            self.apps.remove(id);
            self.apps.insert(id.to_owned(), App::start(config)?);
        }
        let app = self.apps.get_mut(id).unwrap();
        app.panels.insert(panel.to_owned());
        app.released = None;
        Ok(app.log.clone())
    }

    fn shell(&mut self, op: &str, req: &Value) -> Reply {
        let id = field(req, "panel_id")?;
        if op == "term_open" {
            let cwd = directory(field(req, "cwd")?)?;
            let reuse = self.shells.get(id).is_some_and(|s| s.cwd == cwd) && req["restart"] != true;
            if !reuse {
                self.shells.remove(id);
                self.shells.insert(id.into(), shell::Shell::new(cwd)?);
            }
            let shell = self.shells.get_mut(id).unwrap();
            shell.released = None;
            shell.lease = uuid::Uuid::new_v4().to_string();
            let replay = if reuse { shell.replay_offset() } else { 0 };
            return Ok(json!({"lease":shell.lease,"replay":replay}));
        }
        let shell = self.current(req)?;
        match op {
            "term_release" => shell.released = Some(Instant::now()),
            "term_read" => return shell.read(req["offset"].as_u64().unwrap_or(0)),
            "term_resize" => shell.resize(req)?,
            _ => return Err("未知终端操作".into()),
        }
        Ok(Value::Null)
    }

    fn current(&mut self, req: &Value) -> Result<&mut shell::Shell, String> {
        let lease = field(req, "lease")?;
        self.shells
            .get_mut(field(req, "panel_id")?)
            .filter(|s| s.lease == lease && s.released.is_none())
            .ok_or_else(|| "终端连接已失效".into())
    }
}

static RUNTIME: LazyLock<Mutex<Runtime>> = LazyLock::new(|| {
    thread::spawn(|| loop {
        thread::sleep(Duration::from_secs(1));
        let Ok(mut runtime) = RUNTIME.lock() else {
            break;
        };
        if runtime.closed {
            break;
        }
        runtime.sweep(Instant::now());
    });
    Mutex::new(Runtime::default())
});

pub(crate) fn close_shell(id: &str) {
    if let Ok(mut runtime) = RUNTIME.lock() {
        runtime.shells.remove(id);
    }
}

pub(crate) fn stop_app(id: &str) {
    if let Ok(mut runtime) = RUNTIME.lock() {
        runtime.apps.remove(id);
    }
}

pub(crate) fn shutdown() {
    if let Ok(mut runtime) = RUNTIME.lock() {
        runtime.closed = true;
        runtime.apps.clear();
        runtime.shells.clear();
    }
}

fn runtime() -> Result<std::sync::MutexGuard<'static, Runtime>, String> {
    let guard = RUNTIME.lock().map_err(|_| "工作台不可用")?;
    if guard.closed {
        return Err("工作台已关闭".into());
    }
    Ok(guard)
}

fn open(id: &str, panel: &str) -> Reply {
    // Serialize the trust check and launch with revocation and shutdown.
    let generation = {
        let mut state = runtime()?;
        let config = serde_json::from_value(crate::workbench::trusted_app(id)?).map_err(err)?;
        state.acquire(id, panel, config)?
    };
    wait_for_open(id, panel, generation)
}

fn wait_for_open(id: &str, panel: &str, generation: Buffer) -> Reply {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        {
            let mut state = runtime()?;
            let app = state
                .apps
                .get_mut(id)
                .filter(|app| Arc::ptr_eq(&generation.0, &app.log.0) && app.panels.contains(panel))
                .ok_or("应用启动已取消")?;
            if !app.running() {
                app.release(panel);
                return Err("服务启动后退出，请查看日志".into());
            }
            if app.addresses.is_empty() || process::listening(&app.addresses) {
                return Ok(json!({"url":app.url}));
            }
            if Instant::now() >= deadline {
                app.release(panel);
                return Err("等待服务启动超时，请检查地址和日志".into());
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn handle(req: Value) -> Reply {
    let op = field(&req, "op")?;
    if op == "term_write" {
        let input = runtime()?.current(&req)?.input.clone();
        let data = req["data"].as_str().ok_or("终端输入无效")?;
        let binary;
        let bytes = if req["binary"] == true {
            binary = data
                .chars()
                .map(|c| u8::try_from(c as u32).map_err(|_| "终端字节无效"))
                .collect::<Result<Vec<_>, _>>()?;
            &binary[..]
        } else {
            data.as_bytes()
        };
        let mut writer = input.lock().map_err(|_| "终端输入不可用")?;
        writer.write_all(bytes).map_err(err)?;
        writer.flush().map_err(err)?;
        return Ok(Value::Null);
    }
    if op.starts_with("term_") {
        return runtime()?.shell(op, &req);
    }
    let id = field(&req, "app_id")?;
    match op {
        "open" => open(id, field(&req, "panel_id")?),
        "release" => {
            let panel = field(&req, "panel_id")?;
            if let Some(app) = runtime()?.apps.get_mut(id) {
                app.release(panel);
            }
            Ok(Value::Null)
        }
        "logs" => {
            Ok(json!({"text":runtime()?.apps.get(id).map(|a|a.log.text()).unwrap_or_default()}))
        }
        "stop" => {
            stop_app(id);
            Ok(Value::Null)
        }
        _ => Err("未知应用操作".into()),
    }
}

// The sole IPC command and its origin check live in panel_window.
pub async fn panel_runtime(request: Value) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || handle(request))
        .await
        .map_err(err)?
}

#[cfg(test)]
mod tests;
