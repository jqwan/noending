//! The managed Windows transport outlives an install. Its trust anchor belongs
//! to the local user and installation, never to an imported workspace.
use crate::{
    external_session::CONNECTOR_PROTOCOL,
    platform::{connector_process::ProcessIdentity, file_lock, paths},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

pub(crate) fn supported(revision: u32) -> bool {
    crate::external_session::supports_protocol(revision)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "NoEnding 连接器登记或文件核验失败，已保留现有文件",
    )
}

fn pinned(path: &Path) -> io::Result<File> {
    open_image(path, false)
}

fn open_image(path: &Path, retire: bool) -> io::Result<File> {
    use cap_fs_ext::MetadataExt;
    use cap_std::fs::MetadataExt as WindowsMetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_READ};
    let f = File::options()
        .access_mode(FILE_GENERIC_READ | if retire { DELETE } else { 0 })
        .share_mode(if retire { 0 } else { FILE_SHARE_READ })
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let f = cap_std::fs::File::from_std(f);
    let m = f.metadata()?;
    if !m.is_file()
        || m.nlink() != 1
        || m.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    {
        return Err(invalid());
    }
    Ok(f.into_std())
}
type Hash = [u8; 32];
fn digest(mut file: &File) -> io::Result<Hash> {
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().into())
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Manifest {
    revision: u32,
    hash: Hash,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct LiveBuild {
    owner: ProcessIdentity,
    image: PathBuf,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Builds {
    desktop: PathBuf,
    build: Hash,
    current: Manifest,
    // File retention alone is never an approval to start an older CLI.
    #[serde(default)]
    live: Vec<LiveBuild>,
    previous: Vec<Manifest>,
    plain: Option<Manifest>,
    pending_cleanup: Vec<Retired>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Registration {
    desktop: PathBuf,
    build: Hash,
    current: Manifest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_cleanup: Vec<Retired>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Retired {
    legacy: bool,
    image: Manifest,
}

// Parsed only under the installer lock, never by either identity verifier.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviousLayout {
    desktop: PathBuf,
    #[serde(rename = "build")]
    _build: Hash,
    images: BTreeMap<String, Hash>,
    minimum: u32,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Installed {
    Current(Registration),
    Previous(PreviousLayout),
}

fn base() -> io::Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .ok_or_else(invalid)?
        .join("NoEndingConnectors"))
}

fn install_key(desktop: &Path) -> String {
    let mut h = Sha256::new();
    for c in desktop.as_os_str().encode_wide() {
        h.update(c.to_le_bytes());
    }
    format!("{:x}", h.finalize())
}

// The Windows Known Folder supplies the user boundary. Protect new
// directories before publishing any executable or registration there.
fn create_store_dir(path: &Path) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::CreateDirectoryW,
    };
    let sddl: Vec<_> = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)\0"
        .encode_utf16()
        .collect();
    let name: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut sd = std::ptr::null_mut();
    // SAFETY: both strings are nul-terminated, the descriptor is copied by
    // CreateDirectoryW and always released before returning.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as _,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let result = if CreateDirectoryW(name.as_ptr(), &attrs) == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        LocalFree(sd);
        result
    }
}

fn pin_dir(dir: &Path, create: bool) -> io::Result<File> {
    if create {
        match create_store_dir(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    file_lock::pin_store(&dir.join("entry"))
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    let f = pinned(path)?;
    if f.metadata()?.len() > 65536 {
        return Err(invalid());
    }
    serde_json::from_reader(f).map_err(|_| invalid())
}

struct Store {
    root: PathBuf,
    _pins: [File; 2],
}
impl Store {
    fn open(base: &Path, desktop: &Path, create: bool) -> io::Result<Self> {
        let root = base.join(install_key(desktop));
        let pins = [pin_dir(base, create)?, pin_dir(&root, create)?];
        Ok(Self { root, _pins: pins })
    }
    fn record(&self) -> PathBuf {
        self.root.join("builds.json")
    }
    fn old_record(&self) -> PathBuf {
        self.root.join("registration.json")
    }
    fn folder(&self, image: &Manifest) -> PathBuf {
        let mut name = format!("api-v{}-", image.revision);
        use std::fmt::Write;
        for byte in image.hash {
            write!(&mut name, "{byte:02x}").unwrap();
        }
        self.root.join(name)
    }
    fn plain(&self, rev: u32) -> PathBuf {
        self.root.join(format!("api-v{rev}"))
    }

    fn check(&self, dir: &Path, expected: &Manifest) -> io::Result<File> {
        if !supported(expected.revision) {
            return Err(invalid());
        }
        let _pin = pin_dir(dir, false)?;
        let manifest: Manifest = read(&dir.join("manifest.json"))?;
        let file = pinned(&dir.join("ne.exe"))?;
        if &manifest != expected || digest(&file)? != expected.hash {
            return Err(invalid());
        }
        Ok(file)
    }

    // Capture only at the transition away from this build. A later
    // configuration retry must never grant a newly started old image.
    fn snapshot(&self, dir: &Path, m: &Manifest, live: &mut Vec<LiveBuild>) -> io::Result<()> {
        let image = dir.join("ne.exe");
        let Ok(_pin) = self.check(dir, m) else {
            return Ok(());
        };
        for entry in super::processes()? {
            let name = &entry.szExeFile;
            let n = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            if !std::ffi::OsString::from_wide(&name[..n]).eq_ignore_ascii_case("ne.exe") {
                continue;
            }
            let pid = entry.th32ProcessID;
            let Some(owner) = ProcessIdentity::for_pid(pid) else {
                continue;
            };
            if super::process_image(pid)
                .is_some_and(|p| paths::normalize_external_path(&p) == image)
                && owner.is_live()
            {
                live.push(LiveBuild {
                    owner,
                    image: image.clone(),
                });
            }
        }
        Ok(())
    }

    fn verify(&self, r: &Builds, image: &Path, owner: &ProcessIdentity) -> io::Result<u32> {
        if !supported(r.current.revision) {
            return Err(invalid());
        }
        let current = self.folder(&r.current);
        if image == current.join("ne.exe") {
            self.check(&current, &r.current)?;
            return Ok(r.current.revision);
        }
        if !r.live.iter().any(|p| p.owner == *owner && p.image == image)
            || !super::process_image(owner.pid())
                .is_some_and(|p| paths::normalize_external_path(&p) == image)
            || !owner.is_live()
        {
            return Err(invalid());
        }
        let candidates = r
            .previous
            .iter()
            .map(|m| (self.folder(m), m))
            .chain(r.plain.iter().map(|m| (self.plain(m.revision), m)));
        for (dir, m) in candidates {
            if image == dir.join("ne.exe") {
                self.check(&dir, m)?;
                return Ok(m.revision);
            }
        }
        Err(invalid())
    }

    // Use the same exclusive handle for validation and disposition. A mapped
    // image stays in place until a later install after the owner exits.
    fn dispose(file: File) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
        };
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the live handle and the complete input structure are
        // retained through the synchronous call.
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&raw const disposition).cast(),
                std::mem::size_of_val(&disposition) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn retire(&self, dir: &Path, expected: &Manifest) -> io::Result<()> {
        let pin = match pin_dir(dir, false) {
            Ok(pin) => pin,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let manifest = open_image(&dir.join("manifest.json"), true)?;
        if manifest.metadata()?.len() > 65536
            || serde_json::from_reader::<_, Manifest>(&manifest).map_err(|_| invalid())?
                != *expected
        {
            return Err(invalid());
        }
        match open_image(&dir.join("ne.exe"), true) {
            Ok(file) => {
                if digest(&file)? != expected.hash {
                    return Err(invalid());
                }
                Self::dispose(file)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        Self::dispose(manifest)?;
        drop(pin);
        // Never recurse into a folder containing unrelated files.
        let _ = fs::remove_dir(dir);
        Ok(())
    }

    fn publish(&self, path: &Path, record: &impl Serialize) -> io::Result<()> {
        let mut out = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut out, record)?;
        out.as_file().sync_all()?;
        out.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    fn migrate(&self, desktop: &Path, build: Hash, current: &Manifest) -> io::Result<Builds> {
        let mut r = Builds {
            desktop: desktop.into(),
            build,
            current: current.clone(),
            previous: vec![],
            live: vec![],
            plain: None,
            pending_cleanup: vec![],
        };
        match read::<Installed>(&self.old_record()) {
            Ok(Installed::Current(old))
                if old.desktop == desktop && old.current.revision <= current.revision =>
            {
                r.pending_cleanup = old.pending_cleanup;
                self.snapshot(&self.plain(old.current.revision), &old.current, &mut r.live)?;
                r.plain = Some(old.current);
            }
            Ok(Installed::Previous(old)) if old.desktop == desktop && old.minimum >= 14 => {
                for (key, hash) in old.images {
                    let revision: u32 = key.parse().map_err(|_| invalid())?;
                    if revision < 14 || key != revision.to_string() {
                        return Err(invalid());
                    }
                    r.pending_cleanup.push(Retired {
                        legacy: true,
                        image: Manifest { revision, hash },
                    });
                }
            }
            Ok(_) => return Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        Ok(r)
    }

    fn install(&self, desktop: &Path, source: &Path, rev: u32) -> io::Result<PathBuf> {
        use std::io::Seek;
        if !supported(rev) {
            return Err(invalid());
        }
        let _lock = file_lock::exclusive_wait(
            &self.root.join("install.lock"),
            std::time::Duration::from_secs(5),
        )?;
        let app = pinned(desktop)?;
        let build = digest(&app)?;
        let mut original = pinned(source)?;
        let current = Manifest {
            revision: rev,
            hash: digest(&original)?,
        };
        let dir = self.folder(&current);
        let mut changed = true;
        let mut r = match read::<Builds>(&self.record()) {
            Ok(r) if r.desktop == desktop && r.current.revision <= rev => {
                changed = r.build != build || r.current != current;
                r
            }
            Ok(_) => return Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.migrate(desktop, build, &current)?
            }
            Err(e) => return Err(e),
        };
        if !dir.try_exists()? {
            let staged = tempfile::Builder::new()
                .prefix(".install-")
                .tempdir_in(&self.root)?;
            let mut copy = File::create_new(staged.path().join("ne.exe"))?;
            original.rewind()?;
            io::copy(&mut original, &mut copy)?;
            copy.sync_all()?;
            drop(copy);
            let mut file = File::create_new(staged.path().join("manifest.json"))?;
            serde_json::to_writer(&mut file, &current)?;
            file.sync_all()?;
            drop(file);
            fs::rename(staged.path(), &dir)?;
        }
        // Neither the directory name nor a self-declared manifest is authority.
        let _image = self.check(&dir, &current)?;
        if r.current != current {
            r.live
                .retain(|p| p.owner.is_live() && p.image != dir.join("ne.exe"));
            self.snapshot(&self.folder(&r.current), &r.current, &mut r.live)?;
            r.previous.retain(|m| *m != current);
            r.previous.push(std::mem::replace(&mut r.current, current));
        }
        r.build = build;
        if changed {
            self.publish(&self.record(), &r)?;
        }
        // The first api-vN executable has a strict record reader. Keep its
        // desktop digest current until it has exited and is safe to retire.
        if let Some(m) = r.plain.as_ref().filter(|m| supported(m.revision)) {
            if let Ok(mut old) = read::<Registration>(&self.old_record()) {
                if old.desktop == desktop
                    && old.current == *m
                    && old.build != build
                    && self.check(&self.plain(m.revision), m).is_ok()
                {
                    old.build = build;
                    self.publish(&self.old_record(), &old)?;
                }
            }
        }
        Ok(dir.join("ne.exe"))
    }

    // Only called after the entire host configuration batch succeeded.
    fn cleanup(
        &self,
        desktop: &Path,
        executable: &Path,
        referenced: impl Fn(&Path) -> bool,
    ) -> io::Result<()> {
        let _lock = file_lock::exclusive_wait(
            &self.root.join("install.lock"),
            std::time::Duration::from_secs(5),
        )?;
        let mut r: Builds = read(&self.record())?;
        if r.desktop != desktop
            || self.folder(&r.current).join("ne.exe") != executable
            || digest(&pinned(desktop)?)? != r.build
        {
            return Err(invalid());
        }
        let _current = self.check(&self.folder(&r.current), &r.current)?;
        let before = r.clone();
        r.live.retain(|p| p.owner.is_live());
        let keep = |dir: PathBuf, m: &Manifest| referenced(&dir) || self.retire(&dir, m).is_err();
        r.previous
            .retain(|m| m == &r.current || keep(self.folder(m), m));
        if let Some(m) = &r.plain {
            if !keep(self.plain(m.revision), m) {
                r.plain = None;
            }
        }
        r.pending_cleanup.retain(|old| {
            let rev = old.image.revision;
            let dir = if old.legacy {
                self.root.join(format!("v{rev}"))
            } else if rev < CONNECTOR_PROTOCOL {
                self.plain(rev)
            } else {
                return true;
            };
            keep(dir, &old.image)
        });
        // Retire the strict single-build record only when its own image
        // has been released. Never unlink a replacement by name.
        if r.plain.is_none() && r.pending_cleanup.is_empty() {
            if let Ok(file) = open_image(&self.old_record(), true) {
                if file.metadata()?.len() <= 65536 {
                    let owned = match serde_json::from_reader::<_, Installed>(&file) {
                        Ok(Installed::Current(old)) => {
                            old.desktop == desktop && before.plain.as_ref() == Some(&old.current)
                        }
                        Ok(Installed::Previous(old)) => {
                            old.desktop == desktop && !before.pending_cleanup.is_empty()
                        }
                        Err(_) => false,
                    };
                    if owned {
                        Self::dispose(file)?;
                    }
                }
            }
        }
        if r != before {
            self.publish(&self.record(), &r)?;
        }
        Ok(())
    }
}

fn normalized(path: &Path) -> io::Result<PathBuf> {
    Ok(paths::normalize_external_path(&path.canonicalize()?))
}
pub(crate) fn install() -> io::Result<PathBuf> {
    let source = crate::cli::executable()?;
    if cfg!(debug_assertions) {
        return Ok(source);
    }
    let desktop = normalized(&std::env::current_exe()?)?;
    if !desktop
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("noending.exe"))
    {
        return Err(invalid());
    }
    let store = Store::open(&base()?, &desktop, true)?;
    store.install(&desktop, &source, CONNECTOR_PROTOCOL)
}

// Match the registered path without opening a config-supplied executable.
// Embedded Codex uses the desktop's own worker instead of running this image.
pub(crate) fn current_command() -> io::Result<PathBuf> {
    let desktop = normalized(&std::env::current_exe()?)?;
    let store = Store::open(&base()?, &desktop, false)?;
    let record: Builds = read(&store.record())?;
    if record.desktop != desktop || !supported(record.current.revision) {
        return Err(invalid());
    }
    Ok(store.folder(&record.current).join("ne.exe"))
}

// Some supported hosts may not be installed during this refresh. Their
// settings can still refer to an older build. Unreadable settings defer GC.
fn profile_text() -> Option<String> {
    use crate::domain::AgentTool;
    let home = paths::resolve_home()?;
    let zcode = paths::resolve_agent_data_dir(AgentTool::ZCode)?.join("cli/config.json");
    let mut configs = vec![
        paths::resolve_agent_data_dir(AgentTool::Codex)?.join("config.toml"),
        paths::resolve_agent_data_dir(AgentTool::Dsh)?
            .join("profiles/desktop/noending-connector.json"),
        home.join(".qoder/settings.json"),
        home.join(".qoder-cn/settings.json"),
        home.join(".gemini/config/mcp_config.json"),
        home.join(".workbuddy/mcp.json"),
        zcode.clone(),
    ];
    let mut text = String::new();
    while let Some(path) = configs.pop() {
        let content = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        if path == zcode {
            let config: serde_json::Value = serde_json::from_str(&content).ok()?;
            if let Some(dirs) = config.pointer("/plugins/dirs") {
                for dir in dirs.as_array()? {
                    let dir = Path::new(dir.as_str()?);
                    if dir.ends_with("zcode-mailbox-plugin") {
                        configs.push(dir.join(".mcp.json"));
                    }
                }
            }
        }
        text.push_str(&content);
        text.push('\n');
    }
    text.make_ascii_lowercase();
    Some(text)
}

pub(crate) fn cleanup(executable: &Path) {
    if cfg!(debug_assertions) {
        return;
    }
    let run = || -> io::Result<()> {
        let desktop = normalized(&std::env::current_exe()?)?;
        let store = Store::open(&base()?, &desktop, false)?;
        let record: Builds = read(&store.record())?;
        if record.plain.is_none() && record.previous.is_empty() && record.pending_cleanup.is_empty()
        {
            return Ok(());
        }
        let text = profile_text().ok_or_else(invalid)?;
        store.cleanup(&desktop, executable, |dir| {
            let name = dir.file_name().unwrap().to_string_lossy();
            text.contains(&format!("{name}/")) || text.contains(&format!("{name}\\"))
        })
    };
    if let Err(e) = run() {
        eprintln!("[noending] connector cleanup deferred: {e}");
    }
}

#[cfg(test)]
fn verify_at(base: &Path, desktop: &Path, image: &Path) -> io::Result<u32> {
    verify_peer(
        base,
        desktop,
        image,
        &ProcessIdentity::for_pid(std::process::id()).unwrap(),
    )
}
fn verify_peer(
    base: &Path,
    desktop: &Path,
    image: &Path,
    owner: &ProcessIdentity,
) -> io::Result<u32> {
    let store = Store::open(base, desktop, false)?;
    let r: Builds = read(&store.record())?;
    if r.desktop != desktop {
        return Err(invalid());
    }
    store.verify(&r, image, owner)
}

/// For local stdio inspection the CLI is its own image. The authoritative
/// check runs independently in the desktop using the kernel pipe owner's path.
pub(crate) fn verified_revision(image: &Path, owner: &ProcessIdentity) -> Option<u32> {
    if image == crate::cli::executable().ok()?.canonicalize().ok()? {
        return Some(CONNECTOR_PROTOCOL);
    }
    if cfg!(debug_assertions) {
        return None;
    }
    let desktop = normalized(&std::env::current_exe().ok()?).ok()?;
    verify_peer(
        &base().ok()?,
        &desktop,
        &paths::normalize_external_path(image),
        owner,
    )
    .ok()
}

fn resolve_at(base: &Path, image: &Path) -> io::Result<(PathBuf, File)> {
    let dir = image.parent().and_then(Path::parent).ok_or_else(invalid)?;
    if dir.parent() != Some(base) {
        return Err(invalid());
    }
    let _base = pin_dir(base, false)?;
    let _dir = pin_dir(dir, false)?;
    let r: Builds = read(&dir.join("builds.json"))?;
    let desktop = &r.desktop;
    if !desktop.is_absolute()
        || !desktop
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("noending.exe"))
        || normalized(desktop)? != *desktop
    {
        return Err(invalid());
    }
    let store = Store::open(base, desktop, false)?;
    store.verify(
        &r,
        image,
        &ProcessIdentity::for_pid(std::process::id()).ok_or_else(invalid)?,
    )?;
    let file = pinned(desktop)?;
    if digest(&file)? != r.build {
        return Err(invalid());
    }
    Ok((desktop.clone(), file))
}

/// A connector never chooses a desktop via the supplied Home or PATH.
pub(crate) fn desktop(current: &Path) -> io::Result<Option<(PathBuf, File)>> {
    let image = paths::normalize_external_path(current);
    if !image
        .ancestors()
        .nth(3)
        .is_some_and(|p| p.ends_with("NoEndingConnectors"))
    {
        return Ok(None);
    }
    resolve_at(&base()?, &image).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    struct Fixture {
        base: PathBuf,
        desktop: PathBuf,
        source: PathBuf,
        store: Store,
        _dir: tempfile::TempDir,
    }
    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = normalized(dir.path()).unwrap();
            let desktop = root.join("noending.exe");
            let source = root.join("ne.exe");
            fs::write(&desktop, "desktop one").unwrap();
            fs::write(&source, "cli one").unwrap();
            let base = root.join("NoEndingConnectors");
            let store = Store::open(&base, &desktop, true).unwrap();
            Self {
                base,
                desktop,
                source,
                store,
                _dir: dir,
            }
        }
        fn install(&self) -> PathBuf {
            self.store
                .install(&self.desktop, &self.source, CONNECTOR_PROTOCOL)
                .unwrap()
        }
    }

    #[test]
    fn live_connector_first_request_after_desktop_replacement_keeps_its_identity() {
        for protocol in [1, CONNECTOR_PROTOCOL] {
            verify_live_replacement(protocol);
        }
    }
    fn verify_live_replacement(protocol: u32) {
        let f = Fixture::new();
        // Windows reports the renamed executable's new path. Keep a real child
        // waiting on stdin while replacing both files in the install folder.
        fs::copy(
            PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/findstr.exe"),
            &f.source,
        )
        .unwrap();
        let image = f.store.install(&f.desktop, &f.source, protocol).unwrap();
        let mut child = Command::new(&image)
            .arg(".")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        fs::rename(&f.source, f.source.with_extension("old")).unwrap();
        fs::write(&f.source, "new cli").unwrap();
        fs::write(&f.desktop, "desktop two").unwrap();
        assert!(resolve_at(&f.base, &image).is_err());
        let next = f.install();
        let name = next
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(
            name,
            format!(
                "api-v{}-{:x}",
                CONNECTOR_PROTOCOL,
                Sha256::digest(b"new cli")
            )
        );
        assert_ne!(next, image);
        assert_eq!(next, f.install());
        f.store.cleanup(&f.desktop, &next, |_| false).unwrap();
        let reported = paths::normalize_external_path(
            &crate::platform::windows_desktop::process_image(child.id()).unwrap(),
        );
        assert_eq!(reported, image);
        assert_eq!(
            verify_peer(
                &f.base,
                &f.desktop,
                &reported,
                &ProcessIdentity::for_pid(child.id()).unwrap()
            )
            .unwrap(),
            protocol
        );
        assert!(resolve_at(&f.base, &image).is_err());
        let mut late = Command::new(&image)
            .arg(".")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let later = ProcessIdentity::for_pid(late.id()).unwrap();
        assert_eq!(next, f.install());
        assert!(verify_peer(&f.base, &f.desktop, &reported, &later).is_err());
        drop(late.stdin.take());
        late.wait().unwrap();
        assert!(child.try_wait().unwrap().is_none());
        assert!(open_image(&image, true).and_then(Store::dispose).is_err());
        assert!(image.is_file());
        drop(child.stdin.take());
        child.wait().unwrap();
        f.store.cleanup(&f.desktop, &next, |_| false).unwrap();
        assert!(!image.exists());
        assert!(resolve_at(&f.base, &next).is_ok());
    }

    #[test]
    fn reset_revokes_old_images_before_cleanup_and_retries_busy_files() {
        let f = Fixture::new();
        let dir = f.store.root.join("v14");
        fs::create_dir(&dir).unwrap();
        let old = dir.join("ne.exe");
        fs::write(&old, "previous cli").unwrap();
        let hash = digest(&pinned(&old).unwrap()).unwrap();
        fs::write(
            dir.join("manifest.json"),
            serde_json::to_vec(&Manifest { revision: 14, hash }).unwrap(),
        )
        .unwrap();
        let previous = serde_json::json!({
            "desktop": f.desktop, "build": vec![0u8; 32],
            "images": {"14": hash}, "minimum": 14
        });
        fs::write(f.store.old_record(), previous.to_string()).unwrap();
        let busy = pinned(&old).unwrap();
        assert!(resolve_at(&f.base, &old).is_err());
        let new = f.install();
        assert!(resolve_at(&f.base, &new).is_ok());
        assert!(!supported(CONNECTOR_PROTOCOL + 1));
        assert!(!supported(0));
        assert!(verify_at(&f.base, &f.desktop, &old).is_err());
        assert!(old.exists());
        let reg: Builds = read(&f.store.record()).unwrap();
        assert_eq!(reg.pending_cleanup.len(), 1);
        assert!(f
            .store
            .install(&f.desktop, &f.source, CONNECTOR_PROTOCOL + 1)
            .is_err());
        assert_ne!(f.store.folder(&reg.current), dir);
        f.store.cleanup(&f.desktop, &new, |_| false).unwrap();
        drop(busy);
        fs::write(&old, "user replacement").unwrap();
        f.store.cleanup(&f.desktop, &new, |_| false).unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"user replacement");
        fs::write(&old, "previous cli").unwrap();
        fs::write(dir.join("keep"), "custom").unwrap();
        assert_eq!(f.install(), new);
        f.store.cleanup(&f.desktop, &new, |_| false).unwrap();
        assert!(!old.exists());
        assert!(!dir.join("manifest.json").exists());
        assert!(dir.join("keep").exists());
        assert!(read::<Builds>(&f.store.record())
            .unwrap()
            .pending_cleanup
            .is_empty());
    }

    #[test]
    #[cfg_attr(all(windows, feature = "embedded-tests"), ignore = "hard links")]
    fn image_alias_blocks_verification_until_removed() {
        let f = Fixture::new();
        let image = f.install();
        let alias = f.source.with_extension("link");
        fs::hard_link(&image, &alias).unwrap();
        assert!(verify_at(&f.base, &f.desktop, &image).is_err());
        fs::remove_file(alias).unwrap();
        assert!(verify_at(&f.base, &f.desktop, &image).is_ok());
    }

    #[test]
    fn image_manifest_and_desktop_are_bound_to_one_install() {
        let f = Fixture::new();
        let image = f.install();
        let other = f.desktop.with_file_name("other.exe");
        fs::copy(&f.desktop, &other).unwrap();
        assert!(verify_at(&f.base, &other, &image).is_err());
        fs::write(&image, "unregistered").unwrap();
        let forged = Manifest {
            revision: CONNECTOR_PROTOCOL,
            hash: digest(&pinned(&image).unwrap()).unwrap(),
        };
        fs::write(
            image.with_file_name("manifest.json"),
            serde_json::to_vec(&forged).unwrap(),
        )
        .unwrap();
        assert!(verify_at(&f.base, &f.desktop, &image).is_err());
        assert!(f
            .store
            .install(&f.desktop, &f.source, CONNECTOR_PROTOCOL)
            .is_err());
        assert!(resolve_at(&f.base, &image).is_err());
        assert_eq!(fs::read(image).unwrap(), b"unregistered");
    }

    #[test]
    fn interrupted_install_only_recovers_exact_bundled_source() {
        let f = Fixture::new();
        let image = f.install();
        fs::remove_file(f.store.record()).unwrap();
        assert_eq!(f.install(), image);
        fs::remove_file(f.store.record()).unwrap();
        fs::write(&image, "wrong bytes").unwrap();
        assert!(f
            .store
            .install(&f.desktop, &f.source, CONNECTOR_PROTOCOL)
            .is_err());
        assert!(!f.store.record().exists());
    }

    #[test]
    fn v1_migrates_plain_image_and_keeps_conflicting_profile() {
        let f = Fixture::new();
        let dir = f.store.plain(1);
        fs::create_dir(&dir).unwrap();
        let old = dir.join("ne.exe");
        fs::write(&old, "plain").unwrap();
        let current = Manifest {
            revision: 1,
            hash: digest(&pinned(&old).unwrap()).unwrap(),
        };
        f.store
            .publish(&dir.join("manifest.json"), &current)
            .unwrap();
        f.store
            .publish(
                &f.store.old_record(),
                &Registration {
                    current,
                    desktop: f.desktop.clone(),
                    build: [0; 32],
                    pending_cleanup: vec![],
                },
            )
            .unwrap();
        let first = f.install();
        assert_ne!(first, old);
        assert_eq!(
            read::<Registration>(&f.store.old_record()).unwrap().build,
            digest(&pinned(&f.desktop).unwrap()).unwrap()
        );
        assert!(verify_at(&f.base, &f.desktop, &old).is_err());
        fs::write(&f.source, "second").unwrap();
        let next = f.install();
        assert_ne!(next, first);
        assert!(f.store.cleanup(&f.desktop, &first, |_| false).is_err());
        f.store.cleanup(&f.desktop, &next, |_| true).unwrap();
        assert!(old.exists() && first.exists());
        fs::write(&f.source, "cli one").unwrap();
        assert_eq!(first, f.install());
        f.store.cleanup(&f.desktop, &first, |_| false).unwrap();
        assert!(!old.exists() && !next.exists());
        assert!(!f.store.old_record().exists());
        assert!(resolve_at(&f.base, &first).is_ok());
    }

    // Run with NE_WINDOWS_RELEASE_DIR pointing to a freshly built release pair.
    // The explicit Home bypasses desktop profile installation. No real host,
    // model, credentials or existing workspace are required.
    #[test]
    #[ignore = "requires Windows release binaries and an interactive logon"]
    fn managed_release_wakes_only_the_registered_desktop() {
        let bin = PathBuf::from(std::env::var_os("NE_WINDOWS_RELEASE_DIR").unwrap());
        exercise_release(&bin, None);
        if let Some(path) = std::env::var_os("NE_WINDOWS_PREVIOUS_V1_CLI") {
            exercise_release(&bin, Some(Path::new(&path)));
        }
    }

    fn exercise_release(bin: &Path, previous: Option<&Path>) {
        let f = Fixture::new();
        fs::copy(bin.join("ne.exe"), &f.source).unwrap();
        fs::copy(bin.join("noending.exe"), &f.desktop).unwrap();
        let home = f.desktop.with_file_name("isolated home");
        let root = base().unwrap();
        let test_dir = root.join(install_key(&f.desktop));
        assert!(!test_dir.exists());
        let store = Store::open(&root, &f.desktop, true).unwrap();
        let image = if let Some(previous) = previous {
            // Reproduce the exact pre-hash v1 layout with a trusted older release.
            let dir = store.plain(1);
            fs::create_dir(&dir).unwrap();
            let path = dir.join("ne.exe");
            fs::copy(previous, &path).unwrap();
            let current = Manifest {
                revision: 1,
                hash: digest(&pinned(&path).unwrap()).unwrap(),
            };
            store.publish(&dir.join("manifest.json"), &current).unwrap();
            store
                .publish(
                    &store.old_record(),
                    &Registration {
                        desktop: f.desktop.clone(),
                        build: [0; 32],
                        current,
                        pending_cleanup: vec![],
                    },
                )
                .unwrap();
            path
        } else {
            store
                .install(&f.desktop, &f.source, CONNECTOR_PROTOCOL)
                .unwrap()
        };
        use serde_json::{json, Value};
        use std::io::{BufRead, BufReader, Write};
        type Rpc<'a> = dyn FnMut(&str, Value) -> Value + 'a;
        let run = |image: &Path, body: &mut dyn FnMut(&mut Rpc<'_>, u32)| {
            let mut client = Command::new(image)
                .env("NOENDING_HOME", &home)
                .env("CODEX_HOME", home.join("empty-codex"))
                .env("NOENDING_EXTERNAL_HOST", "codex")
                .env_remove("NOENDING_CODEX_LAUNCH_KEY")
                .args(["--home", home.to_str().unwrap(), "mcp", "serve"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = client.stdin.take().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let output = client.stdout.take().unwrap();
            let reader = std::thread::spawn(move || {
                for line in BufReader::new(output).lines().map_while(Result::ok) {
                    let v: Value = serde_json::from_str(&line).unwrap();
                    if v.get("id").is_some() && tx.send(v).is_err() {
                        break;
                    }
                }
            });
            let mut serial = 0;
            let mut rpc = |method: &str, params: Value| {
                serial += 1;
                let mut msg = json!({"jsonrpc":"2.0","method":method,"params":params});
                let request = !method.starts_with("notifications/");
                if request {
                    msg["id"] = json!(serial)
                }
                writeln!(input, "{msg}").unwrap();
                input.flush().unwrap();
                if !request {
                    return Value::Null;
                }
                let v = rx.recv_timeout(std::time::Duration::from_secs(45)).unwrap();
                assert_eq!(v["id"], serial);
                v
            };
            let init = rpc(
                "initialize",
                json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"upgrade-test","version":"1"}}),
            );
            assert_eq!(init["result"]["serverInfo"]["name"], "noending");
            rpc("notifications/initialized", json!({}));
            body(&mut rpc, client.id());
            drop(input);
            assert!(client.wait().unwrap().success());
            reader.join().unwrap();
        };
        let description = |rpc: &mut Rpc<'_>| {
            let list = rpc("tools/list", json!({}));
            list["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == "agent_list")
                .unwrap()["description"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let mut published = None;
        let mut before = None;
        run(&image, &mut |rpc, pid| {
            // No tool has run yet. Publish the new CLI and make the existing
            // MCP process wake the updated desktop.
            if previous.is_none() {
                fs::rename(&f.source, f.source.with_extension("old")).unwrap();
                fs::write(&f.source, b"different CLI").unwrap();
            }
            let next = store
                .install(&f.desktop, &f.source, CONNECTOR_PROTOCOL)
                .unwrap();
            assert_ne!(next, image);
            store.cleanup(&f.desktop, &next, |_| false).unwrap();
            assert!(image.exists());
            assert_eq!(
                verify_peer(
                    &root,
                    &f.desktop,
                    &image,
                    &ProcessIdentity::for_pid(pid).unwrap()
                )
                .unwrap(),
                if previous.is_some() {
                    1
                } else {
                    CONNECTOR_PROTOCOL
                }
            );
            if previous.is_some() {
                before = Some(description(rpc));
            }
            let mut cli = |op: &str| {
                rpc(
                    "tools/call",
                    json!({"name":format!("service_{op}"),"arguments":{}}),
                )["result"]["structuredContent"]
                    .take()
            };
            assert_eq!(cli("status")["data"]["state"], "stopped");
            let result = cli("start");
            let data = &result["data"];
            assert_eq!(data["home"], home.to_str().unwrap(), "{result}");
            assert_eq!(data["state"], "running");
            let pid = data["pid"].as_u64().unwrap() as u32;
            let process =
                crate::platform::connector_process::ProcessIdentity::for_pid(pid).unwrap();
            let actual = super::super::process_image(pid).unwrap();
            assert_eq!(actual, f.desktop.canonicalize().unwrap());
            assert_eq!(data["window_open"], false);
            let stop = cli("stop");
            assert_eq!(stop["ok"], true, "{stop}");
            for _ in 0..100 {
                if !process.is_live() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            assert!(!process.is_live());
            assert_eq!(cli("status")["data"]["state"], "stopped");
            published = Some(next);
        });
        let next = published.unwrap();
        // Remove only files published for this unique test install.
        store.cleanup(&f.desktop, &next, |_| false).unwrap();
        assert!(!image.exists());
        if let Some(before) = before {
            run(&next, &mut |rpc, _| {
                let after = description(rpc);
                eprintln!("agent_list: {before} -> {after}");
                assert_ne!(before, after);
                assert!(after.contains("ID and name"));
            });
        }
        let image = next;
        assert!(!store.old_record().exists());
        drop(store);
        for file in [
            &image,
            &image.with_file_name("manifest.json"),
            &test_dir.join("builds.json"),
            &test_dir.join("install.lock"),
        ] {
            assert!(file.starts_with(&test_dir));
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(image.parent().unwrap()).unwrap();
        fs::remove_dir(test_dir).unwrap();
    }
}
