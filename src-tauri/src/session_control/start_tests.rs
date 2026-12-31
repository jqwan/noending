use super::*;

#[test]
fn start_requires_message_and_desktop_is_resume_only() {
    let mut start: StartSession =
        serde_json::from_value(json!({"tool":"codex","message":"hello"})).unwrap();
    assert_eq!(start.target, SessionTarget::Embedded);
    assert!(start.cwd.is_none() && start.project_id.is_none());
    for target in ["embedded", "terminal", "desktop"] {
        let command: ControlCommand =
            serde_json::from_value(json!({"action":"resume","session":"s","target":target}))
                .unwrap();
        let ControlCommand::Resume { target, .. } = command else {
            panic!()
        };
        start.target = target;
        if target == SessionTarget::Desktop {
            assert_eq!(start.validate().unwrap_err().code, "unsupported_target");
        } else {
            start.validate().unwrap();
        }
    }
    assert!(serde_json::from_value::<StartSession>(json!({"tool":"codex"})).is_err());
    assert!(serde_json::from_value::<StartSession>(
        json!({"tool":"codex","message":"hi","target":"shell"})
    )
    .is_err());
    assert!(serde_json::from_value::<ControlCommand>(
        json!({"action":"start_agent","agent_id":"x","tool":"codex","message":"hi"})
    )
    .is_err());
    start.target = SessionTarget::Embedded;
    for message in ["", " \n\t", "\u{3000}", "message\0"] {
        start.message = message.into();
        assert_eq!(start.validate().unwrap_err().code, "invalid_arguments");
    }
}

#[test]
fn project_only_launch_resolves_registered_directory_and_receipt_belongs_to_requester() {
    let root = tempfile::tempdir().unwrap();
    let home = NoEndingHome::new(root.path().to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = crate::storage::Db::open(&home.db_path).unwrap();
    let dir = root.path().join("project space");
    std::fs::create_dir(&dir).unwrap();
    let cwd = crate::workspace::resolver::physical_directory(dir.to_str().unwrap()).unwrap();
    db.write().execute_batch("INSERT INTO projects(id,name,created_at,updated_at) VALUES('p','Project','1','1'),('other','Other','1','1');").unwrap();
    let path =
        crate::storage::workspace::insert_workspace_path_conn(&db.write(), &cwd, "p").unwrap();
    let caller = |native: &str| {
        db.upsert_logical_session_unchecked(
            AgentTool::Codex,
            native,
            None,
            Some(&cwd),
            Some(&path),
            None,
            None,
            None,
        )
        .unwrap()
        .0
    };
    let sender = caller("caller");
    let other = caller("other");
    let mut start: StartSession =
        serde_json::from_value(json!({"tool":"codex","project_id":"p","message":"first"})).unwrap();
    assert_eq!(
        resolve_start_directory(&db, &home, &sender, &start).unwrap(),
        cwd
    );
    start.cwd = Some(cwd.clone());
    start.project_id = Some("other".into());
    assert!(resolve_start_directory(&db, &home, &sender, &start).is_err());
    start.project_id = Some("p".into());
    start.cwd = Some(root.path().to_string_lossy().into_owned());
    assert!(resolve_start_directory(&db, &home, &sender, &start).is_err());
    start.cwd = None;
    let payload = serde_json::to_vec(&Command::SessionControl {
        command: ControlCommand::Start(start),
    })
    .unwrap();
    let id = crate::storage::new_id();
    let result = receipts::execute_launch(&db, &home, &id, &sender, &payload, || {
        Ok(json!({"launch":{"terminal_id":"launched"}}))
    })
    .unwrap();
    assert_eq!(result["launch"]["terminal_id"], "launched");
    receipts::execute_launch(&db, &home, &id, &sender, &payload, || {
        panic!("must not open twice")
    })
    .unwrap();
    assert_eq!(
        receipts::session_launch(&db, &home, &id, &sender)
            .unwrap()
            .unwrap()
            .unwrap(),
        result
    );
    assert!(receipts::session_launch(&db, &home, &id, &other).is_err());
    let current = TerminalIdentity {
        session_id: Some(sender.clone()),
        identity_revision: 1,
        agent_id: None,
        launch_agent_id: None,
    };
    assert_eq!(
        terminal_identity_details(&db, &home, &current).unwrap()["project_id"],
        "p"
    );
    db.write()
        .execute("UPDATE sessions SET archived_at='now' WHERE id=?", [sender])
        .unwrap();
    assert!(terminal_identity_details(&db, &home, &current).is_err());
}

#[test]
fn unbound_profile_identity_is_metadata_only_and_bound_failure_never_falls_back() {
    let root = tempfile::tempdir().unwrap();
    let home = NoEndingHome::new(root.path().to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = crate::storage::Db::open(&home.db_path).unwrap();
    let agent = crate::agent::test_profile(
        &db,
        &home,
        &crate::workspace::wiring::WorkspaceLayer::new(&home),
    );
    let mut current = TerminalIdentity {
        session_id: None,
        identity_revision: 0,
        agent_id: Some(agent),
        launch_agent_id: Some(agent),
    };
    let details = terminal_identity_details(&db, &home, &current).unwrap();
    assert!(details["session_id"].is_null());
    assert_eq!(details["agent_id"], agent.to_string());
    assert!(details["project_id"].is_string() && details["agent_name"].is_string());
    current.session_id = Some("missing-bound-session".into());
    assert!(terminal_identity_details(&db, &home, &current).is_err());
    current.session_id = None;
    db.write()
        .execute(
            "UPDATE projects SET visibility='archived' WHERE id=?",
            [details["project_id"].as_str().unwrap()],
        )
        .unwrap();
    assert!(terminal_identity_details(&db, &home, &current).is_err());
}
