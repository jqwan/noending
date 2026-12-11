//! Launch a trusted native desktop app with a one-time environment value.
//! Only the official signed bundle receives the value. Launch Services may
//! activate a running instance, in which case its environment is unchanged.
use crate::{
    error::{other, Result},
    external_session::ExternalHost,
    workspace::home::NoEndingHome,
};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSString, NSURL};
use std::{
    ffi::CStr,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{Command, Stdio},
    sync::Mutex,
    time::Duration,
};
use tokio::sync::oneshot;

impl ExternalHost {
    fn bundle_id(self) -> &'static str {
        match self {
            Self::Codex => "com.openai.codex",
            Self::Dsh => "com.deepseek.dsh",
            Self::ZCode => "dev.zcode.app",
            Self::QoderCn => "com.qodercn.app",
            Self::Antigravity => "com.google.antigravity",
            Self::WorkBuddy => "com.tencent.workbuddy.mac",
        }
    }

    pub(crate) fn prepare_mailbox_config(self, home: &NoEndingHome) -> Result<()> {
        match self {
            Self::Codex => crate::external_session::trusted_launch::prepare_codex_config(home),
            Self::Dsh => crate::external_session::dsh_desktop::prepare_config(),
            _ => return Err(other("此应用使用原生桌面启动核验")),
        }
        .map_err(|error| other(error.message))
    }

    fn signing_team(self) -> &'static str {
        match self {
            Self::Codex => "2DC432GLL2",
            Self::Dsh => "NAN929V4UM",
            Self::ZCode => "8A5X4JJ39T",
            Self::QoderCn => "9DFNGU9AK5",
            Self::Antigravity => "EQHXZ8M8AV",
            Self::WorkBuddy => "FN2V63AD2J",
        }
    }

    fn launch_environment(
        self,
        home: &NoEndingHome,
    ) -> Result<(&'static str, Vec<(&'static str, String)>)> {
        let mut variables = Vec::new();
        let key = match self {
            Self::Codex => {
                if let Ok(path) = std::env::var("CODEX_HOME") {
                    if !path.is_empty() {
                        variables.push(("CODEX_HOME", path));
                    }
                }
                crate::external_session::trusted_launch::LAUNCH_KEY_ENV
            }
            Self::Dsh => {
                let dsh_home = crate::external_session::dsh_desktop::runtime_home()
                    .map_err(|error| other(error.message))?;
                variables.push(("DSH_HOME", dsh_home.to_string_lossy().into_owned()));
                variables.push((
                    "DSH_NOENDING_EXECUTABLE",
                    crate::cli::executable()?.to_string_lossy().into_owned(),
                ));
                variables.push(("DSH_NOENDING_HOME", home.root_str()));
                "DSH_NOENDING_LAUNCH_KEY"
            }
            _ => return Err(other("此应用使用原生桌面启动核验")),
        };
        Ok((key, variables))
    }
}

fn is_running(host: ExternalHost) -> bool {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        host.bundle_id(),
    ))
    .iter()
    .any(|app| !app.isTerminated())
}

fn sole_running_application(host: ExternalHost) -> Option<Retained<NSRunningApplication>> {
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        host.bundle_id(),
    ));
    let mut running = apps.iter().filter(|app| !app.isTerminated());
    let application = running.next()?;
    running.next().is_none().then_some(application)
}

pub(crate) fn restart_candidate(
    host: ExternalHost,
    uri: &str,
) -> Result<Option<Retained<NSRunningApplication>>> {
    let Some(running) = sole_running_application(host) else {
        return Ok(None);
    };
    let destination =
        NSURL::URLWithString(&NSString::from_str(uri)).ok_or_else(|| other("桌面会话地址无效"))?;
    let application = application_for(host, &destination)?;
    if running.bundleURL().as_ref() == Some(&application)
        && verify_signature(host, &application).is_ok()
        && !running.isTerminated()
    {
        return Ok(Some(running));
    }
    Ok(None)
}

/// Only quit the exact instance presented in the confirmation. If it has
/// since exited or another instance appeared, leave the current apps alone.
pub(crate) async fn quit_if_current(
    host: ExternalHost,
    expected: &NSRunningApplication,
) -> Result<()> {
    let Some(current) = sole_running_application(host) else {
        return Ok(());
    };
    if expected.isTerminated() || expected != &*current {
        return Ok(());
    }
    if !expected.terminate() && !expected.isTerminated() {
        return Err(other(format!(
            "无法退出 {}，请检查它是否正在等待你的确认",
            host.app_name()
        )));
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        while !expected.isTerminated() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| {
        other(format!(
            "{} 尚未退出。请检查应用窗口后重试",
            host.app_name()
        ))
    })
}

fn application_for(host: ExternalHost, destination: &NSURL) -> Result<Retained<NSURL>> {
    NSWorkspace::sharedWorkspace()
        .URLForApplicationToOpenURL(destination)
        .ok_or_else(|| other(format!("找不到 {} 桌面应用", host.app_name())))
}

pub(crate) fn open(
    host: ExternalHost,
    uri: &str,
    home: &NoEndingHome,
    issue_if_cold: Option<impl FnOnce() -> Result<Option<String>>>,
) -> Result<(Option<String>, oneshot::Receiver<Result<i32>>)> {
    let workspace = NSWorkspace::sharedWorkspace();
    let destination =
        NSURL::URLWithString(&NSString::from_str(uri)).ok_or_else(|| other("桌面会话地址无效"))?;
    let application = application_for(host, &destination)?;
    let configuration = NSWorkspaceOpenConfiguration::configuration();
    configuration.setCreatesNewApplicationInstance(false);
    let mut key = None;
    if let Some(issue) = issue_if_cold.filter(|_| !is_running(host)) {
        verify_signature(host, &application)?;
        // The app may have been started outside NoEnding during verification.
        if !is_running(host) {
            let (key_name, mut environment) = host.launch_environment(home)?;
            host.prepare_mailbox_config(home)?;
            key = issue()?;
            if let Some(key) = &key {
                environment.push((key_name, key.clone()));
                let (names, values): (Vec<_>, Vec<_>) = environment
                    .iter()
                    .map(|(name, value)| (NSString::from_str(name), NSString::from_str(value)))
                    .unzip();
                configuration.setEnvironment(&NSDictionary::from_slices(
                    &names.iter().map(|name| &**name).collect::<Vec<_>>(),
                    &values.iter().map(|value| &**value).collect::<Vec<_>>(),
                ));
            }
        }
    }

    let (completed, result) = oneshot::channel();
    let completed = Mutex::new(Some(completed));
    let callback = RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
        let result = match (unsafe { error.as_ref() }, unsafe { app.as_ref() }) {
            (Some(error), _) => Err(other(error.localizedDescription().to_string())),
            (None, Some(app)) => Ok(app.processIdentifier()),
            (None, None) => Err(other(format!("macOS 未能打开 {}", host.app_name()))),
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

fn application_path(application: &NSURL) -> &Path {
    let path = unsafe { CStr::from_ptr(application.fileSystemRepresentation().as_ptr()) };
    Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()))
}

fn verify_signature(host: ExternalHost, application: &NSURL) -> Result<()> {
    let path = application_path(application);
    let requirement = format!(
        "=anchor apple generic and identifier \"{}\" and certificate leaf[subject.OU] = \"{}\"",
        host.bundle_id(),
        host.signing_team()
    );
    let signed = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "-R"])
        .arg(requirement)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !signed.success() {
        return Err(other(format!(
            "不能确认 {} 桌面应用的签名",
            host.app_name()
        )));
    }
    Ok(())
}
