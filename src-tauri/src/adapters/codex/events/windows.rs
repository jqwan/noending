//! External CLI uses AF_UNIX. Restricted workers use per-terminal authenticated loopback.
use crate::platform::{connector_process::ProcessIdentity, windows_desktop::process_image};
use socket2::{Domain, SockAddr, Socket, Type};
use std::{
    os::windows::io::AsRawSocket,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Networking::WinSock::{WSAIoctl, SIO_AF_UNIX_GETPEERPID};

pub(crate) fn binary(cli: &Path) -> Option<PathBuf> {
    if !cli.is_absolute() {
        return None;
    }
    if cli.file_name()?.to_str()?.eq_ignore_ascii_case("codex.exe") {
        return cli.canonicalize().ok();
    }
    let (_, entry) = crate::platform::exec_resolver::npm_entry(cli)?;
    if entry.file_name()? != "codex.js" {
        return None;
    }
    let base = entry.parent()?.parent()?;
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    let suffix = format!(
        "vendor/{}-pc-windows-msvc/bin/codex.exe",
        std::env::consts::ARCH
    );
    [
        base.join(format!("node_modules/@openai/codex-win32-{arch}")),
        base.to_owned(),
    ]
    .into_iter()
    .find_map(|p| p.join(&suffix).canonicalize().ok())
}

pub(super) fn connect(link: &Path, cli: &Path) -> Option<Socket> {
    let expected = binary(cli)?;
    let socket = Socket::new(Domain::UNIX, Type::STREAM, None).ok()?;
    let path = crate::platform::paths::normalize_external_path(link);
    socket.connect(&SockAddr::unix(path).ok()?).ok()?;
    let mut pid = 0u32;
    let mut size = 0;
    // SAFETY: synchronous call, live stream, four-byte PID output.
    let result = unsafe {
        WSAIoctl(
            socket.as_raw_socket() as _,
            SIO_AF_UNIX_GETPEERPID,
            std::ptr::null(),
            0,
            (&raw mut pid).cast(),
            4,
            &mut size,
            std::ptr::null_mut(),
            None,
        )
    };
    // Windows can return zero bytes reported even when it wrote the PID.
    if result != 0 || !matches!(size, 0 | 4) || pid == 0 {
        return None;
    }
    let owner = ProcessIdentity::for_pid(pid)?;
    if process_image(pid)?.canonicalize().ok()? != expected || !owner.is_live() {
        return None;
    }
    Some(socket)
}

pub(crate) struct Private {
    pub endpoint: std::sync::OnceLock<(u32, u16)>,
    pub token: String,
    pub binary: PathBuf,
    pub worker: std::sync::OnceLock<ProcessIdentity>,
}
pub(crate) enum Endpoint<'a> {
    Shared(&'a Path, &'a Path),
    Embedded(&'a Private),
}
impl Endpoint<'_> {
    pub(super) fn open(self) -> Option<(Socket, tungstenite::http::Request<()>)> {
        use tungstenite::client::IntoClientRequest;
        match self {
            Self::Shared(link, cli) => Some((
                connect(link, cli)?,
                "ws://localhost/".into_client_request().ok()?,
            )),
            Self::Embedded(p) => {
                let &(expected_pid, port) = p.endpoint.get()?;
                let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                let socket =
                    std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(2))
                        .ok()?;
                let worker = p.worker.get()?;
                let pid = crate::remote::serve_windows::loopback_server(&socket)?;
                let owner = ProcessIdentity::for_pid(pid)?;
                let parent = crate::platform::windows_desktop::parent;
                if pid != expected_pid
                    || parent(parent(pid)?)? != worker.pid()
                    || !worker.is_live()
                    || process_image(pid)?.canonicalize().ok()? != p.binary
                    || !owner.is_live()
                {
                    return None;
                }
                let mut req = format!("ws://{addr}/").into_client_request().ok()?;
                req.headers_mut()
                    .insert("Authorization", format!("Bearer {}", p.token).parse().ok()?);
                Some((socket.into(), req))
            }
        }
    }
}

#[test]
fn a_listener_outside_the_worker_never_receives_the_capability() {
    use std::{io::Read, net::TcpListener, time::Duration};
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = Private {
        endpoint: (std::process::id(), listener.local_addr().unwrap().port()).into(),
        token: "must-not-escape".to_owned(),
        binary: std::env::current_exe().unwrap().canonicalize().unwrap(),
        worker: ProcessIdentity::for_pid(std::process::id()).unwrap().into(),
    };
    assert!(Endpoint::Embedded(&endpoint).open().is_none());
    listener.set_nonblocking(true).unwrap();
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0);
}
