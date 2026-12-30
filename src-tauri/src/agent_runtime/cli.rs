//! Bounded, non-interactive CLI requests shared by native names and usage probes.
use crate::{
    domain::AgentTool,
    error::{other, Result},
    platform::exec_resolver,
    storage::Db,
};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) fn program(db: &Db, agent: AgentTool) -> Option<PathBuf> {
    let name = match agent {
        AgentTool::Codex => "codex",
        AgentTool::Antigravity => "agy",
        AgentTool::Pi => "pi",
        _ => return None,
    };
    // Do not run --version as part of resolution, or let a relative path
    // become executable by changing the probe's working directory.
    let path = match db.get_installation(agent).ok()? {
        Some(install) => PathBuf::from(install.executable_path),
        None => exec_resolver::resolve_executable(name)?,
    };
    if !path.is_absolute() || !path.is_file() {
        return None;
    }
    #[cfg(windows)]
    {
        if agent == AgentTool::Codex {
            return crate::adapters::codex::events::windows::binary(&path);
        }
        if agent == AgentTool::Pi {
            return matches!(
                path.file_name()?.to_str()?.to_ascii_lowercase().as_str(),
                "pi.exe" | "pi.cmd"
            )
            .then_some(path);
        }
        path.file_name()?
            .eq_ignore_ascii_case("agy.exe")
            .then_some(path)
    }
    #[cfg(not(windows))]
    {
        (path.file_name()? == name).then_some(path)
    }
}

pub(super) fn pi_program(db: &Db) -> Option<(PathBuf, Option<PathBuf>)> {
    let path = program(db, AgentTool::Pi)?;
    #[cfg(windows)]
    if path.file_name()?.to_str()?.eq_ignore_ascii_case("pi.cmd") {
        let (node, script) = exec_resolver::npm_entry(&path)?;
        Some((node, Some(script)))
    } else {
        Some((path, None))
    }
    #[cfg(not(windows))]
    {
        Some((path, None))
    }
}

pub(super) fn command(path: &Path, cwd: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.current_dir(cwd)
        .env_remove("NOENDING_SESSION_ACCESS")
        .env_remove("NOENDING_TERMINAL_ID")
        .env_remove("NOENDING_TERMINAL_RPC_SOCKET")
        .env_remove("NOENDING_TERMINAL_HOOK")
        .env_remove("NOENDING_ANTIGRAVITY_IDENTITY")
        .env_remove("NODE_OPTIONS");
    #[cfg(target_os = "macos")]
    exec_resolver::use_cli_node(&mut cmd);
    cmd
}

pub(super) fn exchange_with<T: Send + 'static>(
    cmd: &mut Command,
    timeout: Duration,
    wait_for_exit: bool,
    exchange: impl FnOnce(std::process::ChildStdin, std::process::ChildStdout) -> Option<T>
        + Send
        + 'static,
) -> Result<T> {
    const FAILED: &str = "运行工具未返回有效响应";
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, 0x08000000);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| other(FAILED))?;
    let deadline = Instant::now() + timeout;
    // The deadline covers both halves of the handshake and CLI exit. A
    // descendant holding either pipe must not keep the caller blocked.
    let mut reaped = false;
    let result = (|| {
        #[cfg(windows)]
        let _job = kill_on_close(&child)?;
        let input = child.stdin.take().ok_or_else(|| other(FAILED))?;
        let output = child.stdout.take().ok_or_else(|| other(FAILED))?;
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new().spawn(move || {
            let _ = tx.send(exchange(input, output));
        })?;
        let value = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| other("运行工具响应超时"))?
            .ok_or_else(|| other(FAILED))?;
        if wait_for_exit {
            loop {
                if let Some(status) = child.try_wait()? {
                    reaped = true;
                    if !status.success() {
                        return Err(other(FAILED));
                    }
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(other("运行工具响应超时"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(value)
    })();
    if !reaped {
        #[cfg(unix)]
        // SAFETY: the group leader has not been reaped, so its PID cannot
        // be reused, even if a wrapper exited and left the pipe open.
        unsafe {
            unsafe extern "C" {
                fn kill(pid: i32, signal: i32) -> i32;
            }
            kill(-(child.id() as i32), 9);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(windows)]
fn kill_on_close(
    child: &std::process::Child,
) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    // SAFETY: the child owns its process handle. This unnamed job is not
    // inherited and remains owned until the request completes or times out.
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of_val(&limits) as _,
        ) == 0
            || AssignProcessToJobObject(raw, child.as_raw_handle()) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}

pub(super) fn codex_rpc(
    mut input: impl std::io::Write,
    mut output: std::io::Take<impl std::io::BufRead>,
) -> Option<impl FnMut(&str, serde_json::Value) -> Option<serde_json::Value>> {
    use serde_json::{json, Value};
    use std::io::BufRead;
    let mut id = 0;
    let mut call = move |method: &str, params: Value| {
        id += 1;
        let req = json!({"id":id,"method":method,"params":params});
        writeln!(input, "{req}").ok()?;
        input.flush().ok()?;
        loop {
            let mut line = Vec::new();
            if output.read_until(b'\n', &mut line).ok()? == 0 || output.limit() == 0 {
                return None;
            }
            let packet: Value = serde_json::from_slice(&line).ok()?;
            if packet["id"] == id && packet.get("method").is_none() {
                let result = packet.get("result").filter(|v| v.is_object())?;
                if method == "initialize" {
                    writeln!(input, "{}", json!({"method":"initialized","params":{}})).ok()?;
                }
                return Some(result.clone());
            }
        }
    };
    call(
        "initialize",
        json!({"clientInfo":{"name":"noending","version":env!("CARGO_PKG_VERSION")},
        "capabilities":{"experimentalApi":true}}),
    )?;
    Some(call)
}
