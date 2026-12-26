//! Bind a live IPv4 loopback socket to the installed Tailscale service.
//! Call on a blocking worker while the accepted socket is still open. No
//! forwarded HTTP field is evidence of the local proxy's identity.
use crate::platform::windows_desktop::trust;
use std::{
    ffi::OsString,
    mem::{offset_of, size_of, size_of_val},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::Mutex,
    time::{Duration, Instant},
};
use windows_sys::{
    core::w,
    Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation},
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, STATUS_INFO_LENGTH_MISMATCH},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_MODULE as TcpRow,
            MIB_TCPTABLE_OWNER_MODULE as TcpTable, MIB_TCP_STATE_ESTAB,
            TCP_TABLE_OWNER_MODULE_CONNECTIONS,
        },
        Networking::WinSock::AF_INET,
        System::{Services::*, WindowsProgramming::SYSTEM_PROCESS_INFORMATION as Process},
        UI::Shell::{SHGetFolderPathW, CSIDL_PROGRAM_FILES},
    },
};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Owner {
    pid: u32,
    connected: i64,
}

fn find_owner(rows: &[TcpRow], peer: SocketAddrV4, local: SocketAddrV4) -> Option<Owner> {
    // The *client* row has the reverse orientation of accept(). Addresses
    // and the low 16 bits of ports are in network byte order.
    let mut matching = rows.iter().filter(|r| {
        r.dwState == MIB_TCP_STATE_ESTAB as u32
            && r.dwLocalAddr.to_ne_bytes() == peer.ip().octets()
            && r.dwRemoteAddr.to_ne_bytes() == local.ip().octets()
            && u16::from_be(r.dwLocalPort as u16) == peer.port()
            && u16::from_be(r.dwRemotePort as u16) == local.port()
    });
    let row = matching.next()?;
    (matching.next().is_none() && row.dwOwningPid != 0 && row.liCreateTimestamp > 0).then_some(
        Owner {
            pid: row.dwOwningPid,
            connected: row.liCreateTimestamp,
        },
    )
}

pub(crate) fn loopback_server(stream: &std::net::TcpStream) -> Option<u32> {
    let (SocketAddr::V4(peer), SocketAddr::V4(local)) =
        (stream.peer_addr().ok()?, stream.local_addr().ok()?)
    else {
        return None;
    };
    if *peer.ip() != Ipv4Addr::LOCALHOST || *local.ip() != Ipv4Addr::LOCALHOST {
        return None;
    }
    Some(socket_owner(peer, local)?.pid)
}

fn socket_owner(peer: SocketAddrV4, local: SocketAddrV4) -> Option<Owner> {
    let mut len = 64 * 1024u32;
    for _ in 0..3 {
        if len > 32 * 1024 * 1024 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: u64 storage provides alignment for both table and rows.
        let result = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr().cast(),
                &mut len,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_MODULE_CONNECTIONS,
                0,
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        let start = offset_of!(TcpTable, table);
        let used = len as usize;
        if result != 0 || used > size_of_val(&buf[..]) || used < start {
            return None;
        }
        // The count is a DWORD, followed by ABI padding before the rows.
        let count = unsafe { buf.as_ptr().cast::<u32>().read() } as usize;
        if count > (used - start) / size_of::<TcpRow>() {
            return None;
        }
        // SAFETY: checked the flexible array length, including header padding.
        let rows = unsafe {
            std::slice::from_raw_parts(buf.as_ptr().cast::<u8>().add(start).cast::<TcpRow>(), count)
        };
        return find_owner(rows, peer, local);
    }
    None
}

struct Service(SC_HANDLE);

impl Drop for Service {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

impl Service {
    fn open() -> Option<Self> {
        // No elevation or service control rights.
        let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
        if scm.is_null() {
            return None;
        }
        let manager = Self(scm);
        let handle = unsafe {
            OpenServiceW(
                manager.0,
                w!("Tailscale"),
                SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG,
            )
        };
        (!handle.is_null()).then(|| Self(handle))
    }

    fn pid(&self) -> Option<u32> {
        let mut state = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0;
        let ok = unsafe {
            QueryServiceStatusEx(
                self.0,
                SC_STATUS_PROCESS_INFO,
                (&mut state as *mut SERVICE_STATUS_PROCESS).cast(),
                size_of_val(&state) as u32,
                &mut needed,
            )
        };
        (ok != 0
            && state.dwServiceType == SERVICE_WIN32_OWN_PROCESS
            && state.dwCurrentState == SERVICE_RUNNING
            && state.dwProcessId != 0)
            .then_some(state.dwProcessId)
    }

    fn signed_install(&self) -> bool {
        // QueryServiceConfigW has an 8 KiB maximum. Only accept the standard
        // LocalSystem service, not a wrapper, a PATH entry or a user install.
        let mut buf = [0u64; 1024];
        let config = buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        let mut needed = 0;
        if unsafe { QueryServiceConfigW(self.0, config, size_of_val(&buf) as u32, &mut needed) }
            == 0
        {
            return false;
        }
        let mut dir = [0u16; 260];
        if unsafe {
            SHGetFolderPathW(
                null_mut(),
                CSIDL_PROGRAM_FILES as i32,
                null_mut(),
                0,
                dir.as_mut_ptr(),
            )
        } != 0
        {
            return false;
        }
        let Some(n) = dir.iter().position(|v| *v == 0) else {
            return false;
        };
        let image = PathBuf::from(OsString::from_wide(&dir[..n])).join(r"Tailscale\tailscaled.exe");
        // SAFETY: SCM wrote the config and its NUL-terminated strings into buf.
        let config = unsafe { &*config };
        let string = |p: *const u16| -> Option<String> {
            let offset = (p as usize).checked_sub(buf.as_ptr() as usize)?;
            if offset % 2 != 0 || offset >= size_of_val(&buf) {
                return None;
            }
            let words = unsafe { std::slice::from_raw_parts(p, (size_of_val(&buf) - offset) / 2) };
            let n = words.iter().position(|&c| c == 0)?;
            String::from_utf16(&words[..n]).ok()
        };
        let Some(path) = string(config.lpBinaryPathName) else {
            return false;
        };
        let Some(path) = path.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
            return false;
        };
        string(config.lpServiceStartName)
            .is_some_and(|user| user.eq_ignore_ascii_case("LocalSystem"))
            && image
                .as_os_str()
                .eq_ignore_ascii_case(std::ffi::OsStr::new(path))
            && trust::publisher(&image).is_ok_and(|name| name == "Tailscale Inc.")
    }
}

// The Windows service runs a second copy of itself as a direct child
// (tailscaled_windows.go: babysitProc). Standard accounts cannot OpenProcess
// either protected process. Use kernel metadata from one process snapshot.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Chain {
    service: u32,
    service_start: i64,
    worker: u32,
    worker_start: i64,
}

impl Chain {
    fn owns(&self, owner: Owner) -> bool {
        self.worker == owner.pid
            && self.service_start > 0
            && self.worker_start >= self.service_start
            && self.worker_start <= owner.connected
    }
}

fn daemon_chain(service: u32, worker: u32) -> Option<Chain> {
    let mut len = 1024 * 1024u32;
    for _ in 0..3 {
        if len > 32 * 1024 * 1024 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: aligned storage, bounded by the supplied byte count.
        let result = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                len,
                &mut len,
            )
        };
        if result == STATUS_INFO_LENGTH_MISMATCH {
            continue;
        }
        let used = len as usize;
        if result != 0 || used > size_of_val(&buf[..]) {
            return None;
        }
        let base = buf.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        let mut server_start = None;
        let mut client_start = None;
        while offset.checked_add(size_of::<Process>())? <= used {
            // SAFETY: read only the fixed prefix of this variable-sized record.
            let row = unsafe { base.add(offset).cast::<Process>().read_unaligned() };
            let pid = row.UniqueProcessId as usize;
            if pid == service as usize || pid == worker as usize {
                let name = row.ImageName;
                let start = (name.Buffer as usize).checked_sub(base as usize)?;
                let bytes = name.Length as usize;
                if row.SessionId != 0
                    || bytes % 2 != 0
                    || start % 2 != 0
                    || start.checked_add(bytes)? > used
                {
                    return None;
                }
                // SAFETY: ImageName is a counted UTF-16 string within this snapshot.
                let wide =
                    unsafe { std::slice::from_raw_parts(base.add(start).cast::<u16>(), bytes / 2) };
                if !String::from_utf16(wide)
                    .ok()?
                    .eq_ignore_ascii_case("tailscaled.exe")
                {
                    return None;
                }
                // Win64 SYSTEM_PROCESS_INFORMATION: CreateTime at byte 32,
                // InheritedFromUniqueProcessId follows UniqueProcessId. SDK
                // bindings call these fields Reserved1 and Reserved2.
                let created = i64::from_le_bytes(row.Reserved1[24..32].try_into().ok()?);
                if pid == service as usize {
                    server_start = Some(created);
                }
                if pid == worker as usize {
                    if worker != service && row.Reserved2 as usize != service as usize {
                        return None;
                    }
                    client_start = Some(created);
                }
            }
            if row.NextEntryOffset == 0 || (server_start.is_some() && client_start.is_some()) {
                break;
            }
            if (row.NextEntryOffset as usize) < size_of::<Process>() {
                return None;
            }
            offset = offset.checked_add(row.NextEntryOffset as usize)?;
        }
        return Some(Chain {
            service,
            service_start: server_start?,
            worker,
            worker_start: client_start?,
        });
    }
    None
}

// Only cache the expensive signature decision. Never cache a socket tuple,
// an HTTP result or a PID alone. Serialise cold checks across parallel requests.
fn verified(service: &Service, chain: Chain) -> bool {
    static CACHE: Mutex<Option<(Chain, Instant, bool)>> = Mutex::new(None);
    let Ok(mut cached) = CACHE.lock() else {
        return false;
    };
    if let Some((key, when, valid)) = *cached {
        if key == chain && when.elapsed() < Duration::from_secs(if valid { 300 } else { 5 }) {
            return valid;
        }
    }
    let valid =
        service.signed_install() && daemon_chain(chain.service, chain.worker) == Some(chain);
    *cached = Some((chain, Instant::now(), valid));
    valid
}

pub(super) fn trusted_proxy(peer: SocketAddr, local: SocketAddr) -> bool {
    let (SocketAddr::V4(peer), SocketAddr::V4(local)) = (peer, local) else {
        return false;
    };
    if *peer.ip() != Ipv4Addr::LOCALHOST
        || *local.ip() != Ipv4Addr::LOCALHOST
        || peer.port() == 0
        || local.port() == 0
        || peer == local
    {
        return false;
    }
    let Some(owner) = socket_owner(peer, local) else {
        return false;
    };
    let Some(service) = Service::open() else {
        return false;
    };
    let Some(pid) = service.pid() else {
        return false;
    };
    let Some(chain) = daemon_chain(pid, owner.pid) else {
        return false;
    };
    chain.owns(owner)
        && verified(&service, chain)
        && service.pid() == Some(pid)
        && socket_owner(peer, local) == Some(owner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    #[test]
    #[cfg_attr(all(windows, feature = "embedded-tests"), ignore = "TCP owner table")]
    fn ordinary_loopback_owner_is_known_but_not_serve() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, peer) = listener.accept().unwrap();
        let local = stream.local_addr().unwrap();
        assert_eq!(peer, client.local_addr().unwrap());
        let (SocketAddr::V4(p), SocketAddr::V4(l)) = (peer, local) else {
            panic!()
        };
        assert_eq!(socket_owner(p, l).unwrap().pid, std::process::id());
        assert!(!trusted_proxy(peer, local));
        assert!(!trusted_proxy(local, local));
    }

    #[test]
    fn one_established_client_row_must_match_the_whole_tuple() {
        let p = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 49153);
        let l = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 17863);
        assert!(!trusted_proxy("[::1]:1234".parse().unwrap(), l.into()));
        assert!(!trusted_proxy("192.0.2.1:1234".parse().unwrap(), l.into()));
        let row = TcpRow {
            dwState: MIB_TCP_STATE_ESTAB as u32,
            dwLocalAddr: u32::from_ne_bytes(p.ip().octets()),
            dwRemoteAddr: u32::from_ne_bytes(l.ip().octets()),
            dwLocalPort: u32::from(p.port().to_be()),
            dwRemotePort: u32::from(l.port().to_be()),
            dwOwningPid: 42,
            liCreateTimestamp: 300,
            ..Default::default()
        };
        assert_eq!(
            find_owner(&[row], p, l),
            Some(Owner {
                pid: 42,
                connected: 300
            })
        );
        assert_eq!(find_owner(&[row], l, p), None);
        assert_eq!(find_owner(&[row, row], p, l), None);
        for bad in [
            TcpRow {
                dwRemoteAddr: 0,
                ..row
            },
            TcpRow {
                dwLocalAddr: 0,
                ..row
            },
            TcpRow {
                dwRemotePort: 0,
                ..row
            },
            TcpRow {
                dwLocalPort: 0,
                ..row
            },
            TcpRow {
                dwOwningPid: 0,
                ..row
            },
            TcpRow { dwState: 1, ..row },
            TcpRow {
                liCreateTimestamp: 0,
                ..row
            },
        ] {
            assert_eq!(find_owner(&[bad], p, l), None);
        }
    }

    #[test]
    fn rejects_worker_or_parent_pid_reuse() {
        let chain = Chain {
            service: 40,
            worker: 42,
            service_start: 100,
            worker_start: 200,
        };
        let owner = Owner {
            pid: 42,
            connected: 300,
        };
        assert!(chain.owns(owner));
        assert!(!Chain {
            worker_start: 301,
            ..chain
        }
        .owns(owner));
        assert!(!Chain {
            service_start: 201,
            ..chain
        }
        .owns(owner));
        assert!(!Chain {
            worker: 43,
            ..chain
        }
        .owns(owner));
    }
}
