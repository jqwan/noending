use super::*;
use serde_json::{json, Value};
use std::{io::Write, net::TcpListener, sync::mpsc, thread};

pub(super) fn fixture_roots(root: &Path) -> crate::skills::Roots {
    let home = root.join("host-user");
    let roots = crate::skills::Roots {
        codex: home.join(".codex"),
        claude: home.join(".claude"),
        pi: home.join(".pi/agent"),
        dsh: home.join(".dsh"),
        home,
    };
    for path in [
        &roots.codex,
        &roots.claude,
        &roots.pi,
        &roots.home.join(".gemini/antigravity-cli"),
    ] {
        fs::create_dir_all(path).unwrap();
    }
    roots
}

pub(super) fn native_launch(
    db: &Db,
    home: &NoEndingHome,
    host: &crate::skills::Roots,
    scope: &LaunchScope,
    agent: AgentTool,
    session: Option<&str>,
) -> Result<NativeState> {
    let parent = launch_root(home)?;
    ensure_private_dir(&parent)?;
    let base = parent.join(crate::storage::new_id());
    fs::create_dir(&base)?;
    NativeState::initialize(
        db,
        home,
        agent,
        session,
        base,
        scope,
        fixture_roots(host.home.parent().unwrap()),
        Some(host.pi.join("sessions")),
    )
}

#[test]
fn relocation_before_first_identity_keeps_only_verified_external_resume_sources() {
    use crate::{
        agent,
        terminal::native_history::{same_transcript, seed_pi},
        workspace::{
            home::{migrate_data_root, BootstrapPointer, PendingMigration},
            wiring::WorkspaceLayer,
        },
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = |name| NoEndingHome::new(root.join(name).to_str().unwrap(), None).unwrap();
    let (old, new) = (home("original"), home("moved"));
    let roots = fixture_roots(&root);
    old.ensure_dirs().unwrap();
    let db = Db::open(&old.db_path).unwrap();
    let (owner, project) = agent::create_user_profile(
        &db,
        &old,
        &WorkspaceLayer::new(&old),
        agent::AgentCreate {
            agents: None,
            name: "Resume".into(),
        },
    )
    .unwrap();
    let cwd = old.root.join("agents").join(owner.to_string());
    let path = crate::workspace::path_identity(cwd.to_str().unwrap());
    let mut sources = vec![];
    for agent in [AgentTool::Pi, AgentTool::Codex, AgentTool::ClaudeCode] {
        let id = crate::storage::new_id();
        let (original, relative, header) = match agent {
            AgentTool::Pi => (
                &roots.pi,
                format!("sessions/{id}.jsonl"),
                json!({"type":"session","id":id,"cwd":cwd,"version":3}),
            ),
            AgentTool::Codex => (
                &roots.codex,
                format!("sessions/2026/01/02/rollout-2026-01-02T03-04-05-{id}.jsonl"),
                json!({"type":"session_meta","payload":{"id":id,"cwd":cwd}}),
            ),
            _ => (
                &roots.claude,
                format!("projects/-project/{id}.jsonl"),
                json!({"type":"user","sessionId":id,"cwd":cwd}),
            ),
        };
        let file = if agent == AgentTool::Pi {
            root.join("custom.jsonl")
        } else {
            original.join(&relative)
        };
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, header.to_string()).unwrap();
        let sid = db
            .upsert_logical_session(
                agent,
                &id,
                None,
                None,
                cwd.to_str(),
                Some(&path),
                None,
                None,
                None,
                "fixture",
                file.to_str().unwrap(),
                &json!({}),
            )
            .unwrap()
            .0;
        let session = db.get_session(&sid).unwrap().unwrap();
        let mut state = stage_at(
            old.root
                .join("terminal-state")
                .join(crate::storage::new_id()),
            agent,
        );
        fs::File::create_new(state.base.join(ACTIVE_FILE)).unwrap();
        if agent == AgentTool::Pi {
            fs::create_dir(state.home().join("sessions")).unwrap();
            seed_pi(&db, &old, &session, state.home()).unwrap();
        } else {
            seed_session(&session, original, &old, state.home()).unwrap();
        }
        state.register_source(&db).unwrap();
        state.retain();
        let alias = state.home().join(&relative);
        assert!(same_transcript(&file, &alias));
        assert!(!state.base.join(ADMISSION_FILE).exists());
        sources.push((sid, file, alias, header, original));
    }
    drop(db);
    let plan = PendingMigration {
        pointer_path: root.join("pointer.json"),
        from: old.root.clone(),
        to: new.root.clone(),
    };
    BootstrapPointer {
        current_home: Some(old.root_str()),
        pending_home: Some(new.root_str()),
    }
    .save(&plan.pointer_path)
    .unwrap();
    let reject = || {
        assert!(migrate_data_root(&plan).is_err());
        assert_eq!(
            BootstrapPointer::load(&plan.pointer_path).0.current_home,
            Some(old.root_str())
        );
        assert!(!new.db_path.exists());
    };
    let (_, source, alias, _, _) = &sources[0];
    // A byte-identical file with a different inode isn't the selected head.
    let unknown = root.join("other.jsonl");
    fs::copy(source, &unknown).unwrap();
    fs::remove_file(alias).unwrap();
    fs::hard_link(&unknown, alias).unwrap();
    reject();
    fs::remove_file(alias).unwrap();
    fs::hard_link(source, alias).unwrap();
    let extra = alias.with_file_name("unrecognized.jsonl");
    fs::hard_link(source, &extra).unwrap();
    reject();
    fs::remove_file(extra).unwrap();
    for (_, source, _, header, _) in &sources {
        for field in ["id", "cwd"] {
            let mut bad = header.clone();
            let body = if bad["type"] == "session_meta" {
                &mut bad["payload"]
            } else {
                &mut bad
            };
            if field == "cwd" {
                body["cwd"] = json!("/unrelated");
            } else if body.get("sessionId").is_some() {
                body["sessionId"] = json!(crate::storage::new_id());
            } else {
                body["id"] = json!(crate::storage::new_id());
            }
            fs::write(source, bad.to_string()).unwrap();
            reject();
        }
        fs::write(source, header.to_string()).unwrap();
    }
    migrate_data_root(&plan).unwrap();
    let db = Db::open(&new.db_path).unwrap();
    for (sid, source, alias, header, original) in sources {
        let session = db.get_session(&sid).unwrap().unwrap();
        assert_eq!(session.project_id.as_ref(), Some(&project.id));
        assert_eq!(session.source_path, source.to_str().unwrap());
        assert_eq!(db.sessions_for_ingestion(session.agent).unwrap().len(), 1);
        assert_eq!(fs::read_to_string(&source).unwrap(), header.to_string());
        assert!(same_transcript(&source, &alias));
        assert!(!new
            .root
            .join(alias.strip_prefix(&old.root).unwrap())
            .exists());
        let fresh = stage_at(
            new.root
                .join("terminal-state")
                .join(crate::storage::new_id()),
            session.agent,
        );
        let head = if session.agent == AgentTool::Pi {
            fs::create_dir(fresh.home().join("sessions")).unwrap();
            seed_pi(&db, &new, &session, fresh.home()).unwrap()
        } else {
            seed_session(&session, original, &new, fresh.home()).unwrap();
            fresh.home().join(source.strip_prefix(original).unwrap())
        };
        assert!(same_transcript(&head, &source));
    }
}

#[test]
fn codex_native_and_embedded_writers_contend_per_thread() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let locks = host.codex.join("thread-writer-locks");
    let stage = |path: &str| {
        let tool = root.join(path);
        fs::create_dir(&tool).unwrap();
        link_tool_resources(AgentTool::Codex, &host, &root, &tool)?;
        Ok::<_, crate::error::AppError>(tool.join("thread-writer-locks"))
    };
    let first = stage("first").unwrap();
    let second = stage("second").unwrap();
    assert!(!root.join("first/sessions").exists());
    let key = format!("{}.lock", crate::storage::new_id());
    let acquire = |dir: &Path| {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(&key))
            .unwrap();
        file.try_lock().map(|_| file)
    };
    let internal = acquire(&first).unwrap();
    assert!(matches!(
        acquire(&locks),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    assert!(matches!(
        acquire(&second),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    fs::File::create(locks.join("other.lock"))
        .unwrap()
        .try_lock()
        .unwrap();
    drop(internal);
    let external = acquire(&locks).unwrap();
    assert!(matches!(
        acquire(&first),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(external);
    acquire(&second).unwrap();
    let moved = host.codex.join("moved");
    fs::rename(&locks, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &locks).unwrap();
    assert!(stage("redirected").is_err());
}

#[test]
fn pi_reuses_only_private_copies_of_cached_search_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let bin = host.pi.join("bin");
    fs::create_dir(&bin).unwrap();
    for name in ["fd", "rg", "pi"] {
        fs::write(bin.join(name), format!("#!/bin/sh\necho {name}\n")).unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let launch = || {
        let state = state_under(&root, AgentTool::Pi);
        link_tool_resources(AgentTool::Pi, &host, &state.user_home, &state.tool_home).unwrap();
        state
    };
    let first = launch();
    let staged = first.tool_home.join("bin");
    for name in ["fd", "rg"] {
        let output = Command::new(staged.join(name)).output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, format!("{name}\n").as_bytes());
    }
    assert!(!staged.join("pi").exists());
    fs::write(staged.join("fd"), "changed").unwrap();
    drop(first);
    assert!(!staged.exists());
    assert_eq!(
        fs::read_to_string(bin.join("fd")).unwrap(),
        "#!/bin/sh\necho fd\n"
    );

    fs::remove_file(bin.join("rg")).unwrap();
    std::os::unix::fs::symlink(bin.join("pi"), bin.join("rg")).unwrap();
    let next = launch();
    assert!(next.tool_home.join("bin/fd").is_file());
    assert!(!next.tool_home.join("bin/rg").exists());
    drop(next);

    fs::set_permissions(bin.join("fd"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(bin.join("rg")).unwrap();
    let last = launch();
    assert!(!last.tool_home.join("bin/fd").exists());
    assert!(!last.tool_home.join("bin/rg").exists());
}

#[test]
fn existing_user_resources_and_terminal_mcp_survive_trust_projection() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let cwd = root.join("project");
    fs::create_dir(&cwd).unwrap();
    let cli = crate::cli::executable().unwrap();
    let original = format!("[mcp_servers.workspace]\ncommand='{}'\nargs=['mcp', 'serve']\nenv_vars=['EXISTING']\n[mcp_servers.other]\ncommand='/usr/bin/true'\nargs=['mcp','serve']\n", cli.display());
    fs::write(host.codex.join("config.toml"), &original).unwrap();
    let user_preferences = json!({
        "mcpServers":{"workspace":{"command":cli, "args":["mcp","serve"]}},
        "projects":{(cwd.to_str().unwrap()):{"enabledMcpjsonServers":["local"]}}
    });
    fs::write(host.home.join(".claude.json"), user_preferences.to_string()).unwrap();
    for (agent, source) in [
        (AgentTool::Codex, host.codex.clone()),
        (AgentTool::ClaudeCode, host.claude.clone()),
        (AgentTool::Antigravity, host.home.join(".gemini/config")),
        (AgentTool::Pi, host.pi.clone()),
    ] {
        let state = state_under(&root, agent);
        fs::create_dir_all(source.join("skills")).unwrap();
        workspace_trust::stage(agent, &host, &cwd, &state.user_home, &state.tool_home).unwrap();
        link_tool_resources(agent, &host, &state.user_home, &state.tool_home).unwrap();
        let staged = if agent == AgentTool::Antigravity {
            state.user_home.join(".gemini/config")
        } else {
            state.tool_home.clone()
        };
        assert_eq!(
            staged.join("skills").canonicalize().unwrap(),
            source.join("skills")
        );
        if agent == AgentTool::Codex {
            let text = fs::read_to_string(staged.join("config.toml")).unwrap();
            let config = text.parse::<toml_edit::Document>().unwrap();
            let servers = &config["mcp_servers"];
            let vars = servers["workspace"]["env_vars"].as_array().unwrap();
            assert_eq!(
                vars.iter()
                    .filter_map(toml_edit::Value::as_str)
                    .collect::<Vec<_>>(),
                [
                    "EXISTING",
                    "NOENDING_TERMINAL_ID",
                    "NOENDING_SESSION_ACCESS",
                    "NOENDING_TERMINAL_RPC_SOCKET"
                ]
            );
            assert!(servers["other"].get("env_vars").is_none());
            assert_eq!(
                fs::read_to_string(host.codex.join("config.toml")).unwrap(),
                original
            );
        }
        if agent == AgentTool::ClaudeCode {
            let config: Value =
                serde_json::from_slice(&fs::read(staged.join(".claude.json")).unwrap()).unwrap();
            assert_eq!(config["mcpServers"], user_preferences["mcpServers"]);
            assert!(!config.to_string().contains("enabledMcpjsonServers"));
        }
    }
}

#[test]
fn workspace_trust_is_limited_to_the_authorized_launch_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let cwd = root.join("project a").join("actual.cwd");
    let other = root.join("sibling");
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir(&other).unwrap();
    let original = format!(
        "model = 'keep'\n[projects.'{}']\ntrust_level = 'trusted'\n",
        other.display()
    );
    fs::write(host.codex.join("config.toml"), &original).unwrap();
    for tool in [
        AgentTool::Codex,
        AgentTool::ClaudeCode,
        AgentTool::Antigravity,
        AgentTool::Pi,
    ] {
        let state = state_under(&root, tool);
        workspace_trust::stage(tool, &host, &cwd, &state.user_home, &state.tool_home).unwrap();
        let dir = cwd.to_str().unwrap();
        let file = match tool {
            AgentTool::Codex => "config.toml",
            AgentTool::ClaudeCode => ".claude.json",
            AgentTool::Antigravity => "settings.json",
            AgentTool::Pi => "trust.json",
            _ => unreachable!(),
        };
        let raw = fs::read_to_string(state.tool_home.join(file)).unwrap();
        if tool == AgentTool::Codex {
            let doc = raw.parse::<toml_edit::Document>().unwrap();
            assert_eq!(
                doc["projects"][dir]["trust_level"].as_str(),
                Some("trusted")
            );
            assert_eq!(doc["projects"].as_table().unwrap().len(), 1);
            assert_eq!(doc["model"].as_str(), Some("keep"));
            assert_eq!(fs::read_to_string(host.codex.join(file)).unwrap(), original);
        } else {
            let doc: Value = serde_json::from_str(&raw).unwrap();
            match tool {
                AgentTool::ClaudeCode => assert_eq!(
                    doc["projects"],
                    json!({(dir): {"hasTrustDialogAccepted": true}})
                ),
                AgentTool::Pi => assert_eq!(doc, json!({(dir): true})),
                AgentTool::Antigravity => assert_eq!(doc["trustedWorkspaces"], json!([dir])),
                _ => unreachable!(),
            }
        }
    }
    for (tool, file, denied) in [
        (
            AgentTool::Codex,
            host.codex.join("config.toml"),
            format!("[projects.'{}']\ntrust_level = 'untrusted'", cwd.display()),
        ),
        (
            AgentTool::ClaudeCode,
            host.home.join(".claude.json"),
            json!({"projects":{(cwd.to_str().unwrap()):{"hasTrustDialogAccepted":false}}})
                .to_string(),
        ),
        (
            AgentTool::Pi,
            host.pi.join("trust.json"),
            json!({(cwd.parent().unwrap().to_str().unwrap()):false}).to_string(),
        ),
    ] {
        fs::write(&file, &denied).unwrap();
        let state = state_under(&root.join("deny"), tool);
        let result = workspace_trust::stage(tool, &host, &cwd, &state.user_home, &state.tool_home);
        if tool == AgentTool::Pi {
            result.unwrap();
            let stored: Value =
                serde_json::from_slice(&fs::read(state.tool_home.join("trust.json")).unwrap())
                    .unwrap();
            assert_eq!(stored, json!({(cwd.to_str().unwrap()): false}));
        } else {
            assert!(result.is_err());
        }
        assert_eq!(fs::read_to_string(file).unwrap(), denied);
    }
}

#[test]
fn claude_parent_does_not_block_independently_confirmed_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let project = host.home.join("project");
    let child = project.join("child");
    let sibling = host.home.join("other");
    fs::create_dir_all(&child).unwrap();
    fs::create_dir(&sibling).unwrap();
    let config = host.home.join(".claude.json");
    let saved = json!({"projects":{
        (host.home.to_str().unwrap()):{"hasTrustDialogAccepted":false},
        (project.to_str().unwrap()):{"hasTrustDialogAccepted":true},
        (child.to_str().unwrap()):{"hasTrustDialogAccepted":false}
    }})
    .to_string();
    fs::write(&config, &saved).unwrap();
    let stage = |path: &Path, name: &str| {
        let state = state_under(&root.join(name), AgentTool::ClaudeCode);
        workspace_trust::stage(
            AgentTool::ClaudeCode,
            &host,
            path,
            &state.user_home,
            &state.tool_home,
        )
        .map(|_| fs::read_to_string(state.tool_home.join(".claude.json")).unwrap())
    };
    let scoped: Value = serde_json::from_str(&stage(&project, "allowed").unwrap()).unwrap();
    assert_eq!(
        scoped["projects"],
        json!({
            (project.to_str().unwrap()):{"hasTrustDialogAccepted":true},
            (child.to_str().unwrap()):{"hasTrustDialogAccepted":false}
        })
    );
    // Stage runs after NoEnding has confirmed this exact sibling.
    let other: Value = serde_json::from_str(&stage(&sibling, "sibling").unwrap()).unwrap();
    assert_eq!(
        other["projects"],
        json!({
            (sibling.to_str().unwrap()):{"hasTrustDialogAccepted":true}
        })
    );
    assert!(stage(&child, "child").is_err());
    assert!(stage(&host.home, "parent").is_err());
    assert_eq!(fs::read_to_string(&config).unwrap(), saved);
}

#[test]
fn workspace_trust_preserves_nested_refusals_and_pi_default() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    // An explicitly registered project can itself be the user's home.
    let cwd = &host.home;
    let child = cwd.join("subproject");
    fs::create_dir(&child).unwrap();
    let child = child.to_str().unwrap();
    let dir = cwd.to_str().unwrap();
    fs::write(
        host.codex.join("config.toml"),
        format!("[projects.'{child}']\ntrust_level='untrusted'\n"),
    )
    .unwrap();
    fs::write(
        host.home.join(".claude.json"),
        json!({"projects":{(child):{"hasTrustDialogAccepted":false, "history":["private"]}}})
            .to_string(),
    )
    .unwrap();
    fs::write(
        host.pi.join("trust.json"),
        json!({(child):false}).to_string(),
    )
    .unwrap();
    fs::write(
        host.pi.join("settings.json"),
        r#"{"defaultProjectTrust":"never"}"#,
    )
    .unwrap();
    for tool in [AgentTool::Codex, AgentTool::ClaudeCode, AgentTool::Pi] {
        let state = state_under(&root, tool);
        workspace_trust::stage(tool, &host, cwd, &state.user_home, &state.tool_home).unwrap();
        match tool {
            AgentTool::Codex => {
                let raw = fs::read_to_string(state.tool_home.join("config.toml")).unwrap();
                let doc = raw.parse::<toml_edit::Document>().unwrap();
                assert_eq!(
                    doc["projects"][dir]["trust_level"].as_str(),
                    Some("trusted")
                );
                assert_eq!(
                    doc["projects"][child]["trust_level"].as_str(),
                    Some("untrusted")
                );
            }
            AgentTool::ClaudeCode => {
                let cfg: Value = serde_json::from_slice(
                    &fs::read(state.tool_home.join(".claude.json")).unwrap(),
                )
                .unwrap();
                assert_eq!(
                    cfg["projects"],
                    json!({(dir):{"hasTrustDialogAccepted":true},(child):{"hasTrustDialogAccepted":false}})
                );
            }
            AgentTool::Pi => {
                let cfg: Value =
                    serde_json::from_slice(&fs::read(state.tool_home.join("trust.json")).unwrap())
                        .unwrap();
                assert_eq!(cfg, json!({(dir):false,(child):false}));
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn registered_agent_directories_wake_after_reopening_without_native_trust() {
    use crate::{
        agent, terminal::directory_confirmation::approved, workspace::wiring::WorkspaceLayer,
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let home = NoEndingHome::new(root.join("workspace").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let id = agent::test_profile(&db, &home, &WorkspaceLayer::new(&home)).to_string();
    drop(db);
    for _ in 0..2 {
        let db = Db::open(&home.db_path).unwrap();
        {
            let cwd = agent::directory(&home).join(&id);
            let scope = LaunchScope::resolve(&db, &home, &cwd, None, false).unwrap();
            assert_eq!(scope.agent.unwrap().to_string(), id);
            for tool in [
                AgentTool::Codex,
                AgentTool::ClaudeCode,
                AgentTool::Antigravity,
                AgentTool::Pi,
            ] {
                assert!(approved(&db, &host, tool, &scope.cwd).unwrap());
            }
        }
        assert!(!host.codex.join("config.toml").exists());
    }
}

#[test]
#[ignore = "requires installed NE_TEST_CODEX; synthetic resume with a loopback-only test provider"]
fn installed_codex_receives_both_wake_prompts_without_terminal_input() {
    use crate::adapters::{adapter_for, ExecOptions};
    use crate::platform::exec_resolver::AgentToolInstallation;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let cwd = root.join("worktree").join("subdirectory");
    fs::create_dir_all(&cwd).unwrap();
    assert!(Command::new("/usr/bin/git")
        .arg("init")
        .arg("-q")
        .arg(cwd.parent().unwrap())
        .status()
        .unwrap()
        .success());
    let agent = AgentTool::Codex;
    let install = AgentToolInstallation {
        agent,
        executable_path: std::env::var("NE_TEST_CODEX").unwrap(),
        version: None,
    };
    let home = NoEndingHome::new(root.join("noending").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    db.upsert_project(&crate::domain::Project {
        id: "worktree".into(),
        name: "Worktree".into(),
        git_id: None,
        name_customized: true,
        visibility: "normal".into(),
        created_at: "2026-01-02".into(),
        updated_at: "2026-01-02".into(),
    })
    .unwrap();
    crate::storage::workspace::insert_workspace_path_conn(
        &db.write(),
        cwd.parent().unwrap().to_str().unwrap(),
        "worktree",
    )
    .unwrap();
    assert!(LaunchScope::resolve(&db, &home, &host.home, None, false).is_err());
    let scope = LaunchScope::resolve(&db, &home, &cwd, None, false).unwrap();
    assert!(
        crate::terminal::directory_confirmation::approved(&db, &host, agent, &scope.cwd).is_err()
    );
    crate::storage::workspace::insert_workspace_path_conn(
        &db.write(),
        cwd.to_str().unwrap(),
        "worktree",
    )
    .unwrap();
    use crate::workspace::dispatch;
    let order = dispatch::prompt();
    let mut lead = None;
    for (case, prompt) in [
        ("chat", "first-chat-on-resume"),
        ("chat-queue", "queued-chat-after-completion"),
        (
            "mail",
            crate::terminal::notifications::INCOMING_MAIL_REMINDER,
        ),
        (
            "external-mail",
            crate::terminal::notifications::INCOMING_MAIL_REMINDER,
        ),
        ("external-schedule", "📩"),
        ("schedule", "📩"),
        ("work", order.as_str()),
        ("resumed-work", order.as_str()),
        ("external-work", order.as_str()),
    ] {
        // Keep the provider port, control socket, trust and client caches
        // separate. A preceding provider's endpoint must never be reused.
        let host = fixture_roots(&root.join(case));
        let state = stage_at(
            home.root
                .join("terminal-state")
                .join(crate::storage::new_id()),
            agent,
        );
        let id =
            super::codex_pages::seed_paginated_session(&db, &home, &host.codex, &scope, &state);
        let stored = db
            .find_session_by_root_native_id(agent, &id)
            .unwrap()
            .unwrap();
        // The user can receive mail months after Codex compressed the head.
        // Keep the index pointing at the original thread and exercise the
        // CLI's actual decompression before its first non-user event.
        if case == "mail" {
            let plain = Path::new(&stored.source_path);
            let compressed = plain.with_extension("jsonl.zst");
            fs::write(
                &compressed,
                zstd::stream::encode_all(fs::File::open(plain).unwrap(), 1).unwrap(),
            )
            .unwrap();
            fs::remove_file(plain).unwrap();
            db.write()
                .execute(
                    "UPDATE sessions SET source_path=? WHERE id=?",
                    rusqlite::params![compressed.to_str().unwrap(), stored.id],
                )
                .unwrap();
        }
        let stored = db.get_session(&stored.id).unwrap().unwrap();
        assert!(
            crate::terminal::directory_confirmation::approved(&db, &host, agent, &scope.cwd)
                .unwrap()
        );
        let state = native_launch(&db, &home, &host, &scope, agent, Some(&stored.id)).unwrap();
        assert_eq!(
            state.store.as_ref().unwrap().selected(),
            Some(Path::new(&stored.source_path))
        );
        let cmd = adapter_for(agent)
            .build_resume_message_command(
                &install,
                &ExecOptions::default(),
                &id,
                Some(&cwd),
                None,
                None,
            )
            .unwrap();
        let registry = crate::terminal::TerminalRegistry::new(None);
        let terminal = crate::terminal::tests::identity_terminal(
            &registry,
            agent,
            Some(&id),
            Some(&stored.id),
        );
        registry.initialize_mailboxes(&db).unwrap();
        if matches!(case, "schedule" | "external-schedule") {
            db.tx(|c| {
                crate::storage::mailbox::insert_notice(
                    c,
                    &stored.id,
                    "schedule:1",
                    "private-schedule-body",
                )
            })
            .unwrap();
        }
        if matches!(case, "mail" | "external-mail") {
            db.mailbox_send(&stored.id, None, "unread body, not an event")
                .unwrap();
        }
        let lead = lead.get_or_insert_with(|| stored.id.clone());
        let work = case.ends_with("work").then(|| {
            let workspace = db.get_setting("dispatch.workspace_id").unwrap().unwrap();
            let args = json!({
                "task_id":case, "item_id":case, "target_session_id":stored.id,
                "workspace_id":workspace, "version":1, "revision":1,
                "instruction":"private-work-body"
            });
            db.tx(|tx| {
                tx.execute(
                    "INSERT INTO workstreams(id,title,created_at,updated_at,status,lead_session_id)
                     VALUES(?1,'check','x','x','active',?2)",
                    rusqlite::params![case, lead.as_str()],
                )?;
                tx.execute(
                    "INSERT INTO task_items(id,task_id,title,created_at,updated_at)
                     VALUES(?1,?1,'verify','x','x')",
                    [case],
                )?;
                dispatch::change(tx, lead, "dispatch_create", &args)
            })
            .unwrap();
            if case == "resumed-work" {
                let order = dispatch::next(&db).unwrap().unwrap();
                assert!(order.resume_without_prompt());
                dispatch::reserve_native_resume(&db, &order).unwrap();
            }
            let queued = dispatch::next(&db).unwrap().unwrap();
            assert!(!queued.automatic);
            assert_eq!(queued.resumed, case == "resumed-work");
            assert!(!dispatch::actionable(&db.read(), &stored.id, &queued.message_id).unwrap());
            queued
        });
        let mut reserve = || {
            let Some(writer) =
                crate::adapters::codex::inbox::Writer::detect(&host.codex, &id).unwrap()
            else {
                return false;
            };
            if case.starts_with("external-") {
                if let Some(d) = work.as_ref() {
                    return writer
                        .notify_when_idle(
                            &db,
                            &stored.id,
                            || true,
                            || {
                                dispatch::claim(&db, d, false)?;
                                dispatch::verify_submission(&db, d)
                            },
                        )
                        .unwrap();
                }
                return writer
                    .remind_when_idle(&db, &stored.id, || {
                        db.mailbox_unread(&stored.id).unwrap() == 1
                    })
                    .unwrap();
            }
            {
                let records = registry.records.lock().unwrap();
                let mut r = records[&terminal].lock().unwrap();
                if r.identity_bridge.is_none() {
                    r.launch_identity = Some(LaunchIdentity::new(&state, &scope, Some(&stored.id)));
                    r.identity_bridge = Some(Arc::new(
                        crate::terminal::identity::prepare_at(
                            &cmd,
                            agent,
                            &terminal,
                            None,
                            Path::new("/usr/bin/true"),
                        )
                        .unwrap()
                        .unwrap()
                        .bridge,
                    ));
                    r.notification.managed = true;
                    if case == "work" {
                        r.summary.activity.state = crate::terminal::activity::ActivityState::Idle;
                    }
                }
            }
            if case == "chat" {
                registry
                    .submit_codex_chat(&db, &terminal, &stored.id, prompt)
                    .unwrap();
                // This call must not submit again once the first turn was accepted.
                assert!(registry
                    .submit_codex_chat(&db, &terminal, &stored.id, prompt)
                    .is_err());
                return true;
            }
            if case == "chat-queue" {
                use crate::terminal::{
                    activity::ActivityState,
                    chat_queue::{ChatQueue, Request},
                    notifications::events::Route,
                };
                let record = registry.records.lock().unwrap()[&terminal].clone();
                let summary = registry.for_session(&stored.id).unwrap();
                if !matches!(
                    Route::native(&db, &record, &summary, &stored.id, None).unwrap(),
                    Route::Codex(_)
                ) {
                    return false;
                }
                let queue = ChatQueue::default();
                record.lock().unwrap().summary.activity.state = ActivityState::Working;
                queue
                    .perform(
                        &registry,
                        &db,
                        &stored.id,
                        Request::Enqueue {
                            terminal_id: terminal.clone(),
                            identity_revision: summary.identity_revision,
                            body: prompt.to_string(),
                        },
                    )
                    .unwrap();
                queue.drain(&registry, &db);
                assert!(queue.has_pending(&stored.id));
                record.lock().unwrap().summary.activity.state = ActivityState::Completed;
                queue.drain(&registry, &db);
                assert!(!queue.has_pending(&stored.id));
                assert_eq!(
                    record.lock().unwrap().summary.activity.state,
                    ActivityState::Working
                );
                return true;
            }
            if let Some(d) = work.as_ref() {
                let summary = registry.for_session(&stored.id).unwrap();
                return registry
                    .submit_work(&db, &summary, d, || dispatch::claim(&db, d, false))
                    .unwrap()
                    .is_some();
            }
            registry.check_mailboxes(&db).unwrap();
            assert_eq!(db.mailbox_unread(&stored.id).unwrap(), 1);
            registry.for_session(&stored.id).unwrap().activity.state
                == crate::terminal::activity::ActivityState::Working
        };
        if case.starts_with("external-") {
            db.write()
                .execute(
                    "UPDATE sessions SET source_kind='codex_rollout' WHERE id=?",
                    [&stored.id],
                )
                .unwrap();
        }
        check_codex_prompt(
            &host,
            &scope,
            &state,
            cmd.clone(),
            case,
            Some(&mut reserve),
            &[
                "first-page-text",
                "second-page-text",
                "current-page-text",
                prompt,
            ],
        );
        if case == "mail" {
            let plain = Path::new(&stored.source_path).with_extension("");
            assert!(plain.is_file());
            assert_eq!(
                state.store.as_ref().unwrap().source(
                    agent,
                    &state.tool_home,
                    &id,
                    &plain,
                    &scope.cwd,
                    true
                ),
                Some(plain)
            );
        }
        if let Some(d) = work {
            assert!(dispatch::actionable(&db.read(), &stored.id, &d.message_id).unwrap());
            let received =
                crate::mailbox::receive::batch(&db, &stored.id, "receive-order").unwrap();
            assert_eq!(received["items"][0]["id"], d.message_id);
            assert!(received["items"][0]["dispatch_id"].is_string());
            assert_eq!(
                crate::mailbox::receive::batch(&db, &stored.id, "again").unwrap()["items"],
                json!([])
            );
        }
    }
}

#[test]
#[ignore = "requires installed NE_TEST_CODEX and a loopback-only test provider"]
fn installed_codex_starts_a_fresh_sibling_session() {
    use crate::{
        adapters::{adapter_for, ExecOptions},
        agent,
        platform::exec_resolver::AgentToolInstallation,
        session_control::{dispatch_verified, ControlCommand, StartSession},
        workspace::wiring::WorkspaceLayer,
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let home = NoEndingHome::new(root.join("workspace").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let owner = agent::test_profile(&db, &home, &WorkspaceLayer::new(&home)).to_string();
    let path = agent::directory(&home).join(&owner);
    let caller = db
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "synthetic-owner",
            None,
            path.to_str(),
            Some(&crate::workspace::path_identity(path.to_str().unwrap())),
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    {
        let target = owner.clone();
        let key = "sibling";
        let assignment = String::from("请核对本次交付");
        let command = ControlCommand::Start(StartSession {
            project_id: None,
            cwd: Some(path.to_string_lossy().into_owned()),
            target: Default::default(),
            verified_sender: None,
            runtime: None,
            tool: "codex".into(),
            message: assignment.clone(),
        });
        dispatch_verified(&home, &db, &caller, command, Some(key), |command| {
            let ControlCommand::Start(start) = command else {
                panic!("expected a new session")
            };
            let cwd = Path::new(start.cwd.as_deref().unwrap());
            assert_eq!(cwd, agent::directory(&home).join(&target));
            let prompt = start.message;
            assert_eq!(prompt, assignment);
            let scope = LaunchScope::resolve(&db, &home, cwd, None, false).unwrap();
            assert_eq!(scope.agent.unwrap().to_string(), target);
            assert!(crate::terminal::directory_confirmation::approved(
                &db,
                &host,
                AgentTool::Codex,
                &scope.cwd
            )
            .unwrap());
            let state = native_launch(&db, &home, &host, &scope, AgentTool::Codex, None).unwrap();
            let install = AgentToolInstallation {
                agent: AgentTool::Codex,
                executable_path: std::env::var("NE_TEST_CODEX").unwrap(),
                version: None,
            };
            let opts = ExecOptions {
                initial_message: Some(prompt.clone()),
                ..Default::default()
            };
            let cmd = adapter_for(AgentTool::Codex)
                .build_new_command(&install, &opts, Some(cwd))
                .unwrap();
            check_codex_prompt(&host, &scope, &state, cmd, key, None, &[&prompt]);
            Ok(json!({"binding":"pending","session_id":null}))
        })
        .unwrap();
    }
}

fn check_codex_prompt(
    host: &crate::skills::Roots,
    scope: &LaunchScope,
    state: &NativeState,
    cmd: AgentToolCommand,
    case: &str,
    mut queue: Option<&mut dyn FnMut() -> bool>,
    expected: &[&str],
) {
    let prompt = *expected.last().unwrap();
    let expect_event = case.starts_with("external-")
        || matches!(case, "schedule" | "mail" | "work" | "resumed-work");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let config=format!("model='offline-local'\nmodel_provider='offline_fixture'\n[model_providers.offline_fixture]\nname='Offline test'\nbase_url='http://127.0.0.1:{port}/v1'\nwire_api='responses'\n");
    // Simulate an external install with a pending update. The launch must
    // reach the provider without a keystroke or editing the host preference.
    let config = format!("check_for_update_on_startup=true\n{config}");
    let config = if case.starts_with("external-") {
        format!(
            "{config}\n[projects.{}]\ntrust_level='trusted'\n",
            serde_json::to_string(scope.cwd.parent().unwrap()).unwrap()
        )
    } else {
        format!("{config}\n[tui]\nresume_cwd='current'\n")
    };
    fs::write(host.codex.join("config.toml"), &config).unwrap();
    let version = serde_json::json!({
        "latest_version": "99.0.0",
        "last_checked_at": chrono::Utc::now(),
        "dismissed_version": null,
    });
    fs::write(host.codex.join("version.json"), version.to_string()).unwrap();
    let pty = crate::terminal::spawn::PtyPair::open().unwrap();
    let launch = crate::terminal::identity::prepare_at(
        &cmd,
        AgentTool::Codex,
        &crate::storage::new_id(),
        None,
        Path::new("/usr/bin/true"),
    )
    .unwrap()
    .unwrap();
    let mut server = None;
    let mut command = if case.starts_with("external-") {
        // An independently started CLI owns this thread. Use a disposable
        // home and no host credentials. No NoEnding hooks or PTY delivery.
        let path = std::env::var_os("PATH").unwrap();
        let control = host
            .codex
            .join("app-server-control/app-server-control.sock");
        fs::create_dir_all(control.parent().unwrap()).unwrap();
        let url = format!("unix://{}", control.display());
        use std::os::unix::process::CommandExt;
        let mut child = Command::new(&cmd.program)
            .process_group(0)
            .env_clear()
            .current_dir(&scope.cwd)
            .env("HOME", &host.home)
            .env("CODEX_HOME", &host.codex)
            .env("PATH", &path)
            .env("NO_PROXY", "127.0.0.1,localhost")
            .args(["app-server", "--listen", &url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        while !control.exists() && Instant::now() < deadline && child.try_wait().unwrap().is_none()
        {
            thread::sleep(Duration::from_millis(20));
        }
        server = Some(child);
        let mut command = CommandBuilder::new(&cmd.program);
        command.env_clear();
        command.cwd(&scope.cwd);
        command.env("HOME", &host.home);
        command.env("PATH", path);
        command.env("CODEX_HOME", &host.codex);
        command.args([
            "--remote",
            &url,
            "-c",
            "check_for_update_on_startup=false",
            "resume",
            cmd.args.last().unwrap(),
        ]);
        command
    } else {
        Prepared::for_cli(&launch.command, scope, state, true)
            .unwrap()
            .command
    };
    assert_eq!(command.get_env("CODEX_HOME"), Some(host.codex.as_os_str()));
    for name in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ] {
        command.env_remove(name);
    }
    command.env("NO_PROXY", "127.0.0.1,localhost");
    command.env("TERM", "xterm-256color");
    let mut reader = pty.take_reader().unwrap();
    let mut writer = pty.take_writer().unwrap();
    let mut child = pty.spawn_command(&command).unwrap();
    let group = ProcessGroup::start(child.process_id()).unwrap();
    let _master = pty.into_master();
    let (tx, rx) = mpsc::channel();
    let output = thread::spawn(move || {
        let mut buf = [0; 8192];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let end = Instant::now() + Duration::from_secs(15);
    let mut screen = Vec::new();
    let mut delivered = false;
    let mut held = false;
    while !delivered && Instant::now() < end {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(40)) {
            // Terminal protocol only. Never send a keystroke or confirm a dialog.
            if chunk.windows(4).any(|q| q == b"\x1b[6n") {
                let _ = writer.write_all(b"\x1b[1;1R");
            }
            screen.extend(chunk);
        }
        if queue.as_mut().is_some_and(|submit| submit()) {
            queue = None;
        }
        if let Ok((mut socket, _)) = listener.accept() {
            socket
                .set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
            let mut data = Vec::new();
            let mut buf = [0; 8192];
            while let Ok(n) = socket.read(&mut buf) {
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..n]);
                if let Some(split) = data.windows(4).position(|s| s == b"\r\n\r\n") {
                    let header = String::from_utf8_lossy(&data[..split]).to_ascii_lowercase();
                    let length = header
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if data.len() >= split + 4 + length {
                        if header.starts_with("post /v1/responses ") {
                            if let Ok(body) = serde_json::from_slice::<Value>(&data[split + 4..]) {
                                let texts: Vec<_> = body["input"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .flat_map(|i| i["content"].as_array().into_iter().flatten())
                                    .filter_map(|c| c["text"].as_str())
                                    .collect();
                                // Check the turns delivered to the model rather than the visible TUI page.
                                let selected: Vec<_> = texts
                                    .iter()
                                    .copied()
                                    .filter(|t| t.ends_with("-page-text") || *t == prompt)
                                    .collect();
                                delivered = if expect_event {
                                    let events: Vec<_> = body["input"]
                                        .as_array()
                                        .unwrap()
                                        .iter()
                                        .filter(|item| item["output"] == prompt)
                                        .collect();
                                    selected == expected[..expected.len() - 1]
                                        && events.len() == 1
                                        && events[0]["type"] == "function_call_output"
                                        && events[0]["namespace"] == "noending"
                                } else {
                                    selected == expected
                                };
                                if !delivered {
                                    eprintln!(
                                        "{case}: selected={selected:?}, input kinds={:?}",
                                        body["input"]
                                            .as_array()
                                            .unwrap()
                                            .iter()
                                            .map(|x| (&x["type"], &x["role"]))
                                            .collect::<Vec<_>>()
                                    );
                                }
                                held = fs::read_dir(host.codex.join("thread-writer-locks"))
                                    .unwrap()
                                    .flatten()
                                    .any(|entry| {
                                        matches!(
                                            fs::File::open(entry.path()).unwrap().try_lock_shared(),
                                            Err(std::fs::TryLockError::WouldBlock)
                                        )
                                    });
                            }
                        }
                        break;
                    }
                }
            }
            let _ = socket.write_all(
                b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            );
        }
    }
    let _ = group.kill_group();
    if let Some(mut server) = server {
        // npm shims can have a live child holding the socket. Reap this
        // private process group before the next case creates its provider.
        if server.try_wait().unwrap().is_none() {
            unsafe {
                libc::killpg(server.id() as i32, libc::SIGKILL);
            }
            let _ = server.wait();
        }
    }
    let _ = child.wait();
    if case.starts_with("external-") {
        crate::terminal::launch::macos::codex_events::cleanup(
            &host
                .codex
                .join("app-server-control/app-server-control.sock"),
        );
    }
    output.join().unwrap();
    if expect_event {
        let mut count = 0;
        for source in fs::read_dir(host.codex.join("sessions/2026/01/02"))
            .unwrap()
            .flatten()
        {
            for line in fs::read_to_string(source.path()).unwrap().lines() {
                let value: Value = serde_json::from_str(line).unwrap();
                let item = &value["payload"];
                assert!(!line.contains("private-schedule-body"));
                assert!(!line.contains("private-work-body"));
                if value["type"] == "response_item" && item["output"] == prompt {
                    assert_eq!(item["type"], "function_call_output");
                    assert_eq!(item["namespace"], "noending");
                    assert_ne!(value["metadata"]["retain_across_windows"], true);
                    count += 1;
                }
                if item["role"] == "user" {
                    assert!(!item["content"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|v| v["text"] == prompt));
                }
                if !delivered && item["type"] == "error" {
                    eprintln!("fixture input error {item}");
                }
            }
        }
        assert_eq!(count, 1, "{case}: expected exactly one non-retained event");
    }
    let stored = fs::read_to_string(host.codex.join("config.toml"))
        .unwrap()
        .parse::<toml_edit::Document>()
        .unwrap();
    assert_eq!(stored["check_for_update_on_startup"].as_bool(), Some(true));
    assert!(
        delivered,
        "{case} did not reach the loopback fixture: {}",
        String::from_utf8_lossy(&screen)
            .chars()
            .rev()
            .take(1600)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>()
    );
    assert!(
        held,
        "{case}: no writer lock visible from the native Codex root"
    );
    eprintln!(
        "Codex {case}: synthetic message reached the loopback provider without keyboard input"
    );
}

#[test]
fn managed_mcp_uses_private_terminal_transport_without_changing_external_config() {
    let rev = crate::external_session::CONNECTOR_PROTOCOL;
    let current = format!("api-v{rev}/ne");
    let stamped = format!("api-v{rev}-{}/ne", "0a".repeat(32));
    for variant in [
        "ne".to_string(),
        "v17/ne".into(),
        current.clone(),
        stamped.clone(),
        format!("api-v{rev}-abc/ne"),
        format!("api-v{rev}-{}/ne", "zz".repeat(32)),
        format!("api-v{}/ne", rev + 1),
        "unmanaged/ne".into(),
    ] {
        let variant = variant.as_str();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.join("ne").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let host = fixture_roots(&root);
        let cli = crate::cli::executable().unwrap();
        let cmd = home.data_dir.join("desktop-connector").join(variant);
        let original = format!("[mcp_servers.noending]\nenabled=false\ncommand='{}'\nargs=['mcp','serve','--home','{}']\n[mcp_servers.noending.env]\nNOENDING_EXTERNAL_HOST='codex'\n",cmd.display(),home.root_str());
        let src = host.codex.join("config.toml");
        fs::write(&src, &original).unwrap();
        let state = state_under(&root, AgentTool::Codex);
        workspace_trust::stage_for_home(
            Some(&home),
            AgentTool::Codex,
            &host,
            &root,
            &state.user_home,
            &state.tool_home,
        )
        .unwrap();
        let text = fs::read_to_string(state.tool_home.join("config.toml")).unwrap();
        let config = text.parse::<toml_edit::Document>().unwrap();
        let entry = &config["mcp_servers"]["noending"];
        let managed = [current.as_str(), stamped.as_str()].contains(&variant);
        let flags = workspace_trust::codex_flags(Some(&home), &host, &root).unwrap();
        assert_eq!(
            flags
                .iter()
                .any(|flag| flag.starts_with("mcp_servers.noending.env_vars=")),
            managed
        );
        assert!(!flags.join(" ").contains("NOENDING_EXTERNAL_HOST"));
        let expected = if managed { &cli } else { &cmd };
        assert_eq!(entry["command"].as_str(), expected.to_str());
        assert_eq!(entry["enabled"].as_bool(), Some(false));
        assert_eq!(entry.get("env_vars").is_some(), managed);
        assert_eq!(entry.get("env").is_none(), managed);
        if managed {
            assert_eq!(entry["env_vars"].as_array().unwrap().len(), 3);
        }
        assert_eq!(fs::read_to_string(&src).unwrap(), original);

        let state = state_under(&root, AgentTool::ClaudeCode);
        let src = host.home.join(".claude.json");
        let claude = json!({"mcpServers":{"keep":{"command":"unrelated"},"noending":{
            "command":cmd,"args":["--home",home.root_str(),"mcp","serve"],
            "env":{"NOENDING_EXTERNAL_HOST":"claude_code"}
        }}});
        fs::write(&src, claude.to_string()).unwrap();
        workspace_trust::stage_for_home(
            Some(&home),
            AgentTool::ClaudeCode,
            &host,
            &root,
            &state.user_home,
            &state.tool_home,
        )
        .unwrap();
        let staged: Value =
            serde_json::from_slice(&fs::read(state.tool_home.join(".claude.json")).unwrap())
                .unwrap();
        assert_eq!(staged["mcpServers"].get("noending").is_none(), managed);
        assert_eq!(staged["mcpServers"]["keep"], claude["mcpServers"]["keep"]);
        assert_eq!(fs::read_to_string(&src).unwrap(), claude.to_string());

        let state = state_under(&root, AgentTool::Antigravity);
        let rel = ".gemini/config/mcp_config.json";
        let src = host.home.join(rel);
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        let agy = json!({"mcpServers":{"keep":{"command":"unrelated"},"noending":{
            "command":cmd,"args":["--home",home.root_str(),"mcp","serve"],"env":{"NOENDING_EXTERNAL_HOST":"antigravity"}
        }}});
        fs::write(&src, agy.to_string()).unwrap();
        link_tool_resources(
            AgentTool::Antigravity,
            &host,
            &state.user_home,
            &state.tool_home,
        )
        .unwrap();
        workspace_trust::agy_mcp(&home, &state.user_home, &host).unwrap();
        let private = state.user_home.join(rel);
        assert_eq!(private.is_symlink(), !managed);
        let staged: Value = serde_json::from_slice(&fs::read(&private).unwrap()).unwrap();
        let servers = &staged["mcpServers"];
        assert_eq!(servers["noending"]["command"], json!(expected));
        assert_eq!(servers["noending"]["env"] == json!({}), managed);
        assert_eq!(servers["keep"], agy["mcpServers"]["keep"]);
        assert_eq!(fs::read_to_string(&src).unwrap(), agy.to_string());
    }
}

#[test]
fn native_store_checks_the_selected_head_and_preserves_private_history() {
    use crate::terminal::identity::NativeIdentityEvent;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let home = NoEndingHome::new(root.join("noending").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let cwd = root.join("project");
    fs::create_dir(&cwd).unwrap();
    let scope = LaunchScope {
        project: "main".into(),
        agent: None,
        cwd: cwd.clone(),
        cwd_identity: (0, 0),
    };
    let agent = AgentTool::Codex;
    let id = crate::storage::new_id();
    let relative = format!("sessions/2026/12/12/rollout-2026-12-12T00-00-00-{id}.jsonl");
    let stage = stage_at(
        home.root
            .join("terminal-state")
            .join(crate::storage::new_id()),
        agent,
    );
    let old = stage.tool_home.join(&relative);
    let original = host.codex.join(&relative);
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    let body = format!(
        "{}\n",
        json!({"type":"session_meta","payload":{"id":id,"cwd":cwd}})
    );
    fs::write(&old, &body).unwrap();
    let mut event = NativeIdentityEvent {
        runtime: None,
        native_id: id.clone(),
        cwd: cwd.to_str().map(str::to_owned),
        source_path: old.to_str().map(str::to_owned),
        source: Some("resume".into()),
        activity: None,
        input: None,
    };
    let mut legacy = LaunchIdentity::new(&stage, &scope, None);
    assert!(legacy.admit(&db, agent, Some(&id), &event).unwrap());
    let key = db
        .upsert_logical_session(
            agent,
            &id,
            None,
            None,
            cwd.to_str(),
            None,
            None,
            None,
            None,
            "fixture",
            old.to_str().unwrap(),
            &json!({}),
        )
        .unwrap()
        .0;
    let mut session = db.get_session(&key).unwrap().unwrap();
    session.project_id = Some(scope.project.clone());
    let select =
        || native::Store::select(&db, &home, &host, agent, Some(&session), &cwd, &host.codex);
    let store = select().unwrap().unwrap();
    assert_eq!(store.selected(), Some(original.as_path()));
    // Before a first input, a verified alias can surface settings but an
    // unrelated thread or a replacement at the same path must not.
    let selected = fs::File::open(&old).unwrap();
    assert!(store.matches_resume_file(&id, &old, &selected));
    assert!(!store.matches_resume_file("other", &old, &selected));
    assert!(crate::terminal::native_history::same_transcript(
        &old, &original
    ));
    assert!(select().is_ok());
    let fresh = native_launch(&db, &home, &host, &scope, agent, None).unwrap();
    let mut identity = LaunchIdentity::new(&fresh, &scope, None);
    event.source_path = original.to_str().map(str::to_owned);
    assert!(!identity.admit(&db, agent, None, &event).unwrap());
    fs::remove_file(&original).unwrap();
    fs::write(&original, format!("{body}{{}}\n")).unwrap();
    assert!(!store.matches_resume_file(&id, &original, &fs::File::open(&original).unwrap()));
    assert!(store
        .source(agent, &stage.tool_home, &id, &original, &cwd, true)
        .is_none());
    assert!(select().is_err());
    assert_eq!(fs::read_to_string(&old).unwrap(), body);
    assert_eq!(
        fs::read_to_string(&original).unwrap(),
        format!("{body}{{}}\n")
    );
    let next = crate::storage::new_id();
    let next_path = host.codex.join(relative.replace(&id, &next));
    fs::write(
        &next_path,
        format!(
            "{}\n",
            json!({"type":"session_meta","payload":{"id":next,"cwd":cwd}})
        ),
    )
    .unwrap();
    event.native_id = next;
    event.source_path = next_path.to_str().map(str::to_owned);
    assert!(identity.admit(&db, agent, None, &event).unwrap());
    assert_eq!(identity.source(), Some(next_path.as_path()));
}

#[test]
fn native_launch_removes_only_temporary_configuration() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let home = NoEndingHome::new(root.join("noending").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let scope = LaunchScope {
        project: "main".into(),
        agent: None,
        cwd: root.clone(),
        cwd_identity: (0, 0),
    };
    for (agent, dir, config) in [
        (AgentTool::Codex, host.codex.clone(), "config.toml"),
        (AgentTool::ClaudeCode, host.claude.clone(), "settings.json"),
        (
            AgentTool::Antigravity,
            host.home.join(".gemini/antigravity-cli"),
            "settings.json",
        ),
        (AgentTool::Pi, host.pi.join("sessions"), "settings.json"),
    ] {
        fs::create_dir_all(&dir).unwrap();
        let settings = dir.join(config);
        let contents = if agent == AgentTool::Codex {
            "# preserved"
        } else {
            "{}"
        };
        fs::write(&settings, contents).unwrap();
        let state = native_launch(&db, &home, &host, &scope, agent, None).unwrap();
        assert_eq!(state.store.as_ref().unwrap().root, dir);
        let stage = state.base.clone();
        if agent == AgentTool::ClaudeCode {
            assert_eq!(
                state.tool_home.join("projects").canonicalize().unwrap(),
                dir.join("projects")
            );
        }
        if agent == AgentTool::Antigravity {
            assert_eq!(state.tool_home.canonicalize().unwrap(), dir);
        }
        assert!(stage.starts_with(home.runtime_dir.join("terminals")));
        assert!(!home.root.join("terminal-state").exists());
        drop(state);
        assert!(!stage.exists());
        assert_eq!(fs::read_to_string(&settings).unwrap(), contents);
    }
}

#[test]
fn embedded_login_survives_relaunch_without_sharing_launch_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let home = NoEndingHome::new(root.join("noending").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let scope = LaunchScope {
        project: "main".into(),
        agent: None,
        cwd: root.clone(),
        cwd_identity: (0, 0),
    };
    let launch = |agent| native_launch(&db, &home, &host, &scope, agent, None);
    let native = host.pi.join("auth.json");
    let pi = launch(AgentTool::Pi).unwrap();
    let other = launch(AgentTool::Pi).unwrap();
    let alias = pi.tool_home.join("auth.json");
    assert!(!native.exists());
    fs::write(&alias, b"first").unwrap();
    let second = other.tool_home.join("auth.json");
    assert_eq!(second.canonicalize().unwrap(), native);
    fs::write(&second, b"refresh").unwrap();
    assert_eq!(fs::read(&alias).unwrap(), b"refresh");
    let rotated = host.pi.join("replacement");
    fs::write(&rotated, b"rotated").unwrap();
    fs::rename(rotated, &native).unwrap();
    assert_eq!(fs::read(&alias).unwrap(), b"rotated");
    assert_eq!(fs::read(second).unwrap(), b"rotated");
    drop((pi, other));
    let next = launch(AgentTool::Pi).unwrap();
    assert_eq!(
        fs::read(next.tool_home.join("auth.json")).unwrap(),
        b"rotated"
    );
    assert!(!next.tool_home.join("settings.json").is_symlink());
    drop(next);
    fs::remove_file(&native).unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere"), &native).unwrap();
    assert!(launch(AgentTool::Pi).is_err());

    fs::remove_file(&native).unwrap();
    let redirected = root.join("relocated");
    fs::rename(&host.pi, &redirected).unwrap();
    std::os::unix::fs::symlink(&redirected, &host.pi).unwrap();
    assert!(launch(AgentTool::Pi).is_err());
    fs::remove_file(&host.pi).unwrap();
    fs::rename(redirected, &host.pi).unwrap();

    let keychains = host.home.join("Library/Keychains");
    fs::create_dir_all(&keychains).unwrap();
    fs::write(keychains.join("fixture"), b"unchanged").unwrap();
    let default_project = ".gemini/config/projects/default-cli-project.json";
    let src = host.home.join(default_project);
    fs::create_dir_all(src.parent().unwrap()).unwrap();
    fs::write(&src, json!({"id":"default-cli-project", "name":"CLI Project", "projectResources":{}, "permissionGrants":["never copy"]}).to_string()).unwrap();
    for _ in 0..2 {
        let agy = launch(AgentTool::Antigravity).unwrap();
        assert_eq!(
            agy.user_home
                .join("Library/Keychains")
                .canonicalize()
                .unwrap(),
            keychains
        );
        let config: Value =
            serde_json::from_slice(&fs::read(agy.user_home.join(default_project)).unwrap())
                .unwrap();
        assert_eq!(
            config,
            json!({"id":"default-cli-project","name":"CLI Project","projectResources":{}})
        );
        assert!(!agy.user_home.join("Library").is_symlink());
        assert!(!agy.user_home.join(".gemini/config").is_symlink());
        drop(agy);
        assert_eq!(fs::read(keychains.join("fixture")).unwrap(), b"unchanged");
    }
    fs::rename(&keychains, root.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere"), &keychains).unwrap();
    assert!(launch(AgentTool::Antigravity).is_err());
}

#[test]
fn embedded_launch_reuses_global_guides_without_copying_or_seeding_them() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let roots = fixture_roots(&root);
    for (tool, dir, file) in [
        (AgentTool::Pi, ".pi/agent", "AGENTS.md"),
        (AgentTool::ClaudeCode, ".claude", "CLAUDE.md"),
        (AgentTool::Codex, ".codex", "AGENTS.override.md"),
        (AgentTool::Antigravity, ".gemini", "config/GEMINI.md"),
    ] {
        let source = roots.home.join(dir).join(file);
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, "existing").unwrap();
        let stage = tempfile::tempdir().unwrap();
        let tool_home = stage.path().join(dir);
        fs::create_dir_all(&tool_home).unwrap();
        link_tool_resources(tool, &roots, stage.path(), &tool_home).unwrap();
        let linked = tool_home.join(file);
        assert_eq!(linked.canonicalize().unwrap(), source);
        assert_eq!(fs::read_to_string(&linked).unwrap(), "existing");
        if file != "AGENTS.md" {
            assert!(!tool_home.join("AGENTS.md").exists());
        }
        drop(stage);
        assert_eq!(fs::read_to_string(source).unwrap(), "existing");
    }
}

#[test]
fn first_input_binds_verified_source_without_waiting_for_history() {
    use crate::storage::{new_id, workspace::insert_workspace_path_conn};
    use crate::terminal::{
        identity::{NativeIdentityEvent, NativeInput},
        tests::identity_terminal,
        TerminalRegistry,
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let host = fixture_roots(&root);
    let home = NoEndingHome::new(root.join("noending").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let cwd = root.join("project");
    fs::create_dir(&cwd).unwrap();
    let directory = cwd.to_str().unwrap();
    db.upsert_project(&crate::domain::Project {
        id: "main".into(),
        name: "fixture".into(),
        git_id: None,
        name_customized: false,
        visibility: "normal".into(),
        created_at: "now".into(),
        updated_at: "now".into(),
    })
    .unwrap();
    insert_workspace_path_conn(&db.write(), directory, "main").unwrap();
    let scope = LaunchScope::resolve(&db, &home, &cwd, None, true).unwrap();
    let registry = TerminalRegistry::new(None);
    for tool in [AgentTool::Codex, AgentTool::Pi, AgentTool::ClaudeCode] {
        let native = new_id();
        let key = new_id();
        let assigned = (tool != AgentTool::Codex).then_some(native.as_str());
        let terminal = identity_terminal(&registry, tool, assigned, None);
        let state = native_launch(&db, &home, &host, &scope, tool, None).unwrap();
        let (file, header) = match tool {
            AgentTool::Codex => (
                host.codex.join(format!(
                    "sessions/2026/12/12/rollout-2026-12-12T00-00-00-{native}.jsonl"
                )),
                json!({"type":"session_meta","payload":{"id":native,"cwd":cwd}}),
            ),
            AgentTool::Pi => (
                host.pi
                    .join(format!("sessions/fixture/start_{native}.jsonl")),
                json!({"type":"session","id":native,"cwd":cwd,"version":3}),
            ),
            _ => (
                host.claude
                    .join(format!("projects/-project/{native}.jsonl")),
                json!({"type":"user","sessionId":native,"cwd":cwd}),
            ),
        };
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let write_header = || fs::write(&file, format!("{header}\n")).unwrap();
        if tool != AgentTool::Pi {
            write_header();
        }
        let access = {
            let records = registry.records.lock().unwrap();
            let mut r = records[&terminal].lock().unwrap();
            r.summary.cwd = Some(directory.into());
            r.pending_session = Some(crate::terminal::PendingSession {
                id: key.clone(),
                random_title: tool == AgentTool::Codex,
            });
            r.launch_identity = Some(LaunchIdentity::new(&state, &scope, None));
            r.session_access.clone()
        };
        let mut event = NativeIdentityEvent {
            runtime: None,
            native_id: native.clone(),
            cwd: Some(directory.into()),
            source_path: file.to_str().map(str::to_owned),
            source: Some("startup".into()),
            activity: None,
            input: None,
        };
        registry
            .report_native_identity(&db, &terminal, &event)
            .expect("startup");
        assert!(registry
            .verify_session_access(&terminal, &access)
            .unwrap()
            .session_id
            .is_none());
        assert!(db
            .find_session_by_root_native_id(tool, &native)
            .unwrap()
            .is_none());
        event.input = Some(NativeInput { id: Some(new_id()) });
        let request = registry.native_ingest_request(&db, &terminal, &event);
        assert!(matches!(
            request,
            Some(crate::commands::ingestion::IngestScope::ReconcileNative { .. })
        ));
        if tool == AgentTool::Pi {
            assert!(db.get_session(&key).unwrap().is_none());
            write_header();
            registry.bind_pending(&db, Some(&terminal));
        }
        assert_eq!(
            registry
                .verify_session_access(&terminal, &access)
                .unwrap()
                .session_id
                .as_ref(),
            Some(&key),
            "{tool:?}"
        );
        let row = db.get_session(&key).unwrap().unwrap();
        assert_eq!(row.source_byte_offset, 0);
        assert_eq!(row.source_path, file.to_str().unwrap());
        assert!(row.title.is_none());
        let (id, created) = db
            .upsert_logical_session(
                tool,
                &native,
                None,
                Some("first prompt"),
                Some(directory),
                row.workspace_path_id.as_deref(),
                None,
                None,
                None,
                &row.source_kind,
                &row.source_path,
                &json!({}),
            )
            .unwrap();
        assert!(!created);
        assert_eq!(id, key);
        assert_eq!(
            db.get_session(&id).unwrap().unwrap().title.as_deref(),
            Some("first prompt")
        );
        registry.close(&terminal).unwrap();
    }
}
