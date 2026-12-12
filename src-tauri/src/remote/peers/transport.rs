//! Private Serve endpoint only. Do not share mobile authorization, HTTP
//! redirects, proxy settings or request schemas with the phone API.
use super::*;
use crate::remote::tailscale;
pub(super) use crate::remote::tailscale::private;
use crate::remote::{private_host, response, HttpResponse};
use http_body_util::{BodyExt, Limited};
use hyper::{body::Incoming, header, Method, Request, StatusCode};
use std::net::SocketAddr;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

pub(in crate::remote) const PATH: &str = "/workspace/v1/exchange";
pub(in crate::remote) const LIMIT: usize = 256 * 1024;

// Lookup is lazy: an OS proxy may return a synthetic address even for a
// valid MagicDNS name. Pin the TCP destination but keep the URL host for TLS.
async fn destinations(
    host: &str,
    status: &tailscale::Status,
    dns: impl std::future::Future<Output = Option<Vec<SocketAddr>>>,
) -> Option<Vec<SocketAddr>> {
    let addresses = match status.addresses(host) {
        Some(ips) => ips.iter().map(|ip| SocketAddr::new(*ip, 443)).collect(),
        None => dns.await?,
    };
    if addresses.is_empty() || !addresses.iter().all(|a| a.port() == 443 && private(a.ip())) {
        return None;
    }
    Some(addresses)
}

pub(super) async fn post(
    host: &str,
    body: &[u8],
    status: &crate::remote::tailscale::Status,
) -> Option<Vec<u8>> {
    if !tailscale::valid_dns(host) || body.len() > LIMIT {
        return None;
    }
    let addresses = destinations(host, status, async {
        Some(tokio::net::lookup_host((host, 443)).await.ok()?.collect())
    })
    .await?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let mut res = client
        .post(format!("https://{host}{PATH}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.to_vec())
        .send()
        .await
        .ok()?;
    if res.status() != StatusCode::OK || res.content_length().is_some_and(|n| n > LIMIT as u64) {
        return None;
    }
    let mut data = vec![];
    while let Some(part) = res.chunk().await.ok()? {
        if part.len() > LIMIT - data.len() {
            return None;
        }
        data.extend_from_slice(&part);
    }
    Some(data)
}

fn permitted(headers: &header::HeaderMap, origin: &str) -> bool {
    !headers.contains_key(header::COOKIE)
        && !headers.contains_key(header::AUTHORIZATION)
        && !headers.contains_key(header::ORIGIN)
        && !headers.contains_key("sec-fetch-site")
        && headers.get_all(header::HOST).iter().count() == 1
        && headers.get_all("tailscale-user-login").iter().count() == 1
        && private_host(headers, origin)
}
pub(in crate::remote) async fn handle(
    request: Request<Incoming>,
    remote: RemoteState,
    db: Arc<Db>,
    epoch: u64,
) -> (HttpResponse, bool) {
    let forbidden = || {
        (
            response(StatusCode::FORBIDDEN, "text/plain", "forbidden"),
            false,
        )
    };
    let (parts, body) = request.into_parts();
    if parts.method != Method::POST
        || parts.uri.path() != PATH
        || parts.uri.query().is_some()
        || parts.uri.authority().is_some()
        || !parts
            .headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
    {
        return forbidden();
    }
    let Ok(Ok(data)) =
        tokio::time::timeout(Duration::from_secs(5), Limited::new(body, LIMIT).collect()).await
    else {
        return forbidden();
    };
    let result = tokio::task::spawn_blocking(move || -> CliResult<_> {
        let inner = remote.lock()?;
        let origin = inner.origin.as_deref().ok_or_else(unavailable)?;
        if !inner.active() || inner.epoch != epoch || !permitted(&parts.headers, origin) {
            return Err(denied());
        }
        protocol::incoming(
            &db,
            &remote.home,
            origin.strip_prefix("https://").ok_or_else(denied)?,
            &data.to_bytes(),
        )
    })
    .await;
    match result {
        Ok(Ok((token, arrived))) => (
            response(StatusCode::OK, "application/octet-stream", token),
            arrived,
        ),
        _ => forbidden(),
    }
}

async fn exchange(
    state: RemoteState,
    db: Arc<Db>,
    epoch: u64,
    job: protocol::Outbound,
) -> Option<bool> {
    let status = {
        let inner = state.lock().ok()?;
        if inner.epoch != epoch || inner.running.is_none() {
            return None;
        }
        inner.tailscale.clone()
    };
    let bytes = tokio::time::timeout(Duration::from_secs(10), post(&job.host, &job.body, &status))
        .await
        .ok()??;
    tokio::task::spawn_blocking(move || -> CliResult<bool> {
        let inner = state.lock()?;
        if inner.epoch != epoch || inner.running.is_none() {
            return Err(unavailable());
        }
        protocol::finish(&db, &state.home, &job, &bytes)
    })
    .await
    .ok()?
    .ok()
}

// The listener owns this task. Each link has at most one request in flight.
// An offline computer cannot block other exchanges or cause a tight retry loop.
pub(in crate::remote) async fn poll(remote: RemoteState, app: AppHandle, epoch: u64) {
    use tokio::time::Instant;
    let db = app.state::<AppState>().db.clone();
    let mut tasks = tokio::task::JoinSet::<(String, bool)>::new();
    let mut busy = BTreeMap::new();
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        while let Some(result) = tasks.try_join_next() {
            if let Ok((id, ok)) = result {
                if ok {
                    busy.remove(&id);
                } else {
                    busy.insert(id, Instant::now() + Duration::from_secs(15));
                }
            }
        }
        busy.retain(|_, until| *until > Instant::now());
        let blocked = busy.clone();
        let state = remote.clone();
        let local = db.clone();
        let work = tokio::task::spawn_blocking(move || -> CliResult<_> {
            let inner = state.lock()?;
            if inner.epoch != epoch || inner.running.is_none() {
                return Err(unavailable());
            }
            if !state.home.runtime_dir.join("remote/peers.json").is_file() {
                return Ok(vec![]);
            }
            protocol::prepare(&local, &state.home, |id| !blocked.contains_key(id))
        })
        .await;
        let Ok(Ok(work)) = work else { continue };
        for job in work {
            let state = remote.clone();
            let local = db.clone();
            let app = app.clone();
            let id = job.id.clone();
            // Bound the busy marker even if a transport task panics.
            busy.insert(id.clone(), Instant::now() + Duration::from_secs(30));
            tasks.spawn(async move {
                let result = exchange(state, local, epoch, job).await;
                if result == Some(true) {
                    crate::commands::notify_mailbox_changed(&app)
                }
                (id, result.is_some())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const HOST: &str = "work.tail.ts.net";

    #[tokio::test]
    async fn pinned_names_bypass_synthetic_dns_and_reject_ambiguity() {
        let mut raw = json!({
            "BackendState":"Running",
            "Self":{"DNSName":"local.tail.ts.net.","TailscaleIPs":["100.64.1.1"]},
            "Peer":{"one":{"DNSName":"work.tail.ts.net.","TailscaleIPs":["198.18.0.9","100.64.1.2"]}}
        });
        let load = |raw: &Value| tailscale::detect(raw, Some(17863), || Some(json!({}))).0;
        let status = load(&raw);
        assert_eq!(status.state, "serve_needed");
        let synthetic = async { Some(vec!["198.18.0.9:443".parse().unwrap()]) };
        assert_eq!(
            destinations(HOST, &status, synthetic).await.unwrap(),
            ["100.64.1.2:443".parse::<SocketAddr>().unwrap()]
        );
        let no_dns = || async { panic!("a populated table must not fall back to DNS") };
        for name in [
            "other.tail.ts.net",
            "x.work.tail.ts.net",
            "work.tail.ts.net:8080",
            "work.tail.ts.net/",
        ] {
            assert!(destinations(name, &status, no_dns()).await.is_none());
        }
        raw["Peer"]["two"] = json!({"DNSName":"WORK.tail.ts.net","TailscaleIPs":["100.64.1.3"]});
        assert!(destinations(HOST, &load(&raw), no_dns()).await.is_none());
        raw["Peer"]["two"]["DNSName"] = json!("local.tail.ts.net");
        assert!(destinations("local.tail.ts.net", &load(&raw), no_dns())
            .await
            .is_none());
        raw["Peer"]["one"]["TailscaleIPs"] = json!(["198.18.0.9", "192.168.1.1", "::1"]);
        assert!(destinations(HOST, &load(&raw), no_dns()).await.is_none());
    }

    #[tokio::test]
    async fn legacy_dns_requires_only_private_addresses_at_443() {
        let raw = json!({
            "BackendState":"Running",
            "Self":{"DNSName":"local.tail.ts.net.","TailscaleIPs":[]}
        });
        let status = tailscale::detect(&raw, None, || None).0;
        let private: SocketAddr = "100.70.1.2:443".parse().unwrap();
        assert_eq!(
            destinations(HOST, &status, async { Some(vec![private]) }).await,
            Some(vec![private])
        );
        for invalid in ["198.18.0.1:443", "100.70.1.2:80", "127.0.0.1:443"] {
            assert!(destinations(HOST, &status, async {
                Some(vec![private, invalid.parse().unwrap()])
            })
            .await
            .is_none());
        }
        assert!(
            destinations("work.example.org", &status, async { Some(vec![private]) })
                .await
                .is_none()
        );
    }
}
