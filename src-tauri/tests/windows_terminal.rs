#![cfg(windows)]
mod support;

use noending_lib::{
    adapters::AgentToolCommand,
    storage::Db,
    terminal::{EmbeddedTarget, HomeFence, TerminalRegistry},
    workspace::home::NoEndingHome,
};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires Node.js selected by NOENDING_TEST_NODE and an interactive Windows station"]
fn conpty_worker_enforces_live_home_boundary_and_session_rpc() {
    let temp = tempfile::tempdir().unwrap();
    let home = NoEndingHome::new(temp.path().join("home").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let cwd = temp.path().join("test project");
    fs::create_dir(&cwd).unwrap();
    let workspace = support::register_directory(&db, &home, &cwd);
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id) VALUES('chief','codex','chief','jsonl','chief',?1)",[workspace.id]).unwrap();
    db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('target','codex','target-native','jsonl','/target')").unwrap();
    use base64::Engine;
    use noending_lib::{
        domain::AgentTool,
        session_control::{ControlCommand, DesktopHost},
    };
    use std::sync::Arc;
    let registry = Arc::new(TerminalRegistry::new(None));
    struct Cleanup(Arc<TerminalRegistry>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            self.0.kill_all();
        }
    }
    let _cleanup = Cleanup(registry.clone());
    let verifier = registry.clone();
    let host=DesktopHost::start(&home,move |request,terminal|{
        if let (ControlCommand::VerifyAgentSession{access}|ControlCommand::VerifyTerminalIdentity{access},Some(id))=(request,terminal){
            let verified=verifier.verify_session_access(&id,&access)?;
            return Ok(serde_json::json!({"session_id":verified.session_id,"identity_revision":verified.identity_revision,"agent_id":null}));
        }
        Err(noending_lib::cli::CliError{code:"session_access_denied".into(),message:"invalid terminal".into(),details:None})
    }).unwrap();
    fs::write(
        cwd.join("check.cjs"),
        include_str!("support/terminal_worker.cjs"),
    )
    .unwrap();
    let credential = home.data_dir.join("codex-windows-desktop-mailbox.json");
    fs::write(&credential, "old").unwrap();
    let fence = HomeFence::new(&temp).unwrap();
    assert!(HomeFence::new(&temp).is_err());
    let program = std::env::var("NOENDING_TEST_NODE").unwrap();
    assert!(Path::new(&program).is_absolute());
    let worker = Path::new(env!("CARGO_BIN_EXE_ne"));
    let cmd = AgentToolCommand {
        program,
        args: vec![
            "check.cjs".into(),
            "终端".into(),
            worker.to_str().unwrap().into(),
        ],
        cwd: Some(cwd.clone()),
    };
    let target = EmbeddedTarget {
        registry: &registry,
        agent: AgentTool::Codex,
        session_id: Some("chief"),
        root_native_session_id: Some("chief"),
        require_cwd: true,
        launch_agent_id: None,
        user_initiated: true,
    };
    let wrong = EmbeddedTarget {
        root_native_session_id: Some("another-native-id"),
        ..target
    };
    assert!(fence.launch(&cmd, worker, &host, &wrong).is_err());
    assert!(registry.list().is_empty());
    let id = fence
        .launch(&cmd, worker, &host, &target)
        .unwrap()
        .terminal_id
        .unwrap();
    let mut owner = Some(fence);
    let start = Instant::now();
    let mut answered = false;
    let mut ready = false;
    let archive = home.root.join("agents").join("after-start");
    loop {
        let snapshot = registry.attach(&id).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(snapshot.scrollback)
            .unwrap();
        let log = String::from_utf8_lossy(&bytes);
        if !snapshot.summary.live {
            assert!(
                snapshot.summary.exit_code == Some(0) && ready && cwd.join("done").is_file(),
                "{log}"
            );
            break;
        }
        if !answered && log.contains("\x1b[6n") {
            registry.write(&id, "\x1b[1;1R").unwrap();
            answered = true;
        }
        if !ready && log.contains("WORKER_READY") {
            ready = true;
            drop(owner.take());
            fs::create_dir_all(&archive).unwrap();
            fs::write(archive.join("private"), "archive").unwrap();
            let staged = credential.with_extension("tmp");
            fs::write(&staged, "updated").unwrap();
            fs::rename(&staged, &credential).unwrap();
            registry.resize(&id, 103, 31).unwrap();
            registry.write(&id, "p").unwrap();
        }
        assert!(
            start.elapsed() < Duration::from_secs(35),
            "timed out: {log}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(fs::read(&credential).unwrap(), b"updated");
    assert_eq!(fs::read(archive.join("private")).unwrap(), b"archive");
    assert_eq!(db.mailbox_unread("target").unwrap(), 1);
    assert!(!registry.has_live("chief"));
    assert!(owner.is_none());
    let recovered = HomeFence::new(&temp).unwrap();
    drop(recovered);
}
