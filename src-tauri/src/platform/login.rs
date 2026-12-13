//! Per-user login item. Register the application itself, without a shell,
//! credentials, a temporary Home override, or a dependency on the dev server.
use crate::error::{other, Result};

pub(crate) const ARG: &str = "--background";
#[cfg(target_os = "macos")]
pub(crate) use platform::item_path;

/// AppKit may otherwise stop startup at the "reopen windows"
/// alert left by a previous crash. NoEnding owns its own window lifecycle.
/// Registration defaults are process-local and never change user settings.
#[cfg(target_os = "macos")]
pub(crate) fn ignore_saved_windows() {
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSDictionary, NSString, NSUserDefaults};

    let key = NSString::from_str("ApplePersistenceIgnoreState");
    let value = NSString::from_str("YES");
    let options = NSDictionary::<NSString, AnyObject>::from_slices(&[&*key], &[&*value]);
    // All keys and values are immutable strings, valid property list objects.
    unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&options) };
}

pub(crate) fn available() -> bool {
    cfg!(any(target_os = "macos", windows))
        && !cfg!(debug_assertions)
        && crate::workspace::home::resolve_explicit_override().is_none()
}

pub(crate) fn enabled() -> Result<bool> {
    platform::enabled()
}

pub(crate) fn set(enabled: bool) -> Result<()> {
    if !available() {
        return Err(other("请在使用常规数据目录的正式版中设置登录启动"));
    }
    platform::set(enabled)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    const LABEL: &str = "app.noending.desktop.background";

    pub(crate) fn item_path(home: &Path) -> PathBuf {
        home.join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"))
    }

    fn path() -> Result<PathBuf> {
        super::super::paths::resolve_home()
            .map(|home| item_path(&home))
            .ok_or_else(|| other("找不到用户目录"))
    }

    pub(super) fn enabled() -> Result<bool> {
        path()?.try_exists().map_err(Into::into)
    }

    pub(super) fn set(enabled: bool) -> Result<()> {
        write_item(&path()?, &std::env::current_exe()?, enabled)
    }

    fn write_item(path: &Path, executable: &Path, enabled: bool) -> Result<()> {
        if !enabled {
            return match fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            };
        }
        let dir = path.parent().ok_or_else(|| other("无法确定登录项位置"))?;
        fs::create_dir_all(dir)?;
        let mut properties = plist::Dictionary::new();
        properties.insert("Label".into(), LABEL.into());
        properties.insert("RunAtLoad".into(), true.into());
        properties.insert("LimitLoadToSessionType".into(), "Aqua".into());
        let exe = executable
            .to_str()
            .ok_or_else(|| other("应用路径无法写入登录项"))?;
        properties.insert(
            "ProgramArguments".into(),
            plist::Value::Array(vec![exe.into(), ARG.into()]),
        );
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        plist::Value::Dictionary(properties)
            .to_writer_xml(&mut file)
            .map_err(other)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn login_job_uses_the_exact_path_once_and_does_not_restart_after_quit() {
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("LaunchAgents/test.plist");
        let executable = temp
            .path()
            .join("NoEnding & Test.app/Contents/MacOS/noending");
        write_item(&dest, &executable, true).unwrap();
        write_item(&dest, &executable, true).unwrap();
        let data = plist::Value::from_file(&dest)
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            data["ProgramArguments"].as_array().unwrap(),
            &vec![
                plist::Value::from(executable.to_str().unwrap()),
                plist::Value::from("--background")
            ]
        );
        assert_eq!(data["RunAtLoad"].as_boolean(), Some(true));
        assert!(!data.contains_key("KeepAlive"));
        write_item(&dest, &executable, false).unwrap();
        write_item(&dest, &executable, false).unwrap();
        assert!(!dest.exists());
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::{
        core::w,
        Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS},
            System::Registry::*,
        },
    };

    const KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const NAME: *const u16 = w!("NoEndingBackground");

    const MAX_COMMAND: usize = 260;

    fn command(path: &std::path::Path) -> Result<Vec<u16>> {
        let exe = path
            .to_str()
            .ok_or_else(|| other("应用路径无法写入登录项"))?;
        Ok(format!("\"{exe}\" {ARG}\0").encode_utf16().collect())
    }

    fn matches(value: &[u16], bytes: u32, path: &std::path::Path) -> Result<bool> {
        let expected = command(path)?;
        Ok(bytes as usize == expected.len() * 2 && value.starts_with(&expected))
    }

    #[test]
    fn login_requires_this_executable_and_only_the_background_flag() {
        let exe = std::path::Path::new(r"C:\测试 目录\NoEnding.exe");
        let check = |line: &str| {
            let value: Vec<_> = line.encode_utf16().chain([0]).collect();
            matches(&value, (value.len() * 2) as u32, exe).unwrap()
        };
        assert!(check(r#""C:\测试 目录\NoEnding.exe" --background"#));
        assert!(!check(r#""D:\测试 目录\NoEnding.exe" --background"#));
        assert!(!check(r#""C:\测试 目录\NoEnding.exe""#));
        assert!(!check(
            r#""C:\测试 目录\NoEnding.exe" --background --extra"#
        ));
    }

    pub(super) fn enabled() -> Result<bool> {
        let mut value = [0u16; MAX_COMMAND];
        let mut bytes = std::mem::size_of_val(&value) as u32;
        // SAFETY: Both names are NUL-terminated and bytes is the buffer capacity in bytes.
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                RRF_RT_REG_SZ,
                null_mut(),
                value.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        match code {
            ERROR_FILE_NOT_FOUND | ERROR_MORE_DATA => Ok(false),
            ERROR_SUCCESS => matches(&value, bytes, &std::env::current_exe()?),
            _ => Err(std::io::Error::from_raw_os_error(code as i32).into()),
        }
    }

    pub(super) fn set(enable: bool) -> Result<()> {
        let code = if enable {
            let command = command(&std::env::current_exe()?)?;
            if command.len() > MAX_COMMAND {
                return Err(other("应用路径过长，无法设置登录启动"));
            }
            // SAFETY: REG_SZ size is in bytes, including the terminating NUL.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    KEY,
                    NAME,
                    REG_SZ,
                    command.as_ptr().cast(),
                    (command.len() * 2) as u32,
                )
            }
        } else {
            if !enabled()? {
                return Ok(());
            }
            // SAFETY: Only this application's named value is removed.
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME) }
        };
        if code != ERROR_SUCCESS && (enable || code != ERROR_FILE_NOT_FOUND) {
            return Err(std::io::Error::from_raw_os_error(code as i32).into());
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::*;
    pub(super) fn enabled() -> Result<bool> {
        Ok(false)
    }
    pub(super) fn set(_: bool) -> Result<()> {
        Err(other("此平台不支持登录启动"))
    }
}
