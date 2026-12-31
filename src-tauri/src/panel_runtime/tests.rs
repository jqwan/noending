use super::*;
use std::{
    fs,
    io::Write,
    net::{TcpListener, TcpStream},
};

fn config(root: &Path) -> Config {
    Config {
        id: "app".into(),
        directory: root.to_string_lossy().into_owned(),
        kind: "static".into(),
        start: None,
        url: None,
    }
}

fn get(url: &url::Url, host: &str, path: &str) -> String {
    let mut socket = TcpStream::connect(("127.0.0.1", url.port().unwrap())).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(
        socket,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut result = String::new();
    socket.read_to_string(&mut result).unwrap();
    result
}

#[test]
fn static_root_is_private_and_released_only_after_last_panel() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("site");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("index.html"), "hello").unwrap();
    fs::write(root.join("a b.js"), "example").unwrap();
    fs::write(root.join(".private.txt"), "private").unwrap();
    fs::write(dir.path().join("secret.txt"), "outside").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("secret.txt"), root.join("escape.txt")).unwrap();
    let mut runtime = Runtime::default();
    let first = runtime.acquire("app", "one", config(&root)).unwrap();
    let second = runtime.acquire("app", "two", config(&root)).unwrap();
    assert!(Arc::ptr_eq(&first.0, &second.0));
    let url = url::Url::parse(&runtime.apps["app"].url).unwrap();
    let host = format!("127.0.0.1:{}", url.port().unwrap());
    let base = url.path();
    assert!(get(&url, &host, base).ends_with("hello"));
    assert!(get(&url, &host, &format!("{base}a%20b.js?v=2")).ends_with("example"));
    for bad in [
        "%2e%2e%2fsecret.txt",
        "..%5Csecret.txt",
        ".private.txt",
        "escape.txt",
        "/index.html",
    ] {
        assert!(
            get(&url, &host, &format!("{base}{bad}")).starts_with("HTTP/1.1 404"),
            "{bad}"
        );
    }
    assert!(get(&url, "bad.example", base).starts_with("HTTP/1.1 404"));
    assert!(get(&url, &host, "/").starts_with("HTTP/1.1 404"));
    runtime.apps.get_mut("app").unwrap().release("one");
    runtime.sweep(Instant::now() + GRACE);
    let app = runtime.apps.get_mut("app").unwrap();
    app.release("two");
    let released = app.released.unwrap();
    runtime.sweep(released + Duration::from_secs(299));
    let reopened = runtime.acquire("app", "three", config(&root)).unwrap();
    assert!(Arc::ptr_eq(&first.0, &reopened.0));
    runtime.sweep(released + GRACE);
    runtime.apps.get_mut("app").unwrap().release("three");
    runtime.sweep(Instant::now() + GRACE);
    assert!(runtime.apps.is_empty());
}

#[test]
fn rejects_unknown_apps_remote_addresses_and_occupied_ports() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), "test").unwrap();
    let request = json!({"op":"open","app_id":"not-in-catalog","panel_id":"one",
        "kind":"static","directory":dir.path(),"trusted":true});
    assert!(handle(request).is_err());
    assert!(directory("").is_err());
    assert!(directory("relative").is_err());
    assert!(directory("//server/share").is_err());
    assert!(directory(dir.path().join("missing").to_str().unwrap()).is_err());
    for raw in [
        "https://example.org",
        "http://127.0.0.1.example",
        "file:///local",
        "http://user@localhost",
        "http://0.0.0.0",
    ] {
        assert!(process::addresses(raw).is_err());
    }
    let occupied = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let cfg = Config {
        kind: "service".into(),
        url: Some(format!("http://{}", occupied.local_addr().unwrap())),
        start: Some(vec!["missing".into()]),
        ..config(dir.path())
    };
    assert!(App::start(cfg).err().unwrap().contains("端口已被占用"));
}

#[test]
fn service_dynamic_port_is_shared_by_the_url_and_literal_arguments() {
    let (url, args) = process::resolve_port(
        "http://127.0.0.1:{port}/app",
        &["server".into(), "--port={port}".into(), "a b".into()],
    )
    .unwrap();
    let port = url::Url::parse(&url).unwrap().port().unwrap();
    assert_eq!(
        args,
        [
            "server".to_owned(),
            format!("--port={port}"),
            "a b".to_owned()
        ]
    );
    let buffer = Buffer::default();
    buffer.append(&vec![b'x'; LIMIT]);
    buffer.append("中文".as_bytes());
    assert_eq!(buffer.text().len(), LIMIT);
    assert!(buffer.text().ends_with("中文"));
}

fn eventually(mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < until, "timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn stopping_service_closes_descendant_pipes_and_keeps_both_log_streams() {
    let dir = tempfile::tempdir().unwrap();
    let log = Buffer::default();
    let service = process::Service::start(
        dir.path(),
        &[
            "/bin/sh".into(),
            "-c".into(),
            "echo one; echo two >&2; (sleep 20; echo late) & echo ready; wait".into(),
        ],
        &log,
    )
    .unwrap();
    eventually(|| log.text().contains("ready") && log.text().contains("two"));
    assert!(log.text().contains("one"));
    drop(service);
    eventually(|| log.0.lock().unwrap().eof);
    assert!(!log.text().contains("late"));
}

#[cfg(unix)]
#[test]
fn pty_reuses_only_matching_panel_and_rejects_late_commands() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let dir = tempfile::tempdir().unwrap();
    let mut runtime = Runtime::default();
    let open = json!({"panel_id":"one","cwd":dir.path()});
    let mut first = runtime.shell("term_open", &open).unwrap();
    first["panel_id"] = json!("one");
    first["cols"] = json!(100);
    first["rows"] = json!(30);
    runtime.shell("term_resize", &first).unwrap();
    let writer = runtime.current(&first).unwrap().input.clone();
    writer
        .lock()
        .unwrap()
        .write_all(b"printf 'panel-%d\\n' 123\r")
        .unwrap();
    eventually(|| {
        let data = runtime.shell("term_read", &first).unwrap();
        let decoded = STANDARD.decode(data["data"].as_str().unwrap()).unwrap();
        String::from_utf8_lossy(&decoded).contains("panel-123")
    });
    runtime.shell("term_release", &first).unwrap();
    let mut next = runtime.shell("term_open", &open).unwrap();
    next["panel_id"] = json!("one");
    assert!(Arc::ptr_eq(&writer, &runtime.current(&next).unwrap().input));
    assert!(runtime.shell("term_release", &first).is_err());
    assert!(runtime.shell("term_read", &next).is_ok());
    runtime.shell("term_release", &next).unwrap();
    runtime.sweep(Instant::now() + SHELL_GRACE);
    assert!(runtime.shells.is_empty());
}

// Re-enter just this test as a loopback service, without Python or a real app.
// The harness accepts --skip as a literal filter that never matches this test.
#[test]
fn service_reopens_on_the_same_port_until_revoked() {
    if let Some(port) = std::env::args().find_map(|a| {
        a.strip_prefix("--skip=listen-")
            .and_then(|n| n.parse::<u16>().ok())
    }) {
        let socket = TcpListener::bind(("127.0.0.1", port)).unwrap();
        println!("ready {port}");
        for conn in socket.incoming() {
            if conn.is_err() {
                break;
            }
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let id = "service-test";
    let cfg = || Config {
        id: id.into(),
        kind: "service".into(),
        url: Some("http://127.0.0.1:{port}/demo".into()),
        start: Some(vec![
            std::env::current_exe().unwrap().to_str().unwrap().into(),
            "--exact".into(),
            "panel_runtime::tests::service_reopens_on_the_same_port_until_revoked".into(),
            "--nocapture".into(),
            "--skip=listen-{port}".into(),
        ]),
        ..config(dir.path())
    };
    let first = runtime().unwrap().acquire(id, "first", cfg()).unwrap();
    let url = wait_for_open(id, "first", first.clone()).unwrap();
    let addresses = process::addresses(url["url"].as_str().unwrap()).unwrap();
    assert!(process::listening(&addresses));
    eventually(|| {
        handle(json!({"op":"logs","app_id":id})).unwrap()["text"]
            .as_str()
            .unwrap()
            .contains("ready ")
    });
    handle(json!({"op":"release","app_id":id,"panel_id":"first"})).unwrap();
    let second = runtime().unwrap().acquire(id, "second", cfg()).unwrap();
    assert_eq!(url, wait_for_open(id, "second", second).unwrap());
    assert!(wait_for_open(id, "first", first).is_err());
    stop_app(id);
    eventually(|| !process::listening(&addresses));
    assert_eq!(
        handle(json!({"op":"logs","app_id":id})).unwrap()["text"],
        ""
    );
}
