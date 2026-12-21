//! Restricted primary token and a kill-on-close job. No impersonation or
//! adjustment of the desktop token, and no inheritable host handles.
use crate::platform::connector_process::ProcessIdentity;
use base64::Engine;
use std::{
    ffi::OsStr,
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER, HANDLE, WAIT_OBJECT_0},
    Security::*,
    System::{JobObjects::*, SystemServices::SE_GROUP_ENABLED, Threading::*},
};

pub(super) mod container;
use container::Container;

const WORKER: &str = "--noending-terminal-worker";
pub(super) const ACCESS_CHECKS: &str = "NOENDING_TERMINAL_ACCESS_CHECKS";

/// This entry runs inside portable-pty's console. Only the trusted worker
/// owns the job handle. The agent inherits the console, never that handle.
pub fn run_worker_if_requested() -> Option<i32> {
    if std::env::args_os().nth(1).as_deref() != Some(OsStr::new(WORKER)) {
        return None;
    }
    Some(match worker() {
        Ok(code) => code as i32,
        Err(error) => {
            eprintln!("NoEnding: 受限终端启动或运行失败 ({:?})", error.kind());
            1
        }
    })
}

pub(super) const CODEX_ACL: &str = "codex-acl-v1";

fn worker() -> io::Result<u32> {
    let mut args = std::env::args_os().skip(2);
    let mut next = || {
        args.next()
            .and_then(|v| v.into_string().ok())
            .ok_or(io::ErrorKind::InvalidInput)
    };
    let id = uuid::Uuid::parse_str(&next()?).map_err(io::Error::other)?;
    let parent: ProcessIdentity = serde_json::from_str(&next()?)?;
    let script = next()?;
    let policy = args.next();
    if args.next().is_some()
        || script.is_empty()
        || !script
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+/=".contains(&c))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: Open only for waiting. Rechecking creation time with the handle
    // held excludes a recycled PID, including if the desktop exited early.
    let host = unsafe {
        let raw = OpenProcess(PROCESS_SYNCHRONIZE, 0, parent.pid());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(raw)
    };
    if !parent.is_live()
        || crate::platform::windows_desktop::parent(std::process::id()) != Some(parent.pid())
    {
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    let system = PathBuf::from(std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?)
        .join("System32");
    let shell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
    let launch = match policy.as_deref() {
        None => Launch::Console(None),
        Some(arg) if arg == OsStr::new(CODEX_ACL) && !container::supported() => Launch::CodexAcl,
        Some(arg) => {
            let value = arg.to_str().ok_or(io::ErrorKind::InvalidInput)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(value)
                .map_err(io::Error::other)?;
            Launch::Console(Some(Container::create(&bytes)?))
        }
    };
    let job = Job::launch(
        &Marker::from_id(id)?,
        &shell,
        &format!("-NoProfile -ExecutionPolicy Bypass -EncodedCommand {script}"),
        &system,
        launch,
    )?;
    let handles = [host.as_raw_handle(), job.process.as_raw_handle()];
    let mut code = 1;
    // SAFETY: Both owned handles remain live through the wait.
    unsafe {
        match WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) {
            WAIT_OBJECT_0 => (),
            n if n == WAIT_OBJECT_0 + 1 => check(GetExitCodeProcess(handles[1], &mut code))?,
            _ => return Err(io::Error::last_os_error()),
        }
    }
    job.stop()?;
    Ok(code)
}

pub(super) fn wrap(
    command: &mut portable_pty::CommandBuilder,
    worker: &Path,
    marker: uuid::Uuid,
) -> io::Result<()> {
    let host = ProcessIdentity::for_pid(std::process::id()).ok_or(io::ErrorKind::NotFound)?;
    let argv = command.get_argv_mut();
    if argv.len() != 6 || argv[4] != "-Command" || !worker.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let bytes: Vec<_> = argv[5].encode_wide().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    *argv = vec![
        worker.into(),
        WORKER.into(),
        marker.to_string().into(),
        serde_json::to_string(&host)?.into(),
        encoded.into(),
    ];
    command.cwd(worker.parent().ok_or(io::ErrorKind::InvalidInput)?);
    Ok(())
}

// wrap() places the encoded PowerShell payload immediately before the policy.
// Keep the original marker, parent, ACL checks, policy and environment untouched.
const SCRIPT: usize = 4;

pub(super) fn replace_script(
    cmd: &mut portable_pty::CommandBuilder,
    paired: &portable_pty::CommandBuilder,
) -> io::Result<()> {
    let argv = cmd.get_argv_mut();
    let other = paired.get_argv();
    if argv.len() != SCRIPT + 2 || other.len() != SCRIPT + 1 || argv[..SCRIPT] != other[..SCRIPT] {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    argv[SCRIPT] = other[SCRIPT].clone();
    Ok(())
}

/// Run only help in a separate instance of the same restricted worker. Even a
/// project-local codex.exe must never be probed with the desktop token.
pub(super) fn supports_codex_pair(cmd: &portable_pty::CommandBuilder, binary: &Path) -> bool {
    use crate::platform::{launcher::ps_quote, paths::normalize_external_path};
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let argv = cmd.get_argv();
    if argv.len() != SCRIPT + 2 || argv[1] != WORKER || !Path::new(&argv[0]).is_absolute() {
        return false;
    }
    let exe = normalize_external_path(binary);
    let Some(exe) = exe.to_str() else {
        return false;
    };
    let probe = format!(
        r#"
$ErrorActionPreference='Stop'
$exe={exe}
function Test-Options($lines, $required) {{
    foreach ($flag in $required) {{
        if (!($lines -cmatch ('^\s*(?:-\S,\s*)?' + $flag + '(?:\s|=|$)'))) {{return $false}}
    }}
    return $true
}}
$client = @(& $exe --help)
if ($LASTEXITCODE -ne 0 -or !(Test-Options $client @('--remote','--remote-auth-token-env'))) {{exit 1}}
$server = @(& $exe app-server --help)
if ($LASTEXITCODE -ne 0 -or !(Test-Options $server @('--listen','--ws-auth','--ws-token-sha256'))) {{exit 1}}
exit 83
"#,
        exe = ps_quote(exe)
    );
    let script = base64::engine::general_purpose::STANDARD.encode(
        probe
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let mut worker = Command::new(&argv[0]);
    worker
        .args(&argv[1..SCRIPT])
        .arg(script)
        .arg(&argv[SCRIPT + 1])
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(Path::new(&argv[0]).parent().unwrap())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear();
    for key in [
        "SystemRoot",
        "windir",
        "ComSpec",
        "PATHEXT",
        "TEMP",
        "TMP",
        "LOCALAPPDATA",
        "NOENDING_HOME",
        ACCESS_CHECKS,
    ] {
        if let Some(value) = cmd.get_env(key) {
            worker.env(key, value);
        }
    }
    let Ok(mut child) = worker.spawn() else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code() == Some(83),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[track_caller]
fn check(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::other(format!(
            "{} {}",
            io::Error::last_os_error(),
            std::panic::Location::caller()
        )))
    } else {
        Ok(())
    }
}

// Aligned storage for the variable-size SID and token records.
pub(super) struct Marker([u32; 8]);
impl Marker {
    pub fn from_id(id: uuid::Uuid) -> io::Result<Self> {
        let (a, b, c, d) = id.as_fields();
        let mut sid = Self([0; 8]);
        // SAFETY: 8-byte SID header followed by six DWORD subauthorities.
        unsafe {
            check(InitializeSid(
                sid.0.as_mut_ptr().cast(),
                &SECURITY_NT_AUTHORITY,
                6,
            ))?;
        }
        sid.0[2..].copy_from_slice(&[
            21,
            0x4e6f456e,
            0x64696e67,
            a,
            (b as u32) << 16 | c as u32,
            u32::from_le_bytes(d[..4].try_into().unwrap()),
        ]);
        Ok(sid)
    }
    // The namespace has more subauthorities than a Windows account SID.
    // SAFETY: caller passes a valid SID inside an OS-supplied ACL.
    pub unsafe fn is_marker(&self, sid: PSID) -> bool {
        unsafe {
            GetLengthSid(sid) as usize == size_of::<Self>()
                && std::slice::from_raw_parts(sid.cast::<u32>(), 5) == &self.0[..5]
        }
    }
    pub fn ptr(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }
}

fn information(handle: HANDLE, kind: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<usize>> {
    let mut len = 0;
    // SAFETY: The first call queries the required size. Pointers in the
    // returned structure are valid while the allocated vector remains live.
    unsafe {
        GetTokenInformation(handle, kind, null_mut(), 0, &mut len);
        if GetLastError() != ERROR_INSUFFICIENT_BUFFER || len == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut data = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        check(GetTokenInformation(
            handle,
            kind,
            data.as_mut_ptr().cast(),
            len,
            &mut len,
        ))?;
        Ok(data)
    }
}

fn restricted(marker: &Marker, retain_traverse: bool) -> io::Result<OwnedHandle> {
    // SAFETY: Handles are adopted exactly once on success. All SID buffers
    // remain live through CreateRestrictedToken, which copies the entries.
    unsafe {
        let mut raw = null_mut();
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_PRIVILEGES,
            &mut raw,
        ))?;
        let _original = OwnedHandle::from_raw_handle(raw);
        if IsTokenRestricted(raw) != 0 {
            return Err(io::Error::other(
                "refusing intersection with an existing restricted token",
            ));
        }
        let user = information(raw, TokenUser)?;
        let groups = information(raw, TokenGroups)?;
        let groups = groups.as_ptr().cast::<TOKEN_GROUPS>();
        let mut code = [0u32; SECURITY_MAX_SID_SIZE as usize / 4];
        let mut size = SECURITY_MAX_SID_SIZE;
        check(CreateWellKnownSid(
            WinRestrictedCodeSid,
            null_mut(),
            code.as_mut_ptr().cast(),
            &mut size,
        ))?;
        let entry = |sid| SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: 0,
        };
        let mut sids = vec![
            entry((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid),
            entry(code.as_mut_ptr().cast()),
            entry(marker.ptr()),
        ];
        for group in std::slice::from_raw_parts(
            (&raw const (*groups).Groups).cast::<SID_AND_ATTRIBUTES>(),
            (*groups).GroupCount as usize,
        ) {
            if group.Attributes & SE_GROUP_ENABLED as u32 != 0 {
                sids.push(entry(group.Sid));
            }
        }
        let mut child = null_mut();
        check(CreateRestrictedToken(
            raw,
            DISABLE_MAX_PRIVILEGE,
            0,
            null(),
            0,
            null(),
            sids.len() as u32,
            sids.as_ptr(),
            &mut child,
        ))?;
        let child = OwnedHandle::from_raw_handle(child);
        // Codex normalizes paths by handle. It needs traverse bypass even for
        // ordinary files. Its two policies protect descendants independently.
        if retain_traverse {
            return Ok(child);
        }
        let mut removal = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            ..Default::default()
        };
        let privilege = &mut removal.Privileges[0];
        check(LookupPrivilegeValueW(
            null(),
            SE_CHANGE_NOTIFY_NAME,
            &mut privilege.Luid,
        ))?;
        privilege.Attributes = SE_PRIVILEGE_REMOVED;
        check(AdjustTokenPrivileges(
            child.as_raw_handle(),
            0,
            &removal,
            0,
            null_mut(),
            null_mut(),
        ))?;
        if GetLastError() != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(child)
    }
}

pub(super) struct Job {
    job: OwnedHandle,
    process: OwnedHandle,
    _home: Option<Vec<std::fs::File>>,
    _container: Option<Container>,
}

enum Launch {
    Console(Option<Container>),
    CodexAcl,
    #[cfg(test)]
    Detached(Vec<u16>, bool),
}

// Check actual access with the child token, before the first instruction.
// A missing ACL or an owner able to rewrite it must fail closed. Keep the
// directory pinned so it cannot be exchanged under the child.
fn verify_boundary(token: &OwnedHandle) -> io::Result<Vec<std::fs::File>> {
    let home = PathBuf::from(std::env::var_os("NOENDING_HOME").ok_or(io::ErrorKind::NotFound)?);
    let checks: Vec<(PathBuf, u32)> =
        serde_json::from_str(&std::env::var(ACCESS_CHECKS).map_err(io::Error::other)?)?;
    let mut pins = vec![super::windows_acl::worker_lock(&home, false)?];
    if checks
        .first()
        .is_none_or(|(root, _)| home.canonicalize().ok().as_ref() != Some(root))
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    for (index, (path, mask)) in checks.into_iter().enumerate() {
        let pin = verify_denied(token, &path, mask)
            .inspect_err(|_| eprintln!("NoEnding: 策略项 {index} (0x{mask:x})"))?;
        if pin.metadata()?.is_dir() {
            pins.push(pin);
        }
    }
    Ok(pins)
}

// Test the security descriptor independently of CreateFileW's implicit
// access requests and the sharing mode of the pinned directory.
fn check_dacl(token: &OwnedHandle, pin: &std::fs::File, mask: u32) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::*;
    let info = OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0;
    // SAFETY: descriptors are aligned and sized by the OS, token and file
    // handles are held for the duration of AccessCheck.
    unsafe {
        GetKernelObjectSecurity(pin.as_raw_handle(), info, null_mut(), 0, &mut needed);
        if needed == 0 || GetLastError() != ERROR_INSUFFICIENT_BUFFER {
            return Err(io::Error::last_os_error());
        }
        let mut descriptor = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
        let sd = descriptor.as_mut_ptr().cast();
        check(GetKernelObjectSecurity(
            pin.as_raw_handle(),
            info,
            sd,
            needed,
            &mut needed,
        ))?;
        let mut raw = null_mut();
        check(DuplicateToken(
            token.as_raw_handle(),
            SecurityIdentification,
            &mut raw,
        ))?;
        let identity = OwnedHandle::from_raw_handle(raw);
        let mapping = GENERIC_MAPPING {
            GenericRead: FILE_GENERIC_READ,
            GenericWrite: FILE_GENERIC_WRITE,
            GenericExecute: FILE_GENERIC_EXECUTE,
            GenericAll: FILE_ALL_ACCESS,
        };
        let mut privileges = [0usize; 64];
        let mut size = size_of_val(&privileges) as u32;
        let mut granted = 0;
        let mut status = 0;
        check(AccessCheck(
            sd,
            identity.as_raw_handle(),
            0x02000000,
            &mapping,
            privileges.as_mut_ptr().cast(),
            &mut size,
            &mut granted,
            &mut status,
        ))?;
        if status != 0 && granted & mask != 0 {
            eprintln!("NoEnding: unexpected rights 0x{:x}", granted & mask);
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }
}

fn verify_denied(token: &OwnedHandle, home: &Path, mask: u32) -> io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::*;
    if !home.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let open = |rights| {
        std::fs::File::options()
            .access_mode(rights)
            // Avoid implicitly requesting SYNCHRONIZE. Denial of that bit
            // cannot prove denial of the requested individual access right.
            .custom_flags(
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OVERLAPPED,
            )
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&home)
    };
    // Attribute-only opens do not prevent directory replacement.
    let pin = open(FILE_READ_ATTRIBUTES | READ_CONTROL | FILE_LIST_DIRECTORY)?;
    check_dacl(token, &pin, mask)?;
    let meta = pin.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: Only this single-purpose worker thread impersonates the token.
    // No application or user callbacks are run before reverting.
    unsafe {
        check(ImpersonateLoggedOnUser(token.as_raw_handle()))?;
    }
    let unexpected = [
        FILE_TRAVERSE,
        FILE_LIST_DIRECTORY,
        FILE_ADD_FILE,
        FILE_DELETE_CHILD,
        FILE_ADD_SUBDIRECTORY,
        DELETE,
        WRITE_DAC,
        WRITE_OWNER,
    ]
    .into_iter()
    .filter(|rights| rights & mask != 0)
    .find_map(|rights| {
        let error = open(rights).err();
        match error
            .as_ref()
            .and_then(io::Error::raw_os_error)
            .map(|code| code as u32)
        {
            Some(ERROR_ACCESS_DENIED) => None,
            // DELETE_CHILD on the parent can authorize a DELETE open even
            // when check_dacl confirmed the object denies it. Our directory
            // pin excludes FILE_SHARE_DELETE until the job exits. File pins
            // are transient, so sharing conflicts cannot protect files.
            Some(ERROR_SHARING_VIOLATION) if rights == DELETE && meta.is_dir() => None,
            _ => Some((rights, error)),
        }
    });
    // SAFETY: Never continue the worker if the OS cannot revert the thread.
    if unsafe { RevertToSelf() } == 0 {
        std::process::abort();
    }
    if let Some((rights, error)) = unexpected {
        let reason = error.map_or_else(|| "仍可访问".to_owned(), |e| e.to_string());
        eprintln!("NoEnding: Home 隔离检查失败 (0x{rights:x}) {reason}");
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(pin)
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

impl Job {
    #[cfg(test)]
    pub fn start(marker: &Marker, exe: &Path, args: &str, cwd: &Path) -> io::Result<Self> {
        Self::probe(marker, exe, args, cwd, false)
    }

    #[cfg(test)]
    pub fn probe(
        marker: &Marker,
        exe: &Path,
        args: &str,
        cwd: &Path,
        retain_traverse: bool,
    ) -> io::Result<Self> {
        let mut environment = wide(OsStr::new(&format!(
            "SystemRoot={}",
            std::env::var("SystemRoot").map_err(io::Error::other)?
        )));
        environment.push(0);
        Self::launch(
            marker,
            exe,
            args,
            cwd,
            Launch::Detached(environment, retain_traverse),
        )
    }

    fn launch(
        marker: &Marker,
        exe: &Path,
        args: &str,
        cwd: &Path,
        launch: Launch,
    ) -> io::Result<Self> {
        let console = matches!(&launch, Launch::Console(_) | Launch::CodexAcl);
        let (container, block, extra_flags, retain_traverse) = match launch {
            Launch::Console(container) => {
                // CreateProcessAsUserW with a security environment does not
                // inherit a null environment. Forward the worker's already
                // filtered terminal variables in Windows block order.
                let block = container.as_ref().map(|_| {
                    let mut vars = std::env::vars_os().collect::<Vec<_>>();
                    vars.sort_by_key(|(key, _)| key.to_ascii_uppercase());
                    let mut block = Vec::new();
                    for (key, value) in vars {
                        block.extend(key.encode_wide());
                        block.push(b'=' as u16);
                        block.extend(value.encode_wide());
                        block.push(0);
                    }
                    block.push(0);
                    block
                });
                let retain = container.is_some();
                (container, block, 0, retain)
            }
            Launch::CodexAcl => (None, None, 0, true),
            #[cfg(test)]
            Launch::Detached(env, retain) => (None, Some(env), CREATE_NO_WINDOW, retain),
        };
        let token = restricted(marker, retain_traverse)?;
        let home = console.then(|| verify_boundary(&token)).transpose()?;
        let environment = block.as_ref().map_or(null(), |v| v.as_ptr().cast());
        let mut command = wide(OsStr::new(&format!("\"{}\" {args}", exe.display())));
        let exe = wide(exe.as_os_str());
        let cwd = wide(cwd.as_os_str());
        // Inherit this worker's window station and desktop (null lpDesktop).
        // ConPTY provides console I/O even on a service station. Forcing the
        // interactive WinSta0 desktop can block PowerShell initialization
        // there, before its first command runs.
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as _,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: All buffers are live, mutable where required and NUL
        // terminated. Do not run any user code before successful assignment.
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(job);
            check(SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as _,
            ))?;
            // Install the job in the same kernel operation that creates
            // the process. A worker crash cannot strand a suspended child.
            let job_handle = job.as_raw_handle();
            let mut bytes = 0;
            let count = 1 + u32::from(container.is_some());
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes);
            if bytes == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let attrs = storage.as_mut_ptr().cast();
            check(InitializeProcThreadAttributeList(
                attrs, count, 0, &mut bytes,
            ))?;
            let startup = STARTUPINFOEXW {
                StartupInfo: startup,
                lpAttributeList: attrs,
            };
            let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | extra_flags;
            let result = check(UpdateProcThreadAttribute(
                attrs,
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                (&raw const job_handle).cast(),
                size_of::<HANDLE>(),
                null_mut(),
                null(),
            ))
            .and_then(|_| container.as_ref().map_or(Ok(()), |c| c.attach(attrs)))
            .and_then(|_| {
                check(CreateProcessAsUserW(
                    token.as_raw_handle(),
                    exe.as_ptr(),
                    command.as_mut_ptr(),
                    null(),
                    null(),
                    0,
                    flags,
                    environment,
                    cwd.as_ptr(),
                    &startup.StartupInfo,
                    &mut info,
                ))
            });
            DeleteProcThreadAttributeList(attrs);
            result?;
            let process = OwnedHandle::from_raw_handle(info.hProcess);
            let _thread = OwnedHandle::from_raw_handle(info.hThread);
            Ok(Self {
                job,
                process,
                _home: home,
                _container: container,
            })
        }
    }

    #[cfg(test)]
    pub fn wait(&self) -> io::Result<u32> {
        let mut code = 0;
        // SAFETY: self owns the process for the entire wait.
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), 15000) != WAIT_OBJECT_0 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            check(GetExitCodeProcess(self.process.as_raw_handle(), &mut code))?;
        }
        Ok(code)
    }
    pub fn wait_for_count(&self, expected: u32) -> io::Result<()> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: The output structure corresponds to the requested information class.
            unsafe {
                check(QueryInformationJobObject(
                    self.job.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&raw mut info).cast(),
                    size_of_val(&info) as _,
                    null_mut(),
                ))?;
            }
            if info.ActiveProcesses == expected {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    pub fn stop(&self) -> io::Result<()> {
        // SAFETY: The job is unnamed and private to this launch.
        unsafe {
            check(TerminateJobObject(self.job.as_raw_handle(), 1))?;
        }
        self.wait_for_count(0)
    }
}

#[cfg(test)]
#[test]
fn pinned_home_survives_parent_delete_child_access() {
    use super::{isolation::windows::PROTECT_NAMES, windows_acl::Lease};
    use std::{fs, process::Command};
    use windows_sys::Win32::Storage::FileSystem::DELETE;

    let tmp = tempfile::tempdir().unwrap();
    // Like a Windows user profile, grant the owner DELETE_CHILD on the
    // parent only. Do not rely on the permissions inherited from CI's TEMP.
    let result = Command::new(
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/icacls.exe"),
    )
    .arg(tmp.path())
    .args(["/grant", "*S-1-3-4:(DC,RC,WDAC)"])
    .output()
    .unwrap();
    assert!(result.status.success(), "{result:?}");
    let parent = tmp.path().canonicalize().unwrap();
    let home = parent.join("home");
    let moved = parent.join("moved");
    let replacement = parent.join("replacement");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&replacement).unwrap();
    let mut lease = Lease::new().unwrap();
    let token = restricted(&lease.marker, false).unwrap();
    // A sharing conflict alone must never hide a missing deny entry.
    assert!(verify_denied(&token, &home, DELETE).is_err());
    let file = parent.join("file");
    fs::write(&file, b"fixture").unwrap();
    lease.protect_object(&file, DELETE).unwrap();
    assert!(verify_denied(&token, &file, DELETE).is_err());
    lease.protect_object(&home, PROTECT_NAMES).unwrap();
    let pin = verify_denied(&token, &home, PROTECT_NAMES).unwrap();
    // Leave only the worker's handle, even if the host has exited.
    lease.release().unwrap();
    assert!(fs::remove_dir(&home).is_err());
    assert!(fs::rename(&home, &moved).is_err());
    assert!(fs::rename(&replacement, &home).is_err());
    drop(pin);
    fs::rename(&home, &moved).unwrap();
    fs::rename(&replacement, &home).unwrap();
    fs::remove_dir(&home).unwrap();
}

#[cfg(test)]
#[test]
fn owner_cannot_rewrite_the_boundary_and_peer_leases_survive_release() {
    use super::windows_acl::Lease;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::*;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let open = |path: &Path| {
        std::fs::File::options()
            .access_mode(READ_CONTROL | WRITE_DAC)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    };
    let mut first = Lease::new().unwrap();
    let mut second = Lease::new().unwrap();
    let a = restricted(&first.marker, false).unwrap();
    let b = restricted(&second.marker, false).unwrap();
    assert!(check_dacl(&a, &open(&dir), WRITE_DAC).is_err());
    for lease in [&mut first, &mut second] {
        lease
            .protect_object(&dir, WRITE_DAC | DELETE | FILE_DELETE_CHILD)
            .unwrap();
        lease.protect_new_children(&dir, true).unwrap();
    }
    let path = dir.join("atomic");
    std::fs::write(&path, "fixture").unwrap();
    for path in [&dir, &path] {
        check_dacl(&a, &open(path), WRITE_DAC).unwrap();
        check_dacl(&b, &open(path), WRITE_DAC).unwrap();
    }
    first.release().unwrap();
    for path in [&dir, &path] {
        assert!(check_dacl(&a, &open(path), WRITE_DAC).is_err());
        check_dacl(&b, &open(path), WRITE_DAC).unwrap();
    }
    second.release().unwrap();
    for path in [&dir, &path] {
        assert!(check_dacl(&b, &open(path), WRITE_DAC).is_err());
    }
}
