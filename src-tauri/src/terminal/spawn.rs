//! How an `AgentToolCommand` becomes a process inside a real PTY.
//!
//! Adapters supply the program and argv. On POSIX we start a login shell
//! so GUI launches also have the user's toolchain on PATH.

use crate::adapters::AgentToolCommand;
use crate::error::{other, Result};

/// A new xterm PTY has its own color capabilities. CLI and MCP callers
/// commonly disable color for their *pipes*, even when TERM is overridden.
pub(super) fn configure_display(command: &mut portable_pty::CommandBuilder) {
    for key in [
        "NO_COLOR",
        "NODE_DISABLE_COLORS",
        "FORCE_COLOR",
        "CLICOLOR",
        "CLICOLOR_FORCE",
    ] {
        command.env_remove(key);
    }
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
}

/// With INHERIT_CURSOR, OpenConsole asks for the cursor position and then
/// waits for a primary device attributes (DA1) reply. It may announce window
/// visibility first. Consume only these startup queries so a later xterm
/// attachment cannot reply again. Forward visibility, modes and agent output.
#[cfg(any(windows, test))]
#[derive(Default)]
pub(super) struct StartupQuery {
    prefix: Vec<u8>,
    cursor_answered: bool,
    finished: bool,
}
#[cfg(any(windows, test))]
impl StartupQuery {
    pub fn feed(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        if self.finished {
            return (bytes.to_vec(), Vec::new());
        }
        self.prefix.extend_from_slice(bytes);
        let mut output = Vec::new();
        let mut reply = Vec::new();
        if !self.cursor_answered {
            const CURSOR: &[u8] = b"\x1b[6n";
            const STARTS: [&[u8]; 3] = [CURSOR, b"\x1b[1t\x1b[6n", b"\x1b[2t\x1b[6n"];
            if let Some(start) = STARTS.iter().find(|s| self.prefix.starts_with(s)) {
                output.extend_from_slice(&start[..start.len() - CURSOR.len()]);
                self.prefix.drain(..start.len());
                self.cursor_answered = true;
                reply.extend_from_slice(b"\x1b[1;1R");
            } else if STARTS.iter().any(|s| s.starts_with(&self.prefix)) {
                return (output, reply);
            }
        }
        if self.cursor_answered {
            const DA1: &[u8] = b"\x1b[c";
            if self.prefix.starts_with(DA1) {
                self.prefix.drain(..DA1.len());
                reply.extend_from_slice(b"\x1b[?1;2c"); // same as xterm.js
            } else if DA1.starts_with(&self.prefix) {
                return (output, reply);
            }
        }
        self.finished = true;
        output.append(&mut self.prefix);
        (output, reply)
    }
}

/// A freshly opened PTY pair. The slave exists to spawn the child; dropping
/// it (when the pair is consumed into its master) is what lets the master
/// see EOF once the child exits.
pub(crate) struct PtyPair {
    master: Box<dyn portable_pty::MasterPty + Send>,
    slave: Box<dyn portable_pty::SlavePty + Send>,
}

impl PtyPair {
    pub(crate) fn open() -> Result<Self> {
        #[cfg(windows)]
        crate::platform::conpty::ensure_loaded()?;
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: super::INITIAL_ROWS,
                cols: super::INITIAL_COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| other(format!("打开 PTY 失败: {e}")))?;
        Ok(Self {
            master: pair.master,
            slave: pair.slave,
        })
    }

    /// Spawn the command. The returned child must be reaped by the caller's
    /// wait thread.
    pub(crate) fn spawn_command(
        &self,
        cmd: &portable_pty::CommandBuilder,
    ) -> Result<Box<dyn portable_pty::Child + Send + Sync>> {
        self.slave.spawn_command(cmd.clone()).map_err(|e| {
            other(format!(
                "在终端中启动 运行工具 失败: {}",
                spawn_error_detail(&e.to_string())
            ))
        })
    }

    pub(crate) fn take_reader(&self) -> Result<Box<dyn std::io::Read + Send>> {
        self.master
            .try_clone_reader()
            .map_err(|e| other(format!("读取终端输出失败: {e}")))
    }

    pub(crate) fn take_writer(&self) -> Result<Box<dyn std::io::Write + Send>> {
        self.master
            .take_writer()
            .map_err(|e| other(format!("写入终端失败: {e}")))
    }

    pub(crate) fn into_master(self) -> Box<dyn portable_pty::MasterPty + Send> {
        self.master
    }
}

/// portable-pty's Windows errors can embed the full command line, including
/// the user's first message inside our wrapper script. Keep only the actual
/// failure reason from those known formats; ordinary OS errors remain useful.
fn spawn_error_detail(error: &str) -> &str {
    if error.starts_with("CreateProcessW `") {
        // The script itself can contain `failed:` (or this whole delimiter),
        // so only the final boundary introduces the real OS error.
        return error
            .rsplit_once("` failed: ")
            .map(|(_, reason)| reason)
            .filter(|reason| !reason.trim().is_empty())
            .unwrap_or("CreateProcessW 失败");
    }
    if error.starts_with("invalid encoding for command line argument ") {
        return "命令参数包含无效编码";
    }
    error
}

#[cfg(unix)]
fn login_shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| {
        if cfg!(target_os = "macos") {
            "/bin/zsh".to_string()
        } else {
            "/bin/bash".to_string()
        }
    })
}

/// The command the PTY actually runs: the agent CLI inside the user's login
/// shell. Archive launches must enter their directory before the agent tool starts.
/// Other launches report a stale directory and fall back to the user's home.
#[cfg(unix)]
pub(crate) fn wrapped_command(
    cmd: &AgentToolCommand,
    require_cwd: bool,
) -> portable_pty::CommandBuilder {
    use crate::platform::launcher::shell_quote;

    let mut script = String::new();
    if let Some(cwd) = &cmd.cwd {
        let dir = shell_quote(&cwd.to_string_lossy());
        if require_cwd {
            script.push_str(&format!(
                "cd {dir} 2>/dev/null || {{ printf 'NoEnding: 工作目录不可用: %s\\n' {dir}; exit 1; }}\n",
            ));
        } else {
            script.push_str(&format!(
                "cd {dir} 2>/dev/null || {{ printf 'NoEnding: 工作目录不可用: %s — 已回退到 $HOME\\n' {dir}; cd \"$HOME\"; }} || true\n",
            ));
        }
    }
    #[cfg(target_os = "macos")]
    crate::platform::launcher::use_nvm_node_in_shell(&mut script, &cmd.program);
    let mut parts: Vec<String> = vec![shell_quote(&cmd.program)];
    parts.extend(cmd.args.iter().map(|a| shell_quote(a)));
    // exec: the shell is replaced by the agent, so the PTY closes when the
    // agent exits — the embedded terminal is the agent's lifetime.
    script.push_str(&format!("exec {}\n", parts.join(" ")));

    let mut wrapped = portable_pty::CommandBuilder::new(login_shell());
    wrapped.arg("-l");
    wrapped.arg("-c");
    wrapped.arg(script);
    wrapped
}

// cmd.exe treats newlines in npm's %* as command boundaries. For the
// known npm launchers, invoke their Node entry points directly in the same PTY.
// Use the native Windows argv convention, including quotes and trailing slashes.
#[cfg(windows)]
fn npm_multiline(cmd: &AgentToolCommand) -> Option<String> {
    use crate::platform::launcher::ps_quote;
    use std::path::Path;
    let [.., separator, prompt] = cmd.args.as_slice() else {
        return None;
    };
    let shim = Path::new(&cmd.program);
    if separator != "--" || !prompt.contains(['\r', '\n']) || !shim.is_absolute() {
        return None;
    }
    let (node, path) = crate::platform::exec_resolver::npm_entry(shim)?;
    let args =
        windows_args(std::iter::once(path.to_str()?).chain(cmd.args.iter().map(String::as_str)));
    Some(format!(
        "$p = [Diagnostics.ProcessStartInfo]::new({}, {})\n$p.UseShellExecute = $false\n$p.WorkingDirectory = (Get-Location).ProviderPath\n$child = [Diagnostics.Process]::Start($p)\n$child.WaitForExit()\nexit $child.ExitCode",
        ps_quote(node.to_str()?), ps_quote(&args)))
}
#[cfg(windows)]
fn windows_args<'a>(args: impl Iterator<Item = &'a str>) -> String {
    args.map(|value| {
        let mut arg = String::from("\"");
        let mut slashes = 0;
        for c in value.chars() {
            if c == '\\' {
                slashes += 1;
                continue;
            }
            let count = if c == '"' { slashes * 2 + 1 } else { slashes };
            arg.extend(std::iter::repeat_n('\\', count));
            slashes = 0;
            arg.push(c);
        }
        arg.extend(std::iter::repeat_n('\\', slashes * 2));
        arg.push('"');
        arg
    })
    .collect::<Vec<_>>()
    .join(" ")
}

// PSEC denies AF_UNIX bind. Keep both children in the same restricted
// worker job. Only the digest enters argv. Never pass the capability to the
// server or any of its tools. Wait for the exact listener before launching
// the TUI; a failed launch must not replay the initial prompt.
#[cfg(windows)]
pub(super) fn codex_pair(
    cmd: &AgentToolCommand,
    report: &std::path::Path,
) -> Option<(String, std::path::PathBuf, String)> {
    use crate::platform::{launcher::ps_quote, paths::normalize_external_path};
    let bin = crate::adapters::codex::events::windows::binary(std::path::Path::new(&cmd.program))?;
    use sha2::{Digest, Sha256};
    let token =
        uuid::Uuid::new_v4().simple().to_string() + &uuid::Uuid::new_v4().simple().to_string();
    let hash = format!("{:x}", Sha256::digest(token.as_bytes()));
    let mut server = Vec::new();
    let mut tui = vec!["--remote-auth-token-env", "NOENDING_WAKE_TOKEN"];
    let cwd = cmd.cwd.as_deref().map(normalize_external_path);
    let mut args = cmd.args.iter().map(String::as_str);
    let mut policy = None;
    let mut resuming = false;
    while let Some(arg) = args.next() {
        match arg {
            "-c" => {
                let v = args.next()?;
                server.extend([arg, v]);
                if v.starts_with("check_for_update_on_startup=") {
                    tui.extend([arg, v])
                }
            }
            "--dangerously-bypass-approvals-and-sandbox" => policy = Some(arg),
            "-m" | "--model" => tui.extend([arg, args.next()?]),
            "--" => {
                tui.push(arg);
                tui.extend(args);
                break;
            }
            // The remote TUI cannot infer the verified worker directory
            // when the user selects tui.resume_cwd = "current".
            "resume" => {
                resuming = true;
                tui.extend(["--cd", cwd.as_ref()?.to_str()?, arg]);
            }
            id if uuid::Uuid::parse_str(id).is_ok() => tui.push(id),
            _ => return None,
        }
    }
    let policy = policy?;
    // A new remote TUI can override the server default. Remote resume rejects policy flags.
    if !resuming {
        tui.insert(0, policy);
    }
    // Same effective settings as the original embedded CLI, only inside the worker job.
    server.extend([
        "-c",
        "approval_policy='never'",
        "-c",
        "sandbox_mode='danger-full-access'",
        "app-server",
        "--listen",
        "ws://127.0.0.1:0",
        "--ws-auth",
        "capability-token",
        "--ws-token-sha256",
        &hash,
    ]);
    let script = format!(
        r#"
$ErrorActionPreference='Stop'
$p=[Diagnostics.ProcessStartInfo]::new({exe},{server})
$clientArgs={tui}
$report={report}
{startup}
"#,
        report = ps_quote(normalize_external_path(report).to_str()?),
        startup = include_str!("codex_startup.ps1"),
        exe = ps_quote(normalize_external_path(&bin).to_str()?),
        server = ps_quote(&windows_args(server.into_iter())),
        tui = ps_quote(&windows_args(tui.into_iter())),
    );
    Some((script, bin, token))
}

#[cfg(any(windows, test))]
pub(super) fn powershell_invocation(cmd: &AgentToolCommand) -> String {
    use crate::platform::launcher::ps_quote;
    let mut script = format!("& {}", ps_quote(&cmd.program));
    for arg in &cmd.args {
        script.push(' ');
        script.push_str(&ps_quote(arg));
    }
    script
}

/// Run the embedded Windows command through PowerShell
/// so npm-style `.cmd` shims resolve and the user PATH applies. `-NoProfile`
/// keeps startup fast. The guarded `Set-Location` reports directory failures.
#[cfg(target_os = "windows")]
pub(crate) fn wrapped_command(
    cmd: &AgentToolCommand,
    require_cwd: bool,
) -> portable_pty::CommandBuilder {
    windows_command(cmd, require_cwd, false, None)
}

#[cfg(windows)]
fn windows_command(
    cmd: &AgentToolCommand,
    require_cwd: bool,
    isolated_root: bool,
    pair: Option<String>,
) -> portable_pty::CommandBuilder {
    use crate::platform::launcher::ps_quote;

    let mut script = String::from(
        "$OutputEncoding = [Console]::InputEncoding = [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n",
    );
    if let Some(cwd) = &cmd.cwd {
        let dir = ps_quote(&cwd.to_string_lossy());
        if isolated_root {
            // Set-Location on an absolute path walks its parents. Root a
            // process-local PS drive at the allowed directory instead. The
            // native process still receives the physical working directory.
            script.push_str(&format!(
                "try {{ New-PSDrive -Name NeCwd -PSProvider FileSystem -Root {dir} -ErrorAction Stop | Out-Null; Set-Location -LiteralPath NeCwd:\\ -ErrorAction Stop }} catch {{ Write-Host ('NoEnding: 工作目录不可用: ' + {dir}); exit 1 }}\n",
            ));
        } else if require_cwd {
            script.push_str(&format!(
                "try {{ Set-Location -LiteralPath {dir} -ErrorAction Stop }} catch {{ Write-Host ('NoEnding: 工作目录不可用: ' + {dir}); exit 1 }}\n",
            ));
        } else {
            script.push_str(&format!(
                "if (Test-Path -LiteralPath {dir}) {{ Set-Location -LiteralPath {dir} }} else {{ Write-Host ('NoEnding: 工作目录不可用: ' + {dir} + ' — 已回退到默认目录') }}\n",
            ));
        }
    }
    if let Some(launch) = pair.or_else(|| npm_multiline(cmd)) {
        script.push_str(&launch);
    } else {
        script.push_str(&powershell_invocation(cmd));
    }
    let shell = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut wrapped = portable_pty::CommandBuilder::new(shell);
    wrapped.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"]);
    wrapped.arg(script);
    wrapped
}

/// Keep the bundled ConPTY and our exact quoting / cwd policy. The console
/// worker creates the real shell with the token matching the host's ACL lease.
/// This only builds the command. The caller must hold the lease until exit.
#[cfg(windows)]
pub(super) fn windows_worker_command(
    cmd: &AgentToolCommand,
    worker: &std::path::Path,
    marker: uuid::Uuid,
    isolated_root: bool,
    pair: Option<String>,
) -> Result<portable_pty::CommandBuilder> {
    let mut wrapped = windows_command(cmd, true, isolated_root, pair);
    super::windows_token::wrap(&mut wrapped, worker, marker)?;
    Ok(wrapped)
}

/// The desktop worker owns a kill-on-close job for all its descendants.
/// Headless launches have no worker, so give their shell a private job here.
/// Keep the original process handle: a PID lookup could target a later process.
#[cfg(windows)]
pub(super) fn process_tree_killer(
    child: &(dyn portable_pty::Child + Send + Sync),
    worker: bool,
) -> std::io::Result<Box<dyn portable_pty::ChildKiller + Send + Sync>> {
    use std::io;
    use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
    use std::sync::Arc;
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            JobObjects::*,
            Threading::{TerminateProcess, WaitForSingleObject},
        },
    };

    #[derive(Debug, Clone)]
    struct TreeKiller {
        process: Arc<OwnedHandle>,
        job: Option<Arc<OwnedHandle>>,
    }
    impl portable_pty::ChildKiller for TreeKiller {
        fn kill(&mut self) -> io::Result<()> {
            let process = self.process.as_raw_handle();
            // SAFETY: both handles stay owned throughout termination and wait.
            unsafe {
                let ok = match &self.job {
                    Some(job) => TerminateJobObject(job.as_raw_handle(), 1),
                    None => TerminateProcess(process, 1),
                };
                if ok == 0 {
                    let error = io::Error::last_os_error();
                    // A natural exit can race termination. Only the signalled
                    // original handle establishes that the worker has exited.
                    if self.job.is_none() && WaitForSingleObject(process, 0) == WAIT_OBJECT_0 {
                        return Ok(());
                    }
                    return Err(error);
                }
                match WaitForSingleObject(process, 5000) {
                    WAIT_OBJECT_0 => Ok(()),
                    WAIT_TIMEOUT => Err(io::ErrorKind::TimedOut.into()),
                    _ => Err(io::Error::last_os_error()),
                }
            }
        }

        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            Box::new(self.clone())
        }
    }

    let raw = child
        .as_raw_handle()
        .ok_or_else(|| io::Error::other("终端进程句柄不可用"))?;
    // SAFETY: the PTY child still owns raw. Duplicate it before starting the waiter.
    let process = unsafe { BorrowedHandle::borrow_raw(raw) }.try_clone_to_owned()?;
    let job = if worker {
        None
    } else {
        // SAFETY: the unnamed job is non-inheritable. The child can already
        // have exited if its command completed before registration.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(handle);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as _,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if AssignProcessToJobObject(handle, raw) == 0 {
                let error = io::Error::last_os_error();
                if WaitForSingleObject(raw, 0) != WAIT_OBJECT_0 {
                    return Err(error);
                }
                None
            } else {
                Some(Arc::new(job))
            }
        }
    };
    Ok(Box::new(TreeKiller {
        process: Arc::new(process),
        job,
    }))
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn private_codex_keeps_capabilities_out_of_argv_and_requires_embedded_policy() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("codex.exe");
        std::fs::write(&path, []).unwrap();
        let mut cmd = super::AgentToolCommand {
            program: path.to_str().unwrap().into(),
            args: vec![],
            cwd: None,
        };
        assert!(super::codex_pair(&cmd, &temp.path().join("status")).is_none());
        let worker = temp.path().join("NoEnding's tools").join("ne.exe");
        let config = serde_json::json!({"mcp_servers":{"noending":{
            "command":worker,"args":["mcp","serve"]
        }}});
        cmd.args = crate::terminal::windows_native::codex_mcp_flags(
            &config,
            temp.path(),
            &worker,
            || unreachable!(),
        )
        .unwrap();
        cmd.args
            .push("--dangerously-bypass-approvals-and-sandbox".into());
        let (script, _, token) = super::codex_pair(&cmd, &temp.path().join("status")).unwrap();
        let (server, client) = script.split_once("$clientArgs=").unwrap();
        assert!(server.contains("mcp_servers.noending.command="));
        assert!(server.contains("NOENDING_TERMINAL_RPC_SOCKET"));
        assert!(!client.contains("mcp_servers."));
        assert!(server.contains("sandbox_mode=") && server.contains("danger-full-access"));
        assert!(server.contains("approval_policy=") && server.contains("never"));
        assert!(client.contains("--dangerously-bypass-approvals-and-sandbox"));
        assert!(!script.contains(&token));
        assert!(script.contains("--ws-token-sha256"));
        assert!(script.contains("ws://127.0.0.1:0"));
        cmd.cwd = Some(temp.path().to_owned());
        cmd.args.insert(0, "resume".into());
        cmd.args.push(crate::storage::new_id());
        let (script, _, _) = super::codex_pair(&cmd, &temp.path().join("status")).unwrap();
        let (_, client) = script.split_once("$clientArgs=").unwrap();
        assert!(client.contains("resume"));
        assert!(!client.contains("--dangerously-bypass-approvals-and-sandbox"));
        cmd.args.push("--remote".into());
        assert!(super::codex_pair(&cmd, &temp.path().join("status")).is_none());
    }
    #[test]
    fn embedded_display_drops_parent_color_overrides_only() {
        let mut cmd = portable_pty::CommandBuilder::new("fixture");
        cmd.env_clear();
        for (key, value) in [
            ("TERM", "dumb"),
            ("COLORTERM", ""),
            ("NO_COLOR", "1"),
            ("CLICOLOR", "0"),
            ("CLICOLOR_FORCE", "0"),
            ("FORCE_COLOR", "0"),
            ("NODE_DISABLE_COLORS", "1"),
            ("HTTPS_PROXY", "http://127.0.0.1:7880"),
        ] {
            cmd.env(key, value);
        }
        super::configure_display(&mut cmd);
        let env = cmd
            .iter_full_env_as_str()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(
            env,
            std::collections::BTreeMap::from([
                ("TERM", "xterm-256color"),
                ("COLORTERM", "truecolor"),
                ("HTTPS_PROXY", "http://127.0.0.1:7880")
            ])
        );
    }

    #[test]
    fn strict_launch_stops_when_the_archive_directory_disappears() {
        let directory =
            std::env::temp_dir().join(format!("noending-archive-{}", crate::storage::new_id()));
        let (program, content) = if cfg!(windows) {
            ("Write-Output", "agent-started")
        } else {
            ("printf", "agent-started")
        };
        let cmd = crate::adapters::AgentToolCommand {
            program: program.into(),
            args: vec![content.into()],
            cwd: Some(directory.clone()),
        };
        let wrapped = super::wrapped_command(&cmd, true);
        let argv = wrapped.get_argv();
        let run = || {
            std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .output()
                .unwrap()
        };
        std::fs::create_dir(&directory).unwrap();
        let valid = run();
        std::fs::remove_dir(&directory).unwrap();
        assert!(valid.status.success());
        assert!(String::from_utf8_lossy(&valid.stdout).contains(content));
        let missing = run();
        assert!(!missing.status.success());
        let output = String::from_utf8_lossy(&missing.stdout);
        assert!(output.contains("工作目录不可用"));
        assert!(!output.contains(content));
    }

    #[test]
    fn initial_conpty_query_is_answered_once_without_a_frontend() {
        for (wire, expected, replies) in [
            ("\x1b[6nready\x1b[6n", "ready\x1b[6n", "\x1b[1;1R"),
            (
                "\x1b[1t\x1b[6n\x1b[c\x1b[?1004h\x1b[?9001h\x1b[1;1H",
                "\x1b[1t\x1b[?1004h\x1b[?9001h\x1b[1;1H",
                "\x1b[1;1R\x1b[?1;2c",
            ),
            ("\x1b[2t\x1b[6n\x1b[c", "\x1b[2t", "\x1b[1;1R\x1b[?1;2c"),
            ("normal output\x1b[6n", "normal output\x1b[6n", ""),
            ("\x1b[1t\x1b[c", "\x1b[1t\x1b[c", ""),
        ] {
            for size in 1..=wire.len() {
                let mut query = super::StartupQuery::default();
                let mut output = Vec::new();
                let mut replies_sent = Vec::new();
                for chunk in wire.as_bytes().chunks(size) {
                    let (visible, reply) = query.feed(chunk);
                    output.extend(visible);
                    replies_sent.extend(reply);
                }
                assert_eq!(output, expected.as_bytes());
                assert_eq!(replies_sent, replies.as_bytes());
                let later = b"\x1b[6n\x1b[c";
                assert_eq!(query.feed(later), (later.to_vec(), Vec::new()));
            }
        }
    }
    use super::*;
    #[cfg(windows)]
    #[test]
    fn npm_cmd_multiline_preserves_scheduled_prompt_as_one_argument() {
        for (name, entry, mode) in [
            (
                "pi.cmd",
                r"node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js",
                "--session",
            ),
            (
                "codex.cmd",
                r"node_modules\@openai\codex\bin\codex.js",
                "resume",
            ),
            (
                "claude.cmd",
                r"node_modules\@anthropic-ai\claude-code\cli.js",
                "--resume",
            ),
        ] {
            use std::os::windows::process::CommandExt;
            let root = tempfile::tempdir().unwrap();
            let shim = root.path().join(name);
            let js = root.path().join(entry);
            std::fs::create_dir_all(js.parent().unwrap()).unwrap();
            std::fs::write(
                &js,
                "process.stdout.write(JSON.stringify(process.argv.slice(2)))",
            )
            .unwrap();
            let command = AgentToolCommand {
                program: shim.to_string_lossy().into_owned(),
                args: vec![
                    mode.into(),
                    "path with space".into(),
                    "--".into(),
                    "【定时指令】\n\n中文 ' \"text\" 🦀\r\n%PATH% & $HOME \\\"尾\\".into(),
                ],
                cwd: Some(root.path().to_path_buf()),
            };
            std::fs::write(&shim, "@echo custom").unwrap();
            assert!(npm_multiline(&command).is_none());
            std::fs::write(&shim, format!(r#""%_prog%" "%dp0%\{entry}" %*"#)).unwrap();
            assert!(npm_multiline(&command).is_some());
            let mut single = command.clone();
            *single.args.last_mut().unwrap() = "📩".into();
            assert!(npm_multiline(&single).is_none());
            let wrapped = wrapped_command(&command, true);
            let argv = wrapped.get_argv();
            let output = std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .creation_flags(0x08000000)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output.stderr);
            assert_eq!(
                serde_json::from_slice::<Vec<String>>(&output.stdout).unwrap(),
                command.args
            );
        }
    }

    #[test]
    fn spawn_error_detail_redacts_windows_command_lines_and_keeps_the_os_reason() {
        let reason = "The system cannot find the file specified. (os error 2)";
        let error = format!(
            "CreateProcessW `\"powershell -Command & 'codex' '--' '用户首条消息 failed: fake ` failed: still user text'\"` in cwd `Some(\"C:\\\\work\")` failed: {reason}"
        );
        assert_eq!(spawn_error_detail(&error), reason);
        assert_eq!(
            spawn_error_detail("CreateProcessW `用户首条消息` unexpected failure"),
            "CreateProcessW 失败"
        );
        assert_eq!(
            spawn_error_detail("CreateProcessW `用户首条消息` in cwd `None` failed: "),
            "CreateProcessW 失败"
        );
    }

    #[test]
    fn spawn_error_detail_redacts_invalid_arguments_and_preserves_other_failures() {
        assert_eq!(
            spawn_error_detail(
                "invalid encoding for command line argument \"用户首条消息\\0script\""
            ),
            "命令参数包含无效编码"
        );
        for error in [
            "Permission denied (os error 13)",
            "No such file or directory (os error 2)",
            "failed to resolve home dir",
        ] {
            assert_eq!(spawn_error_detail(error), error);
        }
    }

    #[test]
    #[cfg(windows)]
    fn windows_wrapper_preserves_unicode_arguments_cwd_and_utf8_output() {
        use std::os::windows::process::CommandExt;
        let cwd = std::env::temp_dir().join(format!("用户’s quote's {}", crate::storage::new_id()));
        std::fs::create_dir_all(&cwd).unwrap();
        let cmd = AgentToolCommand {
            program: "Write-Output".into(),
            args: vec!["中文，你好 😀 ‘$literal’ ‚测试‛ '$literal'".into()],
            cwd: Some(cwd.clone()),
        };
        let wrapped = wrapped_command(&cmd, false);
        let argv = wrapped.get_argv();
        let output = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        let cwd_cmd = AgentToolCommand {
            program: "powershell".into(),
            args: vec![
                "-NoProfile".into(),
                "-Command".into(),
                "[Console]::Write((Get-Location).Path)".into(),
            ],
            cwd: Some(cwd.clone()),
        };
        let wrapped_cwd = wrapped_command(&cwd_cmd, false);
        let cwd_argv = wrapped_cwd.get_argv();
        let cwd_output = std::process::Command::new(&cwd_argv[0])
            .args(&cwd_argv[1..])
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        // PowerShell expands 8.3 paths (RUNNER~1 on hosted Windows). Compare
        // directory identity while the fixture still exists, not path spelling.
        let expected_cwd = std::fs::canonicalize(&cwd).unwrap();
        let actual_cwd =
            std::fs::canonicalize(String::from_utf8(cwd_output.stdout.clone()).unwrap());
        std::fs::remove_dir_all(&cwd).unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            "中文，你好 😀 ‘$literal’ ‚测试‛ '$literal'"
        );
        assert!(cwd_output.status.success(), "{:?}", cwd_output.stderr);
        assert_eq!(actual_cwd.unwrap(), expected_cwd);
    }

    #[test]
    #[cfg(unix)]
    fn unix_wrapper_quotes_every_argument_into_a_login_shell() {
        let cwd =
            std::env::temp_dir().join(format!("noending quote's {}", crate::storage::new_id()));
        std::fs::create_dir_all(&cwd).unwrap();
        let literal_args = [
            "thread with space",
            "it's literal",
            "line one\nline two",
            "$(printf injected) $HOME `printf injected`",
            "中文",
        ];
        let cmd = AgentToolCommand {
            program: "/bin/sh".into(),
            args: ["-c", r#"printf '%s\0' "$PWD" "$@""#, "--"]
                .into_iter()
                .chain(literal_args)
                .map(str::to_string)
                .collect(),
            cwd: Some(cwd.clone()),
        };
        let wrapped = wrapped_command(&cmd, false);
        let argv = wrapped.get_argv();
        assert_eq!(argv[0], std::ffi::OsString::from(login_shell()));
        assert_eq!(&argv[1..3], ["-l", "-c"]);
        // Execute the generated script without user-specific login startup files.
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&argv[3])
            .output()
            .unwrap();
        std::fs::remove_dir_all(&cwd).unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        let expected = std::iter::once(cwd.to_string_lossy().as_ref())
            .chain(literal_args)
            .map(|arg| format!("{arg}\0"))
            .collect::<String>();
        assert_eq!(output.stdout, expected.as_bytes());
    }
}
