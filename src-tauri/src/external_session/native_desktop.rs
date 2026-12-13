//! Native desktop MCP connectors use macOS process evidence at the socket boundary.
//! No launch secret. Each application must prove its live transport and publisher.
mod apps;
use super::mcp_config::{config_conflict, managed_server_matches, relocated_server_matches};
pub(super) use apps::managed_profile;
pub(crate) mod external_cli;
mod installation;
pub(crate) use installation::{
    refresh_installed_desktop, remember_service_desktop, service_desktop,
};

// Bump for a new MCP catalog, wire format or security policy. Compatible
// builds share a signed file, including when switching debug/release.
pub(crate) const CONNECTOR_REVISION: u32 = super::TOOL_REVISION;

// Recognize only our exact paths. This is for config migration, never a
// substitute for checking the live process, manifest and signature.
pub(crate) fn connector_revision(base: &Path, executable: &Path) -> Option<u32> {
    if executable == base.join("ne") {
        return Some(2); // historical unversioned v2/v3
    }
    (3..=CONNECTOR_REVISION).find(|v| executable == base.join(format!("v{v}/ne")))
}

use super::{trusted_launch, ExternalHost};
use crate::{
    cli::{self, service::Command, CliError, CliResult},
    platform::connector_process::{connector_owner, track_connector, ProcessIdentity},
    workspace::home::NoEndingHome,
};
use apps::{spec, AppSpec};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::{
            ffi::OsStrExt,
            fs::OpenOptionsExt,
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    process::{Command as ProcessCommand, Stdio},
    sync::Mutex,
    time::Duration,
};
use uuid::Uuid;

const PLUGIN_NAME: &str = "noending-session-mailbox";
const LEGACY_SERVER: &str = "noending_session_mailbox";
const SOCKET: &str = "mcp.sock";
// An endpoint from another Home must fail before the connector transmits data.
// Never obtain the expected lock location from the discovery record itself.
fn owner_path(home: &NoEndingHome, host: ExternalHost) -> PathBuf {
    installation::directory(home).join(format!("{}.lock", host.connector_name()))
}
const LIMIT: usize = 4 * 1024 * 1024;
const SERVER_TIMEOUT: Duration = Duration::from_secs(2);

unsafe extern "C" {
    fn noending_native_desktop_socket_peer(fd: RawFd) -> libc::pid_t;
    fn noending_native_desktop_verify_code(
        pid: libc::pid_t,
        requirement: *const libc::c_char,
    ) -> bool;
    fn noending_native_desktop_resource_sealed(
        seal: *const u8,
        length: usize,
        resource: *const libc::c_char,
    ) -> bool;
    fn noending_native_desktop_match_stdio(
        child: libc::pid_t,
        parent: libc::pid_t,
        pipes: bool,
    ) -> bool;
    fn noending_native_desktop_file_hash(path: *const libc::c_char, hash: *mut u8) -> bool;
    fn noending_native_desktop_live_hash(
        pid: libc::pid_t,
        hash: *mut u8,
        require_runtime: bool,
    ) -> bool;
}

pub(super) fn available(host: ExternalHost) -> bool {
    cfg!(target_arch = "aarch64")
        && spec(host).is_some_and(|app| Path::new(app.bundle).join(app.gui.executable).is_file())
}

/// A desktop-only installation may have no stand-alone Codex CLI in PATH.
pub(crate) fn bundled_codex_cli() -> Option<PathBuf> {
    let host = ExternalHost::Codex;
    let profile = spec(host)?;
    let bundle = verified_bundle(host, profile).ok()?;
    Some(bundle.join(profile.workers.first()?.executable))
}

fn verified_bundle(host: ExternalHost, profile: &AppSpec) -> CliResult<PathBuf> {
    let unsupported = || {
        CliError::new(
            "unverified_native_desktop_app",
            "无法核验运行工具的官方签名和会话身份组件。",
        )
    };
    if !available(host) {
        return Err(unsupported());
    }
    let app = Path::new(profile.bundle).canonicalize()?;
    let signature = ProcessCommand::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "-R"])
        .arg(format!("={}", profile.requirement(&profile.gui)))
        .arg(&app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !signature.success() || !sealed_identity_resources(&app, profile.identity_resources) {
        return Err(unsupported());
    }
    Ok(app)
}

fn sealed_identity_resources(app: &Path, resources: &[&str]) -> bool {
    let contents = app.join("Contents");
    let Ok(seal) = fs::read(contents.join("_CodeSignature/CodeResources")) else {
        return false;
    };
    resources.iter().all(|path| {
        // The bundle verification checks the contents against the vendor's seal.
        // Require an actual sealed file for the code that supplies session identity.
        fs::symlink_metadata(contents.join(path)).is_ok_and(|metadata| metadata.is_file())
            && CString::new(*path).is_ok_and(|path| unsafe {
                noending_native_desktop_resource_sealed(seal.as_ptr(), seal.len(), path.as_ptr())
            })
    })
}

pub(crate) fn process_path(identity: &ProcessIdentity) -> Option<PathBuf> {
    let mut bytes = [0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length = unsafe {
        libc::proc_pidpath(
            identity.pid() as _,
            bytes.as_mut_ptr().cast(),
            bytes.len() as _,
        )
    };
    if length <= 0 || !identity.is_live() {
        return None;
    }
    let path = std::ffi::CStr::from_bytes_until_nul(&bytes).ok()?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
}

fn signed_process(identity: &ProcessIdentity, path: &Path, requirement: &str) -> bool {
    let Ok(requirement) = CString::new(requirement) else {
        return false;
    };
    process_path(identity).as_deref() == Some(path)
        && unsafe { noending_native_desktop_verify_code(identity.pid() as _, requirement.as_ptr()) }
        && identity.is_live()
}

type CodeHash = [u8; 20];

fn hardened_file(path: &Path) -> Option<CodeHash> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut hash = CodeHash::default();
    unsafe { noending_native_desktop_file_hash(path.as_ptr(), hash.as_mut_ptr()) }.then_some(hash)
}

fn hardened_process(identity: &ProcessIdentity) -> Option<CodeHash> {
    let mut hash = CodeHash::default();
    (unsafe { noending_native_desktop_live_hash(identity.pid() as _, hash.as_mut_ptr(), true) }
        && identity.is_live())
    .then_some(hash)
}

fn peer(stream: &UnixStream) -> Option<ProcessIdentity> {
    let pid = unsafe { noending_native_desktop_socket_peer(stream.as_raw_fd()) };
    u32::try_from(pid)
        .ok()
        .filter(|pid| *pid > 1)
        .and_then(ProcessIdentity::for_pid)
}

fn for_lock(path: &Path, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    Ok(file)
}

fn lock_dir(home: &NoEndingHome, host: ExternalHost) -> PathBuf {
    trusted_launch::connector_directory(home, host)
}

fn connector_lock(home: &NoEndingHome, host: ExternalHost, id: Uuid) -> PathBuf {
    lock_dir(home, host).join(format!("{id}.lock"))
}

fn discovery(home: &NoEndingHome, host: ExternalHost) -> PathBuf {
    home.runtime_dir
        .join(format!("{}-native-desktop.json", host.connector_name()))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    lock: Uuid,
    host: ExternalHost,
    native_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<external_cli::Turn>,
    command: Command,
    request_id: Option<String>,
}

fn read_frame(stream: &mut UnixStream) -> CliResult<Vec<u8>> {
    let mut size = [0; 4];
    stream.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    if size > LIMIT {
        return Err(CliError::new("invalid_request", "桌面信箱请求过长"));
    }
    let mut data = vec![0; size];
    stream.read_exact(&mut data)?;
    Ok(data)
}

fn write_frame(stream: &mut UnixStream, data: &[u8]) -> CliResult<()> {
    if data.len() > LIMIT {
        return Err(CliError::new("invalid_request", "桌面信箱消息过长"));
    }
    stream.write_all(&(data.len() as u32).to_be_bytes())?;
    stream.write_all(data)?;
    Ok(())
}

struct Socket {
    listener: UnixListener,
    directory: tempfile::TempDir,
    _owner: File,
}

impl Socket {
    fn bind(owner_path: &Path) -> CliResult<Self> {
        let directory = tempfile::Builder::new()
            .prefix("noending-native-")
            .tempdir_in("/tmp")?;
        let owner = match for_lock(owner_path, true) {
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => for_lock(owner_path, false)?,
            result => result?,
        };
        track_connector(&owner)?;
        let listener = UnixListener::bind(directory.path().join(SOCKET))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            directory,
            _owner: owner,
        })
    }
}

fn paired_stdio(connector: &ProcessIdentity, agent: &ProcessIdentity, profile: &AppSpec) -> bool {
    unsafe {
        noending_native_desktop_match_stdio(
            connector.pid() as _,
            agent.pid() as _,
            profile.uses_pipes,
        )
    }
}

/// Require the GUI registered with Launch Services, not just a command-line
/// invocation of an otherwise valid Electron binary running as Node.
fn gui_for_connector(host: ExternalHost, connector: &ProcessIdentity) -> Option<ProcessIdentity> {
    use objc2_app_kit::NSRunningApplication;
    use objc2_foundation::NSString;
    let profile = spec(host)?;
    let app = Path::new(profile.bundle);
    let agent = connector.parent()?;
    if !paired_stdio(connector, &agent, profile) {
        return None;
    }
    let mut worker = agent.clone();
    for expected in profile.workers {
        if !signed_process(
            &worker,
            &app.join(expected.executable),
            &profile.requirement(expected),
        ) {
            return None;
        }
        worker = worker.parent()?;
    }
    // ChatGPT runs the backend either directly or via its signed helper.
    if host == ExternalHost::Codex && process_path(&worker)? != app.join(profile.gui.executable) {
        let helper = &apps::CODEX_HELPER;
        let path = app.join(helper.executable).canonicalize().ok()?;
        if !path.starts_with(app) || !signed_process(&worker, &path, &profile.requirement(helper)) {
            return None;
        }
        worker = worker.parent()?;
    }
    if !signed_process(
        &worker,
        &app.join(profile.gui.executable),
        &profile.requirement(&profile.gui),
    ) {
        return None;
    }
    let running = objc2::rc::autoreleasepool(|_| {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
            profile.gui.identifier,
        ))
        .iter()
        .any(|app| !app.isTerminated() && app.processIdentifier() == worker.pid() as i32)
    });
    (running && worker.is_live() && connector.parent().as_ref() == Some(&agent)).then_some(worker)
}

struct Listener {
    connector: installation::Connector,
    socket: Socket,
    verified_gui: Option<ProcessIdentity>,
}

impl Listener {
    fn verify_origin(&mut self, host: ExternalHost, connector: &ProcessIdentity) -> bool {
        if !self.connector.matches(connector, false) {
            return false;
        }
        let Some(gui) = gui_for_connector(host, connector) else {
            return false;
        };
        if self.verified_gui.as_ref() != Some(&gui) {
            let Some(profile) = spec(host) else {
                return false;
            };
            if verified_bundle(host, profile).is_err()
                || gui_for_connector(host, connector).as_ref() != Some(&gui)
            {
                return false;
            }
            self.verified_gui = Some(gui);
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Desktop {
    listeners: Mutex<HashMap<ExternalHost, Listener>>,
    setup: Mutex<()>,
}

impl Desktop {
    pub(super) fn connected(&self, host: ExternalHost) -> bool {
        let Ok(state) = self.listeners.try_lock() else {
            return false;
        };
        state
            .get(&host)
            .and_then(|l| l.verified_gui.as_ref())
            .is_some_and(ProcessIdentity::is_live)
    }

    pub(super) fn detach(&self, home: &NoEndingHome) {
        let mut state = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
        for host in state.drain().map(|(host, _)| host) {
            let _ = fs::remove_file(discovery(home, host));
        }
    }

    pub(super) fn prepare(&self, home: &NoEndingHome, host: ExternalHost) -> CliResult<()> {
        let _setup = self.setup.lock().unwrap_or_else(|e| e.into_inner());
        let cli_enabled = external_cli::configured(host);
        if !cli_enabled && !available(host) {
            return Err(host.access_required());
        }
        let connector = installation::install(home, host)?;
        // Keep existing trusted application commands stable across the vault
        // move. Verification above still compares the physical executable.
        let command =
            crate::workspace::vault::logical(&home.root.canonicalize()?, connector.executable());
        apps::prepare_config(host, home, &command)?;
        self.publish(home, host, connector)
    }

    pub(super) fn restore(&self, home: &NoEndingHome, host: ExternalHost) -> CliResult<()> {
        // One CLI can be the only managed host in this Home. Do not create
        // discovery endpoints or probe unrelated applications merely because
        // they share its installer. Preserve previously published live routes.
        if !discovery(home, host).is_file()
            && !trusted_launch::LaunchAuthorization::path(home, host).is_file()
            && !managed_profile(home, host)
        {
            return Ok(());
        }
        if let Some(connector) = installation::installed(home, host) {
            self.publish(home, host, connector)?;
        }
        Ok(())
    }

    fn publish(
        &self,
        home: &NoEndingHome,
        host: ExternalHost,
        connector: installation::Connector,
    ) -> CliResult<()> {
        let mut state = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
        if !trusted_launch::LaunchAuthorization::load(home, host)?.enabled {
            return Ok(());
        }
        if let Some(active) = state.get_mut(&host) {
            active.connector = connector;
            return Ok(());
        }
        let socket = Socket::bind(&owner_path(home, host))?;
        let endpoint = installation::Endpoint::current(socket.directory.path().to_owned())
            .ok_or_else(|| host.access_required())?;
        trusted_launch::write_private_atomic(
            &discovery(home, host),
            &serde_json::to_string(&endpoint)?,
        )?;
        state.insert(
            host,
            Listener {
                socket,
                connector,
                verified_gui: None,
            },
        );
        Ok(())
    }

    pub(super) fn serve_pending(
        &self,
        home: &NoEndingHome,
        host: ExternalHost,
        dispatch: impl FnOnce(
            String,
            Command,
            Option<String>,
            Option<external_cli::Source>,
            (String, &mut bool),
        ) -> CliResult<Value>,
    ) {
        let Ok(mut state) = self.listeners.try_lock() else {
            return;
        };
        let Some(listener) = state.get_mut(&host) else {
            return;
        };
        let Ok((mut stream, _)) = listener.socket.listener.accept() else {
            return;
        };
        if stream.set_nonblocking(false).is_err()
            || stream.set_read_timeout(Some(SERVER_TIMEOUT)).is_err()
            || stream.set_write_timeout(Some(SERVER_TIMEOUT)).is_err()
        {
            return;
        }
        let denied = || host.access_required();
        let result = (|| {
            let identity = peer(&stream).ok_or_else(denied)?;
            let connection = format!("native-{}", identity.pid());
            let mut request: Request = serde_json::from_slice(&read_frame(&mut stream)?)?;
            if request.host != host {
                return Err(denied());
            }
            let file =
                for_lock(&connector_lock(home, host, request.lock), false).map_err(|_| denied())?;
            if peer(&stream).as_ref() != Some(&identity)
                || connector_owner(&file).as_ref() != Some(&identity)
            {
                return Err(denied());
            }
            // Choose the proof family from the kernel parent, never by trying
            // a weaker verifier after the desktop proof has failed.
            let source = if identity
                .parent()
                .and_then(|p| process_path(&p))
                .is_some_and(|p| external_cli::standalone(host, &p))
            {
                if !listener.connector.matches(&identity, true) {
                    return Err(denied());
                }
                Some(external_cli::verify(
                    host,
                    identity,
                    &request.native_id,
                    request
                        .turn
                        .take()
                        .ok_or_else(|| external_cli::missing_turn(host))?,
                )?)
            } else {
                if !listener.verify_origin(host, &identity) {
                    return Err(denied());
                }
                None
            };
            Ok((request, source, connection))
        })();
        drop(state);
        if matches!(&result,Err(e) if e.code=="pending_native_record") {
            let _ = write_frame(&mut stream, br#"{"pending_native_record":true}"#);
            return;
        }
        let mut notice = false;
        let result = result.and_then(|(request, source, connection)| {
            dispatch(
                request.native_id,
                request.command,
                request.request_id,
                source,
                (connection, &mut notice),
            )
        });
        let mut response = cli::envelope(result);
        if notice && response["ok"] == true {
            response["mailbox_hint"] = Value::Bool(true);
        }
        let _ = write_frame(&mut stream, response.to_string().as_bytes());
    }
}

pub(super) fn call(
    home: &NoEndingHome,
    host: ExternalHost,
    native_id: String,
    turn: Option<external_cli::Turn>,
    command: Command,
    request_id: Option<String>,
    notice: &mut bool,
) -> CliResult<Value> {
    let denied = || host.access_required();
    crate::background::service::ensure_for_connector(home, &command)?;
    let unavailable = || {
        if matches!(crate::background::service::probe(home), Ok(info) if info["state"] == "stopped")
        {
            return crate::background::service::not_running();
        }
        CliError::new(
            "desktop_unavailable",
            "当前工作区的会话连接器暂时不可用。请用 ne service status 检查后台，待连接恢复后重试。",
        )
    };
    let route = discovery(home, host);
    if !route.is_file()
        && !matches!(command, Command::Status | Command::RuntimeList)
        && matches!(crate::background::service::probe(home), Ok(info) if info["state"]=="starting")
    {
        // Only wait for a concurrent launch before sending any data.
        crate::background::service::execute(
            home,
            true,
            crate::session_control::ServiceOperation::Start,
        )?;
    }
    let endpoint = fs::read(route).map_err(|_| unavailable())?;
    let endpoint: installation::Endpoint =
        serde_json::from_slice(&endpoint).map_err(|_| unavailable())?;
    let directory = &endpoint.directory;
    let owner_file = for_lock(&owner_path(home, host), false).map_err(|_| denied())?;
    cli::transport::private_dir(&lock_dir(home, host))?;
    let id = Uuid::new_v4();
    let path = connector_lock(home, host, id);
    let lock = for_lock(&path, true)?;
    let result = (|| {
        track_connector(&lock)?;
        let req = Request {
            lock: id,
            host,
            native_id,
            turn,
            command,
            request_id,
        };
        let bytes = serde_json::to_vec(&req)?;
        // Retry only an explicit pre-dispatch signal. Never retry lost replies,
        // business errors or an uncertain write. Yield between probes so other
        // sessions can use the desktop while the CLI flushes its live store.
        let started = std::time::Instant::now();
        let value = loop {
            crate::platform::cancellation::check()?;
            let mut stream =
                UnixStream::connect(directory.join(SOCKET)).map_err(|_| unavailable())?;
            stream.set_read_timeout(Some(Duration::from_secs(15)))?;
            stream.set_write_timeout(Some(Duration::from_secs(2)))?;
            let server = peer(&stream).ok_or_else(denied)?;
            if connector_owner(&owner_file).as_ref() != Some(&server) || !endpoint.matches(&server)
            {
                return Err(denied());
            }
            let interrupted = |err: CliError| {
                if err.code != "io_error" {
                    return err;
                }
                CliError::new(
                    "connection_interrupted",
                    if req.request_id.is_some() {
                        "与 NoEnding 后台的连接已中断，写入结果未确认。请先按原请求编号查询回执。"
                    } else {
                        "与 NoEnding 后台的连接已中断。请检查后台状态后重试。"
                    },
                )
            };
            write_frame(&mut stream, &bytes).map_err(interrupted)?;
            let response: Value =
                serde_json::from_slice(&read_frame(&mut stream).map_err(interrupted)?)?;
            if response["pending_native_record"] != true {
                break response;
            }
            if started.elapsed() >= Duration::from_secs(2) {
                return Err(external_cli::record_timeout(host));
            }
            std::thread::sleep(Duration::from_millis(120));
        };
        if value["schema_version"] != 1 {
            return Err(denied());
        }
        if value["ok"] == true {
            *notice = value["mailbox_hint"] == true;
            Ok(value["data"].clone())
        } else {
            Err(serde_json::from_value(value["error"].clone())?)
        }
    })();
    let _ = fs::remove_file(path);
    result
}

pub(super) fn configure(
    path: &Path,
    plugin: &Path,
    executable: &Path,
    home: &str,
) -> CliResult<()> {
    let path = if path.is_symlink() {
        fs::canonicalize(path)?
    } else {
        path.to_owned()
    };
    let before = read_config(&path)?;
    let mut config: Value = before
        .as_deref()
        .map_or_else(|| Ok(json!({})), serde_json::from_str)
        .map_err(|_| config_conflict())?;
    let original = config.clone();
    let connector = json!({
        "type": "stdio", "command": executable,
        "args": ["--home", home, "mcp", "serve"],
        "env": {"NOENDING_EXTERNAL_HOST": "zcode"}, "isolation": "session",
    });
    // Remove only our exact entry left by the earlier implementation.
    if let Some(servers) = config
        .pointer_mut("/mcp/servers")
        .and_then(Value::as_object_mut)
    {
        if servers.get(LEGACY_SERVER).is_some_and(|existing| {
            managed_server_matches(existing, &connector)
                || relocated_server_matches(existing, &connector)
        }) {
            servers.remove(LEGACY_SERVER);
        }
    }
    let plugins = config
        .as_object_mut()
        .ok_or_else(config_conflict)?
        .entry("plugins")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(config_conflict)?;
    if plugins.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Err(CliError::new(
            "zcode_plugins_disabled",
            "ZCode 已关闭插件，请在 ZCode 中启用插件后重试会话授权",
        ));
    }
    let dirs = plugins
        .entry("dirs")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(config_conflict)?;
    for origin in crate::workspace::home::relocation::connectors::origins(home) {
        let old = Path::new(&origin.root).join("data/zcode-mailbox-plugin");
        if !dirs.contains(&json!(old)) {
            continue;
        }
        // Only replace a complete, generated plugin. Never load two Homes.
        let inspect = |rel: &str| -> CliResult<Value> {
            let file = old.join(rel);
            if old.is_symlink() || file.is_symlink() {
                return Err(config_conflict());
            }
            serde_json::from_str(&read_config(&file)?.ok_or_else(config_conflict)?)
                .map_err(|_| config_conflict())
        };
        let existing = inspect(".mcp.json")?;
        let server = &existing["mcpServers"]["mailbox"];
        if inspect(".zcode-plugin/plugin.json")? != json!({"name":PLUGIN_NAME,"version":"1.0.0"})
            || existing != json!({"mcpServers":{"mailbox":server}})
            || server["args"][1] != origin.root
            || !relocated_server_matches(server, &connector)
        {
            return Err(config_conflict());
        }
        dirs.retain(|item| *item != json!(old));
    }
    let plugin_dir = json!(plugin);
    if !dirs.contains(&plugin_dir) {
        dirs.push(plugin_dir);
    }

    ensure_plugin_file(
        &plugin.join(".zcode-plugin/plugin.json"),
        &json!({
            "name": PLUGIN_NAME, "version": "1.0.0",
        }),
    )?;
    ensure_plugin_file(
        &plugin.join(".mcp.json"),
        &json!({
            "mcpServers": {"mailbox": connector},
        }),
    )?;
    if original == config {
        return Ok(());
    }
    fs::create_dir_all(path.parent().ok_or_else(config_conflict)?)?;
    if read_config(&path)? != before {
        return Err(config_conflict());
    }
    trusted_launch::write_private_atomic(&path, &serde_json::to_string_pretty(&config)?)
}

fn ensure_plugin_file(path: &Path, expected: &Value) -> CliResult<()> {
    if path.is_symlink() {
        return Err(config_conflict());
    }
    if let Some(text) = read_config(path)? {
        let current: Value = serde_json::from_str(&text).map_err(|_| config_conflict())?;
        if current == *expected {
            return Ok(());
        }
        let mut migrated = current.clone();
        let updated = migrated
            .pointer_mut("/mcpServers/mailbox")
            .zip(expected.pointer("/mcpServers/mailbox"))
            .is_some_and(|(server, target)| {
                if !managed_server_matches(server, target) {
                    return false;
                }
                *server = target.clone();
                true
            });
        if !updated || migrated != *expected || read_config(path)?.as_deref() != Some(&text) {
            return Err(config_conflict());
        }
        return trusted_launch::write_private_atomic(
            path,
            &serde_json::to_string_pretty(expected)?,
        );
    }
    fs::create_dir_all(path.parent().ok_or_else(config_conflict)?)?;
    trusted_launch::write_private_atomic(path, &serde_json::to_string_pretty(expected)?)
}

fn read_config(path: &Path) -> CliResult<Option<String>> {
    match fs::read_to_string(path) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_diagnostics_distinguish_incomplete_metadata_and_unverified_native_calls() {
        for (failure, reason) in [
            (
                external_cli::missing_turn(ExternalHost::Codex),
                "codex_turn_metadata_missing",
            ),
            (
                external_cli::record_timeout(ExternalHost::Codex),
                "codex_native_call_unverified",
            ),
        ] {
            let response = cli::envelope(Err(failure));
            assert_eq!(response["error"]["code"], "session_access_required");
            assert_eq!(response["error"]["details"], json!({"reason":reason}));
            assert!(response["error"]["message"]
                .as_str()
                .unwrap()
                .contains("内嵌终端"));
            assert!(response.get("pending_native_record").is_none());
        }
        for other in [
            external_cli::missing_turn(ExternalHost::Antigravity),
            external_cli::record_timeout(ExternalHost::Antigravity),
        ] {
            assert_eq!(other.code, "session_access_required");
            assert!(!other.message.contains("Codex"));
            assert!(other.details.is_none());
        }
    }

    #[test]
    fn identity_resources_must_be_required_files_in_the_vendor_seal() {
        let app = tempfile::tempdir().unwrap();
        let contents = app.path().join("Contents");
        fs::create_dir_all(contents.join("_CodeSignature")).unwrap();
        fs::create_dir_all(contents.join("Resources")).unwrap();
        let resources = ["Resources/app.asar", "Resources/agent.js"];
        for resource in resources {
            fs::write(contents.join(resource), b"code").unwrap();
        }
        let seal = contents.join("_CodeSignature/CodeResources");
        let hash = "<key>hash2</key><data>AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=</data>";
        let write_seal = |agent_entry: &str| {
            fs::write(
                &seal,
                format!(
                    r#"<?xml version="1.0"?><plist version="1.0"><dict>
                    <key>files2</key><dict>
                    <key>Resources/app.asar</key><dict>{hash}</dict>
                    {agent_entry}
                    </dict></dict></plist>"#,
                ),
            )
            .unwrap();
        };

        let agent_entry = format!("<key>Resources/agent.js</key><dict>{hash}</dict>");
        write_seal(&agent_entry);
        assert!(sealed_identity_resources(app.path(), &resources));
        write_seal("");
        assert!(!sealed_identity_resources(app.path(), &resources));
        write_seal(&format!(
            "<key>Resources/agent.js</key><dict>{hash}<key>optional</key><true/></dict>"
        ));
        assert!(!sealed_identity_resources(app.path(), &resources));
        write_seal(&agent_entry);
        fs::remove_file(contents.join(resources[1])).unwrap();
        assert!(!sealed_identity_resources(app.path(), &resources));
    }

    #[test]
    #[ignore = "requires the six official Apple Silicon applications in /Applications"]
    fn installed_native_hosts_pass_publisher_and_resource_verification() {
        for host in ExternalHost::NATIVE {
            let profile = spec(host).unwrap();
            let verified = verified_bundle(host, profile)
                .unwrap_or_else(|error| panic!("{}: {error}", profile.bundle));
            assert_eq!(verified, Path::new(profile.bundle).canonicalize().unwrap());
        }
    }

    #[test]
    #[ignore = "set NOENDING_TEST_CODEX_CONNECTOR_PID to an existing ChatGPT stdio connector"]
    fn live_chatgpt_connector_requires_both_signed_backend_and_matched_pipes() {
        let pid = std::env::var("NOENDING_TEST_CODEX_CONNECTOR_PID")
            .unwrap()
            .parse()
            .unwrap();
        let connector = ProcessIdentity::for_pid(pid).unwrap();
        let gui = gui_for_connector(ExternalHost::Codex, &connector).expect("signed ChatGPT GUI");
        assert!(!paired_stdio(
            &connector,
            &gui,
            spec(ExternalHost::Codex).unwrap()
        ));
        assert!(gui_for_connector(ExternalHost::Dsh, &connector).is_none());
        assert!(
            gui_for_connector(ExternalHost::Codex, &ProcessIdentity::current().unwrap()).is_none()
        );
    }

    #[test]
    fn unix_connection_returns_kernel_identity_at_both_ends() {
        let home = tempfile::tempdir().unwrap();
        let socket = Socket::bind(&home.path().join("owner")).unwrap();
        let client = UnixStream::connect(socket.directory.path().join(SOCKET)).unwrap();
        let (server, _) = socket.listener.accept().unwrap();
        let identity = ProcessIdentity::for_pid(std::process::id()).unwrap();
        assert_eq!(peer(&server), Some(identity.clone()));
        assert_eq!(peer(&client), Some(identity));
    }

    #[test]
    fn native_socket_discovery_cannot_survive_the_desktop_endpoint() {
        let home = tempfile::tempdir().unwrap();
        let socket = Socket::bind(&home.path().join("owner")).unwrap();
        let address = socket.directory.path().join(SOCKET);
        assert!(UnixStream::connect(&address).is_ok());
        drop(socket);
        assert_eq!(
            UnixStream::connect(&address).unwrap_err().kind(),
            io::ErrorKind::NotFound,
        );
    }

    #[test]
    fn zcode_plugin_append_preserves_existing_configuration() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config.json");
        let plugin = root.path().join("plugin");
        let executable = Path::new("/fixture/noending");
        let home = "/fixture/home";
        let old = json!({
            "mcp": {"servers": {"existing": {"command": "existing-tool"}}},
            "plugins": {"dirs": ["/other-plugin"]},
        });
        fs::write(&config, old.to_string()).unwrap();
        configure(&config, &plugin, executable, home).unwrap();
        let after = fs::read_to_string(&config).unwrap();
        let parsed: Value = serde_json::from_str(&after).unwrap();
        assert_eq!(parsed["mcp"], old["mcp"]);
        assert_eq!(parsed["plugins"]["dirs"], json!(["/other-plugin", plugin]));
        let managed: Value =
            serde_json::from_slice(&fs::read(plugin.join(".mcp.json")).unwrap()).unwrap();
        assert_eq!(
            managed["mcpServers"]["mailbox"]["env"],
            json!({"NOENDING_EXTERNAL_HOST": "zcode"})
        );
        configure(&config, &plugin, executable, home).unwrap();
        assert_eq!(fs::read_to_string(&config).unwrap(), after);
        let replacement = Path::new("/installed/ne");
        configure(&config, &plugin, replacement, home).unwrap();
        let changed: Value =
            serde_json::from_slice(&fs::read(plugin.join(".mcp.json")).unwrap()).unwrap();
        assert_eq!(
            changed["mcpServers"]["mailbox"]["command"],
            json!(replacement)
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), after);
    }
}
