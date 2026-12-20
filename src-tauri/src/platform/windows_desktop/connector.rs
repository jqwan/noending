//! The managed Windows transport outlives an install. Its trust anchor belongs
//! to the local user and installation, never to an imported workspace.
use crate::{
    external_session::TOOL_REVISION,
    platform::{file_lock, paths},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

pub(crate) fn supported(revision: u32) -> bool {
    revision == TOOL_REVISION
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

#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Manifest {
    revision: u32,
    hash: Hash,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Registration {
    desktop: PathBuf,
    build: Hash,
    current: Manifest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_cleanup: Vec<Retired>,
}

#[derive(Serialize, Deserialize, PartialEq)]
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
        self.root.join("registration.json")
    }
    fn folder(&self, rev: u32) -> PathBuf {
        self.root.join(format!("api-v{rev}"))
    }
    fn path(&self, rev: u32) -> PathBuf {
        self.folder(rev).join("ne.exe")
    }

    fn check(&self, r: &Registration, rev: u32) -> io::Result<File> {
        if !supported(rev) || r.current.revision != rev {
            return Err(invalid());
        }
        let expected = r.current.hash;
        let dir = self.folder(rev);
        let _pin = pin_dir(&dir, false)?;
        let manifest: Manifest = read(&dir.join("manifest.json"))?;
        let file = pinned(&self.path(rev))?;
        if manifest.revision != rev || manifest.hash != expected || digest(&file)? != expected {
            return Err(invalid());
        }
        Ok(file)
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

    fn retire(&self, old: &Retired) -> io::Result<()> {
        let rev = old.image.revision;
        let dir = if old.legacy {
            self.root.join(format!("v{rev}"))
        } else if rev < TOOL_REVISION {
            self.folder(rev)
        } else {
            return Err(invalid());
        };
        let pin = match pin_dir(&dir, false) {
            Ok(pin) => pin,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let manifest = open_image(&dir.join("manifest.json"), true)?;
        if manifest.metadata()?.len() > 65536
            || serde_json::from_reader::<_, Manifest>(&manifest).map_err(|_| invalid())?
                != old.image
        {
            return Err(invalid());
        }
        match open_image(&dir.join("ne.exe"), true) {
            Ok(file) => {
                if digest(&file)? != old.image.hash {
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

    fn publish(&self, r: &Registration) -> io::Result<()> {
        let mut out = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut out, r)?;
        out.as_file().sync_all()?;
        out.persist(self.record()).map_err(|e| e.error)?;
        Ok(())
    }

    fn install(&self, desktop: &Path, source: &Path, rev: u32) -> io::Result<PathBuf> {
        if !supported(rev) {
            return Err(invalid());
        }
        let _lock = file_lock::exclusive_wait(
            &self.root.join("install.lock"),
            std::time::Duration::from_secs(5),
        )?;
        let build = digest(&pinned(desktop)?)?;
        let mut pending_cleanup = Vec::new();
        let mut active = None;
        let mut changed = true;
        match read::<Installed>(&self.record()) {
            Ok(Installed::Current(r)) if r.desktop == desktop && r.current.revision <= rev => {
                pending_cleanup = r.pending_cleanup;
                if r.current.revision == rev {
                    changed = r.build != build;
                    active = Some(r.current);
                } else {
                    pending_cleanup.push(Retired {
                        legacy: false,
                        image: r.current,
                    });
                }
            }
            Ok(Installed::Previous(old)) if old.desktop == desktop && old.minimum >= 14 => {
                for (key, hash) in old.images {
                    let revision: u32 = key.parse().map_err(|_| invalid())?;
                    if revision < 14 || key != revision.to_string() {
                        return Err(invalid());
                    }
                    pending_cleanup.push(Retired {
                        legacy: true,
                        image: Manifest { revision, hash },
                    });
                }
            }
            Ok(_) => return Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let current = if let Some(active) = active {
            active
        } else {
            // Never adopt an arbitrary executable or its self-declared hash.
            let mut original = pinned(source)?;
            let dir = self.folder(rev);
            if !dir.try_exists()? {
                let staged = tempfile::Builder::new()
                    .prefix(".install-")
                    .tempdir_in(&self.root)?;
                let mut copy = File::create_new(staged.path().join("ne.exe"))?;
                io::copy(&mut original, &mut copy)?;
                copy.sync_all()?;
                drop(copy);
                let hash = digest(&pinned(&staged.path().join("ne.exe"))?)?;
                let manifest = Manifest {
                    revision: rev,
                    hash,
                };
                let mut f = File::create_new(staged.path().join("manifest.json"))?;
                serde_json::to_writer(&mut f, &manifest)?;
                f.sync_all()?;
                drop(f);
                fs::rename(staged.path(), &dir)?;
            }
            // Recover an interrupted publication only when the installed
            // connector is byte-identical to this release's bundled CLI.
            use std::io::Seek;
            original.rewind()?;
            Manifest {
                revision: rev,
                hash: digest(&original)?,
            }
        };
        let mut r = Registration {
            desktop: desktop.into(),
            build,
            current,
            pending_cleanup,
        };
        let _image = self.check(&r, rev)?;
        if changed {
            self.publish(&r)?;
        }
        let before = r.pending_cleanup.len();
        r.pending_cleanup.retain(|old| self.retire(old).is_err());
        if r.pending_cleanup.len() != before {
            self.publish(&r)?;
        }
        Ok(self.path(rev))
    }
}

fn normalized(path: &Path) -> io::Result<PathBuf> {
    Ok(paths::normalize_external_path(&path.canonicalize()?))
}
fn revision(path: &Path) -> Option<u32> {
    let dir = path.parent()?.file_name()?.to_str()?;
    let v = dir.strip_prefix("api-v")?.parse().ok()?;
    (dir == format!("api-v{v}") && path.file_name()? == "ne.exe").then_some(v)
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
    store.install(&desktop, &source, TOOL_REVISION)
}

fn verify_at(base: &Path, desktop: &Path, image: &Path) -> io::Result<u32> {
    let rev = revision(image).ok_or_else(invalid)?;
    let store = Store::open(base, desktop, false)?;
    if image != store.path(rev) {
        return Err(invalid());
    }
    let r: Registration = read(&store.record())?;
    if r.desktop != desktop {
        return Err(invalid());
    }
    store.check(&r, rev)?;
    Ok(rev)
}

/// For local stdio inspection the CLI is its own image. The authoritative
/// check runs independently in the desktop using the kernel pipe owner's path.
pub(crate) fn verified_revision(image: &Path) -> Option<u32> {
    if image == crate::cli::executable().ok()?.canonicalize().ok()? {
        return Some(TOOL_REVISION);
    }
    if cfg!(debug_assertions) {
        return None;
    }
    let desktop = normalized(&std::env::current_exe().ok()?).ok()?;
    verify_at(
        &base().ok()?,
        &desktop,
        &paths::normalize_external_path(image),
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
    let r: Registration = read(&dir.join("registration.json"))?;
    let desktop = &r.desktop;
    if !desktop.is_absolute()
        || !desktop
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("noending.exe"))
        || normalized(desktop)? != *desktop
    {
        return Err(invalid());
    }
    verify_at(base, desktop, image)?;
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
                .install(&self.desktop, &self.source, TOOL_REVISION)
                .unwrap()
        }
    }

    #[test]
    fn live_connector_first_request_after_desktop_replacement_keeps_its_identity() {
        let f = Fixture::new();
        // Windows reports the renamed executable's new path. Keep a real child
        // waiting on stdin while replacing both files in the install folder.
        fs::copy(
            PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/findstr.exe"),
            &f.source,
        )
        .unwrap();
        let image = f.install();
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
        assert_eq!(f.install(), image);
        let reported = paths::normalize_external_path(
            &crate::platform::windows_desktop::process_image(child.id()).unwrap(),
        );
        assert_eq!(reported, image);
        assert_eq!(
            verify_at(&f.base, &f.desktop, &reported).unwrap(),
            TOOL_REVISION
        );
        assert_eq!(resolve_at(&f.base, &image).unwrap().0, f.desktop);
        assert!(child.try_wait().unwrap().is_none());
        assert!(open_image(&image, true).and_then(Store::dispose).is_err());
        assert!(image.is_file());
        drop(child.stdin.take());
        child.wait().unwrap();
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
        fs::write(f.store.record(), previous.to_string()).unwrap();
        let busy = pinned(&old).unwrap();
        assert!(resolve_at(&f.base, &old).is_err());
        let new = f.install();
        assert!(resolve_at(&f.base, &new).is_ok());
        assert!(!supported(TOOL_REVISION + 1));
        assert!(!supported(0));
        assert!(verify_at(&f.base, &f.desktop, &old).is_err());
        assert!(old.exists());
        let reg: Registration = read(&f.store.record()).unwrap();
        assert_eq!(reg.pending_cleanup.len(), 1);
        assert!(f.store.check(&reg, TOOL_REVISION + 1).is_err());
        assert_ne!(f.store.folder(14), dir);
        drop(busy);
        fs::write(&old, "user replacement").unwrap();
        f.install();
        assert_eq!(fs::read(&old).unwrap(), b"user replacement");
        fs::write(&old, "previous cli").unwrap();
        fs::write(dir.join("keep"), "custom").unwrap();
        assert_eq!(f.install(), new);
        assert!(!old.exists());
        assert!(!dir.join("manifest.json").exists());
        assert!(dir.join("keep").exists());
        assert!(read::<Registration>(&f.store.record())
            .unwrap()
            .pending_cleanup
            .is_empty());
    }

    #[test]
    fn image_manifest_and_desktop_are_bound_to_one_install() {
        let f = Fixture::new();
        let image = f.install();
        let other = f.desktop.with_file_name("other.exe");
        fs::copy(&f.desktop, &other).unwrap();
        assert!(verify_at(&f.base, &other, &image).is_err());
        let alias = f.source.with_extension("link");
        fs::hard_link(&image, &alias).unwrap();
        assert!(verify_at(&f.base, &f.desktop, &image).is_err());
        fs::remove_file(alias).unwrap();
        assert!(verify_at(&f.base, &f.desktop, &image).is_ok());
        fs::write(&image, "unregistered").unwrap();
        let forged = Manifest {
            revision: TOOL_REVISION,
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
            .install(&f.desktop, &f.source, TOOL_REVISION)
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
        fs::write(&f.source, "different cli").unwrap();
        assert!(f
            .store
            .install(&f.desktop, &f.source, TOOL_REVISION)
            .is_err());
        assert!(!f.store.record().exists());
    }

    // Run with NE_WINDOWS_RELEASE_DIR pointing to a freshly built release pair.
    // The explicit Home bypasses desktop profile installation. No real host,
    // model, credentials or existing workspace are required.
    #[test]
    #[ignore = "requires Windows release binaries and an interactive logon"]
    fn managed_release_wakes_only_the_registered_desktop() {
        let bin = PathBuf::from(std::env::var_os("NE_WINDOWS_RELEASE_DIR").unwrap());
        let f = Fixture::new();
        fs::copy(bin.join("ne.exe"), &f.source).unwrap();
        fs::copy(bin.join("noending.exe"), &f.desktop).unwrap();
        let home = f.desktop.with_file_name("isolated home");
        let root = base().unwrap();
        let test_dir = root.join(install_key(&f.desktop));
        assert!(!test_dir.exists());
        let store = Store::open(&root, &f.desktop, true).unwrap();
        let image = store.install(&f.desktop, &f.source, TOOL_REVISION).unwrap();
        use serde_json::{json, Value};
        use std::io::{BufRead, BufReader, Write};
        let mut client = Command::new(&image)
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
        // No tool has run yet. Replace the installation CLI, re-publish the
        // same wire version and make the *existing* MCP wake the desktop.
        fs::rename(&f.source, f.source.with_extension("old")).unwrap();
        fs::write(&f.source, b"different CLI").unwrap();
        assert_eq!(
            store.install(&f.desktop, &f.source, TOOL_REVISION).unwrap(),
            image
        );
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
        let process = crate::platform::connector_process::ProcessIdentity::for_pid(pid).unwrap();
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
        drop(input);
        assert!(client.wait().unwrap().success());
        reader.join().unwrap();
        // Remove only files published for this unique test install.
        drop(store);
        for file in [
            &image,
            &image.with_file_name("manifest.json"),
            &test_dir.join("registration.json"),
            &test_dir.join("install.lock"),
        ] {
            assert!(file.starts_with(&test_dir));
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(image.parent().unwrap()).unwrap();
        fs::remove_dir(test_dir).unwrap();
    }
}
