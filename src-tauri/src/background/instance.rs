//! A lease for a physical NoEnding Home, acquired BEFORE preparing/migrating it.
//! The only file signal is "show your own UI". A different build negotiates
//! with the live desktop and still needs to acquire the actual owner lease.
use super::{restart, service};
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

// On macOS a forked child may still hold the same open file description
// until exec. Only this Instance owns the lease; do not let that duplicate
// defer an immediate quiet restart or a relocation of the old Home.
#[cfg(target_os = "macos")]
impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self._lease.unlock();
    }
}

pub(crate) fn handoff_lock_path(home: &NoEndingHome) -> PathBuf {
    home.root.join(".access/background-handoff-v1.lock")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Quiet,
    Interactive,
    Restart,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Wait,
    Show,
    Replace(String),
}

fn decide(owner: &serde_json::Value, build: &str) -> Result<Action> {
    if build.is_empty() {
        return Err(other("无法核验当前程序的构建，未切换后台。"));
    }
    match owner["state"].as_str() {
        Some("starting" | "stopping" | "stopped") => Ok(Action::Wait),
        Some("running") => {
            let running = owner["build_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| other("无法确认当前后台构建，未切换。"))?;
            if running == build {
                return Ok(Action::Show);
            }
            if let Some(reason) = owner["busy_reason"].as_str().filter(|s| !s.is_empty()) {
                return Err(other(reason));
            }
            // Only an explicit null from a running owner confirms idle.
            // The owner repeats the check after closing input admission.
            if owner["terminals"].as_u64().is_none()
                || !owner
                    .get("busy_reason")
                    .is_some_and(serde_json::Value::is_null)
            {
                return Err(other("无法确认当前后台空闲，已保留原进程。"));
            }
            Ok(Action::Replace(running.to_owned()))
        }
        _ => Err(other(
            "无法核验当前后台或后台没有响应，已保留原进程。请完全退出后重试。",
        )),
    }
}

// Never follow a redirected lock, or accept a nonempty file as a window
// request. On Windows pin the control directory while opening its child.
pub(super) fn control_file(path: &Path, create: bool) -> io::Result<File> {
    let mut options = File::options();
    options
        .read(true)
        .write(create)
        .create(create)
        .truncate(false);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    let _pin = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::*;
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        file_lock::pin_store(path)?
    };
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(unix)]
    let safe = {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() == 1
    };
    #[cfg(windows)]
    let safe = {
        use cap_fs_ext::MetadataExt;
        use std::os::windows::fs::MetadataExt as _;
        meta.file_attributes() & 0x400 == 0
            && cap_std::fs::File::from_std(file.try_clone()?)
                .metadata()?
                .nlink()
                == 1
    };
    if !meta.is_file() || !safe {
        return Err(io::Error::other("后台控制文件不是独立的普通文件。"));
    }
    Ok(file)
}

fn lease(path: &Path) -> io::Result<File> {
    let file = control_file(path, true)?;
    file_lock::try_lock(&file)?;
    Ok(file)
}

fn handoff_lock(home: &NoEndingHome) -> io::Result<File> {
    let file = control_file(&handoff_lock_path(home), true)?;
    // On macOS flock and fcntl conflict even in one process. The kernel
    // record lock both serializes launchers and identifies the requesting PID.
    #[cfg(target_os = "macos")]
    crate::platform::connector_process::track_connector(&file)?;
    #[cfg(not(target_os = "macos"))]
    file_lock::try_lock(&file)?;
    Ok(file)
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
    let mut intent = if restart::is_child() {
        Intent::Restart
    } else if quiet {
        Intent::Quiet
    } else {
        Intent::Interactive
    };
    let (original, mut instance) = loop {
        let original = current(inputs)?;
        let mut committed = false;
        let activation = Instance::activate(
            &original,
            intent,
            Duration::from_secs(30),
            || {
                let status = service::probe(&original).map_err(other)?;
                decide(&status, service::build_id())
            },
            |running| service::request_handoff(&original, running).map_err(other),
            || {
                restart::confirm_child(&original, quiet)?;
                committed = true;
                Ok(())
            },
        );
        let instance = match activation {
            Ok(Some(instance)) => instance,
            Ok(None) => return Ok(None),
            // The parent is waiting for our pipe. A second GUI error dialog
            // here would hide the rejection until the parent timed out.
            Err(error) if intent == Intent::Restart && !committed => {
                eprintln!("[noending] restart cancelled: {error}");
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        // A previous owner may have completed a relocation while we waited.
        if current(inputs)?.root == original.root {
            break (original, instance);
        }
        if intent == Intent::Restart {
            // The previously verified peer has exited. Never request a
            // second handoff if a concurrent relocation changed the pointer.
            intent = Intent::Quiet;
        }
    };
    crate::session_control::DesktopHost::check_legacy_owner(&original)?;
    let mut target = None;
    let startup = crate::workspace::home::prepare_home_with(inputs, |home| {
        // Do not signal an unrelated running Home or wait while holding
        // the source lease. A busy target defers the move to a later launch.
        let lease = Instance::claim(home, true, Duration::ZERO)?
            .ok_or_else(|| other("目标数据目录已有后台正在启动或运行，迁移未执行。"))?;
        crate::session_control::DesktopHost::check_legacy_owner(home)?;
        target = Some(lease);
        Ok(())
    })?;
    if !crate::workspace::identity::same_location(&startup.home.root_str(), &original.root_str()) {
        instance = target.ok_or_else(|| other("启动期间数据目录已变化，请重新启动。"))?;
    }
    Ok(Some((startup, instance)))
}

fn valid_signal(path: &Path) -> bool {
    control_file(path, false)
        .and_then(|file| file.metadata())
        .is_ok_and(|meta| meta.len() == 0)
}

fn signal(path: &Path) -> io::Result<()> {
    match File::create_new(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists && valid_signal(path) => Ok(()),
        Err(e) => Err(e),
    }
}

impl Instance {
    fn claim(home: &NoEndingHome, quiet: bool, timeout: Duration) -> Result<Option<Self>> {
        Self::activate(
            home,
            if quiet {
                Intent::Quiet
            } else {
                Intent::Interactive
            },
            timeout,
            || Ok(Action::Show),
            |_| unreachable!(),
            || unreachable!(),
        )
    }

    fn activate(
        home: &NoEndingHome,
        intent: Intent,
        timeout: Duration,
        mut probe: impl FnMut() -> Result<Action>,
        handoff: impl FnOnce(&str) -> Result<()>,
        confirm: impl FnOnce() -> Result<()>,
    ) -> Result<Option<Self>> {
        let dir = home.root.join(".access");
        fs::create_dir_all(&dir)?;
        if !fs::symlink_metadata(&dir)?.is_dir() {
            return Err(other("NoEnding 的后台锁目录无效"));
        }
        let lock = dir.join("background.lock");
        let open_request = dir.join("show-window-v1");
        let started = Instant::now();
        // From the initial probe through acquiring background.lock, only
        // one launcher may negotiate a transfer. A silent start just yields.
        let _handoff = loop {
            match handoff_lock(home) {
                Ok(file) => break file,
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    if intent == Intent::Quiet {
                        return Ok(None);
                    }
                    if intent == Intent::Restart || started.elapsed() >= timeout {
                        return Err(other("此后台正在交接，请稍后再试。"));
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                Err(err) => return Err(err.into()),
            }
        };
        let clients = dir.join("show-clients-v1.lock");
        let mut client = None;
        let mut handoff = Some(handoff);
        let mut confirm = Some(confirm);
        let mut show = false;
        loop {
            match lease(&lock) {
                Ok(lease) => {
                    if intent == Intent::Restart && confirm.is_some() {
                        return Err(other("原后台已退出，重启请求未获确认。"));
                    }
                    return Ok(Some(Self {
                        _lease: lease,
                        open_request,
                        clients,
                    }));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
            // Login should never interrupt a running instance, even during setup.
            match intent {
                Intent::Quiet => return Ok(None),
                Intent::Restart => {
                    if let Some(confirm) = confirm.take() {
                        confirm()?;
                    }
                }
                Intent::Interactive if !show && handoff.is_some() => match probe()? {
                    Action::Wait => {}
                    Action::Show => show = true,
                    Action::Replace(build) => {
                        handoff.take().unwrap()(&build)?;
                    }
                },
                _ => {}
            }
            if show && client.is_none() {
                // Interactive launches already serialize on the handoff lock.
                match lease(&clients) {
                    Ok(lease) => {
                        client = Some(lease);
                        signal(&open_request)?;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e.into()),
                }
            } else if show && !open_request.try_exists()? {
                return Ok(None);
            }
            if started.elapsed() >= timeout {
                return Err(other("此数据目录的后台没有响应。请从菜单栏或系统托盘打开 NoEnding，或完全退出后重试。"));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub(super) fn requested(&self) -> bool {
        if !valid_signal(&self.open_request) {
            return false;
        }
        // A crashed or timed-out launcher must not show the window on the next
        // login. Hold the exclusive lock while discarding abandoned requests.
        match lease(&self.clients) {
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
    fn same_build_reuses_the_owner_and_login_never_shows_the_window() {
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
    fn a_stale_redirected_or_nonempty_request_cannot_open_a_window() {
        let dir = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        let owner = claim(&home, true).unwrap();
        signal(&owner.open_request).unwrap();
        assert!(!owner.requested());
        assert!(!owner.open_request.exists());

        let _client = lease(&owner.clients).unwrap();
        fs::write(&owner.open_request, b"restart").unwrap();
        assert!(!owner.requested());
        assert!(signal(&owner.open_request).is_err());
        fs::remove_file(&owner.open_request).unwrap();
        let unrelated = dir.path().join("empty");
        fs::write(&unrelated, b"").unwrap();
        fs::hard_link(&unrelated, &owner.open_request).unwrap();
        assert!(!owner.requested());
        assert!(signal(&owner.open_request).is_err());
        assert!(unrelated.is_file());
    }

    #[test]
    fn only_an_idle_resident_with_a_different_verified_build_can_be_replaced() {
        use serde_json::json;
        let mut owner = json!({"state":"running","build_id":"release","terminals":1});
        assert_eq!(decide(&owner, "release").unwrap(), Action::Show);
        assert!(decide(&owner, "dev").is_err());
        owner["terminals"] = json!(0);
        owner["busy_reason"] = json!("终端正在启动");
        assert!(decide(&owner, "dev").is_err());
        owner["busy_reason"] = json!(null);
        owner["terminals"] = json!(2);
        assert_eq!(
            decide(&owner, "dev").unwrap(),
            Action::Replace("release".into())
        );
        assert!(decide(&owner, "").is_err());
        for state in ["starting", "stopping", "stopped"] {
            assert_eq!(
                decide(&json!({"state":state}), "dev").unwrap(),
                Action::Wait
            );
        }
        for status in [
            json!({"state":"unresponsive"}),
            json!({"state":"running"}),
            json!({"state":"running","build_id":"old"}),
        ] {
            assert!(decide(&status, "dev").is_err());
        }
    }

    #[test]
    fn transfer_needs_both_the_positive_reply_and_the_original_lease() {
        let temp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(temp.path().to_str().unwrap(), None).unwrap();
        let owner = claim(&home, true).unwrap();
        let replace = || Ok(Action::Replace("old".into()));
        // A quiet request must not even probe or signal the running version.
        assert!(Instance::activate(
            &home,
            Intent::Quiet,
            Duration::ZERO,
            || panic!(),
            |_| panic!(),
            || panic!()
        )
        .unwrap()
        .is_none());
        assert!(Instance::activate(
            &home,
            Intent::Interactive,
            Duration::ZERO,
            replace,
            |_| Err(other("busy")),
            || panic!()
        )
        .is_err());
        assert!(Instance::activate(
            &home,
            Intent::Interactive,
            Duration::ZERO,
            replace,
            |_| Ok(()),
            || panic!()
        )
        .is_err());
        assert!(Instance::activate(
            &home,
            Intent::Restart,
            Duration::ZERO,
            || panic!(),
            |_| panic!(),
            || Err(other("canceled"))
        )
        .is_err());
        assert!(!owner.requested());
        let mut initial = true;
        let next = Instance::activate(
            &home,
            Intent::Interactive,
            Duration::from_secs(2),
            || {
                if std::mem::take(&mut initial) {
                    Ok(Action::Wait)
                } else {
                    replace()
                }
            },
            |build| {
                assert_eq!(build, "old");
                drop(owner);
                Ok(())
            },
            || panic!(),
        )
        .unwrap()
        .unwrap();
        assert!(!next.requested());
        assert!(claim(&home, true).is_none());
        let restarted = Instance::activate(
            &home,
            Intent::Restart,
            Duration::from_secs(2),
            || panic!(),
            |_| panic!(),
            || {
                drop(next);
                Ok(())
            },
        )
        .unwrap()
        .unwrap();
        drop(restarted);
        assert!(Instance::activate(
            &home,
            Intent::Restart,
            Duration::ZERO,
            || panic!(),
            |_| panic!(),
            || panic!()
        )
        .is_err());
    }

    #[test]
    fn redirected_or_linked_transition_file_never_authorizes_a_switch() {
        let temp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(temp.path().to_str().unwrap(), None).unwrap();
        fs::create_dir(home.root.join(".access")).unwrap();
        let evidence = home.root.join("unrelated");
        fs::write(&evidence, b"unchanged").unwrap();
        let path = handoff_lock_path(&home);
        fs::hard_link(&evidence, &path).unwrap();
        assert!(handoff_lock(&home).is_err());
        let primary = home.root.join(".access/background.lock");
        fs::hard_link(&evidence, &primary).unwrap();
        assert!(lease(&primary).is_err());
        #[cfg(unix)]
        {
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&evidence, &path).unwrap();
            assert!(handoff_lock(&home).is_err());
        }
        assert_eq!(fs::read(evidence).unwrap(), b"unchanged");
    }

    #[test]
    fn kernel_reports_the_actual_handoff_client_until_it_releases_the_lock() {
        use std::process::{Command, Stdio};
        const KEY: &str = "NE_TEST_BACKGROUND_LOCK";
        if let Some(value) = std::env::var_os(KEY) {
            let home = NoEndingHome::new(value.to_str().unwrap(), None).unwrap();
            let _guard = handoff_lock(&home).unwrap();
            fs::write(home.root.join("ready"), b"").unwrap();
            std::io::stdin().read_line(&mut String::new()).unwrap();
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(temp.path().to_str().unwrap(), None).unwrap();
        fs::create_dir(home.root.join(".access")).unwrap();
        let mut peer = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "background::instance::tests::kernel_reports_the_actual_handoff_client_until_it_releases_the_lock"])
            .env(KEY, &home.root).stdin(Stdio::piped()).spawn().unwrap();
        let start = Instant::now();
        while !home.root.join("ready").is_file() {
            assert!(peer.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(10));
        }
        let path = handoff_lock_path(&home);
        assert!(super::service::held(&path).unwrap());
        #[cfg(target_os = "macos")]
        assert_eq!(
            crate::platform::connector_process::connector_owner(&File::open(&path).unwrap())
                .unwrap()
                .pid(),
            peer.id()
        );
        assert!(claim(&home, true).is_none());
        drop(peer.stdin.take());
        assert!(peer.wait().unwrap().success());
        assert!(!super::service::held(&path).unwrap());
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

    #[cfg(target_os = "macos")]
    #[test]
    fn quiet_restart_does_not_wait_for_a_forked_descriptor_to_close() {
        let dir = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        let first = claim(&home, true).unwrap();
        // dup shares the underlying flock just like a pre-exec child.
        let inherited = first._lease.try_clone().unwrap();
        assert!(claim(&home, true).is_none());
        drop(first);
        let _second = claim(&home, true).expect("new owner after shutdown");
        drop(inherited);
        assert!(claim(&home, true).is_none());
    }

    #[test]
    fn relocation_waits_for_a_starting_target_and_holds_its_lease_on_success() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("original");
        let target = NoEndingHome::new(dir.path().join("next").to_str().unwrap(), None).unwrap();
        let pointer = dir.path().join("pointer.json");
        let plan = BootstrapPointer {
            current_home: Some(root.to_str().unwrap().into()),
            pending_home: Some(target.root_str()),
        };
        plan.save(&pointer).unwrap();
        let inputs = StartupInputs {
            explicit: None,
            pointer_path: Some(pointer.clone()),
            user_home: None,
        };
        fs::create_dir_all(root.join("data")).unwrap();
        drop(crate::storage::Db::open(&root.join("data/noending.db")).unwrap());
        fs::write(root.join("data/payload"), b"original").unwrap();
        // A just-started process has its service lease but hasn't opened SQLite yet.
        let starting = claim(&target, true).unwrap();
        let (deferred, original) = prepare(&inputs, true).unwrap().unwrap();
        assert_eq!(deferred.home.root, root);
        assert!(deferred.restart_required);
        assert_eq!(BootstrapPointer::load(&pointer).0, plan);
        assert!(!target.data_dir.exists());
        assert!(claim(&deferred.home, true).is_none());
        drop((starting, original));
        let (moved, _owner) = prepare(&inputs, true).unwrap().unwrap();
        assert_eq!(moved.home, target);
        assert!(!moved.restart_required);
        assert_eq!(
            fs::read(target.data_dir.join("payload")).unwrap(),
            b"original"
        );
        assert!(claim(&target, true).is_none());
        assert!(claim(&deferred.home, true).is_some());
    }
}
