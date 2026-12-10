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
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) const ENTRY: &str = "__native-desktop-supervise";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const JOB_PREFIX: &str = "app.noending.native-desktop.";
const LAUNCHCTL: &str = "/bin/launchctl";
const ENV_NAMES: &[&str] = &[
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
];

#[derive(Serialize, Deserialize)]
struct Start {
    home: PathBuf,
    host: ExternalHost,
    app: PathBuf,
    uri: String,
    environment: Vec<(String, String)>,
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

fn job_pid(label: &str) -> Option<u32> {
    let target = format!("gui/{}/{label}", unsafe { libc::getuid() });
    let output = Command::new(LAUNCHCTL)
        .args(["print", &target])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.trim().strip_prefix("pid = ")?.parse().ok())
}

fn remove_job(label: &str) {
    let _ = Command::new(LAUNCHCTL)
        .args(["remove", label])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn submit_supervisor(label: &str, executable: &Path, directory: &Path) -> std::io::Result<()> {
    // Launchd starts this as its own user job/coalition. Merely creating a
    // separate process group still left the GUI helpers tied to the desktop.
    let status = Command::new(LAUNCHCTL)
        .args([
            "submit",
            "-l",
            label,
            "-o",
            "/dev/null",
            "-e",
            "/dev/null",
            "--",
        ])
        .arg(executable)
        .arg(ENTRY)
        .arg(label)
        .arg(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "macOS could not start the desktop supervisor job",
        ))
    }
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
        let bootstrap = Socket::bind()?;
        let label = format!("{JOB_PREFIX}{}", uuid::Uuid::new_v4());
        submit_supervisor(&label, connector, bootstrap.directory.path())?;
        let mut handed_off = false;
        let started = (|| {
            let deadline = Instant::now() + STARTUP_TIMEOUT;
            let (mut channel, supervisor) = loop {
                match bootstrap.listener.accept() {
                    Ok((channel, _)) => {
                        if let Some(identity) = peer(&channel) {
                            if job_pid(&label) == Some(identity.pid())
                                && same_executable(&identity, connector)
                            {
                                break (channel, identity);
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error.into()),
                }
                if Instant::now() >= deadline {
                    return Err(denied());
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            channel.set_nonblocking(false)?;
            channel.set_read_timeout(Some(STARTUP_TIMEOUT))?;
            channel.set_write_timeout(Some(SERVER_TIMEOUT))?;
            let start = Start {
                home: home.root.clone(),
                host,
                app,
                uri: uri.into(),
                environment: ENV_NAMES
                    .iter()
                    .filter_map(|name| {
                        std::env::var(name)
                            .ok()
                            .map(|value| (name.to_string(), value))
                    })
                    .collect(),
            };
            write_frame(&mut channel, &serde_json::to_vec(&start)?)?;
            handed_off = true;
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
        if started.is_err() && !handed_off {
            remove_job(&label);
        }
        started
    }
}

pub(crate) fn run(args: &[String]) -> i32 {
    let [label, directory] = args else {
        return 1;
    };
    if !label
        .strip_prefix(JOB_PREFIX)
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        || job_pid(label) != Some(std::process::id())
    {
        return 1;
    }
    let result = supervise(Path::new(directory));
    remove_job(label);
    i32::from(result.is_err())
}

fn supervise(directory: &Path) -> CliResult<()> {
    let denied = || ExternalHost::ZCode.access_required();
    let current = ProcessIdentity::for_pid(std::process::id()).ok_or_else(denied)?;
    let executable = std::env::current_exe()?.canonicalize()?;
    let desktop = executable.with_file_name("noending");
    // The desktop owns the bootstrap listener. Check its kernel identity and
    // its owner lock before reading the launch request.
    let owner = for_lock(&directory.join(OWNER), false)?;
    let mut channel = UnixStream::connect(directory.join(SOCKET))?;
    channel.set_read_timeout(Some(SERVER_TIMEOUT))?;
    channel.set_write_timeout(Some(SERVER_TIMEOUT))?;
    let parent = peer(&channel).ok_or_else(denied)?;
    if connector_owner(&owner).as_ref() != Some(&parent) || !same_executable(&parent, &desktop) {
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
    for (name, value) in start.environment {
        if ENV_NAMES.contains(&name.as_str()) {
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
    let mut authorized = bootstrap.is_ok();
    let mut next_check = Instant::now();
    while child.try_wait()?.is_none() {
        if authorized {
            if Instant::now() >= next_check {
                if read_record(&path).as_ref() != Some(&runtime) {
                    authorized = false;
                }
                next_check = Instant::now() + Duration::from_secs(1);
            }
            if let Ok((mut stream, _)) = socket.listener.accept() {
                if answer(&mut stream, &desktop, serialized.as_bytes()).unwrap_or(false) {
                    authorized = false;
                }
            }
        }
        if !authorized && read_record(&path).as_ref() == Some(&runtime) {
            let _ = fs::remove_file(&path);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if read_record(&path).as_ref() == Some(&runtime) {
        let _ = fs::remove_file(path);
    }
    bootstrap
}

fn answer(stream: &mut UnixStream, desktop: &Path, serialized: &[u8]) -> CliResult<bool> {
    stream.set_nonblocking(false)?;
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
    #[ignore = "requires the current macOS graphical user's launchd domain"]
    fn launchd_job_outlives_the_submitting_process_in_its_own_group() {
        let label = format!("{JOB_PREFIX}{}", uuid::Uuid::new_v4());
        struct Job(String);
        impl Drop for Job {
            fn drop(&mut self) {
                remove_job(&self.0);
            }
        }
        let job = Job(label);
        assert!(Command::new(LAUNCHCTL)
            .args(["submit", "-l", &job.0, "--", "/bin/sleep", "30"])
            .status()
            .unwrap()
            .success());
        let deadline = Instant::now() + Duration::from_secs(5);
        let process = loop {
            if let Some(identity) = job_pid(&job.0).and_then(ProcessIdentity::for_pid) {
                if process_path(&identity).as_deref() == Some(Path::new("/bin/sleep")) {
                    break identity;
                }
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(50));
        };
        // ProcessIdentity deliberately does not represent launchd (PID 1).
        let parent = Command::new("/bin/ps")
            .args(["-p", &process.pid().to_string(), "-o", "ppid="])
            .output()
            .unwrap();
        assert!(parent.status.success());
        assert_eq!(String::from_utf8_lossy(&parent.stdout).trim(), "1");
        let pid = process.pid() as libc::pid_t;
        assert_ne!(unsafe { libc::getpgid(pid) }, unsafe { libc::getpgrp() });
        assert!(process.is_live());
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
