use crate::{
    domain::AgentTool,
    error::{other, Result},
    platform::exec_resolver,
    storage::Db,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const LIMIT: u64 = 1024 * 1024;
const FAILED: &str = "无法读取工具额度，请检查登录状态和 CLI 版本";

fn program(db: &Db, agent: AgentTool) -> Option<PathBuf> {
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

/// Pi's catalog and auth check are local, non-interactive probes. Never ask
/// for credentials and never surface either output stream to callers.
fn pi_program(db: &Db) -> Option<(PathBuf, Option<PathBuf>)> {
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

pub(super) fn pi_probe(db: &Db, args: &[&str], timeout_secs: u64) -> Option<(String, i32)> {
    let (program, prefix) = pi_program(db)?;
    let cwd = tempfile::tempdir().ok()?;
    let mut argv = Vec::with_capacity(args.len() + usize::from(prefix.is_some()));
    if let Some(ref script) = prefix {
        argv.push(script.to_str()?);
    }
    argv.extend_from_slice(args);
    let out = crate::platform::exec_runner::run_with_env(
        &program,
        &argv,
        Some(cwd.path()),
        timeout_secs,
        &[
            ("PI_OFFLINE", "1"),
            ("NODE_OPTIONS", ""),
            ("NOENDING_SESSION_ACCESS", ""),
            ("NOENDING_TERMINAL_ID", ""),
            ("NOENDING_TERMINAL_RPC_SOCKET", ""),
        ],
    )
    .ok()?;
    if out.stdout.len() > LIMIT as usize || out.stderr.len() > LIMIT as usize {
        return None;
    }
    let code = out.exit_code?;
    // Pi may print non-ready JSON on stderr. Never return both streams.
    let text = if out.stdout.trim().is_empty() {
        out.stderr
    } else {
        out.stdout
    };
    Some((text, code))
}

/// Ask an ephemeral, tool-free RPC process for Pi's effective default model.
/// No prompt is sent and the process group is stopped after the one response.
pub(super) fn pi_default_model(db: &Db, timeout: Duration) -> Option<(String, String)> {
    let (program, prefix) = pi_program(db)?;
    let cwd = tempfile::tempdir().ok()?;
    let mut cmd = Command::new(program);
    if let Some(script) = prefix {
        cmd.arg(script);
    }
    cmd.args([
        "--offline",
        "--no-session",
        "--no-tools",
        "--no-extensions",
        "--no-mcp",
        "--no-context-files",
        "--no-approve",
        "--mode",
        "rpc",
    ])
    .current_dir(cwd.path())
    .env_remove("NOENDING_SESSION_ACCESS")
    .env_remove("NOENDING_TERMINAL_ID")
    .env_remove("NODE_OPTIONS")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    #[cfg(target_os = "macos")]
    {
        let executable = PathBuf::from(cmd.get_program());
        exec_resolver::use_nvm_node(&mut cmd, &executable);
    }
    let model = run(&mut cmd, AgentTool::Pi, timeout).ok()?;
    Some((
        model["provider"].as_str()?.into(),
        model["id"].as_str()?.into(),
    ))
}

pub(super) fn probe(db: &Db, agent: AgentTool) -> Result<Value> {
    let path = program(db, agent).ok_or_else(|| other("未找到可信的运行工具 CLI"))?;
    let dir = tempfile::tempdir()?;
    let mut cmd = command(&path, agent, dir.path());
    run(&mut cmd, agent, Duration::from_secs(15))
}

fn command(path: &Path, agent: AgentTool, cwd: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.current_dir(cwd)
        .env_remove("NOENDING_SESSION_ACCESS")
        .env_remove("NOENDING_TERMINAL_ID")
        .env_remove("NOENDING_TERMINAL_RPC_SOCKET")
        .env_remove("NOENDING_TERMINAL_HOOK")
        .env_remove("NOENDING_ANTIGRAVITY_IDENTITY")
        .env_remove("NODE_OPTIONS");
    #[cfg(target_os = "macos")]
    exec_resolver::use_nvm_node(&mut cmd, path);
    if agent == AgentTool::Codex {
        cmd.args(["app-server", "--listen", "stdio://", "--log-dir"])
            .arg(cwd);
    } else {
        cmd.args(["usage", "--json"]);
    }
    cmd
}

// Never surface stderr, JSON error objects, account details or server notices.
fn exchange(mut input: impl Write, output: impl Read, agent: AgentTool) -> Option<Value> {
    let mut output = BufReader::new(output).take(LIMIT + 1);
    if agent == AgentTool::Antigravity {
        drop(input);
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes).ok()?;
        if output.limit() == 0 {
            return None;
        }
        return serde_json::from_slice(&bytes).ok();
    }

    if agent == AgentTool::Pi {
        writeln!(input, "{}", json!({"id":"noending","type":"get_state"})).ok()?;
        input.flush().ok()?;
        loop {
            let mut line = Vec::new();
            if output.read_until(b'\n', &mut line).ok()? == 0 || output.limit() == 0 {
                return None;
            }
            let packet: Value = serde_json::from_slice(&line).ok()?;
            if packet["type"] == "response" && packet["id"] == "noending" {
                return (packet["command"] == "get_state" && packet["success"] == true)
                    .then(|| packet["data"]["model"].clone());
            }
        }
    }
    let mut response = |id: u8| loop {
        let mut line = Vec::new();
        if output.read_until(b'\n', &mut line).ok()? == 0 || output.limit() == 0 {
            return None;
        }
        let packet: Value = serde_json::from_slice(&line).ok()?;
        if packet["id"] == id && packet.get("method").is_none() {
            return packet.get("result").filter(|v| v.is_object()).cloned();
        }
    };
    let init = json!({"id":1,"method":"initialize","params":{
        "clientInfo":{"name":"noending","version":env!("CARGO_PKG_VERSION")},
        "capabilities":{"experimentalApi":true}
    }});
    writeln!(input, "{init}").ok()?;
    input.flush().ok()?;
    response(1)?;
    writeln!(input, "{}", json!({"method":"initialized","params":{}})).ok()?;
    let usage = json!({"id":2,"method":"account/rateLimits/read",
        "params":{"excludeResetCreditDetails":true}});
    writeln!(input, "{usage}").ok()?;
    input.flush().ok()?;
    response(2)
}

fn run(cmd: &mut Command, agent: AgentTool, timeout: Duration) -> Result<Value> {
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
            let _ = tx.send(exchange(input, output, agent));
        })?;
        let value = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| other("额度查询超时"))?
            .ok_or_else(|| other(FAILED))?;
        if agent == AgentTool::Antigravity {
            loop {
                if let Some(status) = child.try_wait()? {
                    reaped = true;
                    if !status.success() {
                        return Err(other(FAILED));
                    }
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(other("额度查询超时"));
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
    // inherited and remains owned until the probe completes or times out.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_exchange_reads_only_the_matching_response_and_never_starts_a_turn() {
        let mut sent = Vec::new();
        let replies = b"{\"id\":1,\"result\":{}}\n{\"method\":\"notice\",\"id\":2,\"result\":{}}\n{\"id\":2,\"result\":{\"ordinaryUsageAllowed\":false}}\n";
        let value = exchange(&mut sent, replies.as_slice(), AgentTool::Codex).unwrap();
        assert_eq!(value, json!({"ordinaryUsageAllowed":false}));
        let methods: Vec<_> = sent
            .as_slice()
            .lines()
            .map(|line| {
                let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
                v["method"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(
            methods,
            ["initialize", "initialized", "account/rateLimits/read"]
        );
        assert!(exchange(
            Vec::new(),
            b"{\"id\":1,\"error\":{\"message\":\"private\"}}\n".as_slice(),
            AgentTool::Codex
        )
        .is_none());
        let oversized = vec![b' '; LIMIT as usize + 1];
        assert!(exchange(Vec::new(), oversized.as_slice(), AgentTool::Antigravity).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_cli_and_its_pipe_holder_do_not_survive_the_timeout() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("agy");
        std::fs::write(&program, "#!/bin/sh\n(sleep 1; touch late) &\nwait\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut cmd = command(&program, AgentTool::Antigravity, dir.path());
        let err = run(&mut cmd, AgentTool::Antigravity, Duration::from_millis(150)).unwrap_err();
        assert!(err.to_string().contains("超时"));
        std::thread::sleep(Duration::from_secs(1));
        assert!(!dir.path().join("late").exists());
    }
}
