//! The transport belongs to one Home and one wire revision. A desktop update
//! (including swapping debug/release) must not invalidate an open MCP process.
use super::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

// Bump when the MCP catalog, wire format, or connector security policy changes.
// Never use a build timestamp here: compatible builds share the same signed file.
const REVISION: u32 = 3; // Forward per-call CLI evidence to the desktop.

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    revision: u32,
    hash: CodeHash,
}

pub(super) struct Connector {
    pub executable: PathBuf,
    pub hash: CodeHash,
    revision: u32,
    legacy_gui: Option<(PathBuf, CodeHash)>,
}

pub(super) fn directory(home: &NoEndingHome) -> PathBuf {
    home.data_dir.join("desktop-connector")
}

impl Connector {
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
        (path == self.executable && hash == self.hash && (!cli || self.revision == REVISION))
            || (!cli
                && self
                    .legacy_gui
                    .as_ref()
                    .is_some_and(|(p, h)| path == p && hash == *h))
    }
}

fn read(dir: PathBuf) -> Option<Connector> {
    let executable = dir.join("ne");
    let manifest = dir.join("manifest.json");
    for (path, folder) in [(&dir, true), (&manifest, false), (&executable, false)] {
        let m = fs::symlink_metadata(path).ok()?;
        if m.uid() != unsafe { libc::geteuid() }
            || m.mode() & 0o022 != 0
            || (if folder {
                !m.is_dir()
            } else {
                !m.is_file() || m.nlink() != 1
            })
        {
            return None;
        }
    }
    let saved: Manifest = serde_json::from_slice(&fs::read(manifest).ok()?).ok()?;
    if !matches!(saved.revision, 2 | REVISION) || hardened_file(&executable) != Some(saved.hash) {
        return None;
    }
    Some(Connector {
        executable: executable.canonicalize().ok()?,
        hash: saved.hash,
        revision: saved.revision,
        legacy_gui: None,
    })
}

// v2 is wire compatible for desktops only. Never replace its executable while
// a long-lived GUI may have that inode open. Only CLI-capable hosts need v3.
pub(super) fn installed(home: &NoEndingHome, host: ExternalHost) -> Option<Connector> {
    let base = read(directory(home))?;
    if base.revision == 2 && matches!(host, ExternalHost::Codex | ExternalHost::Antigravity) {
        if let Some(mut current) =
            read(directory(home).join("v3")).filter(|c| c.revision == REVISION)
        {
            current.legacy_gui = Some((base.executable, base.hash));
            return Some(current);
        }
    }
    Some(base)
}

pub(super) fn install(
    home: &NoEndingHome,
    host: ExternalHost,
    cli_enabled: bool,
) -> CliResult<Connector> {
    let mut dir = directory(home);
    if let Some(current) = installed(home, host) {
        if current.revision == REVISION || !cli_enabled {
            return Ok(current);
        }
        dir.push("v3");
    }
    if dir.is_symlink() {
        return Err(config_conflict());
    }
    cli::transport::private_dir(&dir)?;
    let staged = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(&dir)?;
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
    fs::rename(copy, dir.join("ne"))?;
    trusted_launch::write_private_atomic(
        &dir.join("manifest.json"),
        &serde_json::to_string(&Manifest {
            revision: REVISION,
            hash,
        })?,
    )?;
    installed(home, host)
        .filter(|c| c.revision == REVISION)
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

#[test]
fn gui_upgrade_pins_both_pairs_but_only_current_can_forward_cli_evidence() {
    let legacy = PathBuf::from("/test/data/desktop-connector/ne");
    let current = PathBuf::from("/test/data/desktop-connector/v3/ne");
    let old = Connector {
        executable: legacy.clone(),
        hash: [2; 20],
        revision: 2,
        legacy_gui: None,
    };
    assert!(old.accepts(&legacy, [2; 20], false));
    assert!(!old.accepts(&legacy, [2; 20], true));
    let upgraded = Connector {
        executable: current.clone(),
        hash: [3; 20],
        revision: REVISION,
        legacy_gui: Some((legacy.clone(), [2; 20])),
    };
    assert!(upgraded.accepts(&legacy, [2; 20], false));
    assert!(!upgraded.accepts(&legacy, [2; 20], true));
    for cli in [false, true] {
        assert!(upgraded.accepts(&current, [3; 20], cli));
        assert!(!upgraded.accepts(&current, [2; 20], cli));
        assert!(!upgraded.accepts(&legacy, [3; 20], cli));
        assert!(!upgraded.accepts(Path::new("/other/ne"), [3; 20], cli));
    }
}
