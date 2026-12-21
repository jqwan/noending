use super::{CLIENT, DESKTOP, DEVICE};
use crate::remote::*;
use header::{HeaderMap, HeaderValue};

const LOCAL: &str = "https://server.tail.ts.net";
const MOBILE: &str = "https://phone.tail.ts.net";
const OTHER: &str = "https://other.tail.ts.net";
const FILES: &str = "/api/v1/projects/demo/files";

fn network() -> tailscale::Status {
    with_original_host(Some(true))
}

fn with_original_host(online: Option<bool>) -> tailscale::Status {
    let mut state = json!({"BackendState":"Running",
    "User":{"1":{"ID":1,"LoginName":"test@example.invalid"},"2":{"ID":2,"LoginName":"guest@example.invalid"}},
    "Self":{"Online":true,"ID":"self","UserID":1,"DNSName":"server.tail.ts.net.","TailscaleIPs":["100.70.0.1","fd7a:115c:a1e0::1"]},
    "Peer":{
        "1":{"ID":"first","UserID":1,"DNSName":"phone.tail.ts.net.","TailscaleIPs":["100.70.0.2"]},
        "2":{"ID":"second","UserID":2,"Online":true,"DNSName":"other.tail.ts.net.","TailscaleIPs":["100.70.0.3"]},
        "3":{"DNSName":"public.tail.ts.net.","TailscaleIPs":["192.0.2.1"]}
    }});
    match online {
        Some(value) => state["Peer"]["1"]["Online"] = json!(value),
        None => {
            state["Peer"].as_object_mut().unwrap().remove("1");
        }
    }
    tailscale::detect(&state, Some(PORT), || Some(json!({}))).0
}

fn site(root: &std::path::Path) -> RemoteState {
    let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
    #[cfg(windows)]
    crate::workspace::vault::windows::prepare(&home).unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let remote = RemoteState::new(&home, &db);
    let mut inner = remote.lock().unwrap();
    inner.origin = Some(LOCAL.into());
    inner.running = Some(Running {
        port: PORT,
        stop: tokio::sync::watch::channel(false).0,
        stopped: std::sync::mpsc::channel().1,
    });
    inner.tailscale = network();
    drop(inner);
    remote
}

fn headers(origin: &str, token: Option<&str>) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("x-forwarded-for", "100.70.0.2".parse().unwrap());
    h.insert("x-forwarded-host", "server.tail.ts.net".parse().unwrap());
    h.insert("x-forwarded-proto", "https".parse().unwrap());
    h.insert(
        header::HOST,
        HeaderValue::from_static("server.tail.ts.net:443"),
    );
    h.insert(
        "tailscale-user-login",
        HeaderValue::from_static("test@example.invalid"),
    );
    h.insert(header::ORIGIN, origin.parse().unwrap());
    if origin != LOCAL {
        h.insert(CLIENT, HeaderValue::from_static("v1"));
        if origin != DESKTOP {
            h.insert("sec-fetch-site", HeaderValue::from_static("same-site"));
            h.insert("sec-fetch-mode", HeaderValue::from_static("cors"));
        }
    }
    if let Some(token) = token {
        if origin == LOCAL {
            h.insert(header::COOKIE, format!("{COOKIE}={token}").parse().unwrap());
        } else {
            h.insert(
                header::AUTHORIZATION,
                format!("Bearer {token}").parse().unwrap(),
            );
        }
    }
    h
}

fn call(
    remote: &RemoteState,
    h: &HeaderMap,
    method: Method,
    path: &str,
    body: Value,
) -> HttpResponse {
    route_with(
        remote,
        None,
        0,
        &method,
        path,
        h,
        &HashMap::new(),
        &serde_json::to_vec(&body).unwrap(),
        |id, segments| Ok(json!({"device":id,"segments":segments})),
        |_| response(StatusCode::OK, "text/html", "page"),
    )
}

fn get(remote: &RemoteState, h: &HeaderMap, path: &str) -> HttpResponse {
    call(remote, h, Method::GET, path, Value::Null)
}

fn files(remote: &RemoteState, h: &HeaderMap) -> HttpResponse {
    call(remote, h, Method::POST, FILES, json!({"action":"roots"}))
}

async fn data(reply: HttpResponse) -> Value {
    assert_eq!(reply.status(), StatusCode::OK);
    assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
    assert!(!reply.headers().contains_key(header::SET_COOKIE));
    let body = reply.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice::<Value>(&body).unwrap()["data"].take()
}

#[test]
fn preflight_is_narrow_and_never_counts_as_an_authenticated_operation() {
    let root = tempfile::tempdir().unwrap();
    let remote = site(root.path());
    let mut h = headers(MOBILE, None);
    h.remove(CLIENT);
    h.insert(
        header::ACCESS_CONTROL_REQUEST_METHOD,
        "POST".parse().unwrap(),
    );
    h.insert(
        header::ACCESS_CONTROL_REQUEST_HEADERS,
        "Content-Type, X-NoEnding-Client, x-noending-device"
            .parse()
            .unwrap(),
    );
    let send = |headers: &HeaderMap, path: &str| {
        call(&remote, headers, Method::OPTIONS, path, Value::Null)
    };
    for method in ["GET", "POST"] {
        h.insert(
            header::ACCESS_CONTROL_REQUEST_METHOD,
            method.parse().unwrap(),
        );
        let r = send(&h, "/api/v1/pair");
        assert_eq!(r.status(), StatusCode::NO_CONTENT);
        assert_eq!(r.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], MOBILE);
        assert!(r.headers()[header::ACCESS_CONTROL_ALLOW_HEADERS]
            .to_str()
            .unwrap()
            .split(',')
            .any(|field| field.trim().eq_ignore_ascii_case(DEVICE)));
        assert!(r.headers()[header::ACCESS_CONTROL_ALLOW_METHODS]
            .to_str()
            .unwrap()
            .contains(method));
        assert!(!r
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS));
        assert!(!r.headers().contains_key(header::SET_COOKIE));
    }
    for (key, value) in [
        ("origin", "null"),
        ("origin", LOCAL),
        ("origin", DESKTOP),
        ("origin", "https://public.tail.ts.net"),
        ("origin", "https://unknown.tail.ts.net"),
        ("origin", "https://phone.another.ts.net"),
        ("origin", "https://phone.tail.ts.net:443"),
        ("origin", "https://phone.tail.ts.net/"),
        ("origin", "https://phone.tail.ts.net.example.com"),
        ("origin", "http://phone.tail.ts.net"),
        ("host", "unknown.tail.ts.net"),
        ("host", "server.tail.ts.net:80"),
        ("tailscale-user-login", ""),
        ("access-control-request-method", "DELETE"),
        ("access-control-request-headers", "content-type"),
        (
            "access-control-request-headers",
            "x-noending-client,x-unexpected",
        ),
        ("authorization", "Bearer no"),
        ("cookie", "any=1"),
        (CLIENT, "v1"),
        (DEVICE, "id"),
    ] {
        let mut changed = h.clone();
        changed.insert(key, value.parse().unwrap());
        let denied = send(&changed, FILES);
        assert_eq!(denied.status(), StatusCode::FORBIDDEN, "{key} {value}");
        assert!(!denied
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    }
    for path in ["/mobile/", peers::transport::PATH, "/api/v2/status"] {
        assert_eq!(send(&h, path).status(), StatusCode::FORBIDDEN);
    }
    assert!(remote.lock().unwrap().status().devices.is_empty());
    remote.stop().unwrap();
    assert_eq!(send(&h, FILES).status(), StatusCode::FORBIDDEN);
}

#[test]
fn actual_requests_revalidate_serve_and_never_mix_credentials() {
    let root = tempfile::tempdir().unwrap();
    let remote = site(root.path());
    let h = headers(MOBILE, None);
    let status = |h: &HeaderMap| get(&remote, h, "/api/v1/status").status();
    assert_eq!(status(&h), StatusCode::OK);
    for name in ["host", "origin", "tailscale-user-login", CLIENT] {
        let mut changed = h.clone();
        let value = changed.remove(name).unwrap();
        assert_eq!(status(&changed), StatusCode::FORBIDDEN);
        changed.insert(name, value.clone());
        changed.append(name, value);
        assert_eq!(status(&changed), StatusCode::FORBIDDEN);
    }
    for (key, value) in [
        (CLIENT, "v2"),
        ("cookie", "a=b"),
        ("sec-fetch-mode", "navigate"),
        ("origin", DESKTOP),
    ] {
        let mut changed = h.clone();
        changed.insert(key, value.parse().unwrap());
        assert_eq!(status(&changed), StatusCode::FORBIDDEN);
    }
    let mut changed = headers(MOBILE, Some(&"a".repeat(64)));
    assert_eq!(
        call(&remote, &changed, Method::POST, "/api/v1/pair", json!({})).status(),
        StatusCode::FORBIDDEN
    );
    changed.append(header::AUTHORIZATION, "Bearer malformed".parse().unwrap());
    assert_eq!(status(&changed), StatusCode::FORBIDDEN);
    let mut plain = headers(LOCAL, None);
    let r = get(&remote, &plain, "/mobile/");
    let policy = r.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(policy.contains("connect-src 'self' https://*.tail.ts.net/api/v1/;"));
    assert!(policy.contains("script-src 'self';"));
    assert!(!policy.contains(MOBILE));
    assert!(!r
        .headers()
        .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    plain.insert(header::AUTHORIZATION, "Bearer invalid".parse().unwrap());
    assert_eq!(status(&plain), StatusCode::FORBIDDEN);
}

fn control(remote: &RemoteState, f: impl FnOnce(&mut Auth, &identity::Node)) {
    let mut inner = remote.lock().unwrap();
    let owner = inner.tailscale.network.owner.clone().unwrap();
    f(inner.auth.as_mut().unwrap(), &owner)
}

#[tokio::test]
async fn cold_page_and_status_can_recover_before_the_next_monitor_tick() {
    let dir = tempfile::tempdir().unwrap();
    let remote = site(dir.path());
    let h = headers(LOCAL, None);
    let status = "/api/v1/status";
    let no_probe = |_| panic!("unexpected Serve probe");
    let ready = |port| {
        assert_eq!(port, Some(PORT));
        (network(), Some(LOCAL.into()))
    };
    let disconnect = || {
        remote
            .probe(Probe::Monitor(0), |_| {
                (tailscale::Status::new("unavailable", "offline"), None)
            })
            .unwrap();
    };
    disconnect();
    assert_eq!(get(&remote, &h, "/mobile/").status(), StatusCode::FORBIDDEN);
    assert!(!remote.check_incoming(0, false, || false, no_probe));
    assert!(remote.check_incoming(0, false, || true, ready));
    assert_eq!(get(&remote, &h, "/mobile/").status(), StatusCode::OK);
    assert!(!remote.check_incoming(0, true, || false, no_probe));
    assert!(remote.check_incoming(0, true, || true, no_probe));
    assert_eq!(data(get(&remote, &h, status)).await["authorized"], false);

    control(&remote, |auth, owner| auth.set_auto(owner, true).unwrap());
    disconnect();
    assert!(remote.check_incoming(0, true, || true, ready));
    assert_eq!(data(get(&remote, &h, status)).await["authorized"], true);

    disconnect();
    assert!(remote.check_incoming(
        0,
        true,
        || true,
        |_| (tailscale::Status::new("conflict", "conflict"), None)
    ));
    assert!(remote.check_incoming(0, true, || true, no_probe));
    assert_eq!(get(&remote, &h, status).status(), StatusCode::FORBIDDEN);
    // A scheduled check is not throttled. A stop during the probe wins.
    let result = remote
        .probe(Probe::Monitor(0), |port| {
            remote.stop().unwrap();
            ready(port)
        })
        .unwrap();
    assert!(!result.enabled && result.access_url.is_none());
    assert!(remote.check_incoming(0, true, || true, no_probe));
    assert_eq!(get(&remote, &h, status).status(), StatusCode::FORBIDDEN);
}

#[test]
fn offline_monitor_retries_quickly_then_returns_to_steady_interval() {
    let mut retry = Duration::from_secs(1);
    for seconds in [1, 2, 4, 8, 16, 30, 30] {
        assert_eq!(next_probe_delay(false, &mut retry).as_secs(), seconds);
    }
    assert_eq!(next_probe_delay(true, &mut retry).as_secs(), 30);
    assert_eq!(next_probe_delay(false, &mut retry).as_secs(), 1);
}

#[tokio::test]
async fn serve_self_uses_normal_device_access_without_discovering_itself() {
    let dir = tempfile::tempdir().unwrap();
    let remote = site(dir.path());
    let net = network();
    assert!(net.client_addresses(LOCAL).is_none());
    assert!(!net.network.has_site(LOCAL));
    assert!(!net.network.candidates().iter().any(|site| site == LOCAL));

    let mut h = headers(LOCAL, None);
    h.insert("x-forwarded-for", "100.70.0.1".parse().unwrap());
    let status = "/api/v1/status";
    assert_eq!(
        data(get(&remote, &h, status)).await["pairing_state"],
        "disabled"
    );
    assert_eq!(
        get(&remote, &h, "/api/v1/agents").status(),
        StatusCode::UNAUTHORIZED
    );
    control(&remote, |a, o| a.set_auto(o, true).unwrap());
    let device = data(get(&remote, &h, status)).await;
    assert_eq!(device["authorized"], true);
    assert_eq!(device["device_name"], "server");
    assert_eq!(device["allow_project_files"], false);
    h.insert("x-forwarded-for", "fd7a:115c:a1e0::1".parse().unwrap());
    assert_eq!(data(get(&remote, &h, status)).await, device);
    h.insert(
        "tailscale-user-login",
        "guest@example.invalid".parse().unwrap(),
    );
    assert_eq!(get(&remote, &h, status).status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn owner_auto_access_is_explicit_and_block_is_durable() {
    let dir = tempfile::tempdir().unwrap();
    let remote = site(dir.path());
    let mut h = headers(DESKTOP, None);
    let status = "/api/v1/status";
    assert_eq!(
        data(get(&remote, &h, status)).await["pairing_state"],
        "disabled"
    );
    control(&remote, |a, o| a.set_auto(o, true).unwrap());
    assert_eq!(
        data(get(&remote, &h, "/api/v1/discover")).await["service"],
        "noending"
    );
    assert!(remote.lock().unwrap().status().devices.is_empty());
    let result = data(get(&remote, &h, status)).await;
    let id = result["device_id"].as_str().unwrap();
    assert_eq!(result["authorized"], true);
    assert_eq!(
        data(get(&remote, &headers(LOCAL, None), status)).await,
        result
    );
    assert_eq!(
        data(get(&remote, &headers(MOBILE, None), status)).await,
        result
    );
    assert_eq!(remote.lock().unwrap().status().devices.len(), 1);
    h.insert(DEVICE, id.parse().unwrap());
    assert_eq!(files(&remote, &h).status(), StatusCode::FORBIDDEN);
    control(&remote, |a, o| {
        a.change(o, id, Access::Approved, true).unwrap()
    });
    assert_ne!(files(&remote, &h).status(), StatusCode::OK);
    let access = data(get(&remote, &h, status)).await;
    let next = access["device_id"].as_str().unwrap();
    h.insert(DEVICE, next.parse().unwrap());
    assert_eq!(files(&remote, &h).status(), StatusCode::OK);
    control(&remote, |a, o| {
        a.change(o, next, Access::Blocked, false).unwrap()
    });
    drop(remote);
    let remote = site(dir.path());
    assert_eq!(
        data(get(&remote, &headers(LOCAL, None), status)).await["pairing_state"],
        "denied"
    );
    assert_eq!(
        get(&remote, &h, "/api/v1/sessions").status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn other_account_requires_request_and_approval_and_cannot_inherit_owner_or_website() {
    let dir = tempfile::tempdir().unwrap();
    let remote = site(dir.path());
    control(&remote, |a, o| a.set_auto(o, true).unwrap());
    let mut h = headers(DESKTOP, None);
    h.insert("x-forwarded-for", "100.70.0.3".parse().unwrap());
    let status = "/api/v1/status";
    assert_eq!(get(&remote, &h, status).status(), StatusCode::FORBIDDEN);
    h.insert(
        "tailscale-user-login",
        "guest@example.invalid".parse().unwrap(),
    );
    assert_eq!(
        data(get(&remote, &h, status)).await["pairing_state"],
        "none"
    );
    let apply = || call(&remote, &h, Method::POST, "/api/v1/access", json!({}));
    assert_eq!(data(apply()).await["pairing_state"], "pending");
    assert_eq!(data(apply()).await["authorized"], false);
    assert_eq!(
        get(&remote, &h, "/api/v1/sessions").status(),
        StatusCode::UNAUTHORIZED
    );
    let devices = remote.lock().unwrap().status().devices;
    assert_eq!(devices.len(), 1);
    let id = &devices[0].id;
    control(&remote, |a, o| {
        a.change(o, id, Access::Approved, false).unwrap()
    });
    assert_eq!(data(get(&remote, &h, status)).await["authorized"], true);
    assert_eq!(
        get(&remote, &h, "/api/v1/sessions").status(),
        StatusCode::OK
    );
    assert_eq!(
        get(&remote, &headers(OTHER, None), status).status(),
        StatusCode::FORBIDDEN
    );
    h.insert(header::ORIGIN, MOBILE.parse().unwrap());
    assert_eq!(get(&remote, &h, status).status(), StatusCode::FORBIDDEN);
}
#[test]
fn forwarded_identity_must_be_unambiguous_and_match_the_device() {
    let dir = tempfile::tempdir().unwrap();
    let remote = site(dir.path());
    for (name, value) in [
        ("x-forwarded-for", "100.70.0.2, 100.70.0.3"),
        ("x-forwarded-for", "127.0.0.1"),
        ("x-forwarded-proto", "http"),
        ("x-forwarded-host", "other.tail.ts.net"),
        ("tailscale-funnel-request", "?1"),
        ("tailscale-user-login", "other@example.invalid"),
    ] {
        let mut h = headers(LOCAL, None);
        h.insert(name, value.parse().unwrap());
        assert_eq!(
            get(&remote, &h, "/api/v1/status").status(),
            StatusCode::FORBIDDEN
        );
    }
    let mut h = headers(LOCAL, None);
    h.append("x-forwarded-for", "100.70.0.2".parse().unwrap());
    assert_eq!(
        get(&remote, &h, "/api/v1/status").status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn personal_mail_requires_an_existing_owner_grant_and_never_accepts_a_push() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = site(tmp.path());
    let mut h = headers(DESKTOP, None);
    let path = "/api/v1/personal-mail";
    h.insert(
        crate::remote::peers::personal::CONTACTS_HEADER,
        "2-".parse().unwrap(),
    );
    control(&remote, |a, o| a.set_auto(o, true).unwrap());
    assert!(!get(&remote, &h, path).status().is_success());
    let status = data(get(&remote, &h, "/api/v1/status")).await;
    let grant = status["device_id"].as_str().unwrap();
    h.insert(DEVICE, grant.parse().unwrap());
    let legacy = data(get(&remote, &h, path)).await;
    assert_eq!(legacy["device"], grant);
    assert!(legacy.get("details").is_none());
    h.insert(
        crate::remote::peers::personal::CONTACTS_HEADER,
        "3-".parse().unwrap(),
    );
    assert_eq!(data(get(&remote, &h, path)).await["device"], grant);
    assert!(
        !call(&remote, &h, Method::POST, path, json!({"from":"forged"}))
            .status()
            .is_success()
    );
    assert!(!get(&remote, &headers(MOBILE, None), path)
        .status()
        .is_success());
    let mut guest = headers(DESKTOP, None);
    guest.insert(
        crate::remote::peers::personal::CONTACTS_HEADER,
        "2-".parse().unwrap(),
    );
    guest.insert("x-forwarded-for", "100.70.0.3".parse().unwrap());
    guest.insert(
        "tailscale-user-login",
        "guest@example.invalid".parse().unwrap(),
    );
    data(call(
        &remote,
        &guest,
        Method::POST,
        "/api/v1/access",
        json!({}),
    ))
    .await;
    control(&remote, |a, o| {
        let id = a.summary(o).1.into_iter().find(|d| !d.own).unwrap().id;
        a.change(o, &id, Access::Approved, false).unwrap();
    });
    assert_eq!(
        data(get(&remote, &guest, "/api/v1/status")).await["authorized"],
        true
    );
    assert!(!get(&remote, &guest, path).status().is_success());
    control(&remote, |a, o| a.set_auto(o, false).unwrap());
    assert!(!get(&remote, &h, path).status().is_success());
}
