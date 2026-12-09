//! Keeps a trusted desktop child attached to a verifiable parent while NoEnding restarts.
use super::{
    for_lock, hardened_file, hardened_process, peer, process_path, read_frame, signed_process,
    spec, trusted_launch, write_frame, ExternalHost, NoEndingHome, ProcessIdentity, Socket, OWNER,
    SERVER_TIMEOUT, SOCKET,
};
use crate::cli::{self, CliResult};
use crate::platform::connector_process::connector_owner;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) const ENTRY: &str = "__native-desktop-supervise";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize, Deserialize)]
struct Start {
    home: PathBuf,
    host: ExternalHost,
    app: PathBuf,
    uri: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Runtime {
    supervisor: ProcessIdentity,
    pub(super) gui: ProcessIdentity,
    directory: PathBuf,
    home: PathBuf,
    host: ExternalHost,
}

fn record(home: &NoEndingHome, host: ExternalHost) -> PathBuf {
    home.runtime_dir
        .join(format!("{}-native-supervisor.json", host.connector_name()))
}

fn read_record(path: &Path) -> Option<Runtime> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn same_executable(identity: &ProcessIdentity, expected: &Path) -> bool {
    process_path(identity).as_deref() == Some(expected)
        && hardened_file(expected).is_some_and(|hash| hardened_process(identity) == Some(hash))
}

fn supervisor_command(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    // macOS can reap processes left in the desktop's group after it exits.
    // The supervised app and its own helpers inherit this separate group.
    command
        .process_group(0)
        .current_dir("/")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

impl Runtime {
    pub(super) fn is_live(&self) -> bool {
        self.gui.parent().as_ref() == Some(&self.supervisor)
    }

    fn connect(&self, connector: &Path) -> Option<UnixStream> {
        let lock = for_lock(&self.directory.join(OWNER), false).ok()?;
        let stream = UnixStream::connect(self.directory.join(SOCKET)).ok()?;
        if peer(&stream).as_ref() != Some(&self.supervisor)
            || connector_owner(&lock).as_ref() != Some(&self.supervisor)
            || !same_executable(&self.supervisor, connector)
        {
            return None;
        }
        stream.set_read_timeout(Some(SERVER_TIMEOUT)).ok()?;
        stream.set_write_timeout(Some(SERVER_TIMEOUT)).ok()?;
        Some(stream)
    }

    fn recover(
        home: &NoEndingHome,
        host: ExternalHost,
        connector: &Path,
        revoke: bool,
    ) -> Option<Self> {
        let stored = read_record(&record(home, host))?;
        if stored.home != home.root || stored.host != host || !stored.is_live() {
            return None;
        }
        let mut stream = stored.connect(connector)?;
        stream.write_all(&[u8::from(revoke)]).ok()?;
        let live: Self = serde_json::from_slice(&read_frame(&mut stream).ok()?).ok()?;
        (live == stored && live.is_live()).then_some(live)
    }

    pub(super) fn restore(
        home: &NoEndingHome,
        host: ExternalHost,
        connector: &Path,
    ) -> Option<Self> {
        Self::recover(home, host, connector, false)
    }

    pub(super) fn revoke(home: &NoEndingHome, host: ExternalHost, connector: &Path) {
        let _ = Self::recover(home, host, connector, true);
        let _ = fs::remove_file(record(home, host));
    }

    pub(super) fn start(
        home: &NoEndingHome,
        host: ExternalHost,
        app: PathBuf,
        connector: &Path,
        uri: &str,
    ) -> CliResult<Self> {
        let denied = || host.access_required();
        let (mut channel, inherited) = UnixStream::pair()?;
        channel.set_read_timeout(Some(STARTUP_TIMEOUT))?;
        channel.set_write_timeout(Some(SERVER_TIMEOUT))?;
        let mut helper = supervisor_command(connector)
            .arg(ENTRY)
            .stdin(Stdio::from(OwnedFd::from(inherited)))
            .spawn()?;
        let started = (|| {
            let supervisor = ProcessIdentity::for_pid(helper.id()).ok_or_else(denied)?;
            let start = Start {
                home: home.root.clone(),
                host,
                app,
                uri: uri.into(),
            };
            write_frame(&mut channel, &serde_json::to_vec(&start)?)?;
            let runtime: Self = serde_json::from_slice(&read_frame(&mut channel)?)?;
            if runtime.supervisor != supervisor
                || runtime.home != home.root
                || runtime.host != host
                || !runtime.is_live()
                || !same_executable(&supervisor, connector)
            {
                return Err(denied());
            }
            Ok(runtime)
        })();
        if started.is_err() {
            let _ = helper.kill();
        }
        // Reap the helper if it stops before the current GUI exits.
        std::thread::spawn(move || {
            let _ = helper.wait();
        });
        started
    }
}

pub(crate) fn run() -> i32 {
    i32::from(supervise().is_err())
}

fn supervise() -> CliResult<()> {
    let denied = || ExternalHost::ZCode.access_required();
    let current = ProcessIdentity::for_pid(std::process::id()).ok_or_else(denied)?;
    let executable = std::env::current_exe()?.canonicalize()?;
    let desktop = executable.with_file_name("noending");
    // The bootstrap socket is inherited in place of stdin. Its peer is the
    // signed parent that created it, rather than a PID supplied by a caller.
    let mut channel = UnixStream::from(unsafe { OwnedFd::from_raw_fd(libc::STDIN_FILENO) });
    channel.set_read_timeout(Some(SERVER_TIMEOUT))?;
    channel.set_write_timeout(Some(SERVER_TIMEOUT))?;
    let parent = peer(&channel).ok_or_else(denied)?;
    if current.parent().as_ref() != Some(&parent) || !same_executable(&parent, &desktop) {
        return Err(denied());
    }

    let start: Start = serde_json::from_slice(&read_frame(&mut channel)?)?;
    let host = start.host;
    let profile = spec(host).ok_or_else(denied)?;
    let home = cli::resolve_home(Some(&start.home))?;
    if home.root != start.home
        || !host.accepts_native_uri(&start.uri)
        || Path::new(profile.bundle).canonicalize()? != start.app
        || !trusted_launch::LaunchAuthorization::load(&home, host)?.enabled
    {
        return Err(denied());
    }

    let socket = Socket::bind()?;
    let mut process = Command::new(start.app.join(profile.gui.executable));
    process
        .env_clear()
        .arg(start.uri)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in [
        "HOME",
        "USER",
        "LOGNAME",
        "PATH",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "ZCODE_DATA_BASE_DIR",
        "ZCODE_DESKTOP_USER_DATA_DIR",
        "ZCODE_DESKTOP_SESSION_DATA_DIR",
        "ZCODE_STORAGE_DIR",
        "ZCODE_LOG_DIR",
    ] {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
        }
    }
    let mut child = process.spawn()?;
    let gui = ProcessIdentity::for_pid(child.id()).ok_or_else(denied)?;
    if gui.parent().as_ref() != Some(&current)
        || !signed_process(
            &gui,
            &start.app.join(profile.gui.executable),
            &profile.requirement(&profile.gui),
        )
    {
        return Err(denied());
    }

    let runtime = Runtime {
        supervisor: current,
        gui,
        directory: socket.directory.path().into(),
        home: home.root.clone(),
        host,
    };
    let path = record(&home, host);
    let serialized = serde_json::to_string(&runtime)?;
    trusted_launch::write_private_atomic(&path, &serialized)?;
    let bootstrap = write_frame(&mut channel, serialized.as_bytes());
    drop(channel);
    if bootstrap.is_ok() {
        let mut next_check = Instant::now();
        while child.try_wait()?.is_none() {
            if Instant::now() >= next_check {
                if read_record(&path).as_ref() != Some(&runtime) {
                    break;
                }
                next_check = Instant::now() + Duration::from_secs(1);
            }
            if let Ok((mut stream, _)) = socket.listener.accept() {
                if answer(&mut stream, &desktop, serialized.as_bytes()).unwrap_or(false) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    if read_record(&path).as_ref() == Some(&runtime) {
        let _ = fs::remove_file(path);
    }
    bootstrap
}

fn answer(stream: &mut UnixStream, desktop: &Path, serialized: &[u8]) -> CliResult<bool> {
    stream.set_read_timeout(Some(SERVER_TIMEOUT))?;
    stream.set_write_timeout(Some(SERVER_TIMEOUT))?;
    if !peer(stream).is_some_and(|client| same_executable(&client, desktop)) {
        return Ok(false);
    }
    let mut action = [0];
    stream.read_exact(&mut action)?;
    match action[0] {
        0 | 1 => {
            let _ = write_frame(stream, serialized);
            Ok(action[0] == 1)
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supervisor_starts_in_a_process_group_separate_from_the_desktop() {
        let mut supervisor = supervisor_command(Path::new("/bin/sleep"))
            .arg("30")
            .spawn()
            .unwrap();
        let pid = supervisor.id() as libc::pid_t;
        let group = unsafe { libc::getpgid(pid) };
        let desktop_group = unsafe { libc::getpgrp() };
        supervisor.kill().unwrap();
        supervisor.wait().unwrap();

        assert_eq!(group, pid);
        assert_ne!(group, desktop_group);
    }

    #[test]
    fn inherited_socket_pair_preserves_the_creators_kernel_identity() {
        let (first, second) = UnixStream::pair().unwrap();
        let creator = ProcessIdentity::current().unwrap();
        assert_eq!(peer(&first).as_ref(), Some(&creator));
        assert_eq!(peer(&second).as_ref(), Some(&creator));
    }

    #[test]
    fn the_supervisor_rejects_non_desktop_callers_before_responding() {
        let (mut server, _client) = UnixStream::pair().unwrap();
        assert!(!answer(
            &mut server,
            Path::new("/Applications/NoEnding.app/noending"),
            b"proof"
        )
        .unwrap());
    }
}
