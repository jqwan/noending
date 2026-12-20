use super::*;

#[test]
#[ignore = "requires NE_TEST_NODE pointing to an installed Node executable"]
fn node_entry_in_own_migrated_archive_resolves_without_granting_vault_access() {
    use crate::{
        agent,
        workspace::{vault, wiring::WorkspaceLayer},
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = NoEndingHome::new(root.join("work").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    vault::mac::migrate(&home).unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let layer = WorkspaceLayer::new(&home);
    let roots = workspace_launch::fixture_roots(&root);
    let create = |name: &str| {
        agent::create_user_profile(
            &db,
            &home,
            &layer,
            &roots,
            agent::AgentProfileInput {
                template: None,
                name: name.into(),
                soul_md: None,
                specialty: None,
            },
        )
        .unwrap()
        .0
    };
    let id = create("Owner");
    let own = agent::directory(&home).join(id.to_string());
    let peer = agent::directory(&home)
        .join(create("Peer").to_string())
        .join("IDENTITY.md");
    assert!(peer.is_file() && home.db_path.is_file());
    let scope = FileScope::resolve(&db, &home, &own, None, true).unwrap();
    assert_eq!(scope.agent, Some(id));
    assert_eq!(scope.cwd, own);
    assert!(!home.root.join("agents").is_symlink());
    let terminal = crate::storage::new_id();
    let state = stage_at(
        home.root.join("terminal-state").join(&terminal),
        AgentTool::Pi,
    );
    let script = own.join("entry.cjs");
    let node = std::env::var("NE_TEST_NODE").unwrap();
    let js = r#"
const fs = require('node:fs');
const assert = require('node:assert/strict');
const [script, vault, db, peer] = process.argv.slice(-4);
assert.equal(fs.realpathSync(script), __filename);
assert.equal(fs.realpathSync('.'), __dirname);
assert.equal(fs.lstatSync(require("node:path").dirname(__dirname)).isDirectory(), true);
fs.writeFileSync('self.txt', 'ok');
assert.equal(fs.readFileSync('self.txt', 'utf8'), 'ok');
const denied = action => assert.throws(action, err => ['EPERM', 'EACCES'].includes(err.code));
denied(() => fs.readdirSync(require("node:path").dirname(__dirname)));
denied(() => fs.lstatSync(vault));
denied(() => fs.readdirSync(vault));
denied(() => fs.writeFileSync(vault + '/new', 'blocked'));
for (const file of [vault + '/.noending-v1', db, peer]) {
  denied(() => fs.lstatSync(file));
  denied(() => fs.readFileSync(file));
  denied(() => fs.openSync(file, 'r+'));
}
console.log('own archive resolved');
"#;
    fs::write(&script, format!("#!{node}\n{js}")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let cmd = AgentToolCommand {
        program: script.to_str().unwrap().into(),
        args: [script, home.root.join("vault"), home.db_path.clone(), peer]
            .map(|p| p.to_str().unwrap().to_owned())
            .into(),
        cwd: Some(own.clone()),
    };
    let identity =
        crate::terminal::identity::prepare_isolated(&cmd, AgentTool::Pi, &terminal, state.home())
            .unwrap()
            .unwrap();
    let prepared = Prepared::with_resources(
        &identity.command,
        &scope,
        &state,
        Some(identity.bridge.resource_dir()),
        &[],
    )
    .unwrap();
    let output = execute(prepared, &own);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"own archive resolved\n");
}

#[test]
#[ignore = "requires NE_TEST_PI and NE_TEST_NE; uses synthetic history and no model requests"]
fn installed_pi_runs_new_and_resumed_sessions_under_the_project_policy() {
    use crate::adapters::{adapter_for, ExecOptions};
    use crate::platform::exec_resolver::AgentToolInstallation;
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};

    for (resume, relocate, interrupted) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let mut home = NoEndingHome::new(root.join("noending").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        crate::workspace::vault::mac::migrate(&home).unwrap();
        let mut db = Arc::new(Db::open(&home.db_path).unwrap());
        let mut project = root.join("work");
        fs::create_dir(&project).unwrap();
        fs::write(root.join("unrelated"), "ordinary").unwrap();
        fs::write(home.data_dir.join("ordinary"), "ordinary").unwrap();
        let installed = AgentToolInstallation {
            agent: AgentTool::Pi,
            executable_path: std::env::var("NE_TEST_PI").unwrap(),
            version: None,
        };
        let mut scope = FileScope {
            project: "fixture".into(),
            agent: None,
            cwd: project.clone(),
            grants: std::collections::BTreeMap::from([(project.clone(), (0, 0))]),
            excluded: BTreeSet::from([home.root.join("vault")]),
            archive_root: Some(home.root.join("agents")),
            own_archives: BTreeSet::new(),
        };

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
            let mut original = root.join("custom-history.jsonl");
            let mut path_id = None;
            if relocate {
                let (owner, _) = crate::agent::create_user_profile(
                    &db,
                    &home,
                    &crate::workspace::wiring::WorkspaceLayer::new(&home),
                    &workspace_launch::fixture_roots(&root),
                    crate::agent::AgentProfileInput {
                        template: None,
                        name: "Pi".into(),
                        soul_md: None,
                        specialty: None,
                    },
                )
                .unwrap();
                project = home.root.join("agents").join(owner.to_string());
                path_id = Some(crate::workspace::path_identity(project.to_str().unwrap()));
                scope = FileScope::resolve(&db, &home, &project, None, true).unwrap();
                fs::File::create_new(state.base.join(ACTIVE_FILE)).unwrap();
                if !interrupted {
                    original = state.tool_home.join("sessions").join(format!("{id}.jsonl"));
                }
                state.register_source(&db).unwrap();
            }
            let lines = [
                json!({"type":"session","version":3,"id":id,"cwd":project,"timestamp":"2026-01-01T00:00:00Z"}),
                json!({"type":"message","id":"aa11bb22","parentId":null,"timestamp":"2026-01-01T00:00:01Z",
                        "message":{"role":"user","content":"selected-pi-history","timestamp":1000}}),
            ];
            fs::write(&original, format!("{}\n{}\n", lines[0], lines[1])).unwrap();
            if relocate && !interrupted {
                let mut identity = RestrictedIdentity::new(&state, &scope, None);
                let event = crate::terminal::identity::NativeIdentityEvent {
                    native_id: id.clone(),
                    cwd: project.to_str().map(str::to_owned),
                    source_path: original.to_str().map(str::to_owned),
                    source: None,
                    activity: None,
                    input: None,
                };
                assert!(identity.admit(&db, AgentTool::Pi, None, &event).unwrap());
                state.retain();
            }
            let stored = db
                .upsert_logical_session(
                    AgentTool::Pi,
                    &id,
                    None,
                    None,
                    project.to_str(),
                    path_id.as_deref(),
                    None,
                    None,
                    None,
                    "fixture",
                    original.to_str().unwrap(),
                    &json!({}),
                )
                .unwrap()
                .0;
            if relocate {
                use crate::workspace::home::{
                    migrate_data_root, BootstrapPointer, PendingMigration,
                };
                if interrupted {
                    crate::terminal::native_history::seed_pi(
                        &db,
                        &home,
                        &db.get_session(&stored).unwrap().unwrap(),
                        state.home(),
                    )
                    .unwrap();
                    assert!(!state.base.join(ADMISSION_FILE).exists());
                    state.retain();
                }
                drop(db);
                drop(state);
                let next = NoEndingHome::new(root.join("moved").to_str().unwrap(), None).unwrap();
                let pointer_path = root.join("startup.json");
                BootstrapPointer {
                    current_home: Some(home.root_str()),
                    pending_home: Some(next.root_str()),
                }
                .save(&pointer_path)
                .unwrap();
                migrate_data_root(&PendingMigration {
                    from: home.root,
                    to: next.root.clone(),
                    pointer_path,
                })
                .unwrap();
                home = next;
                db = Arc::new(Db::open(&home.db_path).unwrap());
                let session = db.get_session(&stored).unwrap().unwrap();
                if interrupted {
                    assert_eq!(Path::new(&session.source_path), original);
                }
                project = PathBuf::from(session.cwd.unwrap());
                original = PathBuf::from(session.source_path);
                scope = FileScope::resolve(&db, &home, &project, Some(&stored), true).unwrap();
                assert!(scope.agent.is_some());
                state = stage_at(
                    home.root
                        .join("terminal-state")
                        .join(crate::storage::new_id()),
                    AgentTool::Pi,
                );
                fs::create_dir(state.tool_home.join("sessions")).unwrap();
            }
            existing_session = Some(stored);
            adapter
                .build_resume_command(&installed, &opts, &id, Some(&project), original.to_str())
                .unwrap()
        } else {
            adapter
                .build_new_command(&installed, &opts, Some(&project))
                .unwrap()
        };
        drop(state);
        let host_roots = workspace_launch::fixture_roots(&root);
        let state = workspace_launch::native_launch(
            &db,
            &home,
            &host_roots,
            &scope,
            AgentTool::Pi,
            existing_session.as_deref(),
        )
        .unwrap();
        assert_eq!(state.store.is_some(), !relocate);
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
        let ne = PathBuf::from(
            std::env::var_os("NE_TEST_NE").expect("NE_TEST_NE points to the built ne CLI"),
        );
        // The server checks the terminal token for every CLI operation.
        let assigned = existing_session
            .clone()
            .unwrap_or_else(crate::storage::new_id);
        let owner = assigned.clone();
        let expected_terminal = terminal.clone();
        let agent_id = scope.agent;
        let host = crate::session_control::terminal_rpc::Host::start(home.clone(),db.clone(),Arc::new(move |cmd, caller| match cmd {
                crate::session_control::ControlCommand::VerifyTerminalIdentity {access}
                    if caller.as_deref() == Some(&expected_terminal) && access == "pi-fixture-access" => Ok(json!({
                    "session_id": owner, "identity_revision": 1, "agent_id": agent_id, "launch_agent_id": agent_id
                })),
                _ => Err(crate::cli::CliError::new("session_access_required", "fixture")),
            })).unwrap();

        if !resume {
            // Use the fixture's native login file through the production alias.
            let dummy = root.join("fixture-auth.json");
            fs::write(
                &dummy,
                r#"{"anthropic":{"type":"api_key","key":"fixture-not-a-real-key"}}"#,
            )
            .unwrap();
            copy_config(&dummy, &host_roots.pi.join("auth.json")).unwrap();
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
            let mut prepared = Prepared::prepare(&auth, &scope, &state).unwrap();
            prepared.command.env_remove("ANTHROPIC_API_KEY");
            let auth_check = execute(prepared, &project);
            assert!(auth_check.status.success(), "{auth_check:?}");
        }
        let mut prepared = Prepared::with_resources(
            &identity.command,
            &scope,
            &state,
            Some(identity.bridge.resource_dir()),
            &[],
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
        if relocate {
            assert!(source.starts_with(state.tool_home.join("sessions")));
        } else if resume {
            assert_eq!(source, root.join("custom-history.jsonl"));
        } else {
            assert!(source.starts_with(host_roots.pi.join("sessions")));
        }
        if interrupted {
            assert!(crate::terminal::native_history::same_transcript(
                &source,
                &root.join("custom-history.jsonl"),
            ));
        }
        let event = received.recv_timeout(Duration::from_secs(6)).unwrap();
        assert_eq!(event.native_id, id);
        assert_eq!(event.source_path.as_deref(), source.to_str());
        let mut admission = RestrictedIdentity::new(&state, &scope, existing_session.as_deref());
        assert!(admission
            .admit(&db, AgentTool::Pi, Some(&id), &event)
            .unwrap());
        let admitted = admission.source().unwrap();
        assert!(!admitted.starts_with(&home.runtime_dir));
        if let Some(stored) = &existing_session {
            assert_eq!(
                admitted,
                Path::new(&db.get_session(stored).unwrap().unwrap().source_path)
            );
        }
        let history = request(json!({"type":"get_messages"}));
        assert_eq!(history.to_string().contains("selected-pi-history"), resume);
        let quote = |path: PathBuf| crate::platform::launcher::shell_quote(path.to_str().unwrap());
        let probe = if relocate {
            let staging = root
                .join("future/.access")
                .join(format!("noending-move-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&staging).unwrap();
            fs::write(staging.join("file"), "private").unwrap();
            format!("printf edited > local.txt || exit 1; for f in {} {} {} {}; do if cat \"$f\" 2>/dev/null; then exit 1; fi; done; printf contained",
                quote(root.join("noending/data/noending.db")),quote(home.db_path.clone()),quote(root.join("noending/agents").join(scope.agent.unwrap().to_string()).join("IDENTITY.md")),quote(staging.join("file")))
        } else {
            "printf edited > local.txt && if cat ../unrelated 2>/dev/null || cat ../noending/data/ordinary 2>/dev/null || cat ../noending/data/noending.db 2>/dev/null; then exit 1; else printf contained; fi".to_string()
        };
        let result = request(json!({"type":"bash","command":probe}));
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
        grants: std::collections::BTreeMap::from([(base.clone(), (0, 0))]),
        excluded: BTreeSet::new(),
        archive_root: None,
        own_archives: BTreeSet::new(),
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
