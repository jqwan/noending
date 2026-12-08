//! Launch the native Codex desktop app with a one-time environment value.
//! Only the official signed bundle receives the value. Launch Services may
//! activate a running instance, in which case its environment is unchanged.
use crate::error::{other, Result};
use block2::RcBlock;
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSString, NSURL};
use std::{
    ffi::CStr,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{Command, Stdio},
    sync::Mutex,
};
use tokio::sync::{oneshot, MutexGuard};

const BUNDLE_ID: &str = "com.openai.codex";
const REQUIREMENT: &str =
    "anchor apple generic and identifier \"com.openai.codex\" and certificate leaf[subject.OU] = \"2DC432GLL2\"";

pub(crate) fn begin_open() -> Result<MutexGuard<'static, ()>> {
    static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    OPENING
        .try_lock()
        .map_err(|_| other("ChatGPT 正在打开，请等待这次打开完成"))
}

fn is_running() -> bool {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(BUNDLE_ID))
        .iter()
        .any(|app| !app.isTerminated())
}

pub(crate) fn open(
    uri: &str,
    issue_if_cold: Option<impl FnOnce() -> Result<Option<String>>>,
) -> Result<(Option<String>, oneshot::Receiver<Result<()>>)> {
    let workspace = NSWorkspace::sharedWorkspace();
    let destination = NSURL::URLWithString(&NSString::from_str(uri))
        .ok_or_else(|| other("Codex 会话地址无效"))?;
    let application = workspace
        .URLForApplicationToOpenURL(&destination)
        .ok_or_else(|| other("找不到 Codex 桌面应用"))?;
    let mut key = None;
    if let Some(issue) = issue_if_cold.filter(|_| !is_running()) {
        verify_signature(&application)?;
        // The app may have been started outside NoEnding during verification.
        if !is_running() {
            key = issue()?;
        }
    }

    let configuration = NSWorkspaceOpenConfiguration::configuration();
    configuration.setCreatesNewApplicationInstance(false);
    if let Some(key) = &key {
        let key_name = NSString::from_str(crate::external_session::trusted_launch::LAUNCH_KEY_ENV);
        let launch_key = NSString::from_str(key);
        let environment = match std::env::var("CODEX_HOME")
            .ok()
            .filter(|home| !home.is_empty())
        {
            Some(home) => NSDictionary::from_slices(
                &[&*key_name, &*NSString::from_str("CODEX_HOME")],
                &[&*launch_key, &*NSString::from_str(&home)],
            ),
            None => NSDictionary::from_slices(&[&*key_name], &[&*launch_key]),
        };
        configuration.setEnvironment(&environment);
    }

    let (completed, result) = oneshot::channel();
    let completed = Mutex::new(Some(completed));
    let callback = RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
        let result = match unsafe { error.as_ref() } {
            Some(error) => Err(other(error.localizedDescription().to_string())),
            None if !app.is_null() => Ok(()),
            None => Err(other("macOS 未能打开 ChatGPT")),
        };
        if let Some(completed) = completed.lock().unwrap().take() {
            let _ = completed.send(result);
        }
    });
    workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
        &NSArray::from_slice(&[&*destination]),
        &application,
        &configuration,
        Some(&callback),
    );
    Ok((key, result))
}

fn verify_signature(application: &NSURL) -> Result<()> {
    let path = unsafe { CStr::from_ptr(application.fileSystemRepresentation().as_ptr()) };
    let path = Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()));
    let signed = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "-R"])
        .arg(format!("={REQUIREMENT}"))
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !signed.success() {
        return Err(other("不能确认 Codex 桌面应用的签名"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_concurrent_desktop_opens_until_the_system_reports_a_result() {
        for result in [Ok(()), Err(other("fixture: launch failed"))] {
            let (complete_open, opened) = oneshot::channel();
            let (started, opening) = oneshot::channel();
            let successful = result.is_ok();
            let first = tokio::spawn(async move {
                let _guard = begin_open().unwrap();
                started.send(()).unwrap();
                opened.await.unwrap()
            });
            opening.await.unwrap();
            assert!(begin_open().is_err());
            complete_open.send(result).unwrap();
            assert_eq!(first.await.unwrap().is_ok(), successful);
            assert!(begin_open().is_ok());
        }
    }
}
