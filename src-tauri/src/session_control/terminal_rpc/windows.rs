//! Byte-stream transport for the shared terminal RPC protocol. Only a local,
//! per-host pipe is valid. Check its owner before sending the terminal secret.
use super::HANDSHAKE_TIMEOUT;
use std::{
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, IntoRawHandle},
    },
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions},
    runtime::{Builder, Runtime},
    time::timeout,
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::ERROR_PIPE_BUSY,
    Storage::FileSystem::{FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_WRITE_DATA, SYNCHRONIZE},
    System::Pipes::GetNamedPipeServerProcessId,
};

const PREFIX: &str = r"\\.\pipe\noending-terminal-";

pub(super) fn endpoint() -> PathBuf {
    format!("{PREFIX}{}-{}", std::process::id(), Uuid::new_v4()).into()
}

pub(super) type ServerStream = NamedPipeServer;

// ProcessContainer clients need an explicit package ACE. Do not grant
// GENERIC_WRITE: on a named pipe that includes FILE_CREATE_PIPE_INSTANCE.
// The random endpoint, local-only transport, server PID check and per-request
// terminal credential are still mandatory.
const CLIENT_ACCESS: u32 = FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE;

fn create_pipe(path: &Path, first: bool) -> io::Result<ServerStream> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SECURITY_ATTRIBUTES,
        },
    };
    let sddl: Vec<_> = format!("D:P(A;;GA;;;OW)(A;;{CLIENT_ACCESS:#x};;;AC)\0")
        .encode_utf16()
        .collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the descriptor remains live through CreateNamedPipeW, which
    // copies it. The handle itself is not inheritable.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as _,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let pipe = ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(path, (&raw mut attrs).cast());
        LocalFree(descriptor);
        pipe
    }
}
fn open_pipe(path: &Path) -> io::Result<NamedPipeClient> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, SECURITY_ANONYMOUS};
    let pipe = std::fs::File::options()
        .access_mode(CLIENT_ACCESS)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .security_qos_flags(SECURITY_ANONYMOUS)
        .open(path)?;
    // SAFETY: owned overlapped pipe, transferred exactly once under DRIVER.
    unsafe { NamedPipeClient::from_raw_handle(pipe.into_raw_handle()) }
}

pub(super) struct Listener {
    path: PathBuf,
    next: ServerStream,
}

impl Listener {
    pub(super) fn bind(path: &Path) -> io::Result<Self> {
        let next = create_pipe(path, true)?;
        // Creating a new name can succeed even if this host cannot create
        // a second instance. Check before publishing an unusable endpoint.
        drop(create_pipe(path, false).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("终端 RPC 宿主无法创建第二个命名管道实例（{error}）"),
            )
        })?);
        Ok(Self {
            path: path.into(),
            next,
        })
    }

    pub(super) async fn accept(&mut self) -> io::Result<(ServerStream, ())> {
        self.next.connect().await?;
        // Keep the name occupied even when the previous client disconnects.
        let next = create_pipe(&self.path, false)?;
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
            match open_pipe(path) {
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
    let _listener = create_pipe(&path, true).unwrap();
    assert!(matches!(
        ClientStream::connect(&path),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
}
