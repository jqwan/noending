//! Native desktop MCP connectors use macOS process evidence at the socket boundary.
//! A launch is valid only for the lifetime of the app started by this desktop.
mod apps;
use super::mcp_config::{config_conflict, managed_server_matches};
pub(crate) mod supervisor;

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
const OWNER: &str = "desktop.lock";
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
    fn noending_native_desktop_live_hash(pid: libc::pid_t, hash: *mut u8) -> bool;
}

pub(super) fn available(host: ExternalHost) -> bool {
    cfg!(target_arch = "aarch64")
        && spec(host).is_some_and(|app| Path::new(app.bundle).join(app.gui.executable).is_file())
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

fn process_path(identity: &ProcessIdentity) -> Option<PathBuf> {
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
    (unsafe { noending_native_desktop_live_hash(identity.pid() as _, hash.as_mut_ptr()) }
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

fn same_group(left: &ProcessIdentity, right: &ProcessIdentity) -> bool {
    let group = unsafe { libc::getpgid(left.pid() as _) };
    group > 0 && unsafe { libc::getpgid(right.pid() as _) } == group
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
    fn bind() -> CliResult<Self> {
        let directory = tempfile::Builder::new()
            .prefix("noending-native-")
            .tempdir_in("/tmp")?;
        let owner = for_lock(&directory.path().join(OWNER), true)?;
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

struct Launch {
    runtime: supervisor::Runtime,
    app: PathBuf,
    profile: &'static AppSpec,
    connector: PathBuf,
    connector_hash: CodeHash,
    socket: Socket,
    connected: bool,
}

impl Launch {
    fn is_live(&self) -> bool {
        self.runtime.is_live()
    }

    fn verify_origin(&self, connector: &ProcessIdentity) -> bool {
        if process_path(connector).as_deref() != Some(&self.connector) {
            return false;
        }
        if hardened_process(connector) != Some(self.connector_hash) {
            return false;
        }
        let Some(agent) = connector.parent() else {
            return false;
        };
        if !same_group(connector, &agent)
            || !unsafe {
                noending_native_desktop_match_stdio(
                    connector.pid() as _,
                    agent.pid() as _,
                    self.profile.uses_pipes,
                )
            }
        {
            return false;
        }
        let mut worker = agent.clone();
        for expected in self.profile.workers {
            if !signed_process(
                &worker,
                &self.app.join(expected.executable),
                &self.profile.requirement(expected),
            ) {
                return false;
            }
            let Some(parent) = worker.parent() else {
                return false;
            };
            worker = parent;
        }
        worker == self.runtime.gui
            && signed_process(
                &self.runtime.gui,
                &self.app.join(self.profile.gui.executable),
                &self.profile.requirement(&self.profile.gui),
            )
            && connector.parent().as_ref() == Some(&agent)
    }
}

#[derive(Default)]
pub(super) struct Desktop {
    launches: Mutex<HashMap<ExternalHost, Launch>>,
}

impl Desktop {
    pub(super) fn connected(&self, host: ExternalHost) -> bool {
        self.launches
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get_mut(&host)
            .is_some_and(|launch| launch.connected && launch.is_live())
    }

    pub(super) fn revoke(&self, home: &NoEndingHome, host: ExternalHost) {
        let mut state = self.launches.lock().unwrap_or_else(|err| err.into_inner());
        state.remove(&host);
        let _ = fs::remove_file(discovery(home, host));
        if let Ok(connector) = cli::executable().and_then(|path| Ok(path.canonicalize()?)) {
            supervisor::Runtime::revoke(home, host, &connector);
        }
    }

    pub(super) fn detach(&self, home: &NoEndingHome) {
        let mut state = self.launches.lock().unwrap_or_else(|err| err.into_inner());
        for host in state.drain().map(|(host, _)| host) {
            let _ = fs::remove_file(discovery(home, host));
        }
    }

    pub(super) fn restore(&self, home: &NoEndingHome, host: ExternalHost) -> CliResult<()> {
        if !trusted_launch::LaunchAuthorization::load(home, host)?.enabled {
            return Ok(());
        }
        let mut state = self.launches.lock().unwrap_or_else(|err| err.into_inner());
        let connector = cli::executable()?.canonicalize()?;
        let Some(runtime) = supervisor::Runtime::restore(home, host, &connector) else {
            return Ok(());
        };
        let denied = || host.access_required();
        let profile = spec(host).ok_or_else(denied)?;
        let app = verified_bundle(host, profile)?;
        let connector_hash = hardened_file(&connector).ok_or_else(denied)?;
        let launch = Self::publish(home, host, runtime, app, connector, connector_hash, profile)?;
        state.insert(host, launch);
        Ok(())
    }

    fn publish(
        home: &NoEndingHome,
        host: ExternalHost,
        runtime: supervisor::Runtime,
        app: PathBuf,
        connector: PathBuf,
        connector_hash: CodeHash,
        profile: &'static AppSpec,
    ) -> CliResult<Launch> {
        let socket = Socket::bind()?;
        trusted_launch::write_private_atomic(
            &discovery(home, host),
            &serde_json::to_string(socket.directory.path())?,
        )?;
        Ok(Launch {
            runtime,
            app,
            profile,
            connector,
            connector_hash,
            socket,
            connected: false,
        })
    }

    pub(crate) fn open(
        &self,
        home: &NoEndingHome,
        host: ExternalHost,
        uri: &str,
    ) -> CliResult<Option<bool>> {
        use objc2_app_kit::NSRunningApplication;
        use objc2_foundation::NSString;

        let mut state = self.launches.lock().unwrap_or_else(|err| err.into_inner());
        if !trusted_launch::LaunchAuthorization::load(home, host)?.enabled {
            return Ok(None);
        }
        if state.get(&host).is_some_and(Launch::is_live) {
            return Ok(Some(false));
        }
        let denied = || host.access_required();
        let profile = spec(host).ok_or_else(denied)?;
        if NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
            profile.gui.identifier,
        ))
        .iter()
        .any(|app| !app.isTerminated())
        {
            return Ok(None);
        }
        let app = verified_bundle(host, profile)?;
        let connector = cli::executable()?.canonicalize()?;
        let signing_required = || {
            CliError::new(
                "native_desktop_signing_required",
                "桌面授权需要启用 Hardened Runtime 的 NoEnding 桌面和连接器。",
            )
        };
        let desktop = ProcessIdentity::for_pid(std::process::id()).ok_or_else(signing_required)?;
        hardened_process(&desktop).ok_or_else(signing_required)?;
        let connector_hash = hardened_file(&connector).ok_or_else(signing_required)?;
        apps::prepare_config(host, home, &connector)?;
        let runtime = supervisor::Runtime::start(home, host, app.clone(), &connector, uri)?;
        let launch = Self::publish(home, host, runtime, app, connector, connector_hash, profile)?;
        state.insert(host, launch);
        Ok(Some(true))
    }

    pub(super) fn serve_pending(
        &self,
        home: &NoEndingHome,
        host: ExternalHost,
        dispatch: impl FnOnce(String, Command, Option<String>) -> CliResult<Value>,
    ) {
        let Ok(mut state) = self.launches.try_lock() else {
            return;
        };
        let Some(launch) = state.get_mut(&host) else {
            return;
        };
        if !launch.is_live() {
            state.remove(&host);
            let _ = fs::remove_file(discovery(home, host));
            return;
        }
        let Ok((mut stream, _)) = launch.socket.listener.accept() else {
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
            if !launch.verify_origin(&identity) {
                return Err(denied());
            }
            let request: Request = serde_json::from_slice(&read_frame(&mut stream)?)?;
            if request.host != host {
                return Err(denied());
            }
            let file =
                for_lock(&connector_lock(home, host, request.lock), false).map_err(|_| denied())?;
            if peer(&stream).as_ref() != Some(&identity)
                || connector_owner(&file).as_ref() != Some(&identity)
                || !launch.is_live()
            {
                return Err(denied());
            }
            launch.connected = true;
            dispatch(request.native_id, request.command, request.request_id)
        })();
        let _ = write_frame(&mut stream, cli::envelope(result).to_string().as_bytes());
    }
}

pub(super) fn call(
    home: &NoEndingHome,
    host: ExternalHost,
    native_id: String,
    command: Command,
    request_id: Option<String>,
) -> CliResult<Value> {
    let denied = || host.access_required();
    let endpoint = fs::read(discovery(home, host)).map_err(|_| denied())?;
    let directory: PathBuf = serde_json::from_slice(&endpoint).map_err(|_| denied())?;
    let owner_file = for_lock(&directory.join(OWNER), false).map_err(|_| denied())?;
    let mut stream = UnixStream::connect(directory.join(SOCKET)).map_err(|_| denied())?;
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let server = peer(&stream).ok_or_else(denied)?;
    let executable = std::env::current_exe()?.canonicalize()?;
    let Some(server_path) = process_path(&server) else {
        return Err(denied());
    };
    if connector_owner(&owner_file).as_ref() != Some(&server)
        || (server_path != executable && server_path != executable.with_file_name("noending"))
    {
        return Err(denied());
    }
    let expected_server = hardened_file(&server_path).ok_or_else(denied)?;
    if hardened_process(&server) != Some(expected_server) {
        return Err(denied());
    }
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
            command,
            request_id,
        };
        write_frame(&mut stream, &serde_json::to_vec(&req)?)?;
        let value: Value = serde_json::from_slice(&read_frame(&mut stream)?)?;
        if value["schema_version"] != 1 {
            return Err(denied());
        }
        if value["ok"] == true {
            Ok(value["data"].clone())
        } else {
            Err(serde_json::from_value(value["error"].clone())?)
        }
    })();
    let _ = fs::remove_file(path);
    result
}

fn configure(path: &Path, plugin: &Path, executable: &Path, home: &str) -> CliResult<()> {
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
        if servers
            .get(LEGACY_SERVER)
            .is_some_and(|existing| managed_server_matches(existing, &connector))
        {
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
    #[ignore = "requires the four official Apple Silicon applications in /Applications"]
    fn installed_native_hosts_pass_publisher_and_resource_verification() {
        for host in ExternalHost::NATIVE {
            let profile = spec(host).unwrap();
            let verified = verified_bundle(host, profile)
                .unwrap_or_else(|error| panic!("{}: {error}", profile.bundle));
            assert_eq!(verified, Path::new(profile.bundle).canonicalize().unwrap());
        }
    }

    #[test]
    fn unix_connection_returns_kernel_identity_at_both_ends() {
        let socket = Socket::bind().unwrap();
        let client = UnixStream::connect(socket.directory.path().join(SOCKET)).unwrap();
        let (server, _) = socket.listener.accept().unwrap();
        let identity = ProcessIdentity::for_pid(std::process::id()).unwrap();
        assert_eq!(peer(&server), Some(identity.clone()));
        assert_eq!(peer(&client), Some(identity));
    }

    #[test]
    fn native_socket_discovery_cannot_survive_the_desktop_endpoint() {
        let socket = Socket::bind().unwrap();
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
