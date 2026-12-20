//! Serve is authoritative for the source IP and login. The local network map
//! independently identifies the node, its owner and the active account.
use super::{header, tailscale};
use serde_json::Value;
use std::{collections::BTreeMap, net::IpAddr};

#[derive(Clone, Debug)]
pub(super) struct Node {
    pub key: String,
    pub name: String,
    pub login: String,
    pub user: u64,
}
#[derive(Default)]
pub(super) struct Network {
    pub owner: Option<Node>,
    addresses: BTreeMap<IpAddr, Node>,
    sites: BTreeMap<String, Node>,
}
fn identity(raw: &Value, node: &Value) -> Option<Node> {
    let user = node["UserID"].as_u64().filter(|v| *v != 0)?;
    let profile = &raw["User"][user.to_string()];
    let login = profile["LoginName"].as_str()?;
    let stable = node["ID"].as_str()?;
    let dns = node["DNSName"]
        .as_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if profile["ID"].as_u64() != Some(user)
        || !tailscale::valid_dns(&dns)
        || !node["Tags"].is_null() && !node["Tags"].as_array().is_some_and(Vec::is_empty)
        || node["ShareeNode"].as_bool() == Some(true)
        || node["Expired"].as_bool() == Some(true)
        || stable.is_empty()
        || !stable
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || login.trim().is_empty()
        || !login.is_ascii()
        || login.contains([',', '\r', '\n'])
    {
        return None;
    }
    let (name, tail) = dns.split_once('.')?;
    Some(Node {
        key: format!("{tail}:{user}:{stable}"),
        name: name.into(),
        login: login.to_owned(),
        user,
    })
}
impl Network {
    pub fn from_map(
        raw: &Value,
        clients: &BTreeMap<String, Vec<IpAddr>>,
        local: &[IpAddr],
    ) -> Self {
        let mut result = Self::default();
        let Some(me) = identity(raw, &raw["Self"]) else {
            return result;
        };
        for ip in local {
            result.addresses.insert(*ip, me.clone());
        }
        let mut ids = std::collections::BTreeSet::new();
        ids.insert(raw["Self"]["ID"].as_str().unwrap());
        for v in raw["Peer"].as_object().into_iter().flat_map(|p| p.values()) {
            let Some(n) = identity(raw, v) else { continue };
            let url = format!(
                "https://{}",
                v["DNSName"]
                    .as_str()
                    .unwrap()
                    .trim_end_matches('.')
                    .to_ascii_lowercase()
            );
            let Some(ips) = clients.get(&url) else {
                continue;
            };
            if !ids.insert(v["ID"].as_str().unwrap()) {
                return Self::default();
            }
            if v["Online"].as_bool() == Some(true) {
                for ip in ips {
                    result.addresses.insert(*ip, n.clone());
                }
            }
            // The page can be served from an offline, cached workspace.
            result.sites.insert(url, n);
        }
        result.owner = Some(me);
        result
    }
    pub fn candidates(&self) -> Vec<String> {
        self.sites
            .iter()
            .filter(|(_, n)| self.addresses.values().any(|v| v.key == n.key))
            .map(|(url, _)| url.clone())
            .collect()
    }
    pub fn site(&self, url: &str) -> Option<&Node> {
        self.sites.get(url)
    }
    pub fn has_site(&self, url: &str) -> bool {
        self.sites.contains_key(url)
    }
    pub fn verify(
        &self,
        h: &header::HeaderMap,
        expected: &str,
        origin: Option<&str>,
    ) -> Option<&Node> {
        let one = |key: &str| {
            let mut all = h.get_all(key).iter();
            let v = all.next()?.to_str().ok()?;
            all.next().is_none().then_some(v)
        };
        let host = one("x-forwarded-host")?;
        if h.contains_key("tailscale-funnel-request")
            || one("x-forwarded-proto")? != "https"
            || expected.strip_prefix("https://")? != host.strip_suffix(":443").unwrap_or(host)
        {
            return None;
        }
        let ip = one("x-forwarded-for")?.parse::<IpAddr>().ok()?;
        let n = self.addresses.get(&ip)?;
        if n.login != one("tailscale-user-login")? {
            return None;
        }
        if let Some(url) = origin.filter(|o| *o != "tauri://localhost") {
            // An unrelated peer's website must not inherit a visitor's account.
            if self.sites.get(url)?.user != n.user {
                return None;
            }
        }
        Some(n)
    }
}
