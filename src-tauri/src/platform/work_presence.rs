//! Pi and Claude can switch sessions without changing their original arguments.
//! An unlocked transcript or no matching UUID on argv cannot exclude a writer.
//! Unknown instances of the same tool conservatively block background resume.
use crate::{
    domain::{AgentTool, Session},
    error::{other, Result},
    terminal::TerminalRegistry,
};

pub(crate) struct Writers {
    processes: Vec<(u32, u32, AgentTool)>,
    embedded: Vec<(u32, AgentTool, String)>,
}

impl Writers {
    pub(crate) fn inspect(registry: &TerminalRegistry) -> Result<Self> {
        let embedded = registry.bound_children();
        Ok(Self {
            processes: query()?,
            embedded,
        })
    }

    pub(crate) fn busy(&self, s: &Session) -> bool {
        self.processes.iter().any(|&(pid, parent, tool)| {
            tool == s.agent
                && !self.embedded.iter().any(|(child, agent, native)| {
                    // Windows npm launches the native worker through a cmd shim.
                    (*child == pid || (cfg!(windows) && *child == parent))
                        && *agent == tool
                        && !native.is_empty()
                        && *native != s.root_native_session_id
                })
        })
    }
}

fn unknown() -> crate::error::AppError {
    other("无法核实外部会话占用")
}

#[cfg(target_os = "macos")]
fn query() -> Result<Vec<(u32, u32, AgentTool)>> {
    // Pi changes its process title to pi or pi-rpc. ucomm also catches
    // native claude binaries even when the displayed title changes.
    let out = super::exec_runner::run(
        std::path::Path::new("/bin/ps"),
        &[
            "-U",
            &unsafe { libc::getuid() }.to_string(),
            "-ww",
            "-o",
            "pid=,ucomm=,comm=",
        ],
        None,
        3,
    )?;
    if !out.success || out.stdout.trim().is_empty() {
        return Err(unknown());
    }
    let mut processes = Vec::new();
    for line in out.stdout.lines() {
        let mut fields = line.split_whitespace();
        let pid = fields
            .next()
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(unknown)?;
        let name = fields.next().ok_or_else(unknown)?;
        let title = fields
            .next()
            .unwrap_or_default()
            .rsplit('/')
            .next()
            .unwrap_or_default();
        let tool = match (name, title) {
            ("pi" | "pi-rpc", _) | (_, "pi" | "pi-rpc") => AgentTool::Pi,
            ("claude", _) | (_, "claude") => AgentTool::ClaudeCode,
            _ => continue,
        };
        processes.push((pid, 0, tool));
    }
    Ok(processes)
}

#[cfg(windows)]
fn query() -> Result<Vec<(u32, u32, AgentTool)>> {
    // Node-hosted tools share an executable. Never return process command
    // lines or prompts from the local query.
    let shell = std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(unknown)?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let script = r#"
$ErrorActionPreference = 'Stop'
Get-CimInstance Win32_Process -Filter "Name='claude.exe' OR Name='pi.exe' OR Name='node.exe' OR Name='bun.exe'" | ForEach-Object {
    $ids = "$($_.ProcessId) $($_.ParentProcessId)"
    if ($_.Name -eq 'claude.exe') { "$ids claude" }
    elseif ($_.Name -eq 'pi.exe') { "$ids pi" }
    elseif (!$_.CommandLine) { "$ids claude"; "$ids pi" }
    elseif ($_.CommandLine -match '[\\/](pi-coding-agent[\\/]|pi(?:\.m?js)?(?:["\s]|$))') { "$ids pi" }
    elseif ($_.CommandLine -match '[\\/](claude-code[\\/]|claude(?:\.m?js)?(?:["\s]|$))') { "$ids claude" }
}
'checked'
"#;
    let out = super::exec_runner::run(
        &shell,
        &["-NoProfile", "-NonInteractive", "-Command", script],
        None,
        5,
    )?;
    if !out.success {
        return Err(unknown());
    }
    let mut lines = out.stdout.lines();
    if lines.next_back() != Some("checked") {
        return Err(unknown());
    }
    lines
        .map(|line| {
            let mut f = line.split_whitespace();
            let pid = f.next().and_then(|x| x.parse().ok()).ok_or_else(unknown)?;
            let parent = f.next().and_then(|x| x.parse().ok()).ok_or_else(unknown)?;
            let tool = match f.next() {
                Some("pi") => AgentTool::Pi,
                Some("claude") => AgentTool::ClaudeCode,
                _ => return Err(unknown()),
            };
            Ok((pid, parent, tool))
        })
        .collect()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn query() -> Result<Vec<(u32, u32, AgentTool)>> {
    Err(unknown())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn other_bound_sessions_do_not_mask_unrecognized_writers() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let mut session = db.get_session("x").unwrap().unwrap();
        for agent in [AgentTool::ClaudeCode, AgentTool::Pi] {
            session.agent = agent;
            let mut writers = Writers {
                processes: vec![(7, 1, agent)],
                embedded: vec![],
            };
            assert!(writers.busy(&session));
            writers
                .embedded
                .push((7, agent, session.root_native_session_id.clone()));
            assert!(writers.busy(&session));
            writers.embedded[0].2 = "other".into();
            assert!(!writers.busy(&session));
            writers.processes.push((8, 1, agent));
            assert!(writers.busy(&session));
        }
    }

    #[test]
    #[ignore = "requires native process listing on the host"]
    fn native_process_snapshot_is_available() {
        query().unwrap();
    }
}
