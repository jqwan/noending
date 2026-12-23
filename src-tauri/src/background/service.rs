//! Local service management. Status and start deliberately work with no
//! desktop, no open database and no application-owned authorization session.
use crate::{
    cli::{self, CliError, CliResult},
    session_control::{self, ControlCommand, ServiceOperation as Op},
    workspace::home::NoEndingHome,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{mpsc, OnceLock},
    time::{Duration, Instant},
};
use tauri::Manager;

const WAIT: Duration = Duration::from_secs(30);
const PING: Duration = Duration::from_secs(2);

pub(super) fn fingerprint(path: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

/// Freeze this at startup, before an updater can replace the binary on disk.
pub(crate) fn build_id() -> &'static str {
    static BUILD: OnceLock<String> = OnceLock::new();
    BUILD.get_or_init(|| {
        std::env::current_exe()
            .and_then(|p| fingerprint(&p))
            .unwrap_or_default()
    })
}

fn instance_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(crate::storage::new_id)
}

pub(crate) fn held(path: &Path) -> CliResult<bool> {
    let file = match super::instance::control_file(path, false) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

pub(super) fn owner(home: &NoEndingHome) -> CliResult<bool> {
    held(&home.root.join(".access/background.lock"))
}

fn summary(home: &NoEndingHome, state: &str) -> Value {
    json!({"state":state,"home":home.root})
}

pub(crate) fn probe(home: &NoEndingHome) -> CliResult<Value> {
    if !owner(home)? {
        // A running pre-service desktop still owns desktop-control.lock.
        if held(&home.runtime_dir.join("desktop-control.lock"))? {
            return Err(CliError::new(
                "incompatible_service",
                "此工作区已由旧版 NoEnding 使用，请先退出旧版。",
            ));
        }
        return Ok(summary(home, "stopped"));
    }
    let result = session_control::service_request(
        home,
        ControlCommand::Service {
            operation: Op::Status,
            instance_id: None,
            offer_settings: false,
        },
        PING,
    );
    match result {
        Ok(info)
            if info["home"].as_str().is_some_and(|reported| {
                crate::workspace::identity::same_location(reported, &home.root_str())
                    || std::fs::canonicalize(reported)
                        .ok()
                        .zip(home.root.canonicalize().ok())
                        .is_some_and(|(a, b)| a == b)
            }) && info["instance_id"].is_string() =>
        {
            Ok(info)
        }
        Ok(_) => Err(CliError::new(
            "protocol_mismatch",
            "后台未返回当前工作区的有效实例信息",
        )),
        Err(_) if !owner(home)? => Ok(summary(home, "stopped")),
        Err(e)
            if matches!(
                e.code.as_str(),
                "desktop_unavailable" | "connection_unavailable" | "connection_expired"
            ) =>
        {
            Ok(summary(home, "starting"))
        }
        Err(e) if e.code == "request_timeout" => Ok(summary(home, "unresponsive")),
        Err(e) => Err(e),
    }
}

pub(crate) fn in_terminal() -> bool {
    [
        session_control::TERMINAL_RPC_SOCKET_ENV,
        session_control::CALLER_TERMINAL_ENV,
        session_control::SESSION_ACCESS_ENV,
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some())
}

pub(crate) fn terminal_denied() -> CliError {
    CliError::new(
        "permission_denied",
        "内嵌终端只能查询后台状态。请在 NoEnding 外部管理后台。",
    )
}

pub(crate) fn resolve(explicit: Option<&Path>) -> CliResult<NoEndingHome> {
    // Never silently fall back to a different Home for a control operation.
    let supplied = crate::workspace::home::resolve_explicit_override();
    let Some(path) = explicit.or(supplied.as_deref()) else {
        return cli::locate_home(None);
    };
    let user_home = crate::workspace::identity::home_dir();
    path.to_str()
        .and_then(|p| NoEndingHome::new(p, user_home.as_deref().and_then(Path::to_str)))
        .ok_or_else(|| CliError::new("invalid_arguments", "后台管理需要绝对路径的 NoEnding Home"))
}

fn desktop_program(_home: &NoEndingHome) -> CliResult<PathBuf> {
    let current = std::env::current_exe()?;
    // A managed macOS connector is a separately signed copy of ne, with
    // no desktop next to it. Use only the desktop registered by this Home.
    #[cfg(target_os = "macos")]
    if is_managed_connector(&current) {
        return crate::external_session::native_desktop::service_desktop(_home);
    }
    let exe = if current
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("noending"))
    {
        current
    } else {
        current.with_file_name(if cfg!(windows) {
            "noending.exe"
        } else {
            "noending"
        })
    };
    if !exe.is_file() {
        return Err(CliError::new(
            "desktop_missing",
            "此 CLI 旁未找到 NoEnding 主程序，请使用随应用安装的 ne。",
        ));
    }
    Ok(exe)
}

fn spawn(home: &NoEndingHome, pinned: bool) -> CliResult<mpsc::Receiver<io::Result<ExitStatus>>> {
    #[cfg(windows)]
    let managed = crate::platform::windows_desktop::connector::desktop(&std::env::current_exe()?)?;
    #[cfg(windows)]
    let program = match &managed {
        Some((path, _pin)) => path.clone(),
        None => desktop_program(home)?,
    };
    #[cfg(not(windows))]
    let program = desktop_program(home)?;
    let mut command = Command::new(program);
    command
        .arg(crate::platform::login::ARG)
        .env_remove("NOENDING_EXTERNAL_HOST")
        .env_remove("NOENDING_RESTART_PARENT_V1");
    if pinned {
        command.env("NOENDING_HOME", &home.root);
    }
    // An MCP host can outlive many desktop instances. Reap the child even
    // after the caller has already received its successful start response.
    let mut child = spawn_detached(command)?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("background-child".into())
        .spawn(move || {
            let _ = tx.send(child.wait());
        })?;
    Ok(rx)
}

fn spawn_detached(mut command: Command) -> io::Result<std::process::Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        crate::platform::exec_runner::prevent_stdio_pipe_inheritance()?;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// A request with host metadata can need the identity verifier even immediately
/// after Quit. Only an explicit business call reaches this path. Never replay
/// the command itself, especially after losing a write response.
pub(crate) fn ensure_for_connector(
    home: &NoEndingHome,
    command: &cli::service::Command,
) -> CliResult<()> {
    use cli::service::Command as Request;
    if matches!(
        command,
        Request::Status
            | Request::RuntimeList
            | Request::SessionControl {
                command: ControlCommand::Service { .. },
            }
    ) || in_terminal()
    {
        return Ok(());
    }
    // An existing native endpoint still has to pass the full socket and
    // publisher checks. Avoid an extra round trip on every business command.
    if held(&home.runtime_dir.join("desktop-control.lock"))? {
        // The control lease precedes the native listeners during startup.
        if !owner(home)? || home.runtime_dir.join("desktop-control.json").is_file() {
            return Ok(());
        }
    }
    // A copied or manually launched ne must never choose a sibling program
    // from an unverified directory for an implicit macOS desktop launch.
    #[cfg(target_os = "macos")]
    if !is_managed_connector(&std::env::current_exe()?) {
        return Err(not_running());
    }
    execute(home, true, Op::Start).map(|_| ())
}

#[cfg(target_os = "macos")]
fn is_managed_connector(path: &Path) -> bool {
    path.ancestors()
        .skip(1)
        .take(2)
        .any(|dir| dir.ends_with("desktop-connector"))
}

pub(crate) fn not_running() -> CliError {
    CliError::new(
        "service_stopped",
        "当前工作区的 NoEnding 后台未运行。请打开 NoEnding 或执行 ne service start。",
    )
}

pub(crate) fn execute(home: &NoEndingHome, pinned: bool, op: Op) -> CliResult<Value> {
    execute_local(home, pinned, op, false)
}

fn execute_local(
    home: &NoEndingHome,
    pinned: bool,
    op: Op,
    offer_settings: bool,
) -> CliResult<Value> {
    if op != Op::Status && in_terminal() {
        return Err(terminal_denied());
    }
    let info = probe(home)?;
    let state = info["state"].as_str().unwrap_or("");
    if op == Op::Status
        || (op == Op::Start && state == "running")
        || (op == Op::Stop && state == "stopped")
    {
        return Ok(info);
    }
    let mut child = None;
    match (op, state) {
        (Op::Start, "stopped") => child = Some(spawn(home, pinned)?),
        (Op::Start, "starting") => {}
        (Op::Stop | Op::Restart, "running") => {
            let instance_id = info["instance_id"].as_str().map(str::to_owned);
            session_control::service_request(
                home,
                ControlCommand::Service {
                    operation: op,
                    instance_id,
                    offer_settings,
                },
                WAIT,
            )?;
        }
        (_, "stopped") => return Err(not_running()),
        _ => {
            return Err(CliError::new(
                "service_unavailable",
                "后台正在切换或没有响应。请用 ne service status 查看。",
            ))
        }
    }
    let start = Instant::now();
    loop {
        crate::platform::cancellation::check()?;
        let current = if pinned { home.clone() } else { resolve(None)? };
        let next = probe(&current)?;
        if op == Op::Stop && next["state"] == "stopped" {
            return Ok(next);
        }
        if next["state"] == "running"
            && (op == Op::Start || next["instance_id"] != info["instance_id"])
        {
            if op == Op::Stop {
                return Err(CliError::new(
                    "service_changed",
                    "原后台已退出，另一个后台已启动。",
                ));
            }
            return Ok(next);
        }
        if let Some(exit) = child.as_ref().and_then(|p| p.try_recv().ok()).transpose()? {
            if !exit.success() && !owner(&current)? {
                return Err(CliError::new(
                    "service_start_failed",
                    format!("NoEnding 后台启动失败（{exit}）。请打开应用查看原因。"),
                ));
            }
            child = None;
        }
        if start.elapsed() >= WAIT {
            return Err(CliError::new(
                "service_timeout",
                "尚未确认后台操作结果，请用 ne service status 复查。",
            ));
        }
        std::thread::sleep(Duration::from_millis(75));
    }
}

fn interactive() -> bool {
    io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && io::stderr().is_terminal()
        && ["SSH_CONNECTION", "SSH_TTY", "CI", "NOENDING_EXTERNAL_HOST"]
            .iter()
            .all(|k| std::env::var_os(k).is_none())
}

fn print_link(error: &mut CliError) {
    let Some(details) = error.details.as_mut() else {
        return;
    };
    let Some(link) = details
        .as_object_mut()
        .and_then(|o| o.remove("settings_link"))
    else {
        return;
    };
    // Only render validated numeric/UUID fields, never raw text from IPC.
    let Ok((port, token)) = serde_json::from_value::<(u16, uuid::Uuid)>(link) else {
        return;
    };
    let url = format!("http://127.0.0.1:{port}/settings/background/{token}");
    let named = std::env::var_os("WT_SESSION").is_some()
        || std::env::var_os("KITTY_WINDOW_ID").is_some()
        || matches!(
            std::env::var("TERM_PROGRAM").as_deref(),
            Ok("iTerm.app" | "WezTerm" | "vscode" | "ghostty")
        );
    let mut stderr = io::stderr().lock();
    if named {
        let _ = writeln!(
            stderr,
            "\x1b]8;;{url}\x1b\\\x1b[4m打开后台设置\x1b[0m\x1b]8;;\x1b\\"
        );
    } else {
        let _ = writeln!(stderr, "打开后台设置  {url}");
    }
}

pub(crate) fn cli(explicit: Option<&Path>, op: Op, watch: bool) -> CliResult<Value> {
    if op != Op::Status && in_terminal() {
        return Err(terminal_denied());
    }
    let client = session_control::terminal_rpc::Client::from_environment(explicit, false)?;
    loop {
        crate::platform::cancellation::check()?;
        let result = if let Some(client) = &client {
            client.call(cli::service::Command::SessionControl {
                command: ControlCommand::Service {
                    operation: op,
                    instance_id: None,
                    offer_settings: false,
                },
            })?
        } else {
            let offer = matches!(op, Op::Stop | Op::Restart) && interactive();
            execute_local(&resolve(explicit)?, explicit.is_some(), op, offer).map_err(
                |mut error| {
                    if offer && error.code == "service_busy" {
                        print_link(&mut error);
                    }
                    error
                },
            )?
        };
        if !watch {
            return Ok(result);
        }
        if let Err(error) = writeln!(io::stdout(), "{}", cli::envelope(Ok(result))) {
            if error.kind() == io::ErrorKind::BrokenPipe {
                return Ok(Value::Null);
            }
            return Err(error.into());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn refuse_changed() -> CliError {
    CliError::new("service_changed", "后台已更换或尚未就绪，请重新查询状态。")
}

fn status(app: &tauri::AppHandle) -> Value {
    let state = if super::ready(app) {
        "running"
    } else if super::stopping(app) {
        "stopping"
    } else {
        "starting"
    };
    let active = super::live_terminals(app);
    let busy = super::busy_reason(app);
    let home = app.state::<NoEndingHome>();
    json!({
        "state":state,"home":home.root,"version":env!("CARGO_PKG_VERSION"),
        "development": cfg!(debug_assertions),
        "build_id":build_id(),"pid":std::process::id(),"instance_id":instance_id(),
        "terminals":active,"busy_reason":busy,"window_open":app.get_webview_window("main").is_some()
    })
}

fn busy(app: &tauri::AppHandle, reason: String, offer: bool) -> CliError {
    let mut error = CliError::new(
        "service_busy",
        format!("{reason} 如需中断工作，请在「设置 → 后台运行」确认重启或完全退出。"),
    );
    let mut details = json!({"terminals":super::live_terminals(app),"settings":"background"});
    if offer {
        if let Some(link) = app.state::<super::Runtime>().settings_link.offer(app) {
            details["settings_link"] = json!(link);
        }
    }
    error.details = Some(details);
    error
}

pub(crate) fn on_command(
    app: &tauri::AppHandle,
    op: Op,
    expected: Option<&str>,
    terminal: bool,
    offer_settings: bool,
) -> CliResult<Value> {
    if op == Op::Status {
        return Ok(status(app));
    }
    if terminal {
        return Err(terminal_denied());
    }
    if expected != Some(instance_id()) || !super::ready(app) {
        return Err(refuse_changed());
    }
    if let Some(reason) = super::busy_reason(app) {
        return Err(busy(app, reason, offer_settings));
    }
    // The launch guard checks again while closing admission. A process that
    // appeared after the probe cannot be stopped in place of the old one.
    match op {
        Op::Stop => super::request_stop(app),
        Op::Restart => super::request_restart(app),
        _ => return Err(CliError::new("invalid_arguments", "后台不接受此管理操作")),
    }
    .map_err(|e| {
        if let Some(reason) = super::busy_reason(app) {
            return busy(app, reason, offer_settings);
        }
        let code = if !super::ready(app) {
            "service_busy"
        } else if op == Op::Restart {
            "service_restart_failed"
        } else {
            "service_stop_failed"
        };
        CliError::new(code, e)
    })?;
    Ok(json!({"accepted":true,"instance_id":instance_id()}))
}

/// Only the interactive desktop can negotiate replacement. No supplied
/// executable is ever run. The candidate itself will acquire the old lease.
pub(crate) fn request_handoff(home: &NoEndingHome, current_build: &str) -> CliResult<()> {
    let previous = probe(home)?;
    if previous["state"] != "running"
        || previous["build_id"] != current_build
        || build_id().is_empty()
    {
        return Err(refuse_changed());
    }
    let id = previous["instance_id"]
        .as_str()
        .ok_or_else(refuse_changed)?;
    session_control::service_request(
        home,
        ControlCommand::Handoff {
            current_build: current_build.to_owned(),
            candidate_build: build_id().to_owned(),
            pid: std::process::id(),
            instance_id: id.to_owned(),
        },
        WAIT,
    )?;
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn candidate_verified(home: &NoEndingHome, pid: u32, build: &str) -> Option<()> {
    use crate::platform::connector_process::ProcessIdentity;
    let lock = super::handoff_lock_path(home);
    if !held(&lock).ok()? || pid == std::process::id() {
        return None;
    }
    let identity = ProcessIdentity::for_pid(pid)?;
    #[cfg(target_os = "macos")]
    let program = {
        let file = File::open(&lock).ok()?;
        if crate::platform::connector_process::connector_owner(&file).as_ref() != Some(&identity) {
            return None;
        }
        crate::external_session::native_desktop::process_path(&identity)?
    };
    #[cfg(windows)]
    let program = crate::platform::windows_desktop::process_image(identity.pid())?;
    if !program.file_stem()?.eq_ignore_ascii_case("noending")
        || fingerprint(&program).ok()? != build
        || !identity.is_live()
        || !held(&lock).ok()?
    {
        return None;
    }
    Some(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn candidate_verified(_: &NoEndingHome, _: u32, _: &str) -> Option<()> {
    None
}

pub(crate) fn on_handoff(
    app: &tauri::AppHandle,
    current: &str,
    candidate: &str,
    pid: u32,
    id: &str,
    terminal: bool,
) -> CliResult<Value> {
    if terminal
        || current != build_id()
        || id != instance_id()
        || candidate == current
        || current.is_empty()
        || candidate_verified(&app.state::<NoEndingHome>(), pid, candidate).is_none()
    {
        return Err(CliError::new(
            "handoff_rejected",
            "无法核验交接进程或构建，原后台继续运行。",
        ));
    }
    on_command(app, Op::Stop, Some(id), false, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cli::transport, platform::file_lock};

    #[cfg(windows)]
    #[test]
    fn launcher_pipes_reach_eof_while_the_background_is_alive() {
        // Run the launcher in a separate process so only its pipes are changed.
        const ROLE: &str = "NOENDING_TEST_PIPE_ROLE";
        let fixture = |role| {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.arg("--exact")
                .arg("background::service::tests::launcher_pipes_reach_eof_while_the_background_is_alive")
                .env(ROLE, role);
            cmd
        };
        let wait_for = |path: &Path| {
            let start = Instant::now();
            while !path.exists() {
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "missing {path:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        match std::env::var(ROLE).as_deref() {
            Ok("background") => {
                std::fs::write("ready", []).unwrap();
                wait_for(Path::new("eof"));
                std::fs::write("ack", []).unwrap();
            }
            Ok("launcher") => {
                let mut child = spawn_detached(fixture("background")).unwrap();
                wait_for(Path::new("ready"));
                assert!(child.try_wait().unwrap().is_none());
            }
            _ => {
                let dir = tempfile::tempdir().unwrap();
                // output() waits for EOF on both pipes, even after process exit.
                let output = fixture("launcher")
                    .current_dir(dir.path())
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{output:?}");
                std::fs::write(dir.path().join("eof"), []).unwrap();
                wait_for(&dir.path().join("ack"));
            }
        }
    }

    #[test]
    fn status_requires_a_live_lease_and_a_response_from_the_requested_home() {
        let temp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(temp.path().to_str().unwrap(), None).unwrap();
        let lock = home.root.join(".access/background.lock");
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let resident = file_lock::exclusive(&lock).unwrap();
        assert_eq!(probe(&home).unwrap()["state"], "starting");
        let endpoint = home.runtime_dir.join("desktop-control.json");
        let connection = transport::Connection::create(home.runtime_dir.join("test")).unwrap();
        let control = file_lock::exclusive(&home.runtime_dir.join("desktop-control.lock")).unwrap();
        connection.publish(&endpoint).unwrap();
        for valid in [false, true] {
            let reply = if valid {
                home.root.clone()
            } else {
                home.root.join("different")
            };
            let reported = std::thread::scope(|scope| {
                let handle = scope.spawn(|| probe(&home));
                while !handle.is_finished() {
                    transport::serve_pending(&connection, |message| {
                        assert_eq!(message["command"]["operation"], "status");
                        assert_eq!(message["command"]["offer_settings"], false);
                        Ok(json!({"home":reply,"instance_id":"live","state":"running"}))
                    });
                    std::thread::sleep(Duration::from_millis(3));
                }
                handle.join().unwrap()
            });
            if valid {
                assert_eq!(reported.unwrap()["state"], "running");
            } else {
                assert_eq!(reported.unwrap_err().code, "protocol_mismatch");
            }
        }
        drop(resident);
        assert_eq!(probe(&home).unwrap_err().code, "incompatible_service");
        drop(control);
        assert_eq!(probe(&home).unwrap()["state"], "stopped");
        assert!(!home.db_path.exists());
    }

    #[test]
    fn malformed_explicit_home_never_controls_the_default_home() {
        assert_eq!(
            resolve(Some(Path::new("relative/path"))).unwrap_err().code,
            "invalid_arguments"
        );
        assert_eq!(
            resolve(Some(Path::new(""))).unwrap_err().code,
            "invalid_arguments"
        );
    }
}
