use super::*;
const A: &str = "https://a.tail.ts.net";
const B: &str = "https://b.tail.ts.net";

fn fixture() -> (tempfile::TempDir, NoEndingHome) {
    let dir = tempfile::tempdir().unwrap();
    let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
    #[cfg(windows)]
    crate::workspace::vault::windows::prepare(&home).unwrap();
    home.ensure_dirs().unwrap();
    (dir, home)
}

async fn peers() -> Result<tailscale::Status, String> {
    Ok(tailscale::detect(&json!({
        "BackendState":"Running","Self":{"DNSName":"local.tail.ts.net.","TailscaleIPs":["100.64.1.1"]},
        "Peer":{
            "a":{"DNSName":"a.tail.ts.net.","TailscaleIPs":["100.64.1.2"]},
            "b":{"DNSName":"b.tail.ts.net.","TailscaleIPs":["100.64.1.3"]}
        }
    }),None,||None).0)
}

fn response(status: u16, data: Value) -> Response {
    hyper::Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(data.to_string())
        .unwrap()
        .into()
}

#[tokio::test]
async fn native_requests_match_the_server_and_revocation_stops_access() {
    use crate::remote::{route_with, Db, Running, PORT};
    use http_body_util::BodyExt;
    let (_temp, home) = fixture();
    let (_other, target) = fixture();
    let remote = RemoteState::new(&target, &Db::open(&target.db_path).unwrap());
    let ticket = {
        let mut inner = remote.lock().unwrap();
        inner.origin = Some(A.into());
        inner.running = Some(Running {
            port: PORT,
            stop: tokio::sync::watch::channel(false).0,
            stopped: std::sync::mpsc::channel().1,
        });
        inner.auth.as_mut().unwrap().create()
    };
    // Only the Serve hop and business payload are simulated. Pass the real
    // request through the server's origin check, pairing and device store.
    let site = &remote;
    let serve = |builder: RequestBuilder| async move {
        let mut req = builder.build().unwrap();
        let host = req.url().host_str().unwrap().parse().unwrap();
        req.headers_mut().insert(header::HOST, host);
        req.headers_mut().insert(
            "tailscale-user-login",
            "test@example.invalid".parse().unwrap(),
        );
        let reply = route_with(
            site,
            0,
            req.method(),
            req.url().path(),
            req.headers(),
            &Default::default(),
            req.body().and_then(|b| b.as_bytes()).unwrap_or_default(),
            |_, segments| Ok(json!(segments)),
            |_| panic!("asset access"),
        );
        assert!(!reply.headers().contains_key(header::SET_COOKIE));
        let (parts, body) = reply.into_parts();
        Ok(hyper::Response::from_parts(parts, body.collect().await.unwrap().to_bytes()).into())
    };
    let call = |path, body| perform(&home, A, path, body, None, peers(), serve);
    let result = call("/pair", Some(json!({"code":ticket.code,"name":"desktop"})))
        .await
        .unwrap();
    assert_eq!(result, json!({"ok":true,"data":{"state":"pending"}}));
    assert_eq!(
        call("/status", None).await.unwrap()["data"]["pairing_state"],
        "pending"
    );
    assert_eq!(
        call("/projects", None).await.unwrap()["error"]["code"],
        "unauthorized"
    );
    remote
        .lock()
        .unwrap()
        .auth
        .as_mut()
        .unwrap()
        .approve(&ticket.pairing_id, false)
        .unwrap();
    let current = call("/status", None).await.unwrap();
    assert_eq!(current["data"]["device_id"], ticket.pairing_id);
    assert_eq!(
        call("/running", None).await.unwrap()["data"],
        json!(["running"])
    );
    let previous = uuid::Uuid::new_v4().to_string();
    for (path, body) in [
        ("/sessions/same/mailbox", json!({"body":"no"})),
        ("/logout", json!({})),
    ] {
        let stale = perform(&home, A, path, Some(body), Some(&previous), peers(), serve)
            .await
            .unwrap();
        assert_eq!(stale["error"]["code"], "device_mismatch");
    }
    assert_eq!(
        perform(
            &home,
            A,
            "/projects",
            None,
            Some(&ticket.pairing_id),
            peers(),
            serve
        )
        .await
        .unwrap()["data"],
        json!(["projects"])
    );
    remote
        .lock()
        .unwrap()
        .auth
        .as_mut()
        .unwrap()
        .revoke(&ticket.pairing_id)
        .unwrap();
    assert_eq!(
        call("/projects", None).await.unwrap()["error"]["code"],
        "unauthorized"
    );
    forget(&home, A).await.unwrap();
    assert!(credentials(&home, A, Credential::Read).unwrap().is_none());
}

#[tokio::test]
async fn stale_device_logout_cannot_forget_the_replacement_grant() {
    let (_dir, home) = fixture();
    let current = uuid::Uuid::new_v4().to_string();
    let old = uuid::Uuid::new_v4().to_string();
    credentials(&home, A, Credential::Save("b".repeat(64))).unwrap();
    let logout = |device| {
        let approved = device == current.as_str();
        perform(
            &home,
            A,
            "/logout",
            Some(json!({})),
            Some(device),
            peers(),
            move |builder| {
                let request = builder.build().unwrap();
                assert_eq!(request.headers()["x-noending-device"], device);
                let reply = if approved {
                    response(200, json!({"ok":true,"data":{"logged_out":true}}))
                } else {
                    response(
                        401,
                        json!({"ok":false,"error":{"code":"device_mismatch","message":"changed"}}),
                    )
                };
                std::future::ready(Ok(reply))
            },
        )
    };
    assert!(logout("bad\r\nheader").await.is_err());
    assert_eq!(logout(&old).await.unwrap()["ok"], false);
    assert_eq!(
        credentials(&home, A, Credential::Read).unwrap(),
        Some("b".repeat(64))
    );
    assert_eq!(logout(&current).await.unwrap()["ok"], true);
    assert_eq!(credentials(&home, A, Credential::Read).unwrap(), None);
}

#[tokio::test]
async fn forget_waits_for_pending_pair_without_blocking_another_peer() {
    use tokio::sync::oneshot;
    let (_temp, home) = fixture();
    let (started, waiting) = oneshot::channel();
    let (release, ready) = oneshot::channel();
    let pair = perform(
        &home,
        A,
        "/pair",
        Some(json!({})),
        None,
        peers(),
        |_| async move {
            started.send(()).unwrap();
            ready.await.unwrap();
            Ok(response(
                200,
                json!({"ok":true,"data":{"state":"pending","token":"d".repeat(64)}}),
            ))
        },
    );
    let detach = async {
        waiting.await.unwrap();
        let mut pending = Box::pin(forget(&home, A));
        tokio::select! {
            biased;
            _ = &mut pending => panic!("forget overtook an in-flight pairing"),
            _ = forget(&home,B) => {}
        }
        release.send(()).unwrap();
        pending.await.unwrap();
    };
    let (result, ()) = tokio::join!(pair, detach);
    assert_eq!(result.unwrap()["ok"], true);
    assert!(credentials(&home, A, Credential::Read).unwrap().is_none());
}

#[tokio::test]
async fn pairing_keeps_secrets_native_and_same_session_id_is_scoped_to_destination() {
    let (_temp, home) = fixture();
    for (origin, secret) in [(A, "a".repeat(64)), (B, "b".repeat(64))] {
        let body = json!({"code":"A1234567","name":"test"});
        let result = perform(
            &home,
            origin,
            "/pair",
            Some(body.clone()),
            None,
            peers(),
            |builder| async move {
                let req = builder.build().unwrap();
                assert_eq!(req.url().as_str(), format!("{origin}/api/v1/pair"));
                assert_eq!(req.method(), "POST");
                assert_eq!(req.headers()[header::CONTENT_TYPE], "application/json");
                assert_eq!(req.headers()[header::ORIGIN], "tauri://localhost");
                assert_eq!(req.headers()["x-noending-client"], "v1");
                assert!(!req.headers().contains_key(header::COOKIE));
                assert!(!req.headers().contains_key(header::AUTHORIZATION));
                assert_eq!(
                    req.body().unwrap().as_bytes().unwrap(),
                    body.to_string().as_bytes()
                );
                Ok(response(
                    200,
                    json!({"ok":true,"data":{"state":"pending","token":secret},"extra":secret}),
                ))
            },
        )
        .await
        .unwrap();
        assert_eq!(result, json!({"ok":true,"data":{"state":"pending"}}));
    }
    #[cfg(target_os = "macos")]
    vault::mac::migrate(&home).unwrap();
    let reopened = NoEndingHome::new(home.root.to_str().unwrap(), None).unwrap();
    for (origin, secret) in [(A, "a".repeat(64)), (B, "b".repeat(64))] {
        let got = perform(
            &reopened,
            origin,
            "/sessions/same/mailbox",
            Some(json!({"body":"test"})),
            None,
            peers(),
            |builder| async move {
                let req = builder.build().unwrap();
                assert_eq!(
                    req.url().as_str(),
                    format!("{origin}/api/v1/sessions/same/mailbox")
                );
                assert_eq!(
                    req.headers()[header::AUTHORIZATION],
                    format!("Bearer {secret}")
                );
                assert!(!req.headers().contains_key(header::COOKIE));
                Ok(response(200, json!({"ok":true,"data":{"id":"same"}})))
            },
        )
        .await
        .unwrap();
        assert_eq!(got["data"]["id"], "same");
    }
    let failed = perform(
        &home,
        A,
        "/logout",
        Some(json!({})),
        None,
        async { Err(OFFLINE.into()) },
        |_| async { panic!("offline request") },
    )
    .await;
    assert_eq!(failed.unwrap_err(), OFFLINE);
    assert!(credentials(&home, A, Credential::Read).unwrap().is_none());
    assert_eq!(
        credentials(&home, B, Credential::Read).unwrap(),
        Some("b".repeat(64))
    );
    let logout = perform(
        &home,
        B,
        "/logout",
        Some(json!({})),
        None,
        peers(),
        |builder| async move {
            let req = builder.build().unwrap();
            assert_eq!(
                req.headers()[header::AUTHORIZATION],
                format!("Bearer {}", "b".repeat(64))
            );
            Ok(response(
                401,
                json!({"ok":false,"error":{"code":"unauthorized","message":"revoked"}}),
            ))
        },
    )
    .await
    .unwrap();
    assert_eq!(logout["error"]["code"], "unauthorized");
    assert!(credentials(&home, B, Credential::Read).unwrap().is_none());
}

#[tokio::test]
async fn only_known_origins_and_business_paths_reach_the_transport() {
    for (path, post) in [
        ("/sessions?limit=100&project_id=abc-123", false),
        ("/sessions/x/messages?after_ordinal=0&limit=60", false),
        ("/projects/id/files", true),
        ("/hosts", false),
        ("/running", false),
        ("/requests/id", false),
        ("/sessions/id/resume", true),
        ("/sessions/id/terminal-message", true),
    ] {
        validate(path, post).unwrap();
    }
    for (path, post) in [
        ("/pair?", true),
        ("/running", true),
        ("/running?", false),
        ("/running?limit=100", false),
        ("/running/extra", false),
        ("/pair", false),
        ("/logout", false),
        ("/status", true),
        ("/projects/x/files", false),
        ("/sessions/a/../pair", true),
        ("/sessions/%2e%2e", false),
        ("/sessions/a%2fb", false),
        ("/sessions/a#b", false),
        ("//evil.ts.net", false),
        ("/sessions?limit=10\r\nFoo", false),
        ("/sessions?redirect=https://x", false),
        ("/api/v1/status", false),
        ("/workspace/v1/exchange", true),
        ("/service/stop", true),
    ] {
        assert!(validate(path, post).is_err(), "{path}");
    }
    let (_temp, home) = fixture();
    for origin in [
        "https://other.tail.ts.net",
        "https://local.tail.ts.net",
        "https://a.tail.ts.net:443",
        "https://a.tail.ts.net@b.tail.ts.net",
        "https://127.0.0.1",
        "http://a.tail.ts.net",
        "https://a.tail.ts.net/",
    ] {
        assert!(
            perform(&home, origin, "/status", None, None, peers(), |_| async {
                panic!("untrusted origin")
            })
            .await
            .is_err()
        );
    }
    assert!(perform(
        &home,
        A,
        "/pair",
        Some(json!({"name":"a".repeat(MAX_BODY)})),
        None,
        peers(),
        |_| async { panic!("oversized request") }
    )
    .await
    .is_err());
    let blocked = perform(&home, A, "/sessions", None, None, peers(), |_| async {
        panic!("unpaired")
    })
    .await
    .unwrap();
    assert_eq!(blocked["error"]["code"], "unauthorized");
    let reply = perform(
        &home,
        A,
        "/status",
        None,
        None,
        peers(),
        |builder| async move {
            let req = builder.build().unwrap();
            assert_eq!(req.method(), "GET");
            assert!(!req.headers().contains_key(header::AUTHORIZATION));
            Ok(response(
                200,
                json!({"ok":true,"data":{"authorized":false}}),
            ))
        },
    )
    .await
    .unwrap();
    assert_eq!(reply["data"]["authorized"], false);
}

#[tokio::test]
async fn untrusted_responses_cannot_replace_or_expose_the_bearer() {
    let (_temp, home) = fixture();
    let secret = "c".repeat(64);
    credentials(&home, A, Credential::Save(secret.clone())).unwrap();
    for (path, body, reply) in [
        (
            "/pair",
            Some(json!({})),
            json!({"ok":true,"data":{"state":"pending","token":"wrong"}}),
        ),
        (
            "/status",
            None,
            json!({"ok":true,"data":{"nested":format!("Bearer {secret}")}}),
        ),
    ] {
        let result = perform(&home, A, path, body, None, peers(), |_| async move {
            Ok(response(200, reply))
        })
        .await;
        assert_eq!(result.unwrap_err(), BAD_REPLY);
    }
    assert_eq!(
        credentials(&home, A, Credential::Read).unwrap(),
        Some(secret)
    );
    assert!(envelope(response(307, json!({"ok":true,"data":{}})))
        .await
        .is_err());
    assert!(envelope(response(
        200,
        json!({"ok":true,"data":"x".repeat(MAX_RESPONSE)})
    ))
    .await
    .is_err());
}

#[cfg(unix)]
#[test]
fn private_store_rejects_linked_files_and_redirected_directories() {
    use std::{
        fs,
        os::unix::fs::{symlink, MetadataExt},
    };
    let (tmp, home) = fixture();
    let dir = home.runtime_dir.join("remote");
    let path = dir.join("clients.json");
    credentials(&home, A, Credential::Save("a".repeat(64))).unwrap();
    assert_eq!(dir.metadata().unwrap().mode() & 0o077, 0);
    assert_eq!(path.metadata().unwrap().mode() & 0o077, 0);
    let protected = tmp.path().join("other");
    fs::hard_link(&path, &protected).unwrap();
    assert!(credentials(&home, A, Credential::Forget).is_err());
    fs::remove_file(&path).unwrap();
    symlink(&protected, &path).unwrap();
    assert!(credentials(&home, A, Credential::Read).is_err());
    fs::remove_file(&path).unwrap();
    fs::remove_dir(&dir).unwrap();
    symlink(tmp.path(), &dir).unwrap();
    assert!(credentials(&home, A, Credential::Save("b".repeat(64))).is_err());
    assert!(!tmp.path().join("clients.json").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn only_the_managed_vault_alias_preserves_authorization_on_home_move() {
    use crate::workspace::{
        home::{migrate_data_root, BootstrapPointer, PendingMigration},
        vault::mac,
    };
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let from = base.join("old");
    let to = base.join("new");
    let home = NoEndingHome::new(from.to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    drop(crate::storage::Db::open(&home.db_path).unwrap());
    let token = "f".repeat(64);
    credentials(&home, A, Credential::Save(token.clone())).unwrap();
    mac::migrate(&home).unwrap();
    assert_eq!(
        credentials(&home, A, Credential::Read).unwrap().as_ref(),
        Some(&token)
    );
    let pointer_path = base.join("pointer.json");
    BootstrapPointer {
        current_home: Some(home.root_str()),
        pending_home: Some(to.to_string_lossy().into_owned()),
    }
    .save(&pointer_path)
    .unwrap();
    migrate_data_root(&PendingMigration {
        from,
        to: to.clone(),
        pointer_path,
    })
    .unwrap();
    let moved = NoEndingHome::new(to.to_str().unwrap(), None).unwrap();
    mac::migrate(&moved).unwrap();
    assert!(to.join("vault/remote/clients.json").is_file());
    assert_eq!(
        credentials(&moved, A, Credential::Read).unwrap(),
        Some(token)
    );
    assert!(credentials(&moved, B, Credential::Read).unwrap().is_none());
}
