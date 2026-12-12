//! A lease for a physical NoEnding Home, acquired BEFORE preparing/migrating it.
//! A second build can only signal "show your own UI". No URL, executable,
//! session, authentication token or command is ever accepted from the peer.
use crate::{
    error::{other, Result},
    platform::file_lock,
    workspace::home::{BootstrapPointer, HomeRequest, NoEndingHome, StartupInputs, StartupOutcome},
};
use std::{
    fs::{self, File},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) struct Instance {
    _lease: File,
    open_request: PathBuf,
    clients: PathBuf,
}

fn current(inputs: &StartupInputs) -> Result<NoEndingHome> {
    let pointer = inputs
        .pointer_path
        .as_deref()
        .map(|p| BootstrapPointer::load(p).0);
    NoEndingHome::resolve(&HomeRequest {
        explicit: inputs.explicit.as_deref(),
        bootstrap: pointer.as_ref().and_then(|p| p.current_home.as_deref()),
        user_home: inputs.user_home.as_deref(),
        style: None,
    })
}

pub(super) fn prepare(
    inputs: &StartupInputs,
    quiet: bool,
) -> Result<Option<(StartupOutcome, Instance)>> {
    let (original, mut instance) = loop {
        let original = current(inputs)?;
        let Some(instance) = Instance::claim(&original, quiet, Duration::from_secs(30))? else {
            return Ok(None);
        };
        // A previous owner may have completed a relocation while we waited.
        if current(inputs)?.root == original.root {
            break (original, instance);
        }
    };
    crate::session_control::DesktopHost::check_legacy_owner(&original)?;
    let startup = crate::workspace::home::prepare_home(inputs)?;
    if startup.home.root != original.root {
        let Some(next) = Instance::claim(&startup.home, quiet, Duration::from_secs(30))? else {
            return Ok(None);
        };
        instance = next;
    }
    Ok(Some((startup, instance)))
}

fn signal(path: &Path) -> io::Result<()> {
    match File::create_new(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

impl Instance {
    fn claim(home: &NoEndingHome, quiet: bool, timeout: Duration) -> Result<Option<Self>> {
        let dir = home.root.join(".access");
        fs::create_dir_all(&dir)?;
        if !fs::symlink_metadata(&dir)?.is_dir() {
            return Err(other("NoEnding 的后台锁目录无效"));
        }
        let lock = dir.join("background.lock");
        let open_request = dir.join("show-window-v1");
        let started = Instant::now();
        let clients = dir.join("show-clients-v1.lock");
        let mut client = None;
        loop {
            match file_lock::exclusive(&lock) {
                Ok(lease) => {
                    return Ok(Some(Self {
                        _lease: lease,
                        open_request,
                        clients,
                    }))
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
            // Login should never interrupt a running instance, even during setup.
            if quiet {
                return Ok(None);
            }
            if client.is_none() {
                match file_lock::shared(&clients) {
                    Ok(lease) => {
                        client = Some(lease);
                        signal(&open_request)?;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e.into()),
                }
            } else if !open_request.try_exists()? {
                return Ok(None);
            }
            if started.elapsed() >= timeout {
                return Err(other("此数据目录的后台没有响应。请从菜单栏或系统托盘打开 NoEnding，或完全退出后重试。"));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub(super) fn requested(&self) -> bool {
        if !self.open_request.is_file() {
            return false;
        }
        // A crashed or timed-out launcher must not show the window on the next
        // login. Hold the exclusive lock while discarding abandoned requests.
        match file_lock::exclusive(&self.clients) {
            Ok(_guard) => {
                self.acknowledge();
                false
            }
            Err(e) => e.kind() == ErrorKind::WouldBlock,
        }
    }

    pub(super) fn acknowledge(&self) {
        if let Err(error) = fs::remove_file(&self.open_request) {
            if error.kind() != ErrorKind::NotFound {
                eprintln!("[noending] could not acknowledge window request: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn claim(home: &NoEndingHome, quiet: bool) -> Option<Instance> {
        Instance::claim(home, quiet, Duration::from_secs(3)).unwrap()
    }

    #[test]
    fn two_builds_share_one_owner_and_login_never_shows_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        let owner = claim(&home, false).unwrap();
        assert!(claim(&home, true).is_none());
        assert!(!owner.requested());
        let other = NoEndingHome::new(dir.path().join("other").to_str().unwrap(), None).unwrap();
        assert!(claim(&other, false).is_some());
        let peer = home.clone();
        let join = std::thread::spawn(move || claim(&peer, false).is_none());
        let start = Instant::now();
        while !owner.requested() {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }
        owner.acknowledge();
        assert!(join.join().unwrap());
        assert!(!home.db_path.exists());
        drop(owner);
        assert!(claim(&home, true).is_some());
    }

    #[test]
    fn unresponsive_owner_never_yields_a_second_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        let owner = claim(&home, true).unwrap();
        assert!(Instance::claim(&home, false, Duration::ZERO).is_err());
        assert!(!owner.requested());
        drop(owner);
        let next = claim(&home, true).unwrap();
        assert!(!next.requested());
    }

    #[test]
    fn old_host_prevents_startup_and_full_shutdown_unpublishes_control() {
        use crate::session_control::DesktopHost;
        let dir = tempfile::tempdir().unwrap();
        let inputs = StartupInputs {
            explicit: Some(dir.path().to_owned()),
            pointer_path: None,
            user_home: None,
        };
        let home = current(&inputs).unwrap();
        home.ensure_dirs().unwrap();
        let host = DesktopHost::start(&home, |_, _| unreachable!()).unwrap();
        let endpoint = home.runtime_dir.join("desktop-control.json");
        assert!(endpoint.is_file());
        assert!(prepare(&inputs, true).is_err());
        #[cfg(unix)]
        let socket = host.terminal_rpc_socket().unwrap().to_owned();
        host.shutdown();
        host.shutdown();
        assert!(!endpoint.exists());
        #[cfg(unix)]
        assert!(!socket.exists());
        drop(host);
        assert!(prepare(&inputs, true).unwrap().is_some());
    }

    #[test]
    fn reusing_a_home_does_not_run_a_pending_migration() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("original");
        let pointer = dir.path().join("pointer.json");
        let target = dir.path().join("next");
        BootstrapPointer {
            current_home: Some(root.to_str().unwrap().into()),
            pending_home: Some(target.to_str().unwrap().into()),
        }
        .save(&pointer)
        .unwrap();
        let inputs = StartupInputs {
            explicit: None,
            pointer_path: Some(pointer),
            user_home: None,
        };
        let _owner = claim(&current(&inputs).unwrap(), false).unwrap();
        assert!(prepare(&inputs, true).unwrap().is_none());
        assert!(!target.exists());
        assert!(!root.join("runtime").exists());
    }
}
