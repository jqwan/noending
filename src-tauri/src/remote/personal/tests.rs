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
    "Self":{"DNSName":"server.tail.ts.net.","TailscaleIPs":["100.70.0.1"]},
    "Peer":{
        "1":{"DNSName":"phone.tail.ts.net.","TailscaleIPs":["100.70.0.2"]},
        "2":{"DNSName":"other.tail.ts.net.","TailscaleIPs":["100.70.0.3"]},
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

async fn pair(remote: &RemoteState, origin: &str) -> (String, String) {
    let ticket = remote.lock().unwrap().auth.as_mut().unwrap().create();
    let r = call(
        remote,
        &headers(origin, None),
        Method::POST,
        "/api/v1/pair",
        json!({"name":"phone","code":ticket.code}),
    );
    if origin == MOBILE {
        assert_eq!(r.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], MOBILE);
    }
    let pending = data(r).await;
    assert_eq!(pending["state"], "pending");
    let secret = pending["token"].as_str().unwrap().to_owned();
    assert_eq!(secret.len(), 64);
    assert!(secret.bytes().all(|b| b.is_ascii_hexdigit()));
    let view = serde_json::to_value(remote.lock().unwrap().status()).unwrap();
    assert_eq!(view["pairing"]["client_origin"], origin);
    assert!(!view.to_string().contains(&secret));
    (ticket.pairing_id, secret)
}

#[tokio::test]
async fn approval_is_bound_to_workspace_origin_transport_and_device_until_revoked() {
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let remote = site(root.path());
    let (id, secret) = pair(&remote, MOBILE).await;
    let h = headers(MOBILE, Some(&secret));
    assert_eq!(
        data(get(&remote, &h, "/api/v1/status")).await["pairing_state"],
        "pending"
    );
    let denied = get(&remote, &h, "/api/v1/hosts");
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        denied.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        MOBILE
    );
    for origin in [OTHER, DESKTOP, LOCAL] {
        assert_eq!(
            data(get(
                &remote,
                &headers(origin, Some(&secret)),
                "/api/v1/status"
            ))
            .await["pairing_state"],
            "expired"
        );
    }
    remote.lock().unwrap().tailscale = tailscale::Status::new("unknown", "offline");
    assert!(remote.lock().unwrap().approve(&id, true).is_err());
    remote.lock().unwrap().tailscale = network();
    remote.lock().unwrap().approve(&id, true).unwrap();
    let view = serde_json::to_value(remote.lock().unwrap().status()).unwrap();
    assert_eq!(view["devices"][0]["client_origin"], MOBILE);
    assert_eq!(view["devices"][0]["allow_project_files"], true);
    assert!(!view.to_string().contains(&secret));
    let path = remote.home.runtime_dir.join("remote/devices.json");
    assert!(!std::fs::read_to_string(path).unwrap().contains(&secret));
    drop(remote);
    let remote = site(root.path());
    let status = data(get(&remote, &h, "/api/v1/status")).await;
    assert_eq!(status["authorized"], true);
    assert_eq!(status["allow_project_files"], true);
    assert!(!status.to_string().contains(&secret));
    assert_eq!(
        data(get(&remote, &h, "/api/v1/hosts")).await,
        json!([OTHER, MOBILE])
    );
    assert_eq!(data(files(&remote, &h)).await["device"], id);
    for origin in [OTHER, DESKTOP, LOCAL] {
        assert_eq!(
            files(&remote, &headers(origin, Some(&secret))).status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        files(&site(other.path()), &h).status(),
        StatusCode::UNAUTHORIZED
    );
    remote.lock().unwrap().tailscale = tailscale::Status::new("unknown", "offline");
    assert_eq!(files(&remote, &h).status(), StatusCode::FORBIDDEN);
    remote.lock().unwrap().tailscale = network();
    remote
        .lock()
        .unwrap()
        .auth
        .as_mut()
        .unwrap()
        .revoke(&id)
        .unwrap();
    assert_eq!(files(&remote, &h).status(), StatusCode::UNAUTHORIZED);
    drop(remote);
    assert_eq!(
        files(&site(root.path()), &h).status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn desktop_can_log_out_but_cannot_choose_file_permissions_or_use_cookie_grants() {
    let root = tempfile::tempdir().unwrap();
    let remote = site(root.path());
    let ticket = remote.lock().unwrap().auth.as_mut().unwrap().create();
    let h = headers(DESKTOP, None);
    assert_eq!(
        call(
            &remote,
            &h,
            Method::POST,
            "/api/v1/pair",
            json!({"code":ticket.code,"name":"test","allow_project_files":true})
        )
        .status(),
        StatusCode::BAD_REQUEST
    );
    let (id, secret) = pair(&remote, DESKTOP).await;
    remote
        .lock()
        .unwrap()
        .auth
        .as_mut()
        .unwrap()
        .cancel(&id)
        .unwrap();
    assert_eq!(
        data(get(
            &remote,
            &headers(DESKTOP, Some(&secret)),
            "/api/v1/status"
        ))
        .await["pairing_state"],
        "denied"
    );
    let (id, secret) = pair(&remote, DESKTOP).await;
    let h = headers(DESKTOP, Some(&secret));
    remote.lock().unwrap().approve(&id, false).unwrap();
    let status = data(get(&remote, &h, "/api/v1/status")).await;
    assert_eq!(status["allow_project_files"], false);
    assert_eq!(
        data(get(&remote, &h, "/api/v1/projects")).await["device"],
        id
    );
    assert_eq!(files(&remote, &h).status(), StatusCode::FORBIDDEN);
    assert_eq!(
        get(&remote, &h, &format!("{FILES}/subdir")).status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        data(call(&remote, &h, Method::POST, "/api/v1/logout", json!({}))).await["logged_out"],
        true
    );
    assert_eq!(
        get(&remote, &h, "/api/v1/projects").status(),
        StatusCode::UNAUTHORIZED
    );
    // Neither a Cookie issued for this server nor a caller's file flag
    // becomes a grant for a different device.
    for grant in [false, true] {
        let ticket = remote.lock().unwrap().auth.as_mut().unwrap().create();
        let pair = call(
            &remote,
            &headers(LOCAL, None),
            Method::POST,
            "/api/v1/pair",
            json!({"name":"local","code":ticket.code}),
        );
        let cookie = pair.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .strip_prefix(&format!("{COOKIE}="))
            .unwrap();
        remote
            .lock()
            .unwrap()
            .approve(&ticket.pairing_id, grant)
            .unwrap();
        let h = headers(LOCAL, Some(cookie));
        assert_eq!(
            files(&remote, &h).status(),
            if grant {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        );
        assert_eq!(
            files(&remote, &headers(DESKTOP, Some(cookie))).status(),
            StatusCode::UNAUTHORIZED
        );
        let mut stale = h.clone();
        stale.insert(DEVICE, id.parse().unwrap());
        let denied = call(&remote, &stale, Method::POST, "/api/v1/logout", json!({}));
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        assert!(!denied.headers().contains_key(header::SET_COOKIE));
        assert_eq!(
            get(&remote, &h, "/api/v1/projects").status(),
            StatusCode::OK
        );
        let mut mixed = headers(MOBILE, Some(&secret));
        mixed.insert(header::COOKIE, h[header::COOKIE].clone());
        assert_eq!(files(&remote, &mixed).status(), StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn same_name_repair_guards_business_and_logout_but_allows_status_refresh() {
    let root = tempfile::tempdir().unwrap();
    let remote = site(root.path());
    let (old, _) = pair(&remote, MOBILE).await;
    remote.lock().unwrap().approve(&old, false).unwrap();
    remote
        .lock()
        .unwrap()
        .auth
        .as_mut()
        .unwrap()
        .revoke(&old)
        .unwrap();
    let ticket = remote.lock().unwrap().auth.as_mut().unwrap().create();
    let mut h = headers(MOBILE, None);
    h.insert(DEVICE, old.parse().unwrap());
    let pending = data(call(
        &remote,
        &h,
        Method::POST,
        "/api/v1/pair",
        json!({"name":"phone", "code":ticket.code}),
    ))
    .await;
    let mut h = headers(MOBILE, pending["token"].as_str());
    h.insert(DEVICE, old.parse().unwrap());
    assert_eq!(
        data(get(&remote, &h, "/api/v1/status")).await["device_id"],
        Value::Null
    );
    let current = ticket.pairing_id;
    remote.lock().unwrap().approve(&current, true).unwrap();
    let status = data(get(&remote, &h, "/api/v1/status")).await;
    assert_eq!(status["device_id"], current);
    assert_eq!(status["device_name"], "phone");
    assert_ne!(old, current);
    for reply in [
        get(&remote, &h, "/api/v1/hosts"),
        get(&remote, &h, "/api/v1/projects"),
        files(&remote, &h),
        call(&remote, &h, Method::POST, "/api/v1/logout", json!({})),
    ] {
        assert_eq!(reply.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(reply.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], MOBILE);
        assert!(!reply.headers().contains_key(header::SET_COOKIE));
        let body = reply.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["error"]["code"],
            "device_mismatch"
        );
    }
    h.insert(DEVICE, current.parse().unwrap());
    assert_eq!(data(files(&remote, &h)).await["device"], current);
    h.append(DEVICE, current.parse().unwrap());
    assert_eq!(files(&remote, &h).status(), StatusCode::UNAUTHORIZED);
    h.remove(DEVICE);
    assert_eq!(data(files(&remote, &h)).await["device"], current);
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
        "authorization, Content-Type, X-NoEnding-Client, x-noending-device"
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
    assert!(remote.lock().unwrap().status().pairing.is_none());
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
        StatusCode::UNAUTHORIZED
    );
    changed.append(header::AUTHORIZATION, "Bearer malformed".parse().unwrap());
    assert_eq!(status(&changed), StatusCode::UNAUTHORIZED);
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

fn listen(
    remote: &RemoteState,
) -> (
    String,
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let (stop, rx) = tokio::sync::watch::channel(false);
    let server = remote.clone();
    let worker = tokio::spawn(accept_loop(listener, rx, move |req| {
        let server = server.clone();
        mobile_request(req, move |method, path, headers, q, body| {
            route_with(
                &server,
                0,
                method,
                path,
                headers,
                q,
                body,
                |device, _| Ok(json!({"device":device})),
                |_| panic!("unexpected asset request"),
            )
        })
    }));
    (base, stop, worker)
}

#[tokio::test]
async fn http_loopback_preflight_then_pair_approve_and_revoke_without_cookies() {
    let root = tempfile::tempdir().unwrap();
    let remote = site(root.path());
    let ticket = remote.lock().unwrap().auth.as_mut().unwrap().create();
    let (base, stop, worker) = listen(&remote);
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let mut options = headers(MOBILE, None);
    options.remove(CLIENT);
    let preflight = client
        .request(Method::OPTIONS, format!("{base}/pair"))
        .headers(options)
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            "x-noending-client,content-type",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        preflight.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        MOBILE
    );
    let pair = client
        .post(format!("{base}/pair"))
        .headers(headers(MOBILE, None))
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({"name":"loopback","code":ticket.code}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(pair.status(), StatusCode::OK);
    assert!(!pair.headers().contains_key(header::SET_COOKIE));
    assert_eq!(pair.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], MOBILE);
    let json: Value = serde_json::from_slice(&pair.bytes().await.unwrap()).unwrap();
    let token = json["data"]["token"].as_str().unwrap();
    let projects = || {
        client
            .get(format!("{base}/projects"))
            .headers(headers(MOBILE, Some(token)))
            .send()
    };
    assert_eq!(projects().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    remote
        .lock()
        .unwrap()
        .approve(&ticket.pairing_id, false)
        .unwrap();
    stop.send(true).unwrap();
    worker.await.unwrap();
    drop(remote);

    // Restart B with the original PWA host A offline but still known to the
    // tailnet. There is no A server running and no cookie or proxy via A.
    let remote = site(root.path());
    remote.lock().unwrap().tailscale = with_original_host(Some(false));
    let (base, stop, worker) = listen(&remote);
    let projects = || {
        client
            .get(format!("{base}/projects"))
            .headers(headers(MOBILE, Some(token)))
            .send()
    };
    let options = || {
        let mut h = headers(MOBILE, None);
        h.remove(CLIENT);
        client
            .request(Method::OPTIONS, format!("{base}/projects"))
            .headers(h)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
            .header(
                header::ACCESS_CONTROL_REQUEST_HEADERS,
                "authorization,x-noending-client",
            )
            .send()
    };
    assert_eq!(options().await.unwrap().status(), StatusCode::NO_CONTENT);
    let granted = projects().await.unwrap();
    assert_eq!(granted.status(), StatusCode::OK);
    assert!(!granted.headers().contains_key(header::SET_COOKIE));
    assert_eq!(
        granted.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        MOBILE
    );
    remote.lock().unwrap().tailscale = with_original_host(None);
    assert_eq!(options().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(projects().await.unwrap().status(), StatusCode::FORBIDDEN);
    remote.lock().unwrap().tailscale = with_original_host(Some(false));
    remote
        .lock()
        .unwrap()
        .auth
        .as_mut()
        .unwrap()
        .revoke(&ticket.pairing_id)
        .unwrap();
    let denied = projects().await.unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        denied.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        MOBILE
    );
    stop.send(true).unwrap();
    worker.await.unwrap();
}
