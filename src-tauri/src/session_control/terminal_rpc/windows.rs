//! Byte-stream transport for the shared terminal RPC protocol. Only a local,
//! per-host pipe is valid. Check its owner before sending the terminal secret.
use super::HANDSHAKE_TIMEOUT;
use std::{
    io::{self, Read, Write},
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions},
    runtime::{Builder, Runtime},
    time::timeout,
};
use uuid::Uuid;
use windows_sys::Win32::{Foundation::ERROR_PIPE_BUSY, System::Pipes::GetNamedPipeServerProcessId};

const PREFIX: &str = r"\\.\pipe\noending-terminal-";

pub(super) fn endpoint() -> PathBuf {
    format!("{PREFIX}{}-{}", std::process::id(), Uuid::new_v4()).into()
}

pub(super) type ServerStream = NamedPipeServer;

pub(super) struct Listener {
    path: PathBuf,
    next: ServerStream,
}

impl Listener {
    pub(super) fn bind(path: &Path) -> io::Result<Self> {
        let next = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(path)?;
        Ok(Self {
            path: path.into(),
            next,
        })
    }

    pub(super) async fn accept(&mut self) -> io::Result<(ServerStream, ())> {
        self.next.connect().await?;
        // Keep the name occupied even when the previous client disconnects.
        let next = ServerOptions::new()
            .reject_remote_clients(true)
            .create(&self.path)?;
        Ok((std::mem::replace(&mut self.next, next), ()))
    }
}

// CLI requests and MCP blocking workers use the same synchronous client. A
// current-thread driver also works when no application runtime is running.
static DRIVER: LazyLock<io::Result<Runtime>> =
    LazyLock::new(|| Builder::new_current_thread().enable_all().build());

pub(super) struct ClientStream {
    driver: &'static Runtime,
    pipe: NamedPipeClient,
}

impl ClientStream {
    pub(super) fn connect(path: &Path) -> io::Result<Self> {
        let pid = path
            .to_str()
            .and_then(|s| s.strip_prefix(PREFIX))
            .and_then(|s| s.split_once('-'))
            .filter(|(_, id)| Uuid::parse_str(id).is_ok())
            .and_then(|(pid, _)| pid.parse::<u32>().ok())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let driver = DRIVER.as_ref().map_err(|err| io::Error::from(err.kind()))?;
        let _entered = driver.enter();
        let start = Instant::now();
        let pipe = loop {
            match ClientOptions::new().open(path) {
                Ok(pipe) => break pipe,
                Err(err)
                    if err.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                        && start.elapsed() < HANDSHAKE_TIMEOUT =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(err) => return Err(err),
            }
        };
        let mut actual = 0;
        // SAFETY: the connected pipe owns the handle and actual is writable.
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut actual) } == 0
            || actual != pid
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self { driver, pipe })
    }
}

impl Read for ClientStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.driver
            .block_on(async { timeout(Duration::from_millis(100), self.pipe.read(buffer)).await? })
    }
}

impl Write for ClientStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.driver
            .block_on(async { timeout(HANDSHAKE_TIMEOUT, self.pipe.write(bytes)).await? })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_pipe_named_for_another_process_cannot_receive_session_credentials() {
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let _entered = runtime.enter();
    let path = PathBuf::from(format!("{PREFIX}0-{}", Uuid::new_v4()));
    let _listener = Listener::bind(&path).unwrap();
    assert!(matches!(
        ClientStream::connect(&path),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
}
