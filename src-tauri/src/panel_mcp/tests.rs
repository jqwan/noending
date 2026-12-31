use super::*;

#[test]
fn desktop_requests_cannot_supply_a_program_or_invoke_arbitrary_rpc() {
    let open = json!({"op":"open","panel_id":"p","app_id":"unknown"});
    assert!(dispatch(open.clone()).is_err());
    for key in ["directory", "start", "url", "env"] {
        let mut injected = open.clone();
        injected[key] = json!("override");
        assert!(serde_json::from_value::<Request>(injected).is_err());
    }
    assert!(dispatch(json!({"op":"resources/read","uri":LIVE})).is_err());
    assert!(dispatch(
        json!({"op":"call","panel_id":"p","session":"absent","name":"board_sync","arguments":{}})
    )
    .is_err());
}

#[test]
fn only_explicit_app_tools_for_the_registered_resource_are_exposed() {
    let list = json!({"tools":[
        {"name":"shell"},
        {"name":"shared","_meta":{"ui":{"visibility":["app","model"]}}},
        {"name":"unrelated","_meta":{"ui":{"visibility":["app"],"resourceUri":"ui://other"}}},
        {"name":"board_sync","_meta":{"ui":{"visibility":["app"]}}},
        {"name":"other","_meta":{"ui":{"visibility":["app"]}}}
    ]});
    assert_eq!(
        app_tools(&list, LIVE),
        HashSet::from(["board_sync".to_string()])
    );
    assert_eq!(
        app_tools(&list, "ui://test/app.html"),
        HashSet::from(["board_sync".to_string(), "other".to_string()])
    );
}

#[test]
#[ignore = "set NOENDING_TEST_LIVE_DIR to a built Live checkout with Node 24 available"]
fn live_two_panels_resolve_only_their_own_board_references() {
    let home = tempfile::tempdir().unwrap();
    let directory = std::env::var("NOENDING_TEST_LIVE_DIR").unwrap();
    let start = ["node".to_string(), "dist/live.js".into(), "--stdio".into()];
    let launch = || {
        let mut cmd = stdio::command(&directory, &start).unwrap();
        cmd.env("EXCALIDRAW_LIVE_HOME", home.path());
        Server::start(&mut cmd).unwrap()
    };
    let a = launch();
    let (_, library) = connect(&a, LIVE, "").unwrap();
    assert_eq!(
        library["seed"]["structuredContent"]["liveBoard"],
        "00000000000000000000"
    );
    let tool = |s: &Server, name: &str, args: Value| {
        s.rpc("tools/call", json!({"name":name,"arguments":args}))
            .unwrap()
    };
    let create = |id: &str| {
        let data = tool(
            &a,
            "create_board",
            json!({"title":id,"elements":[{
                "id":id,"type":"rectangle","x":0,"y":0,"width":30,"height":20
            }]}),
        );
        data["structuredContent"]["liveBoard"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = create("first");
    let second = create("second");
    let (left, right) = (launch(), launch());
    let pin = |server: &Server, board: &str, element: &str| {
        let (tools, resource) = connect(server, LIVE, board).unwrap();
        assert!(tools.contains("board_sync"));
        assert_eq!(resource["seed"]["structuredContent"]["liveBoard"], board);
        let view = uuid::Uuid::new_v4();
        let sync = |action: &str| {
            let body = json!({"board":board,"view":view,"action":action,"auto":true,"base":0,"selection":[element]});
            let reply = tool(server, "board_sync", json!({"request":body.to_string()}));
            assert_ne!(reply["isError"], true, "{reply}");
            serde_json::from_str::<Value>(reply["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        sync("init");
        sync("ref")["ref"].as_str().unwrap().to_owned()
    };
    let r1 = pin(&left, &first, "first");
    let r2 = pin(&right, &second, "second");
    for (board, own, other, id) in [(&first, &r1, &r2, "first"), (&second, &r2, &r1, "second")] {
        let read = |reference: &str| {
            tool(
                &a,
                "get_selection",
                json!({"board":board,"ref":reference,"format":"data"}),
            )
        };
        assert_eq!(read(own)["structuredContent"]["selected"][0]["id"], id);
        assert_eq!(read(other)["isError"], true);
    }

    // A guessed panel id must not release a different panel's session.
    let key = uuid::Uuid::new_v4().to_string();
    let id = format!("fixture-{key}");
    let panel = Arc::new(Session {
        app: App {
            id: id.clone(),
            kind: "mcp".into(),
            directory,
            start: start.into(),
            url: LIVE.into(),
        },
        panel: "left".into(),
        server: left,
        tools: HashSet::from(["board_sync".to_string()]),
    });
    SESSIONS.lock().unwrap().insert(key.clone(), panel.clone());
    assert!(citation_source(&key, "right").is_err());
    dispatch(json!({"op":"close","panel_id":"right","session":key})).unwrap();
    assert!(panel.server.rpc("ping", json!({})).is_ok());
    revoke(&id);
    assert!(citation_source(&key, "left").is_err());
    assert!(!SESSIONS.lock().unwrap().contains_key(&key));
    assert!(panel.server.rpc("ping", json!({})).is_err());
    assert!(right.rpc("ping", json!({})).is_ok());
}
