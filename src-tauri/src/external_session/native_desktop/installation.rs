//! The transport belongs to one Home and one wire revision. A desktop update
//! (including swapping debug/release) must not invalidate an open MCP process.
use super::*;
use crate::external_session::mcp_config::config_conflict;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use crate::external_session::CONNECTOR_PROTOCOL as REVISION;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    revision: u32,
    hash: CodeHash,
}

// The original api-v1/ne keeps its own manifest for wake-up until the
// clients already running at cutover have exited. Empty build denotes only
// this fixed legacy location, never a path supplied by a caller.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Image {
    build: String,
    hash: CodeHash,
}

impl Image {
    fn path(&self, base: &Path) -> Option<PathBuf> {
        self.path_for(base, REVISION)
    }
    fn path_for(&self, base: &Path, revision: u32) -> Option<PathBuf> {
        if self.build.is_empty() {
            Some(base.join(format!("api-v{revision}/ne")))
        } else if valid_build(&self.build) {
            Some(base.join(format!("api-v{revision}-{}/ne", self.build)))
        } else {
            None
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Previous {
    image: Image,
    clients: Vec<ProcessIdentity>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    current: Image,
    previous: Vec<Previous>,
}

#[derive(Clone)]
pub(super) struct Connector {
    executable: PathBuf,
    catalog: Catalog,
}

fn catalog_path(base: &Path) -> PathBuf {
    base.join(format!("api-v{REVISION}.json"))
}

fn digest(path: &Path) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) fn directory(home: &NoEndingHome) -> PathBuf {
    home.data_dir.join("desktop-connector")
}

fn owned(path: &Path, folder: bool) -> bool {
    path.symlink_metadata().is_ok_and(|m| {
        m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o022 == 0
            && if folder {
                m.is_dir()
            } else {
                m.is_file() && m.nlink() == 1
            }
    })
}

// Bind the store to the real Home and reject redirects under it.
fn store(home: &NoEndingHome, create: bool) -> CliResult<PathBuf> {
    let root = home.root.canonicalize()?;
    let data = home.data_dir.canonicalize()?;
    if data != root.join(crate::workspace::home::DATA_DIR_NAME) {
        return Err(config_conflict());
    }
    let dir = data.join("desktop-connector");
    if create && !dir.try_exists()? {
        use std::os::unix::fs::DirBuilderExt;
        if let Err(err) = fs::DirBuilder::new().mode(0o700).create(&dir) {
            if err.kind() != io::ErrorKind::AlreadyExists {
                return Err(err.into());
            }
        }
    }
    if !owned(&dir, true) {
        return Err(config_conflict());
    }
    Ok(dir)
}

impl Connector {
    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub(super) fn configure(&self, home: &NoEndingHome, host: ExternalHost) -> CliResult<()> {
        crate::external_session::mcp_config::prepare_config(host, home, self.executable())
    }

    pub fn matches(&self, identity: &ProcessIdentity) -> bool {
        let Some(path) = process_path(identity) else {
            return false;
        };
        let Some(hash) = hardened_process(identity) else {
            return false;
        };
        if path == self.executable {
            return hash == self.catalog.current.hash;
        }
        let Some(base) = self.executable.ancestors().nth(2) else {
            return false;
        };
        if protocol_revision(base, &path) == Some(1) && super::super::supports_protocol(1) {
            return prior_client(base, &path, hash, identity);
        }
        self.catalog.previous.iter().any(|old| {
            old.clients.contains(identity)
                && old.image.hash == hash
                && old.image.path(base).as_ref() == Some(&path)
        })
    }
}

fn verified_hash(executable: &Path) -> Option<CodeHash> {
    verified_revision(executable, REVISION)
}
fn verified_revision(executable: &Path, revision: u32) -> Option<CodeHash> {
    let dir = executable.parent()?;
    let manifest = dir.join("manifest.json");
    if !owned(dir, true) || !owned(executable, false) || !owned(&manifest, false) {
        return None;
    }
    let saved: Manifest = serde_json::from_reader(File::open(manifest).ok()?.take(4096)).ok()?;
    (saved.revision == revision && hardened_file(executable) == Some(saved.hash))
        .then_some(saved.hash)
}

fn read(base: &Path) -> CliResult<Option<Connector>> {
    let path = catalog_path(base);
    let catalog: Catalog = if owned(&path, false) {
        serde_json::from_reader(File::open(path)?.take(1024 * 1024))?
    } else {
        if path.is_symlink() || path.try_exists()? {
            return Err(config_conflict());
        }
        let executable = connector_path(base);
        let folder = executable.parent().ok_or_else(config_conflict)?;
        if !folder.is_symlink() && !folder.try_exists()? {
            return Ok(None);
        }
        let hash = verified_hash(&executable).ok_or_else(config_conflict)?;
        return Ok(Some(Connector {
            executable,
            catalog: Catalog {
                current: Image {
                    build: String::new(),
                    hash,
                },
                previous: vec![],
            },
        }));
    };
    let executable = catalog.current.path(base).ok_or_else(config_conflict)?;
    if !valid_build(&catalog.current.build)
        || verified_hash(&executable) != Some(catalog.current.hash)
        || catalog
            .previous
            .iter()
            .any(|old| old.image.path(base).is_none() || old.image.build == catalog.current.build)
    {
        return Err(config_conflict());
    }
    Ok(Some(Connector {
        executable,
        catalog,
    }))
}

pub(super) fn installed(home: &NoEndingHome) -> Option<Connector> {
    read(&store(home, false).ok()?).ok().flatten()
}

// Snapshot only at a build change. PIDs are paired with kernel start times.
// A later launch from a stale config cannot inherit a running client's grant.
fn live_clients(executable: &Path, hash: CodeHash) -> CliResult<Vec<ProcessIdentity>> {
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Err(unavailable());
    }
    let mut pids = vec![0i32; count as usize + 256];
    let size = std::mem::size_of_val(pids.as_slice()) as i32;
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    if n <= 0 || n as usize >= pids.len() {
        return Err(unavailable());
    }
    Ok(pids[..n as usize]
        .iter()
        .filter(|&&pid| pid > 1)
        .filter_map(|&pid| ProcessIdentity::for_pid(pid as u32))
        .filter(|p| {
            process_path(p).as_deref() == Some(executable) && hardened_process(p) == Some(hash)
        })
        .collect())
}

// Each released binary reads a strict catalog for its own protocol when
// waking the desktop. Keep both catalogs intact. Only the first upgrade can
// record clients of the outgoing current build. On an already upgraded Home
// the only acceptable evidence is an existing, exact process snapshot.
fn capture_v1(base: &Path) -> CliResult<()> {
    let snapshot = base.join("api-v1-handoff.json");
    if snapshot.try_exists()? || catalog_path(base).try_exists()? {
        return Ok(());
    }
    let path = base.join("api-v1.json");
    let image = if owned(&path, false) {
        // An invalid prior registration cannot authorize clients or prevent
        // a clean install of the current protocol.
        let Some(old) = prior_record::<Catalog>(path) else {
            return Ok(());
        };
        old.current
    } else if !path.try_exists()? && !path.is_symlink() {
        let Some(hash) = verified_revision(&base.join("api-v1/ne"), 1) else {
            return Ok(());
        };
        Image {
            build: String::new(),
            hash,
        }
    } else {
        return Ok(());
    };
    let Some(exe) = image.path_for(base, 1) else {
        return Ok(());
    };
    if verified_revision(&exe, 1) != Some(image.hash) {
        return Ok(());
    }
    let clients = live_clients(&exe, image.hash)?;
    trusted_launch::write_private_atomic(
        &snapshot,
        &serde_json::to_string(&Previous { image, clients })?,
    )
}

fn prior_record<T: serde::de::DeserializeOwned>(p: PathBuf) -> Option<T> {
    if !owned(&p, false) {
        return None;
    }
    serde_json::from_reader(File::open(p).ok()?.take(1024 * 1024)).ok()
}

fn prior_client(base: &Path, path: &Path, hash: CodeHash, identity: &ProcessIdentity) -> bool {
    let matches = |old: &Previous| {
        old.clients.contains(identity)
            && old.image.hash == hash
            && old.image.path_for(base, 1).as_deref() == Some(path)
    };
    let catalog = base.join("api-v1.json");
    let accepted = if let Some(old) = prior_record::<Catalog>(catalog.clone()) {
        old.previous.iter().any(matches)
            || prior_record::<Previous>(base.join("api-v1-handoff.json")).is_some_and(|p| {
                p.image.build == old.current.build
                    && p.image.hash == old.current.hash
                    && matches(&p)
            })
    } else {
        !catalog.is_symlink()
            && matches!(catalog.try_exists(), Ok(false))
            && prior_record::<Previous>(base.join("api-v1-handoff.json"))
                .is_some_and(|p| p.image.build.is_empty() && matches(&p))
    };
    accepted && verified_revision(path, 1) == Some(hash)
}

fn install_lock(base: &Path) -> CliResult<File> {
    let lock = base.join("install.lock");
    if lock.is_symlink() || (lock.try_exists()? && !owned(&lock, false)) {
        return Err(config_conflict());
    }
    Ok(crate::platform::file_lock::exclusive_wait(
        &lock,
        Duration::from_secs(5),
    )?)
}

pub(super) fn install(home: &NoEndingHome) -> CliResult<Connector> {
    install_source(home, &cli::executable()?)
}

fn install_source(home: &NoEndingHome, source: &Path) -> CliResult<Connector> {
    let base = store(home, true)?;
    let _lock = install_lock(&base)?;
    let build = digest(source)?;
    let running = match read(&base)? {
        Some(existing) if existing.catalog.current.build == build => {
            if !cfg!(debug_assertions)
                && hardened_file(source) != Some(existing.catalog.current.hash)
            {
                return Err(config_conflict());
            }
            return Ok(existing);
        }
        other => other,
    };
    let path = base.join(format!("api-v{REVISION}-{build}/ne"));
    let dir = path.parent().ok_or_else(config_conflict)?;
    if dir.is_symlink() {
        return Err(config_conflict());
    }
    let staged = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(&base)?;
    fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o700))?;
    let copy = staged.path().join("ne");
    // Only copy our own build. Never sign an existing configured command.
    fs::copy(source, &copy)?;
    if digest(&copy)? != build {
        return Err(config_conflict());
    }
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o700))?;
    let signing_error = || {
        CliError::new(
            "connector_signature_invalid",
            "无法验证桌面连接器的代码签名",
        )
    };
    if hardened_file(&copy).is_none()
        && (!cfg!(debug_assertions)
            || !ProcessCommand::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-", "--options", "runtime"])
                .arg(&copy)
                .stdin(Stdio::null())
                .status()?
                .success())
    {
        return Err(signing_error());
    }
    let hash = hardened_file(&copy).ok_or_else(signing_error)?;
    trusted_launch::write_private_atomic(
        &staged.path().join("manifest.json"),
        &serde_json::to_string(&Manifest {
            revision: REVISION,
            hash,
        })?,
    )?;
    // An interrupted publication or a rollback may have left the same build.
    if !dir.try_exists()? {
        fs::rename(staged.path(), dir)?;
    }
    if verified_hash(&path) != Some(hash) {
        return Err(config_conflict());
    }
    let mut previous = Vec::new();
    if let Some(old) = running {
        previous = old.catalog.previous;
        previous.retain(|p| p.image.build != build);
        let clients = live_clients(&old.executable, old.catalog.current.hash)?;
        previous.push(Previous {
            image: old.catalog.current,
            clients,
        });
    } else {
        capture_v1(&base)?;
    }
    let catalog = Catalog {
        current: Image { build, hash },
        previous,
    };
    trusted_launch::write_private_atomic(&catalog_path(&base), &serde_json::to_string(&catalog)?)?;
    Ok(Connector {
        executable: path,
        catalog,
    })
}

// Only retire verified pairs after the managed configurations have been
// published. Never follow a replacement link or remove unrelated contents.
pub(super) fn retire(home: &NoEndingHome, expected: &Path) -> CliResult<()> {
    let base = store(home, false)?;
    let _lock = install_lock(&base)?;
    let Some(mut installed) = read(&base)? else {
        return Ok(());
    };
    if installed.executable != expected {
        return Err(config_conflict());
    }
    let catalog = &mut installed.catalog;
    let count = catalog.previous.len();
    catalog.previous.retain(|old| {
        if old.clients.iter().any(ProcessIdentity::is_live) {
            return true;
        }
        let Some(path) = old.image.path(&base) else {
            return true;
        };
        let Some(dir) = path.parent() else {
            return true;
        };
        if !dir.is_symlink() && matches!(dir.try_exists(), Ok(false)) {
            return false;
        }
        if verified_hash(&path) != Some(old.image.hash)
            || !live_clients(&path, old.image.hash).is_ok_and(|p| p.is_empty())
        {
            return true;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return true;
        };
        if entries.count() != 2 {
            return true;
        }
        fs::remove_file(&path)
            .and_then(|_| fs::remove_file(dir.join("manifest.json")))
            .and_then(|_| fs::remove_dir(dir))
            .is_err()
    });
    if count != catalog.previous.len() {
        trusted_launch::write_private_atomic(
            &catalog_path(&base),
            &serde_json::to_string(&catalog)?,
        )?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Endpoint {
    pub directory: PathBuf,
    desktop: ProcessIdentity,
    executable: PathBuf,
    hash: CodeHash,
    debug: bool,
}

fn desktop_hash(process: &ProcessIdentity, debug: bool) -> Option<CodeHash> {
    let mut hash = CodeHash::default();
    (unsafe { noending_native_desktop_live_hash(process.pid() as _, hash.as_mut_ptr(), !debug) }
        && process.is_live())
    .then_some(hash)
}

impl Endpoint {
    pub fn current(directory: PathBuf) -> Option<Self> {
        let desktop = ProcessIdentity::for_pid(std::process::id())?;
        let executable = process_path(&desktop)?;
        let debug = cfg!(debug_assertions) && executable.ends_with("debug/noending");
        let hash = desktop_hash(&desktop, debug)?;
        Some(Self {
            directory,
            desktop,
            executable,
            hash,
            debug,
        })
    }

    pub fn matches(&self, peer: &ProcessIdentity) -> bool {
        self.desktop == *peer
            && process_path(peer).as_ref() == Some(&self.executable)
            && (if self.debug {
                self.executable.ends_with("debug/noending")
            } else {
                self.executable.file_name().is_some_and(|n| n == "noending")
            })
            && desktop_hash(peer, self.debug) == Some(self.hash)
    }
}

const SERVICE_DESKTOP: &str = "service-desktop.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServiceDesktop {
    connector_dir: PathBuf,
    executable: PathBuf,
    hash: CodeHash,
    debug: bool,
    device: u64,
    inode: u64,
    owner: u32,
}

fn unavailable() -> CliError {
    CliError::new(
        "desktop_missing",
        "无法核验此工作区登记的 NoEnding 主程序，请先手动启动对应版本的 NoEnding。",
    )
}

fn program_metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = path.symlink_metadata().ok()?;
    (path.is_absolute()
        && path.file_name()?.to_str()? == "noending"
        && meta.is_file()
        && meta.mode() & 0o022 == 0
        && meta.mode() & 0o111 != 0
        && (meta.uid() == unsafe { libc::geteuid() } || meta.uid() == 0)
        && path.canonicalize().ok()?.as_os_str() == path.as_os_str())
    .then_some(meta)
}

impl ServiceDesktop {
    fn verified(self) -> CliResult<PathBuf> {
        let same_file = || {
            program_metadata(&self.executable).is_some_and(|m| {
                self.device == m.dev() && self.inode == m.ino() && self.owner == m.uid()
            })
        };
        if !same_file() {
            return Err(unavailable());
        }
        let valid = if self.debug {
            // Cargo development binaries have a code signature but normally
            // lack hardened runtime. Require the exact live CodeDirectory hash
            // recorded by the debug desktop, even from a release-built ne.
            let hash: String = self.hash.iter().map(|byte| format!("{byte:02x}")).collect();
            self.executable.ends_with("debug/noending")
                && ProcessCommand::new("/usr/bin/codesign")
                    .args(["--verify", "--strict", "-R"])
                    .arg(format!("=cdhash H\"{hash}\""))
                    .arg(&self.executable)
                    .env_clear()
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
        } else {
            hardened_file(&self.executable) == Some(self.hash)
        };
        if !valid || !same_file() {
            return Err(unavailable());
        }
        Ok(self.executable)
    }
}

/// Publish only the running desktop's own identity. No caller can supply a
/// replacement program path or signature.
pub(crate) fn remember_service_desktop(home: &NoEndingHome) -> CliResult<()> {
    let identity = ProcessIdentity::for_pid(std::process::id()).ok_or_else(unavailable)?;
    let executable = process_path(&identity).ok_or_else(unavailable)?;
    let m = program_metadata(&executable).ok_or_else(unavailable)?;
    let debug = cfg!(debug_assertions) && executable.ends_with("debug/noending");
    let hash = desktop_hash(&identity, debug).ok_or_else(unavailable)?;
    let base = store(home, true)?;
    let program = ServiceDesktop {
        connector_dir: base.clone(),
        executable,
        hash,
        debug,
        device: m.dev(),
        inode: m.ino(),
        owner: m.uid(),
    };
    let text = serde_json::to_string(&program)?;
    program.verified()?;
    let path = base.join(SERVICE_DESKTOP);
    if path.is_symlink() || (path.try_exists()? && !owned(&path, false)) {
        return Err(unavailable());
    }
    trusted_launch::write_private_atomic(&path, &text)
}

/// A managed ne never searches its sibling directory, PATH, or another Home.
pub(crate) fn service_desktop(home: &NoEndingHome) -> CliResult<PathBuf> {
    let base = store(home, false).map_err(|_| unavailable())?;
    let current = read(&base)?.ok_or_else(unavailable)?;
    let identity = ProcessIdentity::for_pid(std::process::id()).ok_or_else(unavailable)?;
    if !current.matches(&identity) {
        return Err(unavailable());
    }
    read_program(&base)
}

fn read_program(base: &Path) -> CliResult<PathBuf> {
    registration(base)?.verified()
}

fn registration(base: &Path) -> CliResult<ServiceDesktop> {
    let path = base.join(SERVICE_DESKTOP);
    if !owned(&path, false) {
        return Err(unavailable());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| unavailable())?;
    let program: ServiceDesktop =
        serde_json::from_reader(file.take(16 * 1024)).map_err(|_| unavailable())?;
    if program.connector_dir.as_os_str() != base.as_os_str() {
        return Err(unavailable());
    }
    Ok(program)
}

// The installed executable performs the handoff after an atomic bundle swap.
// Even an already loaded connector can keep enforcing its exact inode/CDHash.
pub(crate) fn refresh_installed_desktop() -> CliResult<bool> {
    use crate::background::service;
    if service::in_terminal() {
        return Err(service::terminal_denied());
    }
    let home = service::resolve(None)?;
    if !directory(&home).join(SERVICE_DESKTOP).try_exists()? {
        return Ok(false);
    }
    let current = std::env::current_exe()?;
    let base = store(&home, false)?;
    let _guard =
        crate::platform::file_lock::exclusive(&crate::background::handoff_lock_path(&home))?;
    let old = registration(&base)?;
    if !same_installation(&old, &current) {
        return Ok(false);
    }
    if service::held(&home.root.join(".access/background.lock"))?
        || service::held(&home.runtime_dir.join("desktop-control.lock"))?
    {
        return Err(CliError::new(
            "service_busy",
            "请在 NoEnding 后台完全退出后更新安装。",
        ));
    }
    let bundle = current.ancestors().nth(3).ok_or_else(unavailable)?;
    if !ProcessCommand::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "-R"])
        .arg(format!(
            "=identifier \"{}\"",
            crate::platform::paths::APP_IDENTIFIER
        ))
        .arg(bundle)
        .env_clear()
        .stdin(Stdio::null())
        .status()?
        .success()
    {
        return Err(unavailable());
    }
    remember_service_desktop(&home)?;
    // The host may restart before the next desktop launch. Refresh existing
    // entries here too. A config conflict must not roll back a valid desktop
    // handoff or delete a binary still named by that configuration.
    refresh_managed_profiles(&home)?;
    Ok(true)
}

pub(crate) fn refresh_managed_profiles(home: &NoEndingHome) -> CliResult<bool> {
    let mut complete = true;
    let hosts: Vec<_> = ExternalHost::native_endpoints()
        .filter(|&h| managed_profile(home, h))
        .collect();
    if !hosts.is_empty() {
        let connector = install(home)?;
        for host in hosts {
            if let Err(error) = connector.configure(home, host) {
                complete = false;
                eprintln!("[noending] {host:?} connector: {error}");
            }
        }
    }
    Ok(complete)
}

fn same_installation(old: &ServiceDesktop, current: &Path) -> bool {
    !old.debug
        && old.executable.as_os_str() == current.as_os_str()
        && current.ends_with("NoEnding.app/Contents/MacOS/noending")
        && current.is_absolute()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatible_builds_preserve_only_clients_captured_at_upgrade() {
        // Use a real signed task to exercise proc_pidpath and the live signature.
        const CHILD: &str = "NE_TEST_HOLD_CONNECTOR_PROCESS";
        if std::env::var_os(CHILD).is_some() {
            std::thread::sleep(Duration::from_secs(90));
            return;
        }
        struct Running(std::process::Child);
        impl Running {
            fn start(executable: &Path) -> Self {
                Self(
                    ProcessCommand::new(executable)
                        .arg("compatible_builds_preserve_only_clients_captured_at_upgrade")
                        .env(CHILD, "1")
                        .stdout(Stdio::null())
                        .spawn()
                        .unwrap(),
                )
            }
            fn identity(&self) -> ProcessIdentity {
                ProcessIdentity::for_pid(self.0.id()).unwrap()
            }
        }
        impl Drop for Running {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(tmp.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let base = store(&home, true).unwrap();
        let first = install(&home).unwrap();
        let old = connector_path(&base);
        fs::rename(first.executable.parent().unwrap(), old.parent().unwrap()).unwrap();
        fs::remove_file(catalog_path(&base)).unwrap();
        let client = Running::start(&old);
        assert!(installed(&home).unwrap().matches(&client.identity()));
        let current = install(&home).unwrap();
        assert_ne!(current.executable, old);
        assert!(current.matches(&client.identity()));
        let second = Running::start(&current.executable);
        let later = Running::start(&old);
        assert!(!current.matches(&later.identity()));
        assert!(current.matches(&second.identity()));
        let new = install_source(&home, Path::new("/bin/echo")).unwrap();
        assert_ne!(new.executable, current.executable);
        assert!(new.matches(&client.identity()));
        assert!(new.matches(&second.identity()));
        assert!(!new.matches(&later.identity()));
        assert!(retire(&home, current.executable()).is_err());
        retire(&home, new.executable()).unwrap();
        assert!(old.exists() && current.executable.exists());
        drop(client);
        drop(later);
        retire(&home, new.executable()).unwrap();
        assert!(!old.exists());
        assert!(installed(&home).unwrap().matches(&second.identity()));
        drop(second);
        retire(&home, new.executable()).unwrap();
        assert!(!current.executable.exists());
        assert!(installed(&home).unwrap().catalog.previous.is_empty());
        assert!(new.executable.exists());

        // Reuse a signed fixture as the outgoing v1 image on a fresh Home.
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(tmp.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let base = store(&home, true).unwrap();
        let original = install(&home).unwrap();
        let image = &original.catalog.current;
        let v1 = image.path_for(&base, 1).unwrap();
        fs::rename(original.executable.parent().unwrap(), v1.parent().unwrap()).unwrap();
        fs::rename(catalog_path(&base), base.join("api-v1.json")).unwrap();
        fs::write(
            v1.with_file_name("manifest.json"),
            serde_json::to_vec(&Manifest {
                revision: 1,
                hash: image.hash,
            })
            .unwrap(),
        )
        .unwrap();
        let prior = Running::start(&v1);
        let v2 = install(&home).unwrap();
        assert!(v2.matches(&prior.identity()));
        let late = Running::start(&v1);
        assert!(!install(&home).unwrap().matches(&late.identity()));
        fs::remove_file(base.join("api-v1-handoff.json")).unwrap();
        assert!(!install(&home).unwrap().matches(&prior.identity()));
        let mut old = original.catalog.clone();
        old.current.build = "a".repeat(64);
        old.previous.push(Previous {
            image: image.clone(),
            clients: vec![prior.identity()],
        });
        fs::write(base.join("api-v1.json"), serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(v2.matches(&prior.identity()));
        assert!(!v2.matches(&late.identity()));
        fs::write(v1.with_file_name("manifest.json"), b"{}").unwrap();
        assert!(!v2.matches(&prior.identity()));
    }

    #[test]
    fn connector_store_uses_the_real_data_directory_and_rejects_redirects() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let expected = root.join("vault/data/desktop-connector");
        assert_eq!(store(&home, true).unwrap(), expected);
        assert_eq!(directory(&home), expected);
        let moved = root.join("other");
        fs::rename(&home.data_dir, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &home.data_dir).unwrap();
        assert!(store(&home, false).is_err());
        assert!(store(&home, true).is_err());
    }

    #[test]
    fn build_conflicts_never_replace_current_image_or_follow_a_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(tmp.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let base = store(&home, true).unwrap();
        let old = install_source(&home, Path::new("/bin/sleep")).unwrap();
        let next = Path::new("/bin/echo");
        let dir = base.join(format!("api-v{REVISION}-{}", digest(next).unwrap()));
        let saved = fs::read(catalog_path(&base)).unwrap();
        std::os::unix::fs::symlink(old.executable.parent().unwrap(), &dir).unwrap();
        assert!(install_source(&home, next).is_err());
        assert_eq!(saved, fs::read(catalog_path(&base)).unwrap());
        fs::remove_file(&dir).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("ne"), "custom").unwrap();
        assert!(install_source(&home, next).is_err());
        assert_eq!(fs::read_to_string(dir.join("ne")).unwrap(), "custom");
        assert_eq!(installed(&home).unwrap().executable, old.executable);
    }

    #[test]
    fn only_the_current_image_can_authenticate_even_with_an_identical_old_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(tmp.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let base = store(&home, true).unwrap();
        let source = Path::new("/bin/echo");
        let current = install_source(&home, source).unwrap();
        let executable = current.executable().to_path_buf();
        let inode = executable.metadata().unwrap().ino();
        assert_eq!(
            verified_hash(&executable),
            Some(current.catalog.current.hash)
        );
        for old in [base.join("ne"), base.join("v17/ne"), base.join("v1/ne")] {
            assert_ne!(current.executable(), old);
        }
        let old = base.join("v17");
        fs::create_dir(&old).unwrap();
        fs::copy(&executable, old.join("ne")).unwrap();
        let manifest = executable.with_file_name("manifest.json");
        fs::copy(&manifest, old.join("manifest.json")).unwrap();
        assert_eq!(
            install_source(&home, source)
                .unwrap()
                .executable()
                .metadata()
                .unwrap()
                .ino(),
            inode
        );
        fs::write(
            &manifest,
            serde_json::to_vec(&Manifest {
                revision: REVISION + 1,
                hash: current.catalog.current.hash,
            })
            .unwrap(),
        )
        .unwrap();
        assert!(installed(&home).is_none());
        assert!(install_source(&home, source).is_err());
        assert_eq!(executable.metadata().unwrap().ino(), inode);
    }

    #[test]
    fn post_install_never_takes_over_a_different_desktop_or_development_build() {
        let exe = Path::new("/Applications/NoEnding.app/Contents/MacOS/noending");
        let mut saved = ServiceDesktop {
            connector_dir: "/home".into(),
            executable: exe.into(),
            debug: false,
            hash: [0; 20],
            device: 0,
            inode: 0,
            owner: 0,
        };
        assert!(same_installation(&saved, exe));
        assert!(!same_installation(
            &saved,
            Path::new("/other/NoEnding.app/Contents/MacOS/noending")
        ));
        saved.debug = true;
        assert!(!same_installation(&saved, exe));
        saved.debug = false;
        saved.executable = "/tmp/noending".into();
        assert!(!same_installation(&saved, &saved.executable));
    }

    #[test]
    fn desktop_registration_rejects_mutation_path_alias_and_replaced_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let dir = base.join("debug");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("noending");
        fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        let m = program_metadata(&path).unwrap();
        let hash = desktop_hash(&ProcessIdentity::current().unwrap(), true).unwrap();
        let mut program = ServiceDesktop {
            connector_dir: base.clone(),
            executable: path.clone(),
            hash,
            debug: true,
            device: m.dev(),
            inode: m.ino(),
            owner: m.uid(),
        };
        let file = base.join(SERVICE_DESKTOP);
        let register = |p: &ServiceDesktop| {
            trusted_launch::write_private_atomic(&file, &serde_json::to_string(p).unwrap()).unwrap()
        };
        register(&program);
        assert_eq!(read_program(&base).unwrap(), path);
        let other = base.join("other-connector");
        fs::create_dir(&other).unwrap();
        fs::copy(&file, other.join(SERVICE_DESKTOP)).unwrap();
        assert!(read_program(&other).is_err());
        program.hash[0] ^= 1;
        register(&program);
        assert!(read_program(&base).is_err());
        program.hash = hash;
        program.owner = program.owner.wrapping_add(1);
        register(&program);
        assert!(read_program(&base).is_err());
        program.owner = m.uid();
        register(&program);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(read_program(&base).is_err());
        register(&program);
        let alias = base.join("original");
        fs::rename(&path, &alias).unwrap();
        std::os::unix::fs::symlink(&alias, &path).unwrap();
        assert!(read_program(&base).is_err());
        fs::remove_file(&path).unwrap();
        fs::copy(&alias, &path).unwrap();
        assert!(read_program(&base).is_err());
    }
}
