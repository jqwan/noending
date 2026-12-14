//! The transport belongs to one Home and one wire revision. A desktop update
//! (including swapping debug/release) must not invalidate an open MCP process.
use super::*;
use crate::external_session::mcp_config::config_conflict;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use super::CONNECTOR_REVISION as REVISION;

fn current_dir_name() -> String {
    format!("v{REVISION}")
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    revision: u32,
    hash: CodeHash,
}

struct Image {
    executable: PathBuf,
    hash: CodeHash,
    revision: u32,
}

pub(super) struct Connector {
    active: Image,
    previous: Vec<Image>,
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

// Permit the standard Home data -> vault/data alias, not a redirected store.
fn store(home: &NoEndingHome, create: bool) -> CliResult<PathBuf> {
    let root = home.root.canonicalize()?;
    let data = crate::workspace::vault::physical(&root, Path::new("data"));
    if home.data_dir.canonicalize()? != data {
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
        &self.active.executable
    }

    pub fn matches(&self, identity: &ProcessIdentity, cli: bool) -> bool {
        let Some(path) = process_path(identity) else {
            return false;
        };
        let Some(hash) = hardened_process(identity) else {
            return false;
        };
        self.accepts(&path, hash, cli)
    }

    fn accepts(&self, path: &Path, hash: CodeHash, cli: bool) -> bool {
        std::iter::once(&self.active)
            .chain(&self.previous)
            .any(|image| {
                path == image.executable && hash == image.hash && (!cli || image.revision >= 3)
            })
    }
}

fn read(dir: &Path, revisions: &[u32]) -> Option<Image> {
    let executable = dir.join("ne");
    let manifest = dir.join("manifest.json");
    if !owned(dir, true) || !owned(&executable, false) || !owned(&manifest, false) {
        return None;
    }
    let saved: Manifest = serde_json::from_slice(&fs::read(manifest).ok()?).ok()?;
    if !revisions.contains(&saved.revision) || hardened_file(&executable) != Some(saved.hash) {
        return None;
    }
    Some(Image {
        executable,
        hash: saved.hash,
        revision: saved.revision,
    })
}

// The base path previously held v2 or v3 for every host. v3/ne was the
// side-by-side upgrade specifically for the two native CLI-capable hosts.
pub(super) fn installed(home: &NoEndingHome, host: ExternalHost) -> Option<Connector> {
    let base = store(home, false).ok()?;
    let mut images = Vec::new();
    if let Some(old) = read(&base, &[2, 3]) {
        images.push(old);
    }
    if matches!(host, ExternalHost::Codex | ExternalHost::Antigravity) {
        if let Some(old) = read(&base.join("v3"), &[3]) {
            images.push(old);
        }
    }
    for revision in 4..=REVISION {
        if let Some(image) = read(&base.join(format!("v{revision}")), &[revision]) {
            images.push(image);
        }
    }
    Some(Connector {
        active: images.pop()?,
        previous: images,
    })
}

pub(super) fn install(home: &NoEndingHome, host: ExternalHost) -> CliResult<Connector> {
    let base = store(home, true)?;
    let dir = base.join(current_dir_name());
    if let Some(current) = installed(home, host).filter(|c| c.active.revision == REVISION) {
        return Ok(current);
    }
    if dir.is_symlink() || dir.try_exists()? {
        return Err(config_conflict());
    }
    let staged = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(&base)?;
    fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o700))?;
    let copy = staged.path().join("ne");
    // Only copy our own running build. Never sign an existing configured command.
    fs::copy(cli::executable()?, &copy)?;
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
    // Publish the pair in one rename. Never replace an older running binary.
    fs::rename(staged.path(), &dir)?;
    installed(home, host)
        .filter(|c| c.active.revision == REVISION)
        .ok_or_else(signing_error)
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
    let current = read(&base.join(current_dir_name()), &[REVISION]).ok_or_else(unavailable)?;
    let identity = ProcessIdentity::for_pid(std::process::id()).ok_or_else(unavailable)?;
    if process_path(&identity).as_ref() != Some(&current.executable)
        || hardened_process(&identity) != Some(current.hash)
    {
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
    Ok(true)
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
    fn upgrade_preserves_each_wire_and_never_combines_another_path_and_signature() {
        let image = |name: &str, revision: u32| Image {
            executable: Path::new("/test/data/desktop-connector").join(name),
            hash: [revision as u8; 20],
            revision,
        };
        let connector = Connector {
            active: image(&format!("v{REVISION}/ne"), REVISION),
            previous: std::iter::once(image("ne", 2))
                .chain((3..REVISION).map(|v| image(&format!("v{v}/ne"), v)))
                .collect(),
        };
        for candidate in std::iter::once(&connector.active).chain(&connector.previous) {
            for cli in [false, true] {
                assert_eq!(
                    connector.accepts(&candidate.executable, candidate.hash, cli),
                    !cli || candidate.revision >= 3
                );
                for hash in (2..=REVISION).map(|n| [n as u8; 20]) {
                    if hash != candidate.hash {
                        assert!(!connector.accepts(&candidate.executable, hash, cli));
                    }
                }
                assert!(!connector.accepts(Path::new("/other/ne"), candidate.hash, cli));
            }
        }
    }

    #[test]
    fn current_install_is_shared_by_all_hosts_and_preserves_live_legacy_files() {
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(tmp.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let base = store(&home, true).unwrap();
        let current = install(&home, ExternalHost::Codex).unwrap();
        let executable = base.join(current_dir_name()).join("ne");
        assert_eq!(current.executable(), executable);
        let inode = executable.metadata().unwrap().ino();
        let hash = current.active.hash;
        let seed = |dir: &Path, revision| {
            fs::create_dir_all(dir).unwrap();
            let path = dir.join("ne");
            fs::copy(&executable, &path).unwrap();
            trusted_launch::write_private_atomic(
                &dir.join("manifest.json"),
                &serde_json::to_string(&Manifest { revision, hash }).unwrap(),
            )
            .unwrap();
            File::open(path).unwrap()
        };
        let old = seed(&base, 2);
        let newer = seed(&base.join("v3"), 3);
        let legacy: Vec<_> = (4..REVISION)
            .map(|v| {
                let name = format!("v{v}/ne");
                (seed(&base.join(format!("v{v}")), v), name)
            })
            .collect();
        for host in ExternalHost::NATIVE {
            let upgraded = install(&home, host).unwrap();
            assert_eq!(upgraded.executable().metadata().unwrap().ino(), inode);
            assert!(upgraded.accepts(&base.join("ne"), hash, false));
            for (_, name) in &legacy {
                assert!(upgraded.accepts(&base.join(name), hash, true));
            }
            assert!(!upgraded.accepts(&base.join("ne"), hash, true));
            if matches!(host, ExternalHost::Codex | ExternalHost::Antigravity) {
                assert!(upgraded.accepts(&base.join("v3/ne"), hash, true));
            }
        }
        for (file, name) in legacy
            .into_iter()
            .chain([(old, "ne".into()), (newer, "v3/ne".into())])
        {
            assert_eq!(
                file.metadata().unwrap().ino(),
                base.join(name).metadata().unwrap().ino()
            );
        }
        // The other historical deployment has a v3 base, without a v2 file.
        trusted_launch::write_private_atomic(
            &base.join("manifest.json"),
            &serde_json::to_string(&Manifest { revision: 3, hash }).unwrap(),
        )
        .unwrap();
        assert!(installed(&home, ExternalHost::Codex).unwrap().accepts(
            &base.join("ne"),
            hash,
            true
        ));
        fs::write(base.join(current_dir_name()).join("manifest.json"), "{}").unwrap();
        assert!(install(&home, ExternalHost::WorkBuddy).is_err());
        assert_eq!(executable.metadata().unwrap().ino(), inode);
        assert!(installed(&home, ExternalHost::Codex).unwrap().accepts(
            &base.join("ne"),
            hash,
            true
        ));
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
