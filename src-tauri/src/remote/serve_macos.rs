//! Check the live client of the accepted IPv4 loopback socket. A local process
//! can use the same headers as Serve, so headers alone are never sufficient.
use std::net::{Ipv4Addr, SocketAddr};
use std::os::raw::c_char;

extern "C" {
    fn noending_native_desktop_verify_code(pid: libc::pid_t, requirement: *const c_char) -> bool;
}

#[derive(PartialEq, Eq)]
struct SocketOwner {
    pid: i32,
    generation: u64,
}

pub(super) fn trusted_proxy(peer: SocketAddr, local: SocketAddr) -> bool {
    if peer.ip() != Ipv4Addr::LOCALHOST || local.ip() != Ipv4Addr::LOCALHOST {
        return false;
    }
    let Some(owner) = owner(peer.port(), local.port()) else {
        return false;
    };
    let requirement=c"anchor apple generic and certificate leaf[subject.OU] = \"W5364U7YZB\" and (identifier \"io.tailscale.ipn.macsys.network-extension\" or identifier \"io.tailscale.ipn.macos.network-extension\")";
    // Security.framework checks the running code, not a filename. Recheck
    // the exact kernel socket generation after the signature lookup.
    (unsafe { noending_native_desktop_verify_code(owner.pid, requirement.as_ptr()) })
        && self::owner(peer.port(), local.port()) == Some(owner)
}

fn owner(peer: u16, local: u16) -> Option<SocketOwner> {
    let name = c"net.inet.tcp.pcblist_n";
    let mut size = 0;
    // SAFETY: sysctl reports the required size, then writes at most the
    // supplied buffer size. A growing table is retried once.
    for _ in 0..2 {
        unsafe {
            if libc::sysctlbyname(
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            ) != 0
                || size > 64 * 1024 * 1024
            {
                return None;
            }
            size += 16384;
            let mut buf = vec![0u8; size];
            if libc::sysctlbyname(
                name.as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            ) == 0
            {
                return parse(buf.get(..size)?, peer, local);
            }
        }
    }
    None
}

// Darwin pcblist_n (bsd/netinet/in_pcb.h and bsd/sys/socketvar.h).
// Length-tagged records, 8-byte alignment, 4-byte packed fields. Match both
// addresses and ports, the PCB handle, AF_INET/TCP and ESTABLISHED. Reject
// unknown layouts, ambiguous results and truncated snapshots.
fn parse(mut b: &[u8], peer: u16, local: u16) -> Option<SocketOwner> {
    fn word(b: &[u8], i: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(b.get(i..i + 4)?.try_into().ok()?))
    }
    if word(b, 0)? != 24 {
        return None;
    }
    b = b.get(24..)?;
    let mut pcb = None;
    let mut sock = None;
    let mut found = None;
    while b.len() > 24 {
        let len = word(b, 0)? as usize;
        if len < 8 {
            return None;
        }
        let row = b.get(..len)?;
        b = b.get(len.next_multiple_of(8)..)?;
        match word(row, 4)? {
            16 => {
                sock = None;
                pcb = (len == 104
                    && row[16..18] == local.to_be_bytes()
                    && row[18..20] == peer.to_be_bytes()
                    && row[44] & 1 != 0
                    && row[60..64] == Ipv4Addr::LOCALHOST.octets()
                    && row[76..80] == Ipv4Addr::LOCALHOST.octets())
                .then(|| &row[8..16]);
            }
            1 if pcb.is_some()
                && len == 104
                && pcb == Some(&row[28..36])
                && word(row, 36)? == libc::IPPROTO_TCP as u32
                && word(row, 40)? == libc::AF_INET as u32 =>
            {
                let pid = word(row, 68)? as i32;
                if pid > 1 {
                    sock = Some(SocketOwner {
                        pid,
                        generation: u64::from_ne_bytes(row[76..84].try_into().ok()?),
                    })
                }
            }
            32 if sock.is_some() && word(row, 36)? == 4 => {
                if found.is_some() {
                    return None;
                }
                found = sock.take();
            }
            _ => (),
        }
    }
    if b.len() != 24 || word(b, 0)? != 24 {
        return None;
    }
    found
}

#[cfg(test)]
#[test]
fn direct_loopback_is_not_serve() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let local = listener.local_addr().unwrap();
    let _client = std::net::TcpStream::connect(local).unwrap();
    let (_stream, peer) = listener.accept().unwrap();
    assert_eq!(
        owner(peer.port(), local.port()).map(|o| o.pid as u32),
        Some(std::process::id())
    );
    assert!(!trusted_proxy(peer, local));
    assert!(parse(&[0; 16], 1, 2).is_none());
}
