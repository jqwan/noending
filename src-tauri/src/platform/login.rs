//! Per-user login item. Register the application itself, without a shell,
//! credentials, a temporary Home override, or a dependency on the dev server.
use crate::error::{other, Result};

pub(crate) const ARG: &str = "--background";
#[cfg(target_os = "macos")]
pub(crate) use platform::item_path;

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
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::*,
        },
    };

    const KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const NAME: *const u16 = w!("NoEndingBackground");

    pub(super) fn enabled() -> Result<bool> {
        // SAFETY: Both names are NUL-terminated statics. A size query has no output buffer.
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                RRF_RT_REG_SZ,
                null_mut(),
                null_mut(),
                &mut 0u32,
            )
        };
        match code {
            ERROR_FILE_NOT_FOUND => Ok(false),
            ERROR_SUCCESS => Ok(true),
            _ => Err(std::io::Error::from_raw_os_error(code as i32).into()),
        }
    }

    pub(super) fn set(enabled: bool) -> Result<()> {
        let code = if enabled {
            let path = std::env::current_exe()?;
            let exe = path
                .to_str()
                .ok_or_else(|| other("应用路径无法写入登录项"))?;
            let command: Vec<u16> = format!("\"{exe}\" {ARG}\0").encode_utf16().collect();
            if command.len() > 260 {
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
            // SAFETY: Only this application's named value is removed.
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME) }
        };
        if code != ERROR_SUCCESS && (enabled || code != ERROR_FILE_NOT_FOUND) {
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
