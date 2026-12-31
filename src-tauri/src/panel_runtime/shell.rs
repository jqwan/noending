//! Independent of agent terminals: no adapter, hooks, mailbox or session identity.
use super::{err, process::Group, Buffer};
use crate::terminal::spawn::PtyPair;
use portable_pty::{CommandBuilder, PtySize};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

pub(super) type Input = Arc<Mutex<Box<dyn Write + Send>>>;

pub(super) struct Shell {
    pub cwd: PathBuf,
    pub lease: String,
    pub released: Option<Instant>,
    pub input: Input,
    master: Box<dyn portable_pty::MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    group: Group,
    output: Buffer,
    exited: Option<u32>,
}

impl Shell {
    pub(super) fn new(cwd: PathBuf) -> Result<Self, String> {
        let pair = PtyPair::open().map_err(err)?;
        let reader = pair.take_reader().map_err(err)?;
        let writer = pair.take_writer().map_err(err)?;
        #[cfg(unix)]
        let mut cmd = {
            let shell = std::env::var_os("SHELL")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_file())
                .unwrap_or_else(|| PathBuf::from("/bin/sh"));
            let mut cmd = CommandBuilder::new(shell);
            cmd.arg("-l");
            cmd
        };
        #[cfg(windows)]
        let mut cmd = {
            let system = std::env::var_os("SystemRoot").ok_or("找不到 Windows 系统目录")?;
            CommandBuilder::new(
                PathBuf::from(system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
            )
        };
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for key in super::private_env() {
            cmd.env_remove(key);
        }
        let child = pair.spawn_command(&cmd).map_err(err)?;
        #[cfg(unix)]
        let group = Group(child.process_id().unwrap_or_default());
        #[cfg(windows)]
        let group = {
            let mut child_guard = child.clone_killer();
            let job = child
                .as_raw_handle()
                .ok_or_else(|| "终端进程句柄不可用".to_owned())
                .and_then(Group::attach);
            job.map_err(|e| {
                let _ = child_guard.kill();
                e
            })?
        };
        let output = Buffer::default();
        output.drain(reader);
        Ok(Self {
            cwd,
            lease: String::new(),
            released: None,
            input: Arc::new(Mutex::new(writer)),
            master: pair.into_master(),
            child,
            group,
            output,
            exited: None,
        })
    }

    pub(super) fn resize(&self, request: &Value) -> Result<(), String> {
        let size = |key: &str| {
            request[key]
                .as_u64()
                .filter(|n| (1..=1000).contains(n))
                .map(|n| n as u16)
                .ok_or("终端尺寸无效")
        };
        self.master
            .resize(PtySize {
                cols: size("cols")?,
                rows: size("rows")?,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(err)
    }

    pub(super) fn replay_offset(&self) -> u64 {
        self.output.0.lock().unwrap().end
    }

    pub(super) fn read(&mut self, offset: u64) -> Result<Value, String> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        if self.exited.is_none() {
            self.exited = self.child.try_wait().map_err(err)?.map(|s| s.exit_code());
        }
        let buffer = self.output.0.lock().unwrap();
        let skip = buffer
            .data
            .len()
            .saturating_sub(buffer.end.saturating_sub(offset) as usize);
        let bytes: Vec<_> = buffer.data.iter().skip(skip).take(65536).copied().collect();
        let next = buffer.end - (buffer.data.len() - skip - bytes.len()) as u64;
        let exit = self.exited.filter(|_| buffer.eof && next == buffer.end);
        Ok(json!({"data": STANDARD.encode(bytes), "offset":next,"exit":exit}))
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if self.exited.is_none() {
            #[cfg(unix)]
            if let Some(foreground) = self.master.process_group_leader() {
                if foreground > 1 {
                    Group(foreground as u32).terminate();
                }
            }
            self.group.terminate();
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
