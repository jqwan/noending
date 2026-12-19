//! Read-only detection; configuring Serve is a separate, explicit user action.
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, net::IpAddr, sync::Arc};

#[derive(Clone, Serialize)]
pub(super) struct Status {
    #[serde(skip)]
    pub network: Arc<super::identity::Network>,
    pub state: &'static str,
    pub message: &'static str,
    pub dns_name: Option<String>,
    // Internal routing only. Never expose other machines through remote_status.
    #[serde(skip)]
    routes: Arc<BTreeMap<String, Vec<IpAddr>>>,
    // Personal clients require an unambiguous peer in our own tailnet. The
    // collaboration protocol's legacy DNS fallback must never apply here.
    #[serde(skip)]
    clients: Arc<BTreeMap<String, Vec<IpAddr>>>,
}
impl Status {
    pub fn new(state: &'static str, message: &'static str) -> Self {
        Self {
            state,
            network: Arc::default(),
            message,
            dns_name: None,
            routes: Arc::default(),
            clients: Arc::default(),
        }
    }

    // None means no address table was supplied (legacy DNS resolution).
    // Empty means a missing, invalid or ambiguous entry in an authoritative
    // table. Never fall back to DNS for that host.
    pub(super) fn addresses(&self, host: &str) -> Option<&[IpAddr]> {
        if self.state == "not_logged_in" || !valid_dns(host) {
            return Some(&[]);
        }
        if self.routes.is_empty() {
            return None;
        }
        Some(self.routes.get(host).map(Vec::as_slice).unwrap_or_default())
    }

    #[cfg(test)]
    pub(super) fn client_origins(&self) -> Vec<String> {
        self.clients.keys().cloned().collect()
    }

    pub(super) fn client_addresses(&self, origin: &str) -> Option<&[IpAddr]> {
        self.clients.get(origin).map(Vec::as_slice)
    }
}

pub(super) fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            u32::from(a) >> 22 == u32::from(std::net::Ipv4Addr::new(100, 64, 0, 0)) >> 22
        }
        IpAddr::V6(a) => a.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

fn snapshot(status: &Value) -> BTreeMap<String, Vec<IpAddr>> {
    use std::collections::btree_map::Entry;
    let mut routes = BTreeMap::<String, Vec<IpAddr>>::new();
    let mut has_table = false;
    let peers = status["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|v| v.values());
    for node in std::iter::once(&status["Self"]).chain(peers) {
        let Some(name) = node["DNSName"].as_str() else {
            continue;
        };
        let host = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
        if !valid_dns(&host) {
            continue;
        }
        let ips = &node["TailscaleIPs"];
        has_table |= !ips.is_null() && !ips.as_array().is_some_and(Vec::is_empty);
        match routes.entry(host) {
            // A node name must identify exactly one device, including Self.
            Entry::Occupied(mut entry) => entry.get_mut().clear(),
            Entry::Vacant(entry) => {
                let mut addresses = Vec::new();
                for value in ips.as_array().into_iter().flatten() {
                    if let Some(ip) = value
                        .as_str()
                        .and_then(|s| s.parse().ok())
                        .filter(|ip| private(*ip))
                    {
                        if !addresses.contains(&ip) {
                            addresses.push(ip);
                        }
                    }
                }
                entry.insert(addresses);
            }
        }
    }
    if !has_table {
        routes.clear();
    }
    routes
}

pub(super) fn probe(port: Option<u16>) -> (Status, Option<String>) {
    let status = match run(&["status", "--json"]) {
        Ok(v) => v,
        Err(state) => return (state, None),
    };
    detect(&status, port, || run(&["serve", "status", "--json"]).ok())
}

// Outbound access does not require Serve or a running local HTTP listener.
pub(super) fn client_network() -> Result<Status, String> {
    let raw = run(&["status", "--json"]).map_err(|status| status.message.to_owned())?;
    let (status, _) = detect(&raw, None, || None);
    if status.state == "not_logged_in" {
        return Err(status.message.to_owned());
    }
    Ok(status)
}

#[derive(Default)]
struct PersonalRoutes {
    peers: BTreeMap<String, Vec<IpAddr>>,
    local: Vec<IpAddr>,
}

fn client_routes(status: &Value, routes: &BTreeMap<String, Vec<IpAddr>>) -> PersonalRoutes {
    let mut clients = PersonalRoutes::default();
    let normalize = |s: &str| s.strip_suffix('.').unwrap_or(s).to_ascii_lowercase();
    let Some(local) = status["Self"]["DNSName"].as_str().map(normalize) else {
        return clients;
    };
    let Some((_, suffix)) = local.split_once('.') else {
        return clients;
    };
    if !valid_dns(&local)
        || !valid_dns(suffix)
        || status["CurrentTailnet"]["MagicDNSSuffix"]
            .as_str()
            .or_else(|| status["MagicDNSSuffix"].as_str())
            .is_some_and(|s| !s.is_empty() && normalize(s) != suffix)
    {
        return clients;
    }
    let mut seen = std::collections::HashSet::new();
    let mut conflicts = std::collections::HashSet::new();
    for ip in routes.values().flatten() {
        if !seen.insert(ip) {
            conflicts.insert(ip);
        }
    }
    let peers = status["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|p| p.values());
    for node in std::iter::once(&status["Self"]).chain(peers) {
        let Some(host) = node["DNSName"].as_str().map(normalize) else {
            continue;
        };
        let Some(ips) = routes.get(&host) else {
            continue;
        };
        if host.split_once('.').map(|p| p.1) != Some(suffix)
            || ips.is_empty()
            || ips.iter().any(|ip| conflicts.contains(ip))
            || !node["TailscaleIPs"].as_array().is_some_and(|values| {
                values.iter().all(|value| {
                    value
                        .as_str()
                        .and_then(|s| s.parse().ok())
                        .is_some_and(private)
                })
            })
        {
            continue;
        }
        if host == local {
            // Serve can forward a request from this device. It is an inbound
            // identity only, never a workspace to discover or connect to.
            if node["Online"].as_bool() == Some(true) {
                clients.local = ips.clone();
            }
        } else {
            clients.peers.insert(format!("https://{host}"), ips.clone());
        }
    }
    clients
}

// A joining workspace only needs outbound access. Keep its current network
// map even if this machine has no Serve rule or the Serve query failed.
pub(super) fn detect(
    status: &Value,
    port: Option<u16>,
    serve: impl FnOnce() -> Option<Value>,
) -> (Status, Option<String>) {
    if status["BackendState"] != "Running" {
        return (
            Status::new(
                "not_logged_in",
                "Tailscale 未登录或未连接，请在 Tailscale 中检查。",
            ),
            None,
        );
    }
    let (mut verdict, origin) = match serve() {
        Some(serve) => inspect(status, &serve, port),
        None => (
            Status::new("unavailable", "无法确认 Tailscale Serve 状态。"),
            None,
        ),
    };
    verdict.routes = Arc::new(snapshot(status));
    let clients = client_routes(status, &verdict.routes);
    verdict.clients = Arc::new(clients.peers);
    verdict.network = Arc::new(super::identity::Network::from_map(
        status,
        &verdict.clients,
        &clients.local,
    ));
    (verdict, origin)
}

fn run(args: &[&str]) -> Result<Value, Status> {
    use std::{
        io::Read,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    // No shell, no config writes, no interactive login. GUI installs may not
    // populate the desktop process PATH.
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    candidates.extend(
        [
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            "/opt/homebrew/bin/tailscale",
            "/usr/local/bin/tailscale",
        ]
        .map(Into::into),
    );
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("ProgramFiles") {
        candidates.push(
            std::path::PathBuf::from(path)
                .join("Tailscale")
                .join("tailscale.exe"),
        );
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    candidates.push("tailscale".into());
    let unavailable = || Status::new("unavailable", "Tailscale 当前不可用，请检查应用状态。");
    let mut child = None;
    for executable in candidates {
        let mut cmd = Command::new(executable);
        // The macOS app bundle selects GUI or CLI mode from its environment.
        #[cfg(target_os = "macos")]
        cmd.env("TAILSCALE_BE_CLI", "1");
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        match cmd.spawn() {
            Ok(process) => {
                child = Some(process);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(unavailable()),
        }
    }
    let Some(mut child) = child else {
        return Err(Status::new(
            "not_installed",
            "未找到 Tailscale 命令，请安装并确认 CLI 可用。",
        ));
    };
    const LIMIT: u64 = 4 * 1024 * 1024;
    let stdout = child.stdout.take().ok_or_else(unavailable)?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let exit = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(unavailable());
            }
        }
    };
    let bytes = reader
        .join()
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    if !exit.success() || bytes.len() as u64 > LIMIT {
        return Err(unavailable());
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| Status::new("unavailable", "无法读取 Tailscale 状态。"))
}

fn inspect(status: &Value, serve: &Value, port: Option<u16>) -> (Status, Option<String>) {
    let Some(dns) = status["Self"]["DNSName"]
        .as_str()
        .map(|s| s.trim_end_matches('.'))
        .filter(|s| valid_dns(s))
    else {
        return (Status::new("unavailable", "无法确认私网 DNS 名称。"), None);
    };
    let mut verdict = Status::new(
        "serve_needed",
        "请在 Tailscale 中配置此回环端口的私有 HTTPS Serve。",
    );
    verdict.dns_name = Some(dns.into());
    let Some(port) = port else {
        return (verdict, None);
    };
    let host = format!("{dns}:443");
    let proxy = format!("http://127.0.0.1:{port}");
    // Conservative: only recognize the default private HTTPS root mapping.
    // A user-owned different route is not ours to modify.
    // Inspect both persistent and reported foreground sessions. A matching
    // proxy proves routing only, never ownership of the rule.
    let foreground = &serve["Foreground"];
    if !(foreground.is_null() || foreground.is_object()) {
        return (
            Status::new("unavailable", "无法确认前台 Serve 配置结构。"),
            None,
        );
    }
    let configs =
        std::iter::once(serve).chain(foreground.as_object().into_iter().flat_map(|v| v.values()));
    let mut relevant = Vec::new();
    for config in configs {
        if !(config.is_object() || config.is_null()) {
            return (
                Status::new("unavailable", "无法确认 Serve 配置结构。"),
                None,
            );
        }
        let web_at_port = config["Web"]
            .as_object()
            .is_some_and(|entries| entries.keys().any(|key| key.ends_with(":443")));
        let funnel_at_port = config["AllowFunnel"].as_object().is_some_and(|entries| {
            entries
                .iter()
                .any(|(key, v)| key.ends_with(":443") && v.as_bool() == Some(true))
        });
        if funnel_at_port {
            verdict.state = "conflict";
            verdict.message = "检测到该 HTTPS 端口使用 Funnel，不能用于 NoEnding 私有联机。";
            return (verdict, None);
        }
        if !config["TCP"]["443"].is_null() || web_at_port {
            relevant.push(config);
        }
    }
    if relevant.is_empty() {
        return (verdict, None);
    }
    if let [config] = relevant.as_slice() {
        let handlers = &config["Web"][&host]["Handlers"];
        if config["TCP"]["443"]["HTTPS"].as_bool() == Some(true)
            && handlers.as_object().is_some_and(|h| h.len() == 1)
            && handlers["/"]["Proxy"].as_str() == Some(&proxy)
        {
            verdict.state = "ready";
            verdict.message = "检测到此回环端口的私有 HTTPS Serve 配置。";
            return (verdict, Some(format!("https://{dns}")));
        }
    }
    verdict.state = "conflict";
    verdict.message = "此 HTTPS 端口已有其他配置，请勿覆盖。";
    (verdict, None)
}

pub(super) fn valid_dns(s: &str) -> bool {
    s.ends_with(".ts.net")
        && s.len() <= 253
        && s.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn foreground_rules_are_not_mistaken_for_an_unconfigured_port() {
        let dns = "sample.tail.ts.net";
        let status = json!({"Self":{"DNSName":format!("{dns}.")}});
        let matched = json!({"TCP":{"443":{"HTTPS":true}},"Web":{(format!("{dns}:443")):{"Handlers":{"/":{"Proxy":"http://127.0.0.1:17863"}}}}});
        let foreground = json!({"Foreground":{"session":matched.clone()}});
        assert_eq!(inspect(&status, &foreground, Some(17863)).0.state, "ready");
        assert_eq!(
            inspect(&status, &foreground, Some(17864)).0.state,
            "conflict"
        );
        let mut two = matched.clone();
        two["Foreground"] = json!({"session":matched});
        assert_eq!(inspect(&status, &two, Some(17863)).0.state, "conflict");
    }

    #[test]
    fn only_matching_private_https_is_ready() {
        let name = "sample.tail.ts.net";
        let state = json!({"Self":{"DNSName":format!("{name}.")}});
        let mut serve = json!({"TCP":{"443":{"HTTPS":true}},"Web":{(format!("{name}:443")):{"Handlers":{"/":{"Proxy":"http://127.0.0.1:17863"}}}}});
        assert_eq!(
            inspect(&state, &serve, Some(17863)).1,
            Some(format!("https://{name}"))
        );
        assert_eq!(inspect(&state, &serve, Some(17862)).0.state, "conflict");
        serve["AllowFunnel"] = json!({(format!("{name}:443")):true});
        assert_eq!(inspect(&state, &serve, Some(17863)).0.state, "conflict");
        assert!(inspect(&state, &serve, Some(17863)).1.is_none());
    }

    #[test]
    fn personal_routes_require_same_tailnet_unique_peer_and_private_addresses() {
        let mut raw = json!({
            "BackendState":"Running",
            "CurrentTailnet":{"MagicDNSSuffix":"tail.ts.net"},
            "Self":{"Online":true,"DNSName":"desk.tail.ts.net.", "TailscaleIPs":["100.64.1.1"]},
            "Peer":{
                "a":{"DNSName":"Z.tail.ts.net.", "TailscaleIPs":["100.64.1.2","fd7a:115c:a1e0::2"]},
                "b":{"DNSName":"a.tail.ts.net.", "TailscaleIPs":["100.64.1.3"], "Online":false},
                "c":{"DNSName":"bad.tail.ts.net.", "TailscaleIPs":["100.64.1.4","127.0.0.1"]},
                "d":{"DNSName":"foreign.other.ts.net.", "TailscaleIPs":["100.64.2.1"]},
                "e":{"DNSName":"alias.tail.ts.net.", "TailscaleIPs":["100.64.1.1"]},
                "f":{"DNSName":"unknown.tail.ts.net."},
                "g":{"DNSName":"dup.tail.ts.net.", "TailscaleIPs":["100.64.1.5"]},
                "h":{"DNSName":"DUP.tail.ts.net", "TailscaleIPs":["100.64.1.6"]}
            }
        });
        let discover = |status: &Value| detect(status, None, || None).0;
        let local_ips = |s: &Value| client_routes(s, &snapshot(s)).local;
        // The alias shares our address. Neither side may claim it.
        assert!(local_ips(&raw).is_empty());
        let routes = discover(&raw);
        assert_eq!(
            routes.client_origins(),
            ["https://a.tail.ts.net", "https://z.tail.ts.net"]
        );
        assert_eq!(
            routes.client_addresses("https://z.tail.ts.net").unwrap(),
            [
                "100.64.1.2".parse::<IpAddr>().unwrap(),
                "fd7a:115c:a1e0::2".parse().unwrap()
            ]
        );
        for origin in [
            "https://desk.tail.ts.net",
            "https://z.tail.ts.net:443",
            "https://z.tail.ts.net/",
            "https://Z.tail.ts.net",
            "http://z.tail.ts.net",
        ] {
            assert!(routes.client_addresses(origin).is_none());
        }
        assert!(!serde_json::to_string(&routes)
            .unwrap()
            .contains("z.tail.ts.net"));
        raw["Peer"].as_object_mut().unwrap().remove("e");
        assert_eq!(local_ips(&raw), ["100.64.1.1".parse::<IpAddr>().unwrap()]);
        raw["Self"]["Online"] = json!(false);
        assert!(local_ips(&raw).is_empty());
        raw["Self"]["Online"] = json!(true);
        raw["CurrentTailnet"]["MagicDNSSuffix"] = json!("other.ts.net");
        assert!(local_ips(&raw).is_empty());
        assert!(discover(&raw).client_origins().is_empty());
        raw["CurrentTailnet"] = Value::Null;
        raw["BackendState"] = json!("Stopped");
        assert!(discover(&raw).client_origins().is_empty());
    }

    #[test]
    fn network_map_survives_missing_serve_but_never_crosses_the_ui_or_logout() {
        let mut raw = json!({
            "BackendState":"Running",
            "Self":{"DNSName":"home.tail.ts.net.","TailscaleIPs":["100.70.1.1"]},
            "Peer":{"peer-id":{
                "DNSName":"friend.tail.ts.net.",
                "TailscaleIPs":["100.70.1.2","fd7a:115c:a1e0::2","100.70.1.2","127.0.0.1","not an IP"]
            }}
        });
        for serve in [Some(json!({})), None] {
            let (status, origin) = detect(&raw, Some(17863), || serve);
            assert!(origin.is_none());
            assert_eq!(
                status.addresses("home.tail.ts.net").unwrap(),
                ["100.70.1.1".parse::<IpAddr>().unwrap()]
            );
            assert_eq!(
                status.addresses("friend.tail.ts.net").unwrap(),
                [
                    "100.70.1.2".parse::<IpAddr>().unwrap(),
                    "fd7a:115c:a1e0::2".parse().unwrap()
                ]
            );
            assert_eq!(
                serde_json::to_value(&status).unwrap(),
                json!({
                    "state":status.state,"message":status.message,"dns_name":status.dns_name
                })
            );
        }
        raw["BackendState"] = json!("Stopped");
        let (stopped, origin) = detect(&raw, Some(17863), || {
            panic!("no Serve probe when disconnected")
        });
        assert!(origin.is_none());
        assert!(stopped.routes.is_empty());
        assert_eq!(stopped.addresses("friend.tail.ts.net"), Some([].as_slice()));
    }
}
