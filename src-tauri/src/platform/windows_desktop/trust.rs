//! Windows MCP peer evidence. Inspect only the process bound to this
//! request and the selected conversation, never unrelated transcripts.
use super::*;
use crate::external_session::ExternalHost;
use std::{os::windows::process::CommandExt, process::Command};
use windows_sys::Win32::{
    Foundation::ERROR_SHARING_VIOLATION,
    Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_SHARE_READ, FILE_SHARE_WRITE,
    },
    System::{
        RestartManager::*, SystemInformation::GetSystemDirectoryW, Threading::CREATE_NO_WINDOW,
    },
};

pub(crate) fn pinned(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

pub(super) fn system() -> io::Result<PathBuf> {
    let mut buf = [0; 260];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..n])))
}

// Resolve the system shell independently of user PATH and modules. The
// pinned image cannot be replaced between verification and the identity check.
pub(crate) fn publisher(path: &Path) -> io::Result<String> {
    let _image = pinned(path)?;
    let sys = system()?;
    let root = sys.parent().ok_or(io::ErrorKind::NotFound)?;
    let out = Command::new(sys.join("WindowsPowerShell/v1.0/powershell.exe"))
        .env_clear()
        .env("SystemRoot", root)
        .env("windir", root)
        .env(
            "NE_IMAGE",
            crate::platform::paths::normalize_external_path(path),
        )
        .current_dir(&sys)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
$ErrorActionPreference='Stop'
$env:PSModulePath=Join-Path $PSHOME 'Modules'
$s=Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $env:NE_IMAGE
if ($s.Status -ne 'Valid' -or $s.SignatureType -ne 'Authenticode') { exit 1 }
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
[Console]::Write($s.SignerCertificate.GetNameInfo('SimpleName',$false))
"#,
        ])
        .output()?;
    if !out.status.success() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    String::from_utf8(out.stdout).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub(crate) fn cli_image(host: ExternalHost, path: &Path) -> bool {
    let (name, expected) = match host {
        ExternalHost::Codex => ("codex.exe", "OpenAI OpCo, LLC"),
        ExternalHost::Antigravity => ("agy.exe", "Google LLC"),
        _ => return false,
    };
    path.file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
        && !app_paths()
            .iter()
            .any(|p| p.parent().is_some_and(|root| path.starts_with(root)))
        && publisher(path).is_ok_and(|p| p == expected)
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub connector: ProcessIdentity,
    pub worker: ProcessIdentity,
    pub image: PathBuf,
}

// A signed Electron executable can also be a standalone Node runtime.
// Only accept the main process of a GUI instance, including a minimized one.
// No window titles, messages or application data are read.
pub(super) fn desktop_window(gui: &ProcessIdentity) -> bool {
    type Window = *mut std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            callback: unsafe extern "system" fn(Window, isize) -> i32,
            param: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: Window, pid: *mut u32) -> u32;
        fn GetClassNameW(hwnd: Window, class: *mut u16, size: i32) -> i32;
    }
    struct Search {
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn check(hwnd: Window, param: isize) -> i32 {
        // SAFETY: EnumWindows calls synchronously on the calling thread.
        let search = unsafe { &mut *(param as *mut Search) };
        let mut pid = 0;
        if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } != 0 && pid == search.pid {
            let mut buf = [0u16; 128];
            let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if n > 0
                && buf[..n as usize]
                    .starts_with(&"Chrome_WidgetWin_".encode_utf16().collect::<Vec<_>>())
            {
                search.found = true;
                return 0;
            }
        }
        1
    }
    let mut search = Search {
        pid: gui.pid(),
        found: false,
    };
    unsafe { EnumWindows(check, (&mut search as *mut Search) as isize) };
    search.found && gui.is_live()
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Desktop {
    pub app: PathBuf,
    pub zcode_runtime: Option<ProcessIdentity>,
}

fn runtime_parent(host: ExternalHost, app: &Path, image: &Path, depth: usize) -> bool {
    host == ExternalHost::ZCode
        && depth == 1
        && app
            .parent()
            .is_some_and(|dir| image == dir.join(super::release::ZCODE_RUNTIME))
}

impl Link {
    fn inspect(pid: u32) -> Option<Self> {
        let connector = ProcessIdentity::for_pid(pid)?;
        let child = Process::open(pid)?;
        super::connector::verified_revision(&child.image()?, &connector)?;
        let id = parent(pid)?;
        let worker = ProcessIdentity::for_pid(id)?;
        let parent = Process::open(id)?;
        if parent.created > child.created || !connector.is_live() || !worker.is_live() {
            return None;
        }
        Some(Self {
            connector,
            worker,
            image: parent.image()?,
        })
    }

    pub fn local() -> Option<Self> {
        let link = Self::inspect(std::process::id())?;
        (parent_owns_stdio(link.image.file_name()?.to_str()?) && link.live()).then_some(link)
    }

    pub fn attest(bytes: &[u8]) -> Option<(File, Self)> {
        let (pipe, pid) = pipe_owner(bytes)?;
        Some((pipe, Self::inspect(pid)?))
    }

    /// Windows Electron uses the same executable for the main process and
    /// its helpers. Reject extra parents, a different install and PID reuse.
    pub fn desktop(&self, host: ExternalHost) -> Option<Desktop> {
        let app = super::release::release(host)?.gui(&self.image)?;
        let mut instances = running_instances(std::slice::from_ref(&app)).ok()?;
        if host == ExternalHost::ZCode {
            // Workers launched through the runtime also look like process roots.
            instances.retain(desktop_window);
        }
        let [gui] = instances.as_slice() else {
            return None;
        };
        let mut child = self.worker.pid();
        if host == ExternalHost::Antigravity {
            let pid = parent(child)?;
            if Process::open(pid)?.created > Process::open(child)?.created {
                return None;
            }
            child = pid;
        }
        let mut zcode_runtime = None;
        for depth in 0..=4 {
            let current = Process::open(child)?;
            let image = current.image()?;
            if image != app {
                if !runtime_parent(host, &app, &image, depth) {
                    return None;
                }
                zcode_runtime = Some(ProcessIdentity::for_pid(child)?);
            } else if gui.pid() == child {
                return (self.live()
                    && desktop_window(gui)
                    && zcode_runtime.as_ref().is_none_or(ProcessIdentity::is_live))
                .then_some(Desktop { app, zcode_runtime });
            }
            let pid = parent(child)?;
            if Process::open(pid)?.created > current.created {
                return None;
            }
            child = pid;
        }
        None
    }

    pub fn live(&self) -> bool {
        self.worker.is_live() && self.connector.is_live()
    }
}

// Restart Manager reports processes that hold the file. Require a write
// sharing conflict too, and reject competing owners instead of guessing
// which process is writing. No shutdown or restart operation is used.
pub(crate) fn live_record(path: &Path, worker: &ProcessIdentity) -> Option<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)
        .ok()?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.nNumberOfLinks != 1
        || !file.metadata().ok()?.is_file()
        || OpenOptions::new()
            .read(true)
            .share_mode(
                FILE_SHARE_READ | windows_sys::Win32::Storage::FileSystem::FILE_SHARE_DELETE,
            )
            .open(path)
            .err()?
            .raw_os_error()
            != Some(ERROR_SHARING_VIOLATION as i32)
    {
        return None;
    }
    let plain = crate::platform::paths::normalize_external_path(path);
    if plain.canonicalize().ok()? != path {
        return None;
    }
    let name: Vec<u16> = plain.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut session = 0;
    let mut key = [0; CCH_RM_SESSION_KEY as usize + 1];
    let mut owners: [RM_PROCESS_INFO; 8] = unsafe { std::mem::zeroed() };
    let (mut needed, mut count, mut reason) = (0, owners.len() as u32, 0);
    let ok = unsafe {
        if RmStartSession(&mut session, 0, key.as_mut_ptr()) != 0 {
            return None;
        }
        let ok = RmRegisterResources(session, 1, &name.as_ptr(), 0, null(), 0, null()) == 0
            && RmGetList(
                session,
                &mut needed,
                &mut count,
                owners.as_mut_ptr(),
                &mut reason,
            ) == 0;
        RmEndSession(session);
        ok
    };
    if !ok || !worker.is_live() {
        return None;
    }
    let mut ids = owners
        .get(..count as usize)?
        .iter()
        .map(|p| p.Process.dwProcessId)
        .filter(|pid| *pid != std::process::id());
    (ids.next() == Some(worker.pid()) && ids.next().is_none()).then_some(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_bundled_zcode_runtime_may_parent_the_worker() {
        let app = Path::new(r"C:\Programs\ZCode\ZCode.exe");
        let runtime = app
            .parent()
            .unwrap()
            .join(super::super::release::ZCODE_RUNTIME);
        let allowed = |host, image: &Path, depth| runtime_parent(host, app, image, depth);
        assert!(allowed(ExternalHost::ZCode, &runtime, 1));
        assert!(!allowed(ExternalHost::ZCode, &runtime, 2));
        assert!(!allowed(ExternalHost::ZCode, &runtime, 0));
        assert!(!allowed(ExternalHost::Dsh, &runtime, 1));
        assert!(!allowed(
            ExternalHost::ZCode,
            Path::new(r"C:\Temp\zcode-runtime-host.exe"),
            1
        ));
    }

    #[test]
    #[ignore = "requires NE_TEST_ZCODE_CONNECTOR_PID for an active ZCode MCP connector"]
    fn live_zcode_worker_has_verified_runtime_ancestry() {
        let pid = std::env::var("NE_TEST_ZCODE_CONNECTOR_PID")
            .unwrap()
            .parse()
            .unwrap();
        let worker = parent(pid).unwrap();
        let link = Link {
            connector: ProcessIdentity::for_pid(pid).unwrap(),
            worker: ProcessIdentity::for_pid(worker).unwrap(),
            image: process_image(worker).unwrap(),
        };
        let host = ExternalHost::ZCode;
        let desktop = link.desktop(host).expect("live desktop ancestry");
        assert!(desktop.zcode_runtime.is_some());
        let files = super::super::release::release(host)
            .unwrap()
            .verify(&desktop)
            .expect("signed runtime");
        assert_eq!(files.len(), 4);
        assert!(link.desktop(host).as_ref() == Some(&desktop));
    }

    #[test]
    #[cfg_attr(all(windows, feature = "embedded-tests"), ignore = "Restart Manager")]
    fn a_reader_cannot_claim_a_conversation_and_the_writer_must_match() {
        use std::process::Stdio;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("record.jsonl");
        std::fs::write(&path, b"test").unwrap();
        let path = path.canonicalize().unwrap();
        let me = ProcessIdentity::for_pid(std::process::id()).unwrap();
        assert!(live_record(&path, &me).is_none());
        let mut child = Command::new(system().unwrap().join("cmd.exe"))
            .args(["/d", "/c", "set /p answer= >> record.jsonl"])
            .current_dir(temp.path())
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let id = ProcessIdentity::for_pid(child.id()).unwrap();
        for _ in 0..100 {
            if pinned(&path).is_err() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(live_record(&path, &me).is_none());
        let active = live_record(&path, &id).is_some();
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(active);
        assert!(live_record(&path, &id).is_none());
    }

    #[test]
    #[ignore = "requires original signed Codex and agy executables in NE_TEST_CODEX_IMAGE and NE_TEST_AGY_IMAGE"]
    fn cli_publishers_are_checked_independently() {
        for (host, env) in [
            (ExternalHost::Codex, "NE_TEST_CODEX_IMAGE"),
            (ExternalHost::Antigravity, "NE_TEST_AGY_IMAGE"),
        ] {
            let path = PathBuf::from(std::env::var_os(env).unwrap())
                .canonicalize()
                .unwrap();
            assert!(cli_image(host, &path), "{path:?}");
            let tmp = tempfile::tempdir().unwrap();
            let fake = tmp.path().join(path.file_name().unwrap());
            std::fs::write(&fake, b"not a signed image").unwrap();
            assert!(!cli_image(host, &fake));
        }
    }
}
