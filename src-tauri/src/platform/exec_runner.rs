//! Headless child-process execution.
//!
//! Two layers live here:
//! * [`run`] / [`run_with_env`] — the generic mechanism: structured program +
//!   literal args + an explicit `cwd` + a hard timeout. No shell, no invented
//!   working directory.
//! * [`run_headless`] — the agent tool-CLI policy on top of it (a bad exit becomes an
//!   error the UI can show).

use std::io::Read;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::adapters::AgentToolCommand;
use crate::error::{other, Result};

/// Redirecting a child to NUL does not prevent Windows from also passing
/// inheritable handles. A resident child must not keep the caller's CLI or
/// MCP pipes open after the launcher exits.
#[cfg(windows)]
pub(crate) fn prevent_stdio_pipe_inheritance() -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE},
    };
    for handle in [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ] {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            continue;
        }
        // SAFETY: each handle is borrowed from this process's stdio.
        if unsafe { GetFileType(handle) == FILE_TYPE_PIPE }
            && unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct HeadlessOutput {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
    /// `None` when the child never reported an exit status, i.e. it was killed
    /// at the deadline. Callers that must distinguish "failed" from "hung"
    /// (the WorkspaceResolver collapses both into `GitDetection::Unavailable`)
    /// need this, so it is part of the payload rather than an error variant.
    pub exit_code: Option<i32>,
}

struct ChildGuard(Child);
impl std::ops::Deref for ChildGuard {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}
impl std::ops::DerefMut for ChildGuard {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}
impl ChildGuard {
    fn terminate(&mut self) {
        #[cfg(unix)]
        unsafe {
            unsafe extern "C" {
                fn kill(pid: i32, signal: i32) -> i32;
            }
            // Every headless command owns its process group, including shell descendants.
            kill(-(self.0.id() as i32), 9);
        }
        #[cfg(windows)]
        {
            let taskkill = std::env::var_os("SystemRoot")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| r"C:\Windows".into())
                .join("System32/taskkill.exe");
            let _ = Command::new(taskkill)
                .args(["/PID", &self.0.id().to_string(), "/T", "/F"])
                .creation_flags(0x08000000)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            self.terminate();
        }
    }
}

fn capture(mut reader: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = reader.read_to_string(&mut text);
        text
    })
}

/// Run a program headlessly with a hard timeout.
///
/// The mechanism behind [`run_headless`], extracted so it is not locked to the
/// adapter namespace: the WorkspaceResolver has to run `git`
/// in a *specific* directory, and the old `run_headless` fell back to a
/// hardcoded `/tmp` when `cwd` was `None` — wrong on Windows, and wrong for any
/// caller that cares which directory it is asking about.
///
/// Contract differences from `run_headless`, deliberate:
/// * `cwd: None` means "inherit this process's directory" — no invented path.
/// * A non-zero exit and a timeout are both `Ok(HeadlessOutput)`: an exit code
///   is an *answer*. Only a child we could not start or wait for is `Err`, so
///   callers that must degrade gracefully (Git detection) never see a user
///   visible error for a path that simply is not a repository.
/// * Stdout/stderr are drained on background threads so large outputs cannot
///   deadlock the pipe; the child is killed when the deadline passes.
pub fn run(
    program: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    timeout_secs: u64,
) -> Result<HeadlessOutput> {
    run_with_env(program, args, cwd, timeout_secs, &[])
}

/// [`run`] plus per-child environment.
///
/// Git detection needs `GIT_OPTIONAL_LOCKS=0` / `GIT_TERMINAL_PROMPT=0`
///; keeping them out of `run`'s signature leaves the agent tool
/// path (which must inherit the user's environment verbatim) untouched.
pub fn run_with_env(
    program: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    timeout_secs: u64,
    env: &[(&str, &str)],
) -> Result<HeadlessOutput> {
    super::cancellation::check()?;
    let mut command = Command::new(program);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    // Headless CLI shims must not inherit the dev terminal's console:
    // cmd `title` and Node process.title can otherwise rename its tab.
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    for (key, value) in env {
        command.env(key, value);
    }

    #[cfg(target_os = "macos")]
    super::exec_resolver::use_nvm_node(&mut command, program);
    let mut child = ChildGuard(
        command
            .spawn()
            .map_err(|e| other(format!("启动 {} 失败: {}", program.display(), e)))?,
    );
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| other("no process output pipe"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| other("no process output pipe"))?;
    let stdout = capture(stdout);
    let stderr = capture(stderr);

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let status = loop {
        if let Err(error) = super::cancellation::check() {
            child.terminate();
            break Err(error);
        }
        match child.try_wait() {
            Ok(Some(st)) => break Ok(Some(st)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    child.terminate();
                    break Ok(None);
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(e) => return Err(other(format!("等待进程失败: {}", e))),
        }
    };

    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    Ok(match status? {
        Some(st) => HeadlessOutput {
            stdout,
            stderr,
            success: st.success(),
            exit_code: Some(st.code().unwrap_or(-1)),
        },
        None => HeadlessOutput {
            stdout,
            stderr,
            success: false,
            exit_code: None,
        },
    })
}

/// Run an AgentToolCommand headlessly, turning a bad exit into an error.
///
/// agent tool CLIs are a user-visible action, so "claude exited 1" must reach the
/// UI; the generic [`run`] deliberately does not decide that.
pub fn run_headless(cmd: &AgentToolCommand, timeout_secs: u64) -> Result<HeadlessOutput> {
    let args: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
    let out = run(
        Path::new(&cmd.program),
        &args,
        cmd.cwd.as_deref(),
        timeout_secs,
    )?;
    match out.exit_code {
        Some(_) if out.success => Ok(out),
        Some(code) => Err(other(format!(
            "agent CLI 退出码 {}：{}",
            code,
            last_lines(&out.stderr, 3)
        ))),
        None => Err(other(format!(
            "agent CLI 超时（{}s）：{}",
            timeout_secs,
            last_lines(&out.stderr, 3)
        ))),
    }
}

fn last_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join(" | ")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn nonzero_exit_preserves_both_streams_and_the_status() {
        let output = run_with_env(
            Path::new("/bin/sh"),
            &[
                "-c",
                r#"printf %s "$TEST_VALUE"; printf diagnostic >&2; exit 17"#,
            ],
            None,
            5,
            &[("TEST_VALUE", "two words")],
        )
        .unwrap();
        assert!(!output.success);
        assert_eq!(output.exit_code, Some(17));
        assert_eq!(output.stdout, "two words");
        assert_eq!(output.stderr, "diagnostic");
    }

    #[test]
    fn timeout_returns_no_exit_code() {
        let output = run(Path::new("/bin/sh"), &["-c", "exec sleep 3"], None, 0).unwrap();
        assert!(!output.success);
        assert_eq!(output.exit_code, None);
    }
}
