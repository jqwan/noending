//! Qoder International sends session-scoped MCP calls over stdio owned by
//! the GUI. The separate SDK/catalog connector does not identify a desktop caller.
use super::{parent, pipe_owner, Process};
use crate::{
    cli::{CliError, CliResult},
    domain::Session,
    external_session::{mcp_config, ExternalHost},
    platform::{connector_process::ProcessIdentity, paths},
    workspace::home::NoEndingHome,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ},
    System::{SystemInformation::GetSystemDirectoryW, Threading::CREATE_NO_WINDOW},
};

const CN_PACKED_FILES: [&str; 2] = ["Qoder CN.exe", "resources/app.asar"];
const PACKED_FILES: [&str; 2] = ["Qoder.exe", "resources/app.asar"];
const UNPACKED: &str = "resources/app.asar.unpacked";

pub(crate) fn app_path() -> Option<PathBuf> {
    let config =
        fs::read_to_string(dirs::data_local_dir()?.join("Qoder/Qoder Launcher/state.ini")).ok()?;
    configured_path(&config)?.canonicalize().ok()
}

fn configured_path(config: &str) -> Option<PathBuf> {
    let field = |key: &str| {
        config
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.trim())
    };
    let dir = Path::new(field("installDir")?);
    let executable = Path::new(field("appExecutable")?);
    let version = field("targetVersion")?;
    if version.is_empty()
        || !version.starts_with(|c: char| c.is_ascii_digit())
        || !version
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-+".contains(&c))
        || !dir.is_absolute()
        || executable != Path::new(".qoder-versions").join(version).join("Qoder.exe")
    {
        return None;
    }
    Some(dir.join(executable))
}

pub(crate) fn prepare_config(home: &NoEndingHome) -> CliResult<()> {
    let path = paths::resolve_home()
        .ok_or_else(|| CliError::new("missing_mcp_profile", "找不到 Qoder 用户配置目录"))?
        .join(".qoder/settings.json");
    mcp_config::update_servers(
        &path,
        ExternalHost::QoderWindows,
        home,
        &crate::cli::executable()?,
    )
}

pub(crate) fn owns_session(session: &Session) -> bool {
    paths::resolve_home()
        .is_some_and(|dir| Path::new(&session.source_path).starts_with(dir.join(".qoder/projects")))
}

fn open_image(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

fn signed_manifest_hash(directory: &Path, cn: bool) -> io::Result<String> {
    // Snapshot the small anchor so signature verification and metadata lookup
    // see the same bytes even when the installer's active directory changes.
    let anchor = directory.join("resources/fast-update/qoder-fast-update-trust.exe");
    let scratch = tempfile::tempdir()?;
    let snapshot = scratch.path().join("qoder-fast-update-trust.exe");
    fs::copy(anchor, &snapshot)?;
    let _lock = open_image(&snapshot)?;
    let mut path = [0; 260];
    let length = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if length == 0 || length >= path.len() {
        return Err(io::Error::other("无法定位 Windows 系统目录"));
    }
    let system = PathBuf::from(OsString::from_wide(&path[..length]));
    let windows = system.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let output = Command::new(system.join("WindowsPowerShell/v1.0/powershell.exe"))
        .env_clear()
        .env("SystemRoot", windows)
        .env("windir", windows)
        .env("NOENDING_QODER_TRUST_FILE", &snapshot)
        .env(
            "NOENDING_QODER_EDITION",
            if cn { "cn" } else { "international" },
        )
        .current_dir(system)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("qoder_manifest.ps1"),
        ])
        .output()?;
    let digest = String::from_utf8_lossy(&output.stdout);
    if !output.status.success()
        || digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(io::Error::other(
            "无法从 Qoder 发布者签名的更新程序读取清单摘要",
        ));
    }
    Ok(digest.into_owned())
}

#[derive(serde::Deserialize)]
struct UpdateManifest {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    files: Vec<ManifestFile>,
}

#[derive(serde::Deserialize)]
struct ManifestFile {
    path: String,
    sha256: String,
}

fn verified_images(
    directory: &Path,
    manifest: &[u8],
    signed_digest: &str,
    packed: [&str; 2],
) -> io::Result<Vec<File>> {
    if !format!("{:x}", Sha256::digest(manifest)).eq_ignore_ascii_case(signed_digest) {
        return Err(io::Error::other("Qoder 更新清单与发布者签名不符"));
    }
    let manifest: UpdateManifest = serde_json::from_slice(manifest)?;
    if manifest.schema_version != 1 {
        return Err(io::Error::other("无法识别 Qoder 更新清单格式"));
    }
    // The updater can move or split the worker between releases. Verify the
    // unpacked tree against its signed inventory instead of naming one script.
    let mut expected = HashMap::new();
    for file in &manifest.files {
        let path = Path::new(&file.path);
        if (packed.contains(&file.path.as_str()) || path.starts_with(UNPACKED))
            && expected.insert(path, &file.sha256).is_some()
        {
            return Err(io::Error::other("Qoder 签名清单包含重复路径"));
        }
    }
    let mut pending = packed.map(PathBuf::from).to_vec();
    if directory.join(UNPACKED).try_exists()? {
        pending.push(PathBuf::from(UNPACKED));
    }
    let mut images = Vec::new();
    while let Some(relative) = pending.pop() {
        let path = directory.join(&relative);
        let meta = match fs::symlink_metadata(&path) {
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && relative == Path::new("resources/app.asar")
                    && path.with_extension("asar.qoder-pending").try_exists()? =>
            {
                return Err(io::Error::other("Qoder 更新尚未完成，请完成更新后再授权"));
            }
            result => result?,
        };
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("Qoder 运行文件包含外部路径引用"));
        }
        if meta.is_dir() && relative.starts_with(UNPACKED) {
            for entry in fs::read_dir(path)? {
                pending.push(relative.join(entry?.file_name()));
            }
            continue;
        }
        let digest = expected.remove(relative.as_path()).ok_or_else(|| {
            io::Error::other(format!("Qoder 更新清单缺少 {}", relative.display()))
        })?;
        let mut image = open_image(&path)?;
        let mut hash = Sha256::new();
        io::copy(&mut image, &mut hash)?;
        if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(digest) {
            return Err(io::Error::other(format!(
                "Qoder 文件与签名清单不符：{}",
                relative.display()
            )));
        }
        images.push(image);
    }
    if !expected.is_empty() {
        return Err(io::Error::other("Qoder 安装缺少签名清单中的运行文件"));
    }
    Ok(images)
}

pub(crate) fn verify_installation(app: &Path) -> io::Result<Vec<File>> {
    let directory = app.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let cn = app
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("Qoder CN.exe"));
    let digest = signed_manifest_hash(directory, cn)?;
    let manifest =
        fs::read(directory.join("resources/fast-update/qoder-fast-update-manifest.json"))?;
    verified_images(
        directory,
        &manifest,
        &digest,
        if cn { CN_PACKED_FILES } else { PACKED_FILES },
    )
}

pub(crate) fn launch(app: &Path) -> io::Result<ProcessIdentity> {
    let directory = app.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let _images = verify_installation(app)?;
    let mut cmd = Command::new(app);
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("NOENDING_")
        {
            cmd.env_remove(name);
        }
    }
    let process = cmd
        .env_remove("NODE_OPTIONS")
        .env_remove("ELECTRON_RUN_AS_NODE")
        .env_remove("ELECTRON_NO_ASAR")
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    ProcessIdentity::for_pid(process.id()).ok_or_else(|| io::Error::other("Qoder 启动进程已退出"))
}

/// An externally started GUI has no launch ticket. Require the unique live
/// main process of the release selected by the launcher, with a sealed runtime.
pub(crate) fn registered_peer(registration: &[u8]) -> Option<ProcessIdentity> {
    let app = app_path()?;
    let instances = super::running_instances(std::slice::from_ref(&app)).ok()?;
    let [gui] = instances.as_slice() else {
        return None;
    };
    let peer = registered_gui(registration, gui)?;
    let _images = verify_installation(&app).ok()?;
    (super::trust::desktop_window(&peer) && super::process_image(peer.pid())? == app)
        .then_some(peer)
}

pub(crate) fn registered_gui(
    registration: &[u8],
    launched: &ProcessIdentity,
) -> Option<ProcessIdentity> {
    // The connector only signs registrations on the native GUI's stdio. Verify
    // its OS identity separately from the file IPC carrying the signed request.
    let (_pipe, pid) = pipe_owner(registration)?;
    let connector = Process::open(pid)?;
    if connector.image()? != crate::cli::executable().ok()?.canonicalize().ok()? {
        return None;
    }
    let gui = parent(pid)?;
    let process = Process::open(gui)?;
    let actual = ProcessIdentity::for_pid(gui)?;
    // An update can switch state.ini while the originally verified GUI is live.
    (actual == *launched && process.created <= connector.created).then_some(actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_uses_the_launchers_selected_version_directory() {
        let config = |active: &str, installed: &str| {
            format!("[launcher]\ninstallDir=C:\\Qoder\ntargetVersion={active}\nappExecutable=.qoder-versions\\{installed}\\Qoder.exe")
        };
        for version in ["1.2.3", "2.0.0-beta.4"] {
            assert_eq!(
                configured_path(&config(version, version)),
                Some(
                    Path::new(r"C:\Qoder\.qoder-versions")
                        .join(version)
                        .join("Qoder.exe")
                )
            );
        }
        assert!(configured_path(&config("2.0.0", "1.2.3")).is_none());
        assert!(configured_path(&config("1/../2", "1/../2")).is_none());
    }

    #[test]
    fn signed_manifest_binds_all_session_runtime_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = Vec::new();
        let worker = "resources/app.asar.unpacked/updated-sdk/session.js";
        for name in PACKED_FILES.into_iter().chain([worker]) {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, name).unwrap();
            files.push(
                serde_json::json!({"path":name,"sha256":format!("{:x}",Sha256::digest(name))}),
            );
        }
        let manifest =
            serde_json::to_vec(&serde_json::json!({"schemaVersion":1,"files":files})).unwrap();
        let digest = format!("{:x}", Sha256::digest(&manifest));
        assert_eq!(
            verified_images(dir.path(), &manifest, &digest, PACKED_FILES)
                .unwrap()
                .len(),
            3
        );
        assert!(verified_images(dir.path(), &manifest, "other manifest", PACKED_FILES).is_err());
        let asar = dir.path().join("resources/app.asar");
        let staged = asar.with_extension("asar.qoder-pending");
        fs::rename(&asar, &staged).unwrap();
        assert!(
            verified_images(dir.path(), &manifest, &digest, PACKED_FILES)
                .unwrap_err()
                .to_string()
                .contains("更新尚未完成")
        );
        fs::rename(staged, asar).unwrap();
        fs::write(dir.path().join(worker), "changed worker").unwrap();
        assert!(verified_images(dir.path(), &manifest, &digest, PACKED_FILES).is_err());
    }

    #[test]
    #[ignore = "requires a Qoder CN runtime extracted under NE_TEST_RELEASES"]
    fn qoder_cn_checks_its_own_signed_manifest_and_rejects_cross_edition() {
        let dir =
            PathBuf::from(std::env::var_os("NE_TEST_RELEASES").unwrap()).join("fixtures/qoder-cn");
        assert!(signed_manifest_hash(&dir, false).is_err());
        let files = verify_installation(&dir.join("Qoder CN.exe")).unwrap();
        assert!(files.len() > 2);
    }

    #[test]
    #[ignore = "requires an installed Qoder release in NOENDING_TEST_QODER_DIR"]
    fn verifies_installed_qoder_update() {
        let dir = PathBuf::from(std::env::var_os("NOENDING_TEST_QODER_DIR").unwrap());
        let digest = signed_manifest_hash(&dir, false).unwrap();
        let manifest =
            fs::read(dir.join("resources/fast-update/qoder-fast-update-manifest.json")).unwrap();
        verified_images(&dir, &manifest, &digest, PACKED_FILES).unwrap();
    }
}
