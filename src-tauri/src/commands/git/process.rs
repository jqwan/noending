//! Git produces NUL-delimited bytes, and a patch can exceed the preview by
//! orders of magnitude. Drain both pipes concurrently without retaining it all.
use super::*;
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) struct Output {
    pub code: Option<i32>,
    pub bytes: Vec<u8>,
    pub truncated: bool,
    stderr: Vec<u8>,
}

impl Output {
    pub fn checked(self) -> Result<Self> {
        if self.code != Some(0) {
            let detail = String::from_utf8_lossy(&self.stderr);
            // Avoid echoing credential-bearing URLs into the UI.
            let reason = detail
                .lines()
                .find(|s| !s.trim().is_empty() && !s.contains("://"))
                .unwrap_or("请检查仓库状态、权限或远程连接");
            return Err(other(format!(
                "Git 操作失败：{}",
                reason.chars().take(360).collect::<String>()
            )));
        }
        Ok(self)
    }

    pub fn complete(self) -> Result<Vec<u8>> {
        let result = self.checked()?;
        if result.truncated {
            return Err(other("Git 返回信息过大，请在终端中处理"));
        }
        Ok(result.bytes)
    }
}

fn drain(
    mut pipe: impl Read + Send + 'static,
    limit: usize,
) -> mpsc::Receiver<std::io::Result<(Vec<u8>, bool)>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send((|| {
            let mut data = Vec::new();
            let mut buffer = [0; 16384];
            let mut truncated = false;
            loop {
                let n = pipe.read(&mut buffer)?;
                if n == 0 {
                    return Ok((data, truncated));
                }
                let keep = n.min(limit - data.len());
                data.extend_from_slice(&buffer[..keep]);
                truncated |= n > keep;
            }
        })());
    });
    rx
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        // The child starts its own process group, so this includes Git's transport.
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        kill(-(child.id() as i32), 9);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| r"C:\Windows".into());
        let _ = Command::new(root.join("System32/taskkill.exe"))
            .creation_flags(0x08000000)
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Repo {
    pub(super) fn run(&self, args: &[&str], limit: usize) -> Result<Output> {
        let network = matches!(args.first(), Some(&"push" | &"fetch"));
        let mut cmd = Command::new(&self.program);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        // Never inherit a caller's work tree, index, object store, config or helpers.
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                cmd.env_remove(key);
            }
        }
        let parent = self
            .root
            .parent()
            .ok_or_else(|| other("不能对文件系统根目录操作"))?;
        cmd.current_dir(&self.root)
            .env("LC_ALL", "C")
            .env("GIT_CEILING_DIRECTORIES", parent)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env(
                "GIT_ALLOW_PROTOCOL",
                if network { "https:http:ssh:git" } else { "" },
            )
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(["--no-pager", "--literal-pathspecs", "--no-replace-objects"]);
        // A regular executable cannot contain hook files on either platform.
        cmd.arg("-c")
            .arg(format!("core.hooksPath={}", self.program.display()));
        for option in [
            "core.quotePath=false",
            "core.fsmonitor=false",
            "core.untrackedCache=false",
            "core.askPass=",
            "commit.gpgSign=false",
            "tag.gpgSign=false",
            "push.gpgSign=false",
            "submodule.recurse=false",
            "diff.ignoreSubmodules=all",
            "color.ui=false",
            "gc.auto=0",
            "maintenance.auto=false",
            "credential.interactive=false",
            "log.showSignature=false",
        ] {
            cmd.args(["-c", option]);
        }
        let mut child = cmd
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| other(format!("无法启动 Git：{e}")))?;
        let stdout = drain(child.stdout.take().unwrap(), limit);
        let stderr = drain(child.stderr.take().unwrap(), 4096);
        let deadline = Instant::now() + Duration::from_secs(if network { 60 } else { 15 });
        let timeout = || other("Git 操作超时，请刷新核实仓库状态");
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(8))
                }
                result => {
                    terminate(&mut child);
                    result?;
                    return Err(timeout());
                }
            }
        };
        let remaining = || deadline.saturating_duration_since(Instant::now());
        let (bytes, truncated) = stdout.recv_timeout(remaining()).map_err(|_| timeout())??;
        let (stderr, _) = stderr.recv_timeout(remaining()).map_err(|_| timeout())??;
        Ok(Output {
            code: status.code(),
            bytes,
            truncated,
            stderr,
        })
    }
}
