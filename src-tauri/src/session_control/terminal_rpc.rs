//! Capability-checked local RPC for processes without filesystem access to Home.

use super::{ControlCommand, TerminalIdentity};
use crate::{
    cli::{
        service::{Command, Service},
        CliError, CliResult,
    },
    platform::cancellation,
    storage::Db,
    workspace::home::NoEndingHome,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::{
    fs::{DirBuilderExt, PermissionsExt},
    net::{UnixListener, UnixStream as ClientStream},
};
#[cfg(unix)]
use tokio::net::{UnixListener as Listener, UnixStream as ServerStream};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{ClientStream, Listener, ServerStream};

const MAX_REQUEST: usize = 4 * 1024 * 1024;
const MAX_RESPONSE: usize = 64 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 64;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

type Dispatch = dyn Fn(ControlCommand, Option<String>) -> CliResult<Value> + Send + Sync;
type Instances = Mutex<HashMap<(String, Uuid), Arc<AtomicBool>>>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    version: u32,
    terminal: String,
    access: String,
    home: Option<PathBuf>,
    instance: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Request<T> {
    Hold,
    Execute { command: T },
}

pub(crate) struct Client {
    socket: PathBuf,
    credentials: Credentials,
    identity: Mutex<Option<TerminalIdentity>>,
    hold: Mutex<Option<ClientStream>>,
}

impl Client {
    pub(crate) fn from_environment(home: Option<&Path>, mcp: bool) -> CliResult<Option<Arc<Self>>> {
        let Some(socket) = std::env::var_os(super::TERMINAL_RPC_SOCKET_ENV) else {
            return Ok(None);
        };
        let required = |name| {
            std::env::var(name)
                .ok()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CliError::new("session_access_required", "受限终端工具需要终端和会话凭证")
                })
        };
        let socket = PathBuf::from(socket);
        if !socket.is_absolute() {
            return Err(unavailable());
        }
        Ok(Some(Self::new(
            socket,
            required(super::CALLER_TERMINAL_ENV)?,
            required(super::SESSION_ACCESS_ENV)?,
            home,
            mcp,
        )))
    }

    pub(crate) fn new(
        socket: PathBuf,
        terminal: String,
        access: String,
        home: Option<&Path>,
        mcp: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            socket,
            credentials: Credentials {
                version: crate::external_session::CONNECTOR_PROTOCOL,
                terminal,
                access,
                home: home.map(Path::to_path_buf),
                instance: mcp.then(Uuid::new_v4),
            },
            identity: Mutex::new(None),
            hold: Mutex::new(None),
        })
    }

    fn connect(&self) -> CliResult<ClientStream> {
        let mut stream = ClientStream::connect(&self.socket).map_err(|_| unavailable())?;
        #[cfg(unix)]
        {
            stream.set_read_timeout(Some(Duration::from_millis(100)))?;
            stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
        }
        write_sync(&mut stream, &self.credentials)?;
        let id: TerminalIdentity = read_sync(&mut stream, Some(HANDSHAKE_TIMEOUT))?;
        let mut identity = self
            .identity
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(old) = &*identity {
            // A profile can be known before the launcher binds its first session.
            if (old.session_id.is_some() && *old != id)
                || old.agent_id.is_some_and(|agent| id.agent_id != Some(agent))
            {
                return Err(identity_changed());
            }
        }
        *identity = Some(id);
        Ok(stream)
    }

    pub(crate) fn call(&self, command: Command) -> CliResult<Value> {
        if self.credentials.instance.is_some() {
            let mut hold = self.hold.lock().unwrap_or_else(|error| error.into_inner());
            if hold.is_none() {
                let mut stream = self.connect()?;
                write_sync(&mut stream, &Request::<Command>::Hold)?;
                let _: Value = read_sync(&mut stream, Some(HANDSHAKE_TIMEOUT))?;
                *hold = Some(stream);
            }
        }
        let mut stream = self.connect()?;
        write_sync(&mut stream, &Request::Execute { command })?;
        // Waiting tools own their deadline. Closing the stream cancels server work.
        read_sync(&mut stream, None)
    }

    pub(crate) fn close(&self) {
        self.hold
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }
}

pub(crate) struct Host {
    socket: PathBuf,
    stopped: Arc<AtomicBool>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Host {
    pub(crate) fn start(
        home: NoEndingHome,
        db: Arc<Db>,
        dispatch: Arc<Dispatch>,
    ) -> CliResult<Self> {
        // A short path is required by sockaddr_un, even when Home has a long path.
        #[cfg(unix)]
        let socket = {
            let directory = Path::new("/tmp")
                .canonicalize()?
                .join(format!("ne-terminal-{}", Uuid::new_v4()));
            std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
            directory.join("rpc.sock")
        };
        #[cfg(windows)]
        let socket = windows::endpoint();
        let stopped = Arc::new(AtomicBool::new(false));
        let mut host = Self {
            socket,
            stopped,
            thread: Mutex::default(),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let worker = {
            let _enter = runtime.enter();
            #[cfg(unix)]
            {
                let listener = UnixListener::bind(&host.socket)?;
                std::fs::set_permissions(&host.socket, std::fs::Permissions::from_mode(0o600))?;
                listener.set_nonblocking(true)?;
                Listener::from_std(listener)?
            }
            #[cfg(windows)]
            Listener::bind(&host.socket)?
        };
        let stop = host.stopped.clone();
        *host.thread.get_mut().unwrap() = Some(
            std::thread::Builder::new()
                .name("terminal-session-rpc".into())
                .spawn(move || {
                    runtime.block_on(serve(
                        worker,
                        Arc::new(Backend {
                            home,
                            db,
                            dispatch,
                            stop,
                            instances: Mutex::default(),
                        }),
                    ));
                    runtime.shutdown_timeout(HANDSHAKE_TIMEOUT);
                })?,
        );
        Ok(host)
    }

    pub(crate) fn socket(&self) -> &Path {
        &self.socket
    }

    pub(super) fn shutdown(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(thread) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = thread.join();
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.socket);
            if let Some(directory) = self.socket.parent() {
                let _ = std::fs::remove_dir(directory);
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Backend {
    home: NoEndingHome,
    db: Arc<Db>,
    dispatch: Arc<Dispatch>,
    stop: Arc<AtomicBool>,
    instances: Instances,
}

impl Backend {
    fn verify(&self, credentials: &Credentials) -> CliResult<TerminalIdentity> {
        if self.stop.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        if !crate::external_session::supports_protocol(credentials.version) {
            return Err(CliError::new(
                "protocol_mismatch",
                "终端工具协议版本不匹配，请升级并重新打开运行工具",
            ));
        }
        let id = (self.dispatch)(
            ControlCommand::VerifyTerminalIdentity {
                access: credentials.access.clone(),
            },
            Some(credentials.terminal.clone()),
        )?;
        if credentials
            .home
            .as_ref()
            .is_some_and(|home| *home != self.home.root)
        {
            return Err(CliError::new(
                "identity_mismatch",
                "受限终端只能访问它所属的 NoEnding Home",
            ));
        }
        Ok(serde_json::from_value(id)?)
    }

    fn execute(
        self: &Arc<Self>,
        credentials: Credentials,
        initial: TerminalIdentity,
        command: Command,
        instance: Option<Arc<AtomicBool>>,
    ) -> CliResult<Value> {
        let backend = self.clone();
        let holder = if credentials.instance.is_some() {
            "mcp"
        } else {
            "cli"
        };
        let terminal = credentials.terminal.clone();
        let verify = move || {
            if instance
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
            {
                return Err(unavailable());
            }
            let current = backend.verify(&credentials)?;
            if current != initial {
                return Err(identity_changed());
            }
            Ok(current)
        };
        // Authenticate before dispatch even for tools that do not require a bound session.
        let identity = verify()?;
        if let Some(session) = identity.session_id.as_deref() {
            crate::packages::official::require_session(&self.db, session)?;
        }
        let (command, request_id) = match command {
            Command::ExecuteOnce {
                command,
                request_id,
            } => (*command, Some(request_id)),
            command => (command, None),
        };
        let command = match command {
            Command::Mcp { request } => {
                if holder != "mcp" {
                    return Err(crate::cli::access::denied());
                }
                let session = identity
                    .session_id
                    .as_ref()
                    .ok_or_else(super::sender_unbound)?;
                match request.resolve(
                    request_id.as_deref(),
                    &crate::cli::access::Access::load(&self.db, &self.home, session)?,
                )? {
                    crate::mcp::Resolution::Catalog(data) => return Ok(data),
                    crate::mcp::Resolution::Operation(command) => command,
                }
            }
            other => other,
        };
        match command {
            Command::SessionControl {
                command: ControlCommand::Identity { claimed },
            } if request_id.is_none() => {
                let result = super::terminal_identity_details(&self.db, &self.home, &identity)?;
                if claimed
                    .as_ref()
                    .is_some_and(|claim| result["session_id"].as_str() != Some(claim))
                {
                    return Err(crate::cli::access::denied());
                }
                Ok(result)
            }
            Command::SessionControl {
                command:
                    control @ ControlCommand::Service {
                        operation: super::ServiceOperation::Status,
                        instance_id: None,
                        offer_settings: false,
                    },
            } if request_id.is_none() => (self.dispatch)(control, Some(terminal)),
            Command::SessionControl {
                command: ControlCommand::Service { .. } | ControlCommand::Handoff { .. },
            } => Err(crate::background::service::terminal_denied()),
            Command::SessionControl { command } => {
                let session = identity.session_id.ok_or_else(super::sender_unbound)?;
                super::dispatch_verified(
                    &self.home,
                    &self.db,
                    &session,
                    command,
                    request_id.as_deref(),
                    |control| (self.dispatch)(control, Some(terminal)),
                )
            }
            Command::ExecuteOnce { .. } => {
                Err(CliError::new("invalid_arguments", "不能嵌套写请求"))
            }
            command => {
                let command = match request_id {
                    Some(request_id) => Command::ExecuteOnce {
                        request_id,
                        command: Box::new(command),
                    },
                    None => command,
                };
                Service::from_terminal_rpc(&self.home, self.db.clone(), Arc::new(verify))?
                    .dispatch_with_control(command, |control| {
                        (self.dispatch)(control, Some(terminal))
                    })
            }
        }
    }
}

async fn serve(listener: Listener, backend: Arc<Backend>) {
    #[cfg(windows)]
    let mut listener = listener;
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = tokio::task::JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    while !backend.stop.load(Ordering::Acquire) {
        tokio::select! {
            connection = listener.accept() => {
                let (stream, _) = match connection {
                    Ok(connected) => connected,
                    Err(error) => {
                        eprintln!("[noending] terminal RPC accept failed: {error}");
                        // A connected Windows pipe cannot be handed out without
                        // its replacement. Avoid spinning on a persistent error.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                if let Ok(slot) = slots.clone().try_acquire_owned() {
                    let backend = backend.clone();
                    tasks.spawn(async move { let _slot = slot; let _ = handle(stream, backend).await; });
                }
            },
            _ = tasks.join_next(), if !tasks.is_empty() => {},
            _ = tick.tick() => {},
        }
    }
    backend
        .instances
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .values()
        .for_each(|flag| flag.store(true, Ordering::Release));
    tasks.shutdown().await;
}

async fn handle(mut stream: ServerStream, backend: Arc<Backend>) -> CliResult<()> {
    let credentials: Credentials = read_async(&mut stream).await?;
    let worker = backend.clone();
    let (credentials, verified) = tokio::task::spawn_blocking(move || {
        let verified = worker.verify(&credentials);
        (credentials, verified)
    })
    .await
    .map_err(|error| CliError::new("internal_error", error))?;
    let identity = match verified {
        Ok(identity) => {
            write_async(&mut stream, Ok(serde_json::to_value(&identity)?)).await?;
            identity
        }
        Err(error) => return write_async(&mut stream, Err(error)).await,
    };
    let request: Request<Value> = read_async(&mut stream).await?;
    let holder = credentials
        .instance
        .map(|id| (credentials.terminal.clone(), id));
    if matches!(request, Request::Hold) {
        let Some(holder) = holder else {
            return write_async(
                &mut stream,
                Err(CliError::new("invalid_request", "缺少 MCP 连接标识")),
            )
            .await;
        };
        let flag = Arc::new(AtomicBool::new(false));
        {
            let mut instances = backend
                .instances
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if instances.contains_key(&holder) {
                drop(instances);
                return Err(CliError::new("invalid_request", "MCP 连接已存在"));
            }
            instances.insert(holder.clone(), flag.clone());
        }
        let _hold = Hold {
            backend,
            holder,
            flag,
        };
        write_async(&mut stream, Ok(json!({}))).await?;
        let _ = stream.read(&mut [0]).await;
        return Ok(());
    }
    let Request::Execute { command } = request else {
        unreachable!()
    };
    let instance = match holder {
        Some(holder) => {
            let active = backend
                .instances
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&holder)
                .cloned();
            let Some(active) = active else {
                return write_async(&mut stream, Err(unavailable())).await;
            };
            Some(active)
        }
        None => None,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let _cancel = OnClose(cancel.clone());
    let mut job = tokio::task::spawn_blocking(move || {
        cancellation::with_request(cancel, || {
            let command = crate::cli::service::connector_command(command)?;
            backend.execute(credentials, identity, command, instance)
        })
    });
    let mut unexpected = [0];
    tokio::select! {
        result = &mut job => write_async(&mut stream, result.unwrap_or_else(|error| Err(CliError::new("internal_error", error)))).await,
        _ = stream.read(&mut unexpected) => Ok(()),
    }
}

struct OnClose(Arc<AtomicBool>);
impl Drop for OnClose {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct Hold {
    backend: Arc<Backend>,
    holder: (String, Uuid),
    flag: Arc<AtomicBool>,
}
impl Drop for Hold {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::Release);
        self.backend
            .instances
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.holder);
    }
}

fn unavailable() -> CliError {
    CliError::new(
        "desktop_unavailable",
        "受限终端需要启动它的 NoEnding 桌面服务",
    )
}

fn identity_changed() -> CliError {
    CliError::new("sender_identity_changed", "终端已切换身份，请重连 NoEnding")
}

async fn read_async<T: DeserializeOwned>(stream: &mut ServerStream) -> CliResult<T> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let length = stream.read_u32().await? as usize;
        let mut bytes = buffer(length, MAX_REQUEST)?;
        stream.read_exact(&mut bytes).await?;
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await
    .map_err(|_| unavailable())?
}

async fn write_async(stream: &mut ServerStream, result: CliResult<Value>) -> CliResult<()> {
    let bytes = encode(&crate::cli::envelope(result), MAX_RESPONSE)?;
    tokio::time::timeout(HANDSHAKE_TIMEOUT, stream.write_all(&bytes))
        .await
        .map_err(|_| unavailable())??;
    Ok(())
}

fn write_sync(stream: &mut ClientStream, value: &impl Serialize) -> CliResult<()> {
    stream.write_all(&encode(value, MAX_REQUEST)?)?;
    Ok(())
}

fn read_sync<T: DeserializeOwned>(
    stream: &mut ClientStream,
    timeout: Option<Duration>,
) -> CliResult<T> {
    let start = Instant::now();
    let mut read = |mut bytes: &mut [u8]| -> CliResult<()> {
        while !bytes.is_empty() {
            cancellation::check()?;
            if timeout.is_some_and(|deadline| start.elapsed() >= deadline) {
                return Err(unavailable());
            }
            match stream.read(bytes) {
                Ok(0) => return Err(unavailable()),
                Ok(n) => bytes = &mut bytes[n..],
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    };
    let mut header = [0; 4];
    read(&mut header)?;
    let mut bytes = buffer(u32::from_be_bytes(header) as usize, MAX_RESPONSE)?;
    read(&mut bytes)?;
    let response: Value = serde_json::from_slice(&bytes)?;
    if response["schema_version"] != 1 {
        return Err(CliError::new(
            "protocol_mismatch",
            "终端工具响应协议版本不匹配",
        ));
    }
    if response["ok"] == true {
        Ok(serde_json::from_value(response["data"].clone())?)
    } else {
        Err(serde_json::from_value(response["error"].clone())?)
    }
}

fn encode(value: &impl Serialize, max: usize) -> CliResult<Vec<u8>> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, value)?;
    let length = bytes.len() - 4;
    if length > max {
        return Err(CliError::new("invalid_request", "终端工具消息过长"));
    }
    bytes[..4].copy_from_slice(&(length as u32).to_be_bytes());
    Ok(bytes)
}

fn buffer(length: usize, max: usize) -> CliResult<Vec<u8>> {
    if !(1..=max).contains(&length) {
        return Err(CliError::new("invalid_request", "终端工具消息长度无效"));
    }
    Ok(vec![0; length])
}
