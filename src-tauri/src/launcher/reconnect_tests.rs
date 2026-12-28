//! Reconnection exercises a headless PTY registry inside the unit-test build.
//! Production embedded terminals require the desktop policy and broker.
use super::{LaunchWorkspace, SessionLauncher};
use crate::{
    adapters::AgentToolCommand,
    domain::AgentTool,
    error::Result,
    platform::{exec_resolver::AgentToolInstallation, launcher::LaunchOutcome},
    storage::Db,
};

fn fixture_session() -> (tempfile::TempDir, Db, String) {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().canonicalize().unwrap();
    let db = Db::open(&cwd.join("fixture.db")).unwrap();
    let source = cwd.join("session.jsonl");
    std::fs::write(&source, "").unwrap();
    db.save_installation(&AgentToolInstallation {
        agent: AgentTool::Codex,
        executable_path: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        version: None,
    })
    .unwrap();
    let id = db
        .upsert_logical_session(
            AgentTool::Codex,
            "reconnect-fixture",
            None,
            None,
            cwd.to_str(),
            None,
            None,
            None,
            None,
            "test_root",
            source.to_str().unwrap(),
            &serde_json::json!({}),
        )
        .unwrap()
        .0;
    (temp, db, id)
}

fn idle_terminal_command() -> AgentToolCommand {
    let (program, args) = if cfg!(windows) {
        ("Start-Sleep", vec!["30".into()])
    } else {
        ("/bin/sh", vec!["-c".into(), "exec sleep 30".into()])
    };
    AgentToolCommand {
        program: program.into(),
        args,
        cwd: None,
    }
}

fn reconnect_fixture(
    registry: &crate::terminal::TerminalRegistry,
    db: &Db,
    sid: &str,
) -> crate::terminal::TerminalSummary {
    let session = db.get_session(sid).unwrap().unwrap();
    let result = crate::terminal::spawn_embedded(
        &idle_terminal_command(),
        &crate::terminal::EmbeddedTarget {
            user_initiated: false,
            require_cwd: false,
            registry,
            session_id: Some(sid),
            launch_agent_id: None,
            root_native_session_id: Some(&session.root_native_session_id),
            agent: AgentTool::Codex,
        },
    )
    .unwrap();
    registry.attach(&result.terminal_id).unwrap().summary
}

fn controlled_reconnect_spawn(
    _cmd: &AgentToolCommand,
    target: &crate::terminal::EmbeddedTarget,
) -> Result<LaunchOutcome> {
    assert!(target
        .registry
        .reserve_resume(target.session_id.unwrap())
        .is_err());
    crate::terminal::spawn_embedded(&idle_terminal_command(), target)
}

#[test]
fn reconnect_replaces_the_old_terminal_after_a_successful_spawn() {
    let (_temp, db, sid) = fixture_session();
    let launcher = SessionLauncher;
    let workspace = LaunchWorkspace::default();
    let registry = crate::terminal::TerminalRegistry::new(None);
    let expected = reconnect_fixture(&registry, &db, &sid);
    let choice = crate::agent_runtime::AgentRuntimeOverrides {
        model: Some("one-time-model".into()),
        ..Default::default()
    };
    let prepared = launcher
        .prepare_resume_with_runtime(&db, &sid, &workspace, Some(&choice))
        .unwrap();
    let result = launcher
        .launch_prepared_with_in(
            &db,
            &prepared,
            &workspace,
            |_| unreachable!("expected embedded launch"),
            Some(&crate::launcher::EmbeddedSpawn {
                user_initiated: true,
                registry: &registry,
                reconnect: Some(crate::launcher::Reconnect {
                    expected: &expected,
                    idle: None,
                }),
                spawn: &|cmd, target| {
                    assert!(cmd.args.iter().any(|arg| arg == "one-time-model"));
                    controlled_reconnect_spawn(cmd, target)
                },
            }),
        )
        .unwrap();
    let new_id = result.terminal_id.as_deref().unwrap();
    assert_ne!(new_id, expected.terminal_id);
    assert_eq!(
        registry.launch_runtime(new_id).as_deref(),
        Some("codex::one-time-model")
    );
    assert_eq!(
        crate::agent_runtime::store::last_launch(&db, &sid, "reconnect-fixture", AgentTool::Codex)
            .unwrap()
            .as_deref(),
        Some("codex::one-time-model")
    );
    assert!(launcher
        .prepare_resume_in(&db, &sid, &workspace)
        .unwrap()
        .runtime
        .is_default());
    assert!(registry.attach(&expected.terminal_id).is_err());
    let current = registry.for_session(&sid).unwrap();
    assert_eq!(current.terminal_id, new_id);
    assert!(current.live);
    assert_eq!(registry.list().len(), 1);
    registry.kill_all();
}

#[test]
fn reconnect_failure_keeps_the_stopped_terminal_and_releases_the_reservation() {
    let (_temp, db, sid) = fixture_session();
    let launcher = SessionLauncher;
    let workspace = LaunchWorkspace::default();
    let registry = crate::terminal::TerminalRegistry::new(None);
    let expected = reconnect_fixture(&registry, &db, &sid);
    let prepared = launcher.prepare_resume_in(&db, &sid, &workspace).unwrap();
    let result = launcher.launch_prepared_with_in(
        &db,
        &prepared,
        &workspace,
        |_| unreachable!("expected embedded launch"),
        Some(&crate::launcher::EmbeddedSpawn {
            user_initiated: true,
            registry: &registry,
            reconnect: Some(crate::launcher::Reconnect {
                expected: &expected,
                idle: None,
            }),
            spawn: &|_, target| {
                assert!(target
                    .registry
                    .reserve_resume(target.session_id.unwrap())
                    .is_err());
                assert!(target.registry.list().iter().all(|terminal| !terminal.live));
                Err(crate::error::other("test spawn failed"))
            },
        }),
    );
    assert!(result.is_err());
    assert!(!registry.attach(&expected.terminal_id).unwrap().summary.live);
    assert!(registry.reserve_resume(&sid).is_ok());
    assert!(registry.reserve_reconnect(&expected, &sid, None).is_ok());
}

#[test]
fn reconnect_validates_archive_state_before_stopping_the_terminal() {
    let (_temp, db, sid) = fixture_session();
    let launcher = SessionLauncher;
    let workspace = LaunchWorkspace::default();
    let registry = crate::terminal::TerminalRegistry::new(None);
    let expected = reconnect_fixture(&registry, &db, &sid);
    let prepared = launcher.prepare_resume_in(&db, &sid, &workspace).unwrap();
    db.write()
        .execute("UPDATE sessions SET archived_at='now' WHERE id=?1", [&sid])
        .unwrap();
    let result = launcher.launch_prepared_with_in(
        &db,
        &prepared,
        &workspace,
        |_| unreachable!("expected embedded launch"),
        Some(&crate::launcher::EmbeddedSpawn {
            user_initiated: true,
            registry: &registry,
            reconnect: Some(crate::launcher::Reconnect {
                expected: &expected,
                idle: None,
            }),
            spawn: &|_, _| unreachable!("archived sessions cannot reconnect"),
        }),
    );
    assert!(result.is_err());
    assert!(registry.attach(&expected.terminal_id).unwrap().summary.live);
    registry.kill_all();
}
