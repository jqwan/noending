use super::*;

#[test]
#[ignore = "requires NE_TEST_PI and NE_TEST_NE; uses synthetic history and no model requests"]
fn installed_pi_runs_new_and_resumed_sessions_under_the_project_policy() {
    use crate::adapters::{adapter_for, ExecOptions};
    use crate::platform::exec_resolver::AgentToolInstallation;
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = NoEndingHome::new(root.join("noending").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Arc::new(Db::open(&home.db_path).unwrap());
    let project = root.join("work");
    fs::create_dir(&project).unwrap();
    fs::write(root.join("unrelated"), "private fixture").unwrap();
    let installed = AgentToolInstallation {
        agent: AgentTool::Pi,
        executable_path: std::env::var("NE_TEST_PI").unwrap(),
        version: None,
    };
    let scope = FileScope {
        project: "fixture".into(),
        agent: None,
        cwd: project.clone(),
        writable: BTreeSet::from([project.clone()]),
        excluded: BTreeSet::new(),
        protected_home: Some(home.root.clone()),
        own_home_paths: BTreeSet::new(),
    };
    for resume in [false, true] {
        let id = crate::storage::new_id();
        let terminal = crate::storage::new_id();
        let mut state = stage_at(
            home.root.join("terminal-state").join(&terminal),
            AgentTool::Pi,
        );
        fs::create_dir(state.tool_home.join("sessions")).unwrap();
        let opts = ExecOptions {
            root_session_id: Some(id.clone()),
            ..Default::default()
        };
        let adapter = adapter_for(AgentTool::Pi);
        let mut existing_session = None;
        let mut command = if resume {
            let original = root.join("custom-history.jsonl");
            let lines = [
                json!({"type":"session","version":3,"id":id,"cwd":project,"timestamp":"2026-01-01T00:00:00Z"}),
                json!({"type":"message","id":"aa11bb22","parentId":null,"timestamp":"2026-01-01T00:00:01Z",
                        "message":{"role":"user","content":"selected-pi-history","timestamp":1000}}),
            ];
            fs::write(&original, format!("{}\n{}\n", lines[0], lines[1])).unwrap();
            let stored = db
                .upsert_logical_session(
                    AgentTool::Pi,
                    &id,
                    None,
                    None,
                    project.to_str(),
                    None,
                    None,
                    None,
                    None,
                    "fixture",
                    original.to_str().unwrap(),
                    &json!({}),
                )
                .unwrap()
                .0;
            state.pi_resume = Some(
                crate::terminal::native_history::seed_pi(
                    &home,
                    &db.get_session(&stored).unwrap().unwrap(),
                    &state.tool_home,
                )
                .unwrap(),
            );
            existing_session = Some(stored);
            adapter
                .build_resume_command(&installed, &opts, &id, Some(&project), original.to_str())
                .unwrap()
        } else {
            adapter
                .build_new_command(&installed, &opts, Some(&project))
                .unwrap()
        };
        // RPC lets this test use Pi's own shell tool without invoking a model.
        command
            .args
            .extend(["--mode".into(), "rpc".into(), "--offline".into()]);
        let identity = crate::terminal::identity::prepare_isolated(
            &command,
            AgentTool::Pi,
            &terminal,
            state.home(),
        )
        .unwrap()
        .unwrap();
        let (events, received) = std::sync::mpsc::channel();
        identity.bridge.activate(Arc::new(move |e| {
            let _ = events.send(e);
        }));
        let mut files: Vec<_> = fs::read_dir(identity.bridge.resource_dir())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        let ne = PathBuf::from(
            std::env::var_os("NE_TEST_NE").expect("NE_TEST_NE points to the built ne CLI"),
        );
        files.push(ne.clone());
        // The server checks the terminal token for every CLI operation.
        let assigned = existing_session
            .clone()
            .unwrap_or_else(crate::storage::new_id);
        let owner = assigned.clone();
        let expected_terminal = terminal.clone();
        let host = crate::session_control::terminal_rpc::Host::start(home.clone(),db.clone(),Arc::new(move |cmd, caller| match cmd {
                crate::session_control::ControlCommand::VerifyTerminalIdentity {access}
                    if caller.as_deref() == Some(&expected_terminal) && access == "pi-fixture-access" => Ok(json!({
                    "session_id": owner, "identity_revision": 1, "agent_id": null, "launch_agent_id": null
                })),
                _ => Err(crate::cli::CliError::new("session_access_required", "fixture")),
            })).unwrap();

        if !resume {
            // Production stages a private copy of the provider configuration.
            let dummy = root.join("fixture-auth.json");
            fs::write(
                &dummy,
                r#"{"anthropic":{"type":"api_key","key":"fixture-not-a-real-key"}}"#,
            )
            .unwrap();
            copy_config(&dummy, &state.tool_home.join("auth.json")).unwrap();
            let auth = AgentToolCommand {
                program: installed.executable_path.clone(),
                args: [
                    "auth",
                    "check",
                    "--provider",
                    "anthropic",
                    "--credentials",
                    "--no-refresh",
                ]
                .map(str::to_owned)
                .into(),
                cwd: Some(project.clone()),
            };
            let mut prepared =
                Prepared::prepare(&auth, &scope, &state, &[], &[], None, None).unwrap();
            prepared.command.env_remove("ANTHROPIC_API_KEY");
            assert!(execute(prepared, &project).status.success());
        }
        let mut prepared = Prepared::prepare(
            &identity.command,
            &scope,
            &state,
            &files,
            &[identity.address.port()],
            Some(host.socket()),
            None,
        )
        .unwrap();
        prepared.command.env(
            crate::session_control::TERMINAL_RPC_SOCKET_ENV,
            host.socket(),
        );
        prepared
            .command
            .env(crate::session_control::CALLER_TERMINAL_ENV, &terminal);
        prepared.command.env(
            crate::session_control::SESSION_ACCESS_ENV,
            "pi-fixture-access",
        );
        let args = prepared.command.get_argv();
        let mut process = Command::new(&args[0]);
        process.args(&args[1..]).env_clear().current_dir(&project);
        for (key, val) in prepared.command.iter_extra_env_as_str() {
            if !key.ends_with("API_KEY") {
                process.env(key, val);
            }
        }
        let mut child = process
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let diagnostics = std::thread::spawn(move || {
            for line in BufReader::new(stderr)
                .lines()
                .map_while(std::result::Result::ok)
            {
                eprintln!("{line}");
            }
        });
        let mut input = child.stdin.take().unwrap();
        let (out, messages) = std::sync::mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if v["type"] == "response" && out.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        let mut request = |value: Value| -> Value {
            writeln!(input, "{value}").unwrap();
            input.flush().unwrap();
            let r = messages.recv_timeout(Duration::from_secs(12)).unwrap();
            assert_eq!(r["success"], true, "{r}");
            r["data"].clone()
        };
        let current = request(json!({"type":"get_state"}));
        assert_eq!(current["sessionId"], id);
        let source = PathBuf::from(current["sessionFile"].as_str().unwrap());
        assert!(source.starts_with(state.tool_home.join("sessions")));
        let event = received.recv_timeout(Duration::from_secs(6)).unwrap();
        assert_eq!(event.native_id, id);
        assert_eq!(event.source_path.as_deref(), source.to_str());
        let mut admission = RestrictedIdentity::new(&state, &scope, existing_session.as_deref());
        assert!(admission
            .admit(&db, AgentTool::Pi, Some(&id), &event)
            .unwrap());
        let history = request(json!({"type":"get_messages"}));
        assert_eq!(history.to_string().contains("selected-pi-history"), resume);
        let result = request(
            json!({"type":"bash","command":"printf edited > local.txt && if cat ../unrelated 2>/dev/null; then exit 1; else printf contained; fi"}),
        );
        assert_eq!(result["exitCode"], 0, "{result}");
        assert!(result["output"].as_str().unwrap().contains("contained"));
        assert_eq!(
            fs::read_to_string(project.join("local.txt")).unwrap(),
            "edited"
        );
        if existing_session.is_some() {
            let actual = request(
                json!({"type":"bash","command":format!("{} session identity", crate::platform::launcher::shell_quote(ne.to_str().unwrap()))}),
            );
            assert_eq!(actual["exitCode"], 0, "{actual}");
            assert!(
                actual["output"].as_str().unwrap().contains(&assigned),
                "{actual}"
            );
        }
        drop(input);
        child.kill().ok();
        child.wait().unwrap();
        reader.join().unwrap();
        diagnostics.join().unwrap();
    }
}

#[test]
fn switching_pi_conversations_retires_the_previous_terminal_credential() {
    use crate::terminal::{
        identity::NativeIdentityEvent, tests::identity_terminal, TerminalRegistry,
    };
    let root = tempfile::tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let db = Db::open(&base.join("fixture.db")).unwrap();
    let registry = TerminalRegistry::new(None);
    let id = crate::storage::new_id();
    let terminal = identity_terminal(&registry, AgentTool::Pi, Some(&id), Some("session"));
    let state = state_under(&base, AgentTool::Pi);
    let scope = FileScope {
        project: "fixture".into(),
        agent: None,
        cwd: base.clone(),
        writable: BTreeSet::from([base]),
        excluded: BTreeSet::new(),
        protected_home: None,
        own_home_paths: BTreeSet::new(),
    };
    let token = {
        let records = registry.records.lock().unwrap();
        let mut record = records.get(&terminal).unwrap().lock().unwrap();
        record.restricted_identity = Some(RestrictedIdentity::new(&state, &scope, Some("session")));
        record.session_access.clone()
    };
    assert!(registry.verify_session_access(&terminal, &token).is_ok());
    let mut event = NativeIdentityEvent {
        native_id: crate::storage::new_id(),
        cwd: None,
        source_path: None,
        source: Some("agent_end".into()),
        activity: None,
        input: None,
    };
    registry.report_native_identity(&db, &terminal, &event);
    assert!(registry.verify_session_access(&terminal, &token).is_ok());
    event.source = Some("fork".into());
    registry.report_native_identity(&db, &terminal, &event);
    assert!(registry.verify_session_access(&terminal, &token).is_err());
}
