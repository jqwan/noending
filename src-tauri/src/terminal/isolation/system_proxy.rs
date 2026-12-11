use core_foundation::{
    base::{CFType, TCFType},
    dictionary::{CFDictionary, CFDictionaryRef},
    number::CFNumber,
    string::CFString,
};
use std::{collections::BTreeSet, ffi::c_void, net::IpAddr, ptr};

#[link(name = "SystemConfiguration", kind = "framework")]
extern "C" {
    fn SCDynamicStoreCopyProxies(store: *const c_void) -> CFDictionaryRef;
}

type Settings = CFDictionary<CFType, CFType>;

/// agy consults the active macOS proxy settings even in a fresh tool Home.
/// Take a snapshot at launch, before compiling the terminal's Seatbelt profile.
pub(super) fn loopback_ports() -> BTreeSet<u16> {
    // A NULL store requests the default configuration. The Copy result is owned.
    let settings = unsafe { SCDynamicStoreCopyProxies(ptr::null()) };
    if settings.is_null() {
        return BTreeSet::new();
    }
    configured_ports(&unsafe { Settings::wrap_under_create_rule(settings) })
}

fn configured_ports(settings: &Settings) -> BTreeSet<u16> {
    let value = |key: String| settings.find(CFString::new(&key).as_CFTypeRef());
    ["HTTP", "HTTPS", "SOCKS"]
        .into_iter()
        .filter_map(|kind| {
            let enabled = value(format!("{kind}Enable"))?
                .downcast::<CFNumber>()?
                .to_i32()?;
            if enabled != 1 {
                return None;
            }
            let host = value(format!("{kind}Proxy"))?
                .downcast::<CFString>()?
                .to_string();
            let host = host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(&host);
            if !host.eq_ignore_ascii_case("localhost")
                && !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
            {
                return None;
            }
            let port = value(format!("{kind}Port"))?
                .downcast::<CFNumber>()?
                .to_i64()?;
            u16::try_from(port).ok().filter(|p| *p != 0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_only_enabled_loopback_proxy_ports() {
        let settings = |entries: &[(&str, i32, &str, i32)]| {
            let mut pairs = Vec::new();
            for (kind, enabled, host, port) in entries {
                for (suffix, val) in [
                    ("Enable", CFNumber::from(*enabled).as_CFType()),
                    ("Proxy", CFString::new(host).as_CFType()),
                    ("Port", CFNumber::from(*port).as_CFType()),
                ] {
                    pairs.push((CFString::new(&format!("{kind}{suffix}")).as_CFType(), val));
                }
            }
            configured_ports(&Settings::from_CFType_pairs(&pairs))
        };
        assert_eq!(
            settings(&[
                ("HTTPS", 1, "127.0.0.1", 7897),
                ("HTTP", 1, "localhost", 7897),
                ("SOCKS", 1, "::1", 1080)
            ]),
            BTreeSet::from([1080, 7897])
        );
        assert!(settings(&[
            ("HTTP", 0, "localhost", 8000),
            ("HTTPS", 1, "proxy.example", 443),
            ("SOCKS", 1, "127.0.0.1", 65536)
        ])
        .is_empty());
    }
}
