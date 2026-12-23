//! A restart creates its own successor. The parent and the candidate use
//! anonymous pipes, never a command path, PID signal or request in the Home.
//! A candidate can only wait for the original lease, never displace an owner.
use super::service;
use crate::{
    error::{other, Result},
    platform::{connector_process::ProcessIdentity, login},
    workspace::home::NoEndingHome,
};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

const PARENT: &str = "NOENDING_RESTART_PARENT_V1";
const READY_TIMEOUT: Duration = Duration::from_secs(12);

pub(super) struct Program {
    path: PathBuf,
    original: fs::Metadata,
}

impl Program {
    pub(super) fn capture() -> Result<Self> {
        let path = std::env::current_exe()?.canonicalize()?;
        Ok(Self {
            original: path.symlink_metadata()?,
            path,
        })
    }

    pub(super) fn verify(&self) -> Result<()> {
        let now = self.path.symlink_metadata()?;
        #[cfg(unix)]
        let same = {
            use std::os::unix::fs::MetadataExt;
            self.original.dev() == now.dev() && self.original.ino() == now.ino()
        };
        #[cfg(windows)]
        let same = {
            use std::os::windows::fs::MetadataExt;
            self.original.creation_time() == now.creation_time()
                && now.file_attributes() & 0x400 == 0
        };
        if !same
            || !now.is_file()
            || now.len() != self.original.len()
            || now.modified()? != self.original.modified()?
        {
            return Err(other(
                "当前程序文件已更新，请直接打开新版本。原后台仍在运行。",
            ));
        }
        Ok(())
    }

    pub(super) fn stage(&self, home: &NoEndingHome, quiet: bool) -> Result<Candidate> {
        if service::build_id().is_empty() {
            return Err(other("无法核验当前后台的构建，已取消重启。"));
        }
        if service::held(&super::handoff_lock_path(home)).map_err(other)? {
            return Err(other("此后台正在交接，请稍后再试。"));
        }
        self.verify()?;
        let parent = ProcessIdentity::for_pid(std::process::id())
            .ok_or_else(|| other("无法核验当前后台进程。"))?;
        let mut command = Command::new(&self.path);
        if quiet {
            command.arg(login::ARG);
        }
        #[cfg(windows)]
        {
            // The detached dev desktop has no console to inherit. Otherwise
            // Windows creates a visible console for its debug successor.
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        // Inherit the desktop's own startup environment, including whether the
        // Home is temporary. No path or argument is supplied by a caller.
        let mut child = command
            .env(PARENT, serde_json::to_string(&parent)?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let ready = child
            .stdout
            .take()
            .ok_or_else(|| other("无法确认重启进程已就绪。"))?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| other("无法确认重启进程已就绪。"))?;
        let expected = fingerprint(home, quiet, child.id())?;
        if let Err(error) = expect(ready, expected.as_bytes(), READY_TIMEOUT) {
            drop(input);
            // An aborted child will observe EOF instead of commit. Reap it
            // without delaying callers or sending a termination signal.
            let _ = std::thread::Builder::new()
                .name("background-restart-cancel".into())
                .spawn(move || {
                    let _ = child.wait();
                });
            return Err(error);
        }
        if child.try_wait()?.is_some() {
            return Err(other("重启进程提前结束，已保留当前后台。"));
        }
        Ok(Candidate { child, input })
    }
}

pub(super) struct Candidate {
    child: Child,
    input: ChildStdin,
}

impl Candidate {
    pub(super) fn commit(mut self) -> Result<()> {
        if self.child.try_wait()?.is_some() {
            return Err(other("重启进程已结束，未退出当前后台。"));
        }
        self.input.write_all(b"commit")?;
        Ok(())
    }
}

fn expect(mut input: impl Read + Send + 'static, expected: &[u8], timeout: Duration) -> Result<()> {
    let mut bytes = vec![0; expected.len()];
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("background-restart-check".into())
        .spawn(move || {
            let _ = send.send(input.read_exact(&mut bytes).map(|_| bytes));
        })?;
    let actual = receive
        .recv_timeout(timeout)
        .map_err(|_| other("后台重启确认超时。"))?
        .map_err(|_| other("未收到重启确认，原后台继续运行。"))?;
    if actual != expected {
        return Err(other("重启进程的构建或工作区与当前后台不一致。"));
    }
    Ok(())
}

fn fingerprint(home: &NoEndingHome, quiet: bool, pid: u32) -> Result<String> {
    let bytes = serde_json::to_vec(&(home.root.canonicalize()?, service::build_id(), quiet, pid))?;
    Ok(crate::agent::document_hash(&bytes))
}

pub(super) fn is_child() -> bool {
    // This marker only selects a passive wait. It is inert after its original
    // process exits, even if inherited by further launches.
    std::env::var(PARENT)
        .ok()
        .and_then(|s| serde_json::from_str::<ProcessIdentity>(&s).ok())
        .is_some_and(|parent| parent.is_live())
}

// Called only after we hold the transition lock and the original still owns
// the service lease. Dropping the parent's pipe without commit cancels startup.
pub(super) fn confirm_child(home: &NoEndingHome, quiet: bool) -> Result<()> {
    let proof = fingerprint(home, quiet, std::process::id())?;
    let mut ready = std::io::stdout().lock();
    ready.write_all(proof.as_bytes())?;
    ready.flush()?;
    drop(ready);
    expect(std::io::stdin(), b"commit", Duration::from_secs(30))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readiness_binds_the_home_window_state_and_process_and_requires_commit() {
        let dir = tempfile::tempdir().unwrap();
        let root = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        let nested = dir.path().join("other");
        fs::create_dir(&nested).unwrap();
        let other = NoEndingHome::new(nested.to_str().unwrap(), None).unwrap();
        let proof = fingerprint(&root, false, 42).unwrap();
        for wrong in [
            fingerprint(&root, true, 42),
            fingerprint(&root, false, 43),
            fingerprint(&other, false, 42),
        ] {
            assert!(expect(
                std::io::Cursor::new(wrong.unwrap()),
                proof.as_bytes(),
                READY_TIMEOUT
            )
            .is_err());
        }
        assert!(expect(std::io::empty(), b"commit", READY_TIMEOUT).is_err());
        expect(&b"commit"[..], b"commit", READY_TIMEOUT).unwrap();
    }

    #[test]
    fn replaced_executable_cannot_be_selected_for_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop");
        fs::write(&path, "one").unwrap();
        let program = Program {
            original: path.symlink_metadata().unwrap(),
            path: path.clone(),
        };
        program.verify().unwrap();
        fs::rename(&path, dir.path().join("old")).unwrap();
        fs::write(path, "changed").unwrap();
        assert!(program.verify().is_err());
    }
}
