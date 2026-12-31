use super::*;

fn database() -> (tempfile::TempDir, Db) {
    let root = tempfile::tempdir().unwrap();
    let db = Db::open(&root.path().join("test.db")).unwrap();
    db.write()
        .execute_batch(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
         VALUES ('a','codex','a','jsonl','a'), ('b','pi','b','jsonl','b')",
        )
        .unwrap();
    (root, db)
}

fn request(db: &Db, value: Value) -> CliResult<Value> {
    desktop(db, serde_json::from_value(value).unwrap())
}

#[test]
fn registration_trusts_only_the_initial_launch_configuration() {
    let (root, db) = database();
    let mut app = json!({
        "name":"图表","kind":"service","directory":root.path(),
        "url":"http://127.0.0.1:{port}/","start":["preview","{port}"]
    });
    let saved = request(&db, json!({"op":"app_register","app":app})).unwrap();
    let id = saved["id"].as_str().unwrap();
    let trusted = || Catalog::load(&db.read()).unwrap().trusted(id);
    assert_eq!(trusted().unwrap()["start"], app["start"]);
    assert_eq!(saved["panels"], json!([]));

    app["id"] = json!(id);
    app["name"] = json!("新名称");
    request(&db, json!({"op":"app_update","app":app})).unwrap();
    assert!(trusted().is_ok());
    app["start"] = json!(["another-server", "{port}"]);
    let edited = request(&db, json!({"op":"app_update","app":app})).unwrap();
    let mut review = json!({"op":"app_trust","id":id,"trusted":true});
    assert_eq!(
        request(&db, review.clone()).unwrap_err().code,
        "version_conflict"
    );
    review["revision"] = saved["revision"].clone();
    assert_eq!(
        request(&db, review.clone()).unwrap_err().code,
        "version_conflict"
    );
    assert!(trusted().is_err());

    review["revision"] = edited["revision"].clone();
    let approved = request(&db, review.clone()).unwrap();
    assert_eq!(trusted().unwrap()["start"], app["start"]);
    review["revision"] = approved["revision"].clone();
    review["trusted"] = json!(false);
    let revoked = request(&db, review.clone()).unwrap();
    assert_eq!(revoked["id"], id);
    assert!(trusted().is_err());

    review["revision"] = revoked["revision"].clone();
    review["trusted"] = json!(true);
    request(&db, review).unwrap();
    app["start"] = json!(["replacement"]);
    request(&db, json!({"op":"app_update","app":app})).unwrap();
    assert!(trusted().is_err());
}

#[test]
fn desktop_moves_tabs_persistently_and_removes_only_matching_app_tabs() {
    let (root, db) = database();
    let app = request(
        &db,
        json!({"op":"app_register","app":{
            "name":"文档","kind":"web","url":"https://example.org"
        }}),
    )
    .unwrap();
    let id = &app["id"];
    for session in ["a", "b"] {
        request(
            &db,
            json!({"op":"panel_open","session_id":session,
            "panel":{"title":"文档","kind":"app","app_id":id}}),
        )
        .unwrap();
    }
    let open = |title: &str| {
        request(
            &db,
            json!({"op":"panel_open","session_id":"a",
        "panel":{"title":title,"kind":"web","url":"https://example.org"}}),
        )
        .unwrap()
    };
    let first = open("第一");
    let second = open("第二");
    let moved = request(&db, json!({"op":"panel_update","session_id":"a","panel":{
        "id":second["id"],"title":"置顶","pinned":true,"order":0,"url":"https://example.org/docs"
    }})).unwrap();
    let panels = &moved["panels"];
    assert_eq!(panels[0]["id"], second["id"]);
    assert_eq!(panels[0]["title"], "置顶");
    assert_eq!(panels[0]["url"], "https://example.org/docs");
    assert_eq!(panels[0]["pinned"], true);
    assert_eq!(panels[1]["app_id"], *id);
    assert_eq!(panels[2]["id"], first["id"]);
    drop(db);
    let db = Db::open(&root.path().join("test.db")).unwrap();
    let list =
        |session: &str| request(&db, json!({"op":"panel_list","session_id":session})).unwrap();
    assert_eq!(list("a")["panels"], *panels);
    request(&db, json!({"op":"app_remove","id":id})).unwrap();
    assert_eq!(list("b")["panels"], json!([]));
    let remaining = list("a");
    assert_eq!(remaining["panels"].as_array().unwrap().len(), 2);
    assert_eq!(remaining["panels"][0], panels[0]);
    assert_eq!(remaining["panels"][1]["id"], first["id"]);
    assert_eq!(remaining["panels"][1]["order"], 1);
}

#[test]
fn concurrent_connections_cannot_overwrite_each_others_tabs() {
    let (root, db) = database();
    let peer = Db::open(&root.path().join("test.db")).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let open = |conn: &Db| {
        barrier.wait();
        request(
            conn,
            json!({"op":"panel_open","session_id":"a","panel":{
                "kind":"web","title":"新标签","url":"https://example.org"
            }}),
        )
        .unwrap()
    };
    let (one, two) = std::thread::scope(|scope| {
        let writer = scope.spawn(|| open(&peer));
        (open(&db), writer.join().unwrap())
    });
    assert_ne!(one["revision"], two["revision"]);
    let stored = request(&db, json!({"op":"panel_list","session_id":"a"})).unwrap();
    let panels = stored["panels"].as_array().unwrap();
    assert_eq!(panels.len(), 2);
    for created in [one, two] {
        assert!(panels.iter().any(|p| p["id"] == created["id"]));
    }
}

#[test]
fn desktop_origin_and_untrusted_addresses_stay_separate() {
    let host = Url::parse("https://tauri.localhost/").unwrap();
    assert!(local("main", &host));
    assert!(local("panel-1", &host));
    assert!(!local("preview", &host));
    assert!(!local(
        "panel-1",
        &Url::parse("https://example.org").unwrap()
    ));
    let (root, db) = database();
    for url in [
        "https://tauri.localhost/",
        "http://127.0.0.1:1420",
        "https://user:pw@example.org",
        "https://example.org/view?access_token=private",
        "http://localhost:4000/auth#session=private",
        "javascript:alert(1)",
        "file:///tmp/test",
    ] {
        assert!(
            request(
                &db,
                json!({"op":"panel_open","session_id":"a",
            "panel":{"kind":"web","title":"页面","url":url}})
            )
            .is_err(),
            "{url}"
        );
    }
    for url in [
        "http://example.org:{port}/",
        "http://127.0.0.1:0/",
        "http://localhost:8888/{port}",
        "http://localhost:0{port}/",
        "http://localhost:{port}/?again={port}",
    ] {
        assert!(request(&db,json!({"op":"app_register","app":{
            "kind":"service","name":"服务","directory":root.path(),"start":["server"],"url":url
        }})).is_err(),"{url}");
    }
    let snapshot = request(&db, json!({"op":"panel_list","session_id":"a"})).unwrap();
    assert_eq!(snapshot["revision"], 0);
}
