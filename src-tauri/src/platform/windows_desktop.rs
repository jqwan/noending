//! Windows desktop launches and MCP connector registration for Codex and Qoder.
//! Process creation times and pipe ownership bind connectors to the launched instance.
pub(crate) mod connector;
pub(crate) mod qoder;
pub(crate) mod release;
pub(crate) mod trust;
use super::connector_process::ProcessIdentity;
use crate::external_session::trusted_launch::LAUNCH_KEY_ENV;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, FILETIME, INVALID_HANDLE_VALUE},
    Storage::{
        FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND, SECURITY_IDENTIFICATION,
            SECURITY_SQOS_PRESENT,
        },
        Packaging::Appx::{
            GetPackageFamilyName, GetPackagePathByFullName, GetPackagesByPackageFamily,
        },
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
        Pipes::{CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_REJECT_REMOTE_CLIENTS},
        Threading::{
            CreateProcessW, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, ResumeThread,
            TerminateProcess, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
            PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
        },
    },
};

const FAMILY: &str = "OpenAI.Codex_2p2nqsd0c76g0";

fn alias() -> Option<PathBuf> {
    Some(
        dirs::data_local_dir()?
            .join("Microsoft/WindowsApps")
            .join(FAMILY)
            .join("chatgpt-desktop.exe"),
    )
}

pub(crate) fn app_paths() -> Vec<PathBuf> {
    if alias()
        .and_then(|path| std::fs::symlink_metadata(path).ok())
        .is_none()
    {
        return Vec::new();
    }
    let family: Vec<u16> = FAMILY.encode_utf16().chain(Some(0)).collect();
    let (mut count, mut size) = (0, 0);
    // A family can have several registered packages during a Store upgrade.
    // Windows chooses the active one when the execution alias is launched.
    unsafe {
        if GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            null_mut(),
            &mut size,
            null_mut(),
        ) != ERROR_INSUFFICIENT_BUFFER
            || count == 0
        {
            return Vec::new();
        }
        let mut full_names = vec![null_mut(); count as usize];
        let mut names = vec![0; size as usize];
        if GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            full_names.as_mut_ptr(),
            &mut size,
            names.as_mut_ptr(),
        ) != 0
        {
            return Vec::new();
        }
        full_names
            .into_iter()
            .take(count as usize)
            .filter_map(|name| {
                let mut len = 0;
                if name.is_null()
                    || GetPackagePathByFullName(name, &mut len, null_mut())
                        != ERROR_INSUFFICIENT_BUFFER
                {
                    return None;
                }
                let mut path = vec![0; len as usize];
                if GetPackagePathByFullName(name, &mut len, path.as_mut_ptr()) != 0 {
                    return None;
                }
                let dir = PathBuf::from(OsString::from_wide(path.strip_suffix(&[0])?));
                dir.join("app/ChatGPT.exe").canonicalize().ok()
            })
            .collect()
    }
}

struct Process {
    handle: OwnedHandle,
    created: u64,
}
impl Process {
    fn open(pid: u32) -> Option<Self> {
        unsafe {
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if raw.is_null() {
                return None;
            }
            let handle = OwnedHandle::from_raw_handle(raw);
            let (mut created, mut exit, mut kernel, mut user) = (
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
            );
            if GetProcessTimes(raw, &mut created, &mut exit, &mut kernel, &mut user) == 0
                || exit.dwHighDateTime != 0
                || exit.dwLowDateTime != 0
            {
                return None;
            }
            Some(Self {
                handle,
                created: (u64::from(created.dwHighDateTime) << 32)
                    | u64::from(created.dwLowDateTime),
            })
        }
    }

    fn image(&self) -> Option<PathBuf> {
        let mut size = 32768;
        let mut path = vec![0; size as usize];
        if unsafe {
            QueryFullProcessImageNameW(self.handle.as_raw_handle(), 0, path.as_mut_ptr(), &mut size)
        } == 0
        {
            return None;
        }
        PathBuf::from(OsString::from_wide(&path[..size as usize]))
            .canonicalize()
            .ok()
    }
}

pub(crate) fn process_image(pid: u32) -> Option<PathBuf> {
    Process::open(pid)?.image()
}

pub(super) fn creation_time(pid: u32) -> Option<u64> {
    Some(Process::open(pid)?.created)
}

pub(crate) fn parent(pid: u32) -> Option<u32> {
    processes()
        .ok()?
        .iter()
        .find(|entry| entry.th32ProcessID == pid)
        .map(|entry| entry.th32ParentProcessID)
}

/// Only the host that created both pipes of the MCP transport may supply
/// session metadata. An inherited terminal or a shell wrapper is insufficient.
pub(crate) fn parent_owns_stdio(expected_image: &str) -> bool {
    let Some(pid) = parent(std::process::id()) else {
        return false;
    };
    if !process_image(pid).is_some_and(|path| {
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(expected_image))
    }) {
        return false;
    }
    [io::stdin().as_raw_handle(), io::stdout().as_raw_handle()]
        .into_iter()
        .all(|handle| {
            let mut owner = 0;
            unsafe { GetNamedPipeServerProcessId(handle, &mut owner) != 0 && owner == pid }
        })
}

fn codex_package(process: &OwnedHandle) -> bool {
    let mut family = [0u16; 256];
    let mut len = family.len() as u32;
    (unsafe { GetPackageFamilyName(process.as_raw_handle(), &mut len, family.as_mut_ptr()) == 0 })
        && family
            .get(..len.saturating_sub(1) as usize)
            .map(String::from_utf16_lossy)
            .as_deref()
            == Some(FAMILY)
}

fn processes() -> io::Result<Vec<PROCESSENTRY32W>> {
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = OwnedHandle::from_raw_handle(raw);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot.as_raw_handle(), &mut entry) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut entries = vec![entry];
        while Process32NextW(snapshot.as_raw_handle(), &mut entry) != 0 {
            entries.push(entry);
        }
        Ok(entries)
    }
}

pub(crate) enum OpenResult {
    Direct,
    Opened(String),
    Prompt(ProcessIdentity),
}

// Electron runs helpers from the GUI executable too. Group by ancestry within
// the interactive Windows session before deciding which instance to offer.
pub(crate) fn running_instances(apps: &[PathBuf]) -> io::Result<Vec<ProcessIdentity>> {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut session = 0;
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut matches = HashMap::new();
    for entry in processes()? {
        let name = &entry.szExeFile[..entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len())];
        let name = OsString::from_wide(name);
        if !apps.iter().any(|app| {
            app.file_name()
                .is_some_and(|expected| expected.eq_ignore_ascii_case(&name))
        }) {
            continue;
        }
        let pid = entry.th32ProcessID;
        let mut candidate_session = 0;
        if unsafe { ProcessIdToSessionId(pid, &mut candidate_session) } == 0
            || candidate_session != session
        {
            continue;
        }
        let Some(process) = Process::open(pid) else {
            continue;
        };
        if process.image().is_some_and(|image| apps.contains(&image)) {
            matches.insert(pid, (entry.th32ParentProcessID, process));
        }
    }
    Ok(matches
        .iter()
        .filter(|(_, (parent, child))| {
            !matches
                .get(parent)
                .is_some_and(|(_, process)| process.created <= child.created)
        })
        .filter_map(|(&pid, _)| ProcessIdentity::for_pid(pid))
        .collect())
}

pub(crate) fn quit_instance(expected: &ProcessIdentity, name: &str) -> io::Result<()> {
    use windows_sys::Win32::System::RestartManager::{
        RmEndSession, RmRegisterResources, RmShutdown, RmStartSession, CCH_RM_SESSION_KEY,
        RM_UNIQUE_PROCESS,
    };
    let Some(process) = Process::open(expected.pid()) else {
        return Ok(());
    };
    if !expected.is_live() {
        return Ok(());
    }
    let resource = RM_UNIQUE_PROCESS {
        dwProcessId: expected.pid(),
        ProcessStartTime: FILETIME {
            dwLowDateTime: process.created as u32,
            dwHighDateTime: (process.created >> 32) as u32,
        },
    };
    let mut session = 0;
    let mut key = [0; CCH_RM_SESSION_KEY as usize + 1];
    unsafe {
        let status = RmStartSession(&mut session, 0, key.as_mut_ptr());
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let status = RmRegisterResources(session, 0, null(), 1, &resource, 0, null());
        // No files, services, force flag or system-managed relaunch: the chosen
        // process receives a normal shutdown request; NoEnding owns the cold launch.
        let status = if status == 0 {
            RmShutdown(session, 0, None)
        } else {
            status
        };
        RmEndSession(session);
        if status != 0 && expected.is_live() {
            return Err(io::Error::other(format!(
                "{name} 未能正常退出，请检查应用窗口后重试（{}）",
                io::Error::from_raw_os_error(status as i32)
            )));
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while expected.is_live() {
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::other(format!(
                "{name} 尚未退出，请检查应用窗口后重试"
            )));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

pub(crate) fn launch(apps: &[PathBuf], key: &str) -> io::Result<ProcessIdentity> {
    let alias = alias().ok_or(io::ErrorKind::NotFound)?;
    let application: Vec<u16> = alias.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut arguments: Vec<u16> = std::iter::once(34)
        .chain(alias.as_os_str().encode_wide())
        .chain([34, 0])
        .collect();
    let mut vars: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| {
            let name = name.to_string_lossy().to_ascii_uppercase();
            !name.starts_with("NOENDING_") && name != "ELECTRON_RUN_AS_NODE"
        })
        .collect();
    vars.push((LAUNCH_KEY_ENV.into(), key.into()));
    vars.sort_by_cached_key(|(name, _)| name.to_string_lossy().to_uppercase());
    let mut environment = Vec::new();
    for (name, value) in vars {
        environment.extend(
            name.encode_wide()
                .chain(Some(61))
                .chain(value.encode_wide())
                .chain(Some(0)),
        );
    }
    environment.push(0);
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // The package-specific execution alias preserves the user's MSIX identity and profile.
    // Validate the resolved image and package before allowing any child code to execute.
    unsafe {
        if CreateProcessW(
            application.as_ptr(),
            arguments.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            null(),
            &startup,
            &mut info,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle::from_raw_handle(info.hProcess);
        let thread = OwnedHandle::from_raw_handle(info.hThread);
        let identity = ProcessIdentity::for_pid(info.dwProcessId);
        if !codex_package(&process)
            || !Process::open(info.dwProcessId)
                .and_then(|p| p.image())
                .is_some_and(|image| apps.contains(&image))
            || identity.is_none()
        {
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(io::Error::other(
                "Windows 打开的进程与已安装的 ChatGPT 包不匹配",
            ));
        }
        if ResumeThread(thread.as_raw_handle()) == u32::MAX {
            let error = io::Error::last_os_error();
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(error);
        }
        Ok(identity.unwrap())
    }
}

fn pipe_name(registration: &[u8]) -> String {
    format!(
        r"\\.\pipe\noending-desktop-{:x}",
        Sha256::digest(registration)
    )
}

pub(crate) fn registration_pipe(registration: &[u8]) -> io::Result<OwnedHandle> {
    let name: Vec<u16> = pipe_name(registration)
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // The single instance attests this exact registration, for this request only.
    let raw = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            0,
            0,
            null(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn pipe_owner(registration: &[u8]) -> Option<(File, u32)> {
    let pipe = OpenOptions::new()
        .read(true)
        .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
        .open(pipe_name(registration))
        .ok()?;
    let mut pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
        return None;
    }
    Some((pipe, pid))
}

// Some desktop builds run a byte-for-byte copy of their bundled backend from
// LocalAppData. Hold both images read-only while comparing their contents.
fn same_backend(image: &Path, bundled: &Path) -> io::Result<bool> {
    use std::io::Read;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    if image == bundled {
        return Ok(true);
    }
    if image.file_name() != bundled.file_name() {
        return Ok(false);
    }
    let open = |p: &Path| {
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(p)
    };
    let (mut actual, mut expected) = (open(image)?, open(bundled)?);
    let mut left = expected.metadata()?.len();
    if actual.metadata()?.len() != left {
        return Ok(false);
    }
    let mut a = vec![0; 256 * 1024];
    let mut b = vec![0; a.len()];
    while left > 0 {
        let n = left.min(a.len() as u64) as usize;
        actual.read_exact(&mut a[..n])?;
        expected.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(false);
        }
        left -= n as u64;
    }
    Ok(true)
}

/// Do not start the workspace service on behalf of an unrelated CLI.
/// The service independently verifies the owner of the registration pipe.
pub(crate) fn store_owns_stdio() -> bool {
    parent_owns_stdio("codex.exe")
        && process_image(std::process::id()).is_some_and(|image| {
            ProcessIdentity::for_pid(std::process::id())
                .and_then(|owner| connector::verified_revision(&image, &owner))
                .is_some()
                && store_peer(std::process::id(), &image).is_some()
        })
}

pub(crate) struct RegistrationPeer {
    _pipe: File,
    process: ProcessIdentity,
    image: PathBuf,
    pub revision: u32,
}

impl RegistrationPeer {
    pub(crate) fn open(bytes: &[u8]) -> Option<Self> {
        let (pipe, pid) = pipe_owner(bytes)?;
        let process = ProcessIdentity::for_pid(pid)?;
        let image = process_image(pid)?;
        let revision = connector::verified_revision(&image, &process)?;
        process.is_live().then_some(Self {
            _pipe: pipe,
            process,
            image,
            revision,
        })
    }
    pub(crate) fn store(&self) -> Option<(ProcessIdentity, ProcessIdentity)> {
        store_peer(self.process.pid(), &self.image)
    }
    pub(crate) fn backend(&self, gui: &ProcessIdentity) -> Option<ProcessIdentity> {
        verified_backend(self.process.pid(), gui, &self.image)
    }
    pub(crate) fn live(&self) -> bool {
        self.process.is_live()
    }
}

/// A Store app started outside NoEnding has no launch ticket. Require the
/// registered package in this logon session plus the same backend, connector
/// and ancestry proofs used for a launch initiated by NoEnding.
fn store_peer(connector: u32, image: &Path) -> Option<(ProcessIdentity, ProcessIdentity)> {
    let apps = app_paths();
    let instances = running_instances(&apps).ok()?;
    let [gui] = instances.as_slice() else {
        return None;
    };
    let process = Process::open(gui.pid())?;
    if !codex_package(&process.handle) || !gui.is_live() {
        return None;
    }
    let backend = verified_backend(connector, gui, image)?;
    Some((gui.clone(), backend))
}

fn verified_backend(
    connector: u32,
    launched: &ProcessIdentity,
    image: &Path,
) -> Option<ProcessIdentity> {
    // Use the package which owns this authorized instance. The Store may
    // already have registered the next version while the old GUI is still live.
    let gui = Process::open(launched.pid())?;
    if !launched.is_live() {
        return None;
    }
    let app = gui.image()?;
    let backend = app
        .parent()?
        .join("resources/codex.exe")
        .canonicalize()
        .ok()?;
    verify_ancestry(connector, launched, &app, &backend, image)
}

fn verify_ancestry(
    connector: u32,
    launched: &ProcessIdentity,
    app: &Path,
    bundled: &Path,
    cli: &Path,
) -> Option<ProcessIdentity> {
    let parents: HashMap<_, _> = processes()
        .ok()?
        .iter()
        .map(|p| (p.th32ProcessID, p.th32ParentProcessID))
        .collect();
    let connector_process = Process::open(connector)?;
    if connector_process.image()? != cli {
        return None;
    }
    let backend = *parents.get(&connector)?;
    let process = Process::open(backend)?;
    if process.created > connector_process.created {
        return None;
    }
    let backend_id = ProcessIdentity::for_pid(backend)?;
    // Electron may place one or more of its own utility processes between the GUI
    // and app-server. A shell, standalone CLI or different instance breaks the chain.
    backend_ancestry(backend, &process, launched, app, &parents)?;
    same_backend(&process.image()?, bundled)
        .ok()?
        .then_some(backend_id)
}

fn backend_ancestry(
    backend: u32,
    process: &Process,
    gui: &ProcessIdentity,
    app: &Path,
    parents: &HashMap<u32, u32>,
) -> Option<()> {
    let mut child = backend;
    let mut child_started = process.created;
    for _ in 0..8 {
        let pid = *parents.get(&child)?;
        let parent = Process::open(pid)?;
        if parent.created > child_started || parent.image()? != app {
            return None;
        }
        if ProcessIdentity::for_pid(pid).as_ref() == Some(gui) {
            return Some(());
        }
        child = pid;
        child_started = parent.created;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires Windows PowerShell and an interactive Windows session"]
    fn restart_manager_quits_only_the_confirmed_gui_instance() {
        use std::os::windows::process::CommandExt;
        use std::{
            process::Command,
            time::{Duration, Instant},
        };
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let temp = tempfile::tempdir().unwrap();
        let ready = temp.path().join("ready");
        let executable = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        // A disposable hidden form pumps real session-end messages. The timer
        // also closes it if the test runner exits unexpectedly.
        let script = r#"
            $ErrorActionPreference = 'Stop'
            Add-Type -AssemblyName System.Windows.Forms
            $form = New-Object Windows.Forms.Form
            $form.ShowInTaskbar = $false
            $form.Opacity = 0
            $timer = New-Object Windows.Forms.Timer
            $timer.Interval = 60000
            $timer.Add_Tick({ $form.Close() })
            $form.Add_Shown({ $timer.Start(); [IO.File]::WriteAllText($env:NOENDING_FIXTURE_READY, 'ready') })
            [Windows.Forms.Application]::Run($form)
        "#;
        let mut child = Command::new(executable)
            .creation_flags(CREATE_NO_WINDOW)
            .env("NOENDING_FIXTURE_READY", &ready)
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !ready.exists() {
            assert!(Instant::now() < deadline && child.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(50));
        }
        let expected = ProcessIdentity::for_pid(child.id()).unwrap();
        let mut previous = serde_json::to_value(&expected).unwrap();
        previous["created_filetime"] = 0.into();
        quit_instance(&serde_json::from_value(previous).unwrap(), "fixture").unwrap();
        assert!(expected.is_live());
        quit_instance(&expected, "fixture").unwrap();
        assert!(!expected.is_live());
        child.wait().unwrap();
    }

    #[test]
    #[ignore = "requires a running Microsoft Store ChatGPT desktop with its Codex backend"]
    fn registered_store_package_includes_the_running_chatgpt_image() {
        let paths = app_paths();
        let running = paths
            .iter()
            .find(|path| {
                !running_instances(std::slice::from_ref(path))
                    .unwrap()
                    .is_empty()
            })
            .unwrap();
        let gui = running_instances(&paths).unwrap();
        let [gui] = gui.as_slice() else {
            panic!("expected one Store instance")
        };
        assert!(codex_package(&Process::open(gui.pid()).unwrap().handle));
        let bundled = running
            .parent()
            .unwrap()
            .join("resources/codex.exe")
            .canonicalize()
            .unwrap();
        let entries = processes().unwrap();
        let parents: HashMap<_, _> = entries
            .iter()
            .map(|p| (p.th32ProcessID, p.th32ParentProcessID))
            .collect();
        assert!(entries.iter().any(|entry| {
            let name = entry.szExeFile.split(|c| *c == 0).next().unwrap();
            if !OsString::from_wide(name).eq_ignore_ascii_case("codex.exe") {
                return false;
            }
            let pid = entry.th32ProcessID;
            let Some(process) = Process::open(pid) else {
                return false;
            };
            process
                .image()
                .is_some_and(|image| same_backend(&image, &bundled).unwrap_or(false))
                && backend_ancestry(pid, &process, gui, running, &parents).is_some()
        }));
    }

    #[test]
    fn mcp_requires_both_pipes_from_the_same_parent() {
        use std::process::{Command, Stdio};
        let exe = std::env::current_exe().unwrap();
        let case = "NOENDING_TEST_STDIO_OWNER";
        if let Ok(expected) = std::env::var(case) {
            let name = exe.file_name().unwrap().to_str().unwrap();
            assert_eq!(parent_owns_stdio(name), expected == "both");
            assert!(!store_owns_stdio());
            return;
        }
        for (kind, input) in [("both", Stdio::piped()), ("only-output", Stdio::null())] {
            let output = Command::new(&exe)
                .args(["--exact", "platform::windows_desktop::tests::mcp_requires_both_pipes_from_the_same_parent"])
                .env(case,kind).stdin(input).stdout(Stdio::piped()).output().unwrap();
            assert!(output.status.success(), "{output:?}");
        }
    }

    #[test]
    fn pipe_attests_only_the_exact_registration_and_kernel_owner() {
        let request = uuid::Uuid::new_v4();
        let other = uuid::Uuid::new_v4();
        let server = registration_pipe(request.as_bytes()).unwrap();
        assert!(registration_pipe(request.as_bytes()).is_err());
        assert!(pipe_owner(other.as_bytes()).is_none());
        let (client, pid) = pipe_owner(request.as_bytes()).unwrap();
        assert_eq!(pid, std::process::id());
        let identity = ProcessIdentity::for_pid(pid).unwrap();
        assert!(identity.is_live());
        drop((client, server));
        assert!(pipe_owner(request.as_bytes()).is_none());
    }

    #[test]
    fn registration_requires_the_launched_gui_and_expected_backend_image() {
        use std::{
            process::{Command, Stdio},
            time::{Duration, Instant},
        };
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let backend = system.join("cmd.exe").canonicalize().unwrap();
        let reader = system.join("findstr.exe").canonicalize().unwrap();
        // Keep a real three-process chain alive while verifying both parent edges.
        let mut child = Command::new(&backend)
            .args(["/d", "/c", "findstr.exe ."])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let connector = loop {
            if let Some(entry) = processes()
                .unwrap()
                .iter()
                .find(|p| p.th32ParentProcessID == child.id())
            {
                break entry.th32ProcessID;
            }
            assert!(Instant::now() < deadline, "reader did not start");
            std::thread::sleep(Duration::from_millis(10));
        };
        let gui = std::env::current_exe().unwrap().canonicalize().unwrap();
        let launched = ProcessIdentity::for_pid(std::process::id()).unwrap();
        let backend_id = ProcessIdentity::for_pid(child.id()).unwrap();
        assert_eq!(
            verify_ancestry(connector, &launched, &gui, &backend, &reader),
            Some(backend_id.clone())
        );
        assert!(verify_ancestry(connector, &backend_id, &gui, &backend, &reader).is_none());
        assert!(verify_ancestry(connector, &launched, &gui, &reader, &reader).is_none());
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(!backend_id.is_live());
    }

    #[test]
    fn cached_backend_must_match_the_entire_packaged_image() {
        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("cache");
        std::fs::create_dir(&other).unwrap();
        let bundled = temp.path().join("codex.exe");
        let cached = other.join("codex.exe");
        let mut bytes = vec![42; 300_000];
        std::fs::write(&bundled, &bytes).unwrap();
        std::fs::write(&cached, &bytes).unwrap();
        assert!(same_backend(&cached, &bundled).unwrap());
        *bytes.last_mut().unwrap() = 43;
        // After an upgrade the previous cached backend cannot register, but a
        // matching updated backend is accepted without a NoEnding change.
        std::fs::write(&bundled, &bytes).unwrap();
        assert!(!same_backend(&cached, &bundled).unwrap());
        std::fs::write(&cached, &bytes).unwrap();
        assert!(same_backend(&cached, &bundled).unwrap());
    }
}
