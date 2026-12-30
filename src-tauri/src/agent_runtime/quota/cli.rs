use crate::{
    agent_runtime::cli::{command, exchange_with, pi_program, program},
    domain::AgentTool,
    error::{other, Result},
    storage::Db,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::Command,
    time::Duration,
};

const LIMIT: u64 = 1024 * 1024;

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
    let mut cmd = command(&program, cwd.path());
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
    ]);
    let model = run(&mut cmd, AgentTool::Pi, timeout).ok()?;
    Some((
        model["provider"].as_str()?.into(),
        model["id"].as_str()?.into(),
    ))
}

pub(super) fn probe(db: &Db, agent: AgentTool) -> Result<Value> {
    let path = program(db, agent).ok_or_else(|| other("未找到可信的运行工具 CLI"))?;
    let dir = tempfile::tempdir()?;
    let cwd = dir.path();
    let mut cmd = command(&path, cwd);
    if agent == AgentTool::Codex {
        cmd.args(["app-server", "--listen", "stdio://", "--log-dir"])
            .arg(cwd);
    } else {
        cmd.args(["usage", "--json"]);
    }
    run(&mut cmd, agent, Duration::from_secs(15))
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
    let mut call = crate::agent_runtime::cli::codex_rpc(input, output)?;
    call(
        "account/rateLimits/read",
        json!({"excludeResetCreditDetails":true}),
    )
}

fn run(cmd: &mut Command, agent: AgentTool, timeout: Duration) -> Result<Value> {
    exchange_with(
        cmd,
        timeout,
        agent == AgentTool::Antigravity,
        move |input, output| exchange(input, output, agent),
    )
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
        let mut cmd = command(&program, dir.path());
        let err = run(&mut cmd, AgentTool::Antigravity, Duration::from_millis(150)).unwrap_err();
        assert!(err.to_string().contains("超时"));
        std::thread::sleep(Duration::from_secs(1));
        assert!(!dir.path().join("late").exists());
    }
}
