//! A separate process group still belongs to the MCP host's macOS application
//! coalition. LaunchServices gives the desktop, WebKit and PTYs a new owner.
use crate::{
    error::{other, Result},
    platform::login,
};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process::{Command, Stdio},
};

pub(crate) const LAUNCHED: &str = "--via-launch-services";

// Only open the bundle if its declared executable is the same program the
// caller selected. Never resolve a different installation by name or bundle ID.
fn bundle(exe: &Path) -> Result<Option<&Path>> {
    if !exe.ends_with("Contents/MacOS/noending") {
        return Ok(None);
    }
    let Some(app) = exe
        .ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|s| s == "app"))
    else {
        return Ok(None);
    };
    let info = plist::Value::from_file(app.join("Contents/Info.plist")).map_err(other)?;
    if info
        .as_dictionary()
        .and_then(|d| d.get("CFBundleExecutable"))
        .and_then(plist::Value::as_string)
        != Some("noending")
    {
        return Err(other("应用包中的后台程序与当前程序不一致，已取消启动。"));
    }
    Ok(Some(app))
}

// Cargo and the development watcher run an unbundled binary. A private,
// temporary application descriptor points LaunchServices at the original
// executable, preserving its path, signature and sibling CLI. No login job.
fn development_bundle(exe: &Path) -> Result<tempfile::TempDir> {
    let app = tempfile::Builder::new()
        .prefix("NoEnding-")
        .suffix(".app")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let contents = app.path().join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    symlink(exe, contents.join("MacOS/noending"))?;
    let mut info = plist::Dictionary::new();
    info.insert("CFBundleExecutable".into(), "noending".into());
    info.insert("CFBundlePackageType".into(), "APPL".into());
    plist::Value::Dictionary(info)
        .to_file_xml(contents.join("Info.plist"))
        .map_err(other)?;
    Ok(app)
}

pub(super) fn launch_background() -> Result<()> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let temporary;
    let app = match bundle(&exe)? {
        Some(path) => path,
        None => {
            temporary = development_bundle(&exe)?;
            temporary.path()
        }
    };
    // open forwards the environment, including the exact Home selected by ne.
    // -n prevents another Home's running desktop from consuming this request.
    let status = Command::new("/usr/bin/open")
        .args(["-g", "-n", "-a"])
        .arg(app)
        .args(["--args", login::ARG, LAUNCHED])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(other(format!(
            "macOS 未能独立启动 NoEnding 后台（{status}）"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_uses_the_selected_build_and_rejects_a_redirected_bundle() {
        let root = tempfile::tempdir().unwrap();
        let dev = root.path().join("working copy").join("debug/noending");
        fs::create_dir_all(dev.parent().unwrap()).unwrap();
        fs::write(&dev, "development").unwrap();
        assert!(bundle(&dev).unwrap().is_none());
        let app = development_bundle(&dev).unwrap();
        assert_eq!(
            fs::metadata(app.path()).unwrap().permissions().mode() & 0o077,
            0
        );
        let exe = app.path().join("Contents/MacOS/noending");
        assert_eq!(bundle(&exe).unwrap(), Some(app.path()));
        assert_eq!(exe.canonicalize().unwrap(), dev.canonicalize().unwrap());
        let mut invalid = plist::Dictionary::new();
        invalid.insert("CFBundleExecutable".into(), "other".into());
        plist::Value::Dictionary(invalid)
            .to_file_xml(app.path().join("Contents/Info.plist"))
            .unwrap();
        assert!(bundle(&exe).is_err());
        drop(app);
        assert!(!exe.exists());
        assert!(dev.is_file());
    }
}
