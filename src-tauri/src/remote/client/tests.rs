use super::*;
use serde_json::json;
const A: &str = "https://a.tail.ts.net";

async fn peers() -> Result<tailscale::Status, String> {
    Ok(tailscale::detect(&json!({
        "BackendState":"Running","User":{"1":{"ID":1,"LoginName":"test@example.invalid"}},"Self":{"UserID":1,"ID":"self","DNSName":"local.tail.ts.net.","TailscaleIPs":["100.64.1.1"]},
        "Peer":{
            "a":{"UserID":1,"ID":"a","Online":true,"DNSName":"a.tail.ts.net.","TailscaleIPs":["100.64.1.2"]},
            "b":{"UserID":1,"ID":"b","Online":true,"DNSName":"b.tail.ts.net.","TailscaleIPs":["100.64.1.3"]}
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
async fn only_known_origins_and_business_paths_reach_the_transport() {
    for (path, post) in [
        ("/sessions?limit=100&project_id=abc-123", false),
        ("/sessions?limit=100&offset=100", false),
        ("/sessions?limit=100&offset=100&resume=1", false),
        ("/sessions/x/messages?after_ordinal=0&limit=60", false),
        ("/sessions/x/task-work", false),
        ("/sessions/x/dispatch-status", false),
        (
            "/history-search?q=%E6%B5%8B%E8%AF%95+text&session_id=abc",
            false,
        ),
        ("/hosts", false),
        ("/running", false),
        ("/requests/id", false),
        ("/sessions/id/resume", true),
        ("/sessions/id/terminal-message", true),
    ] {
        validate(path, post).unwrap();
    }
    for (path, post) in [
        ("/history-search?q=%0D%0A", false),
        ("/history-search?q=abc&redirect=admin", false),
        ("/projects/p/launch-tools", false),
        ("/projects/p/launch", true),
        ("/sessions/s/terminal", false),
        ("/terminals/t?offset=1&identity=2", false),
        ("/terminals/t/input", true),
        ("/terminals/t/managed", true),
        ("/terminals/t", false),
        ("/terminals/t/input", false),
        ("/terminals/t/restart", true),
        ("/sessions/s/terminal", true),
        ("/projects/p/launch", false),
        ("/pair?", true),
        ("/running", true),
        ("/running?", false),
        ("/running?limit=100", false),
        ("/running/extra", false),
        ("/pair", false),
        ("/logout", false),
        ("/status", true),
        ("/projects/x/files", false),
        ("/projects/x/files", true),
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

    for origin in [
        "https://other.tail.ts.net",
        "https://local.tail.ts.net",
        "https://a.tail.ts.net:443",
        "https://a.tail.ts.net@b.tail.ts.net",
        "https://127.0.0.1",
        "http://a.tail.ts.net",
        "https://a.tail.ts.net/",
    ] {
        assert!(perform(origin, "/status", None, None, peers(), |_| async {
            panic!("untrusted origin")
        })
        .await
        .is_err());
    }
    assert!(perform(
        A,
        "/access",
        Some(json!({"name":"a".repeat(MAX_BODY)})),
        None,
        peers(),
        |_| async { panic!("oversized request") }
    )
    .await
    .is_err());
    let reply = perform(A, "/status", None, None, peers(), |builder| async move {
        let req = builder.build().unwrap();
        assert_eq!(req.method(), "GET");
        assert!(!req.headers().contains_key(header::AUTHORIZATION));
        Ok(response(
            200,
            json!({"ok":true,"data":{"authorized":false}}),
        ))
    })
    .await
    .unwrap();
    assert_eq!(reply["data"]["authorized"], false);
}

#[tokio::test]
async fn gateway_outage_is_not_an_invalid_workspace_or_a_revocation() {
    for code in [502, 503, 504] {
        let reply = hyper::Response::builder()
            .status(code)
            .body("gateway".to_string())
            .unwrap()
            .into();
        let message = envelope(reply).await.unwrap_err();
        assert!(message.contains(if code == 504 {
            "超时"
        } else {
            "私网入口"
        }));
    }
}
