use super::{err, Buffer};
use crate::platform::exec_resolver;
use std::{
    net::{IpAddr, SocketAddr, TcpStream},
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use url::{Host, Url};

pub(super) fn addresses(url: &str) -> Result<Vec<SocketAddr>, String> {
    let invalid = "应用地址必须是本机回环 HTTP 或 HTTPS 地址";
    let url = Url::parse(url).map_err(|_| invalid)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid.into());
    }
    let port = url
        .port_or_known_default()
        .filter(|p| *p != 0)
        .ok_or(invalid)?;
    let ips = match url.host() {
        Some(Host::Domain("localhost")) => vec![
            IpAddr::from([127, 0, 0, 1]),
            IpAddr::from([0u16, 0, 0, 0, 0, 0, 0, 1]),
        ],
        Some(Host::Ipv4(ip)) if ip.is_loopback() => vec![ip.into()],
        Some(Host::Ipv6(ip)) if ip.is_loopback() => vec![ip.into()],
        _ => return Err(invalid.into()),
    };
    Ok(ips
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .collect())
}

pub(super) fn resolve_port(
    pattern: &str,
    args: &[String],
) -> Result<(String, Vec<String>), String> {
    let preview = pattern.replace("{port}", "12345");
    let host = addresses(&preview)?[0].ip();
    let port = if pattern.contains("{port}") {
        std::net::TcpListener::bind((host, 0))
            .map_err(err)?
            .local_addr()
            .map_err(err)?
            .port()
    } else {
        addresses(pattern)?[0].port()
    }
    .to_string();
    Ok((
        pattern.replace("{port}", &port),
        args.iter()
            .map(|arg| arg.replace("{port}", &port))
            .collect(),
    ))
}

pub(super) fn listening(addrs: &[SocketAddr]) -> bool {
    addrs
        .iter()
        .any(|a| TcpStream::connect_timeout(a, Duration::from_millis(100)).is_ok())
}

pub(super) struct Service {
    child: Child,
    group: Group,
}

impl Service {
    pub(super) fn start(cwd: &Path, args: &[String], log: &Buffer) -> Result<Self, String> {
        let name = args
            .first()
            .filter(|s| !s.trim().is_empty())
            .ok_or("缺少服务启动命令")?;
        let program = if name.contains(['/', '\\']) {
            cwd.join(name)
        } else {
            exec_resolver::resolve_executable(name).ok_or("找不到服务启动程序")?
        };
        if !program.is_absolute() {
            return Err("请配置服务程序的绝对路径".into());
        }
        #[cfg(windows)]
        if !program
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return Err("请配置 .exe 服务程序".into());
        }
        let mut cmd = Command::new(program);
        cmd.current_dir(cwd)
            .args(&args[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Do not hand desktop credentials or agent connection details to apps.
        cmd.env_clear();
        for key in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "SystemRoot",
            "TEMP",
            "TMP",
            "TMPDIR",
            "LANG",
            "LC_ALL",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        #[cfg(target_os = "macos")]
        exec_resolver::use_cli_node(&mut cmd);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd.spawn().map_err(err)?;
        #[cfg(unix)]
        let group = Group(child.id());
        #[cfg(windows)]
        let group = {
            use std::os::windows::io::AsRawHandle;
            Group::attach(child.as_raw_handle()).map_err(|e| {
                let _ = child.kill();
                let _ = child.wait();
                e
            })?
        };
        log.drain(child.stdout.take().unwrap());
        log.drain(child.stderr.take().unwrap());
        Ok(Self { child, group })
    }

    pub(super) fn exited(&mut self, log: &Buffer) -> bool {
        if let Ok(Some(status)) = self.child.try_wait() {
            log.append(format!("\n服务已退出（{status}）\n").as_bytes());
            return true;
        }
        false
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.group.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
pub(super) struct Group(pub(super) u32);
#[cfg(unix)]
impl Group {
    pub(super) fn terminate(&self) {
        if self.0 > 1 {
            unsafe extern "C" {
                fn kill(pid: i32, signal: i32) -> i32;
            }
            // Each service starts a new process group. A PTY creates a new session.
            unsafe {
                kill(-(self.0 as i32), 9);
            }
        }
    }
}

#[cfg(windows)]
pub(super) struct Group(std::os::windows::io::OwnedHandle);
#[cfg(windows)]
impl Group {
    pub(super) fn attach(process: std::os::windows::io::RawHandle) -> Result<Self, String> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        // Only this runtime owns the job. Closing it also kills descendants
        // when the desktop process is terminated without running shutdown.
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return Err(err(std::io::Error::last_os_error()));
            }
            let job = Self(std::os::windows::io::OwnedHandle::from_raw_handle(raw));
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as _,
            ) == 0
                || AssignProcessToJobObject(raw, process) == 0
            {
                return Err(err(std::io::Error::last_os_error()));
            }
            Ok(job)
        }
    }
    pub(super) fn terminate(&self) {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }
}
