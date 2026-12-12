//! Restricted primary token and a kill-on-close job. No impersonation or
//! adjustment of the desktop token, and no inheritable host handles.
use std::{
    ffi::OsStr,
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER, HANDLE, WAIT_OBJECT_0},
    Security::*,
    System::{JobObjects::*, SystemServices::SE_GROUP_ENABLED, Threading::*},
};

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
pub(super) struct Marker([u32; 6]);
impl Marker {
    pub fn new() -> io::Result<Self> {
        let id = uuid::Uuid::new_v4();
        let (a, b, c, d) = id.as_fields();
        let mut sid = Self([0; 6]);
        // SAFETY: 8-byte SID header followed by four DWORD subauthorities.
        unsafe {
            check(InitializeSid(
                sid.0.as_mut_ptr().cast(),
                &SECURITY_NT_AUTHORITY,
                4,
            ))?;
        }
        sid.0[2..].copy_from_slice(&[
            21,
            a,
            (b as u32) << 16 | c as u32,
            u32::from_le_bytes(d[..4].try_into().unwrap()),
        ]);
        Ok(sid)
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

fn restricted(marker: &Marker) -> io::Result<OwnedHandle> {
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
        // DISABLE_MAX_PRIVILEGE leaves traverse bypass enabled. Remove it
        // even for children with independent (non-inheriting) file ACLs.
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
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

impl Job {
    pub fn start(marker: &Marker, exe: &Path, args: &str, cwd: &Path) -> io::Result<Self> {
        let token = restricted(marker)?;
        let mut environment = wide(OsStr::new(&format!(
            "SystemRoot={}",
            std::env::var("SystemRoot").map_err(io::Error::other)?
        )));
        environment.push(0);
        let mut command = wide(OsStr::new(&format!("\"{}\" {args}", exe.display())));
        let exe = wide(exe.as_os_str());
        let cwd = wide(cwd.as_os_str());
        let mut desktop = wide(OsStr::new(r"winsta0\default"));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as _,
            lpDesktop: desktop.as_mut_ptr(),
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
            check(CreateProcessAsUserW(
                token.as_raw_handle(),
                exe.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                environment.as_ptr().cast(),
                cwd.as_ptr(),
                &startup,
                &mut info,
            ))?;
            let process = OwnedHandle::from_raw_handle(info.hProcess);
            let _thread = OwnedHandle::from_raw_handle(info.hThread);
            if AssignProcessToJobObject(job.as_raw_handle(), info.hProcess) == 0
                || ResumeThread(info.hThread) == u32::MAX
            {
                let error = io::Error::last_os_error();
                TerminateProcess(info.hProcess, 1);
                return Err(error);
            }
            Ok(Self { job, process })
        }
    }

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
