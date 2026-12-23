#![cfg(windows)]
mod support;

use base64::Engine;
use noending_lib::{
    adapters::AgentToolCommand,
    domain::AgentTool,
    session_control::{ControlCommand, DesktopHost},
    storage::Db,
    terminal::{EmbeddedTarget, HomeFence, TerminalRegistry},
    workspace::home::NoEndingHome,
};
use std::{
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

// Use a long, ordinary drive path for both the child and the Home fence.
// TEMP can be the 8.3 alias of the profile on Windows CI.
fn physical_tempdir() -> tempfile::TempDir {
    let parent = std::env::temp_dir().canonicalize().unwrap();
    let path = noending_lib::workspace::normalize_path(parent.to_str().unwrap()).unwrap();
    tempfile::tempdir_in(path).unwrap()
}

// These probes write interactive bytes, just as a user would after taking
// over a newly started terminal. Leave unattended mail probes managed.
fn take_over(registry: &TerminalRegistry, db: &Db, id: &str) {
    let initial = registry.notification_state(id).unwrap();
    assert!(initial.managed);
    registry
        .set_managed(db, id, initial.identity_revision, false)
        .unwrap();
}

struct Cleanup(Arc<TerminalRegistry>);
impl Drop for Cleanup {
    fn drop(&mut self) {
        self.0.kill_all();
    }
}

fn desktop(home: &NoEndingHome, db: &Arc<Db>) -> (Arc<TerminalRegistry>, Cleanup, DesktopHost) {
    let registry = Arc::new(TerminalRegistry::new(None));
    let _cleanup = Cleanup(registry.clone());
    let verifier = registry.clone();
    let backend = db.clone();
    let host = DesktopHost::start(home, move |request, terminal| {
        if let ControlCommand::VerifyTerminalIdentity { access } = request {
            return noending_lib::session_control::verify_terminal_identity(
                &verifier,
                &backend,
                terminal.as_deref(),
                &access,
            );
        }
        Err(noending_lib::cli::CliError {
            code: "session_access_denied".into(),
            message: "invalid terminal".into(),
            details: None,
        })
    })
    .unwrap();

    (registry, _cleanup, host)
}

#[test]
fn conpty_denies_both_retired_homes_after_two_relocations() {
    let temp = physical_tempdir();
    let create = |name| NoEndingHome::new(temp.path().join(name).to_str().unwrap(), None).unwrap();
    let old = create("原 Home");
    let intermediate = create("中转 Home");
    let new = create("home");
    old.ensure_dirs().unwrap();
    let cwd = temp.path().join("普通项目");
    fs::create_dir(&cwd).unwrap();
    let db = Db::open(&old.db_path).unwrap();
    let workspace = support::register_directory(&db, &old, &cwd);
    db.write().execute(
        "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
         VALUES('chief','codex','chief','jsonl','chief',?1)", [workspace.id]
    ).unwrap();
    drop(db);
    // Recreate the durable records left by two moves in an older release.
    for home in [&old, &intermediate, &new] {
        home.ensure_dirs().unwrap();
        fs::create_dir_all(home.root.join(".access")).unwrap();
        fs::File::create(home.root.join(".access/lock")).unwrap();
        if home.root != old.root {
            fs::copy(&old.db_path, &home.db_path).unwrap();
        }
    }
    let grants = new.data_dir.join("project-permissions");
    fs::create_dir_all(&grants).unwrap();
    fs::write(
        grants.join("previous-homes.json"),
        serde_json::to_vec(&[&old.root, &intermediate.root]).unwrap(),
    )
    .unwrap();
    let controls = [&old, &intermediate, &new].map(|home| {
        assert!(home.db_path.is_file());
        let file = home.data_dir.join("private");
        fs::write(&file, "control").unwrap();
        file
    });
    // Supply the exact Unicode paths as data. A batch file's "type" and
    // redirection can both fail on a misdecoded path without hitting the ACL.
    fs::write(
        cwd.join("controls.json"),
        serde_json::to_vec(&controls).unwrap(),
    )
    .unwrap();
    let db = Arc::new(Db::open(&new.db_path).unwrap());
    let (registry, _cleanup, host) = desktop(&new, &db);
    let fence = HomeFence::new(&temp).unwrap();
    let target = EmbeddedTarget {
        registry: &registry,
        agent: AgentTool::Codex,
        session_id: Some("chief"),
        root_native_session_id: Some("chief"),
        require_cwd: true,
        launch_agent_id: None,
        user_initiated: true,
    };
    let cmd = AgentToolCommand {
        program: std::env::current_exe().unwrap().to_str().unwrap().into(),
        args: ["--exact", "relocation_probe", "--ignored", "--nocapture"]
            .map(String::from)
            .into(),
        cwd: Some(cwd.clone()),
    };
    let result = fence
        .launch(&cmd, Path::new(env!("CARGO_BIN_EXE_ne")), &host, &target)
        .unwrap();
    let id = result.terminal_id;
    let start = Instant::now();
    loop {
        let snapshot = registry.attach(&id).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(snapshot.scrollback)
            .unwrap();
        let log = String::from_utf8_lossy(&bytes);
        if !snapshot.summary.live {
            assert!(
                snapshot.summary.exit_code == Some(0)
                    && fs::read(cwd.join("verified")).is_ok_and(|bytes| bytes == b"ok"),
                "worker exited {:?}: {log:?}",
                snapshot.summary.exit_code
            );
            break;
        }
        // Exercise the same startup path as a managed terminal without a viewer.
        assert!(
            start.elapsed() < Duration::from_secs(45),
            "worker {:?} did not exit, lease={:?}, marker={}, output={log:?}",
            result.pid,
            worker_lease_error(&new),
            cwd.join("verified").is_file(),
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    for file in controls {
        assert_eq!(fs::read(file).unwrap(), b"control");
    }
}

// On timeout, a sharing violation shows the worker reached boundary
// verification and holds its lease. Never take the owner's write lock.
fn worker_lease_error(home: &NoEndingHome) -> Option<i32> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::File::options()
        .read(true)
        .share_mode(0)
        .open(home.root.join(".terminal-workers"))
        .err()
        .and_then(|err| err.raw_os_error())
}

#[test]
#[ignore = "subprocess fixture run by conpty_denies_both_retired_homes_after_two_relocations"]
fn relocation_probe() {
    use std::{io::Write, path::PathBuf};
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
    let files: [PathBuf; 3] = serde_json::from_slice(&fs::read("controls.json").unwrap()).unwrap();
    for (index, file) in files.iter().enumerate() {
        println!("Checking Home {index}");
        let denied = Some(ERROR_ACCESS_DENIED as i32);
        assert_eq!(fs::read(file).unwrap_err().raw_os_error(), denied);
        let write = fs::OpenOptions::new()
            .append(true)
            .open(file)
            .and_then(|mut file| file.write_all(b"changed"));
        assert_eq!(write.unwrap_err().raw_os_error(), denied);
    }
    fs::write("verified", b"ok").unwrap();
}

/// Exercise the installed CLI's configuration loader without a prompt, login
/// or a model request. A PTY id or successful version probe alone is insufficient.
#[test]
#[ignore = "requires NOENDING_TEST_CODEX pointing to a Windows Codex CLI with features list"]
fn codex_loads_explicit_home_inside_the_restricted_terminal() {
    let output = isolated_codex("features list", Duration::from_secs(20));
    assert!(
        output
            .split_whitespace()
            .any(|word| matches!(word, "true" | "false")),
        "missing feature list: {output}"
    );
}

#[test]
#[ignore = "requires NOENDING_TEST_CODEX with doctor and anonymous HTTPS access to ChatGPT"]
fn codex_can_reach_https_inside_the_restricted_terminal() {
    let output = isolated_codex(
        "doctor --network-only --no-color --ascii",
        Duration::from_secs(60),
    );
    assert!(output.contains("[ok] reachability"), "{output}");
}

fn isolated_codex(subcommand: &str, timeout: Duration) -> String {
    let program = std::path::PathBuf::from(std::env::var_os("NOENDING_TEST_CODEX").unwrap());
    assert!(program.is_absolute() && program.is_file());
    let temp = physical_tempdir();
    let home = NoEndingHome::new(temp.path().join("home").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Arc::new(Db::open(&home.db_path).unwrap());
    let cwd = temp.path().join("test project");
    fs::create_dir(&cwd).unwrap();
    support::register_directory(&db, &home, &cwd);
    let store = temp.path().join(".codex");
    fs::create_dir(&store).unwrap();
    fs::write(
        store.join("config.toml"),
        "cli_auth_credentials_store = \"file\"\ncheck_for_update_on_startup = false\n",
    )
    .unwrap();
    let (registry, _cleanup, host) = desktop(&home, &db);
    let fence = HomeFence::new(&temp).unwrap();
    let target = EmbeddedTarget {
        registry: &registry,
        agent: AgentTool::Codex,
        session_id: None,
        root_native_session_id: None,
        require_cwd: true,
        launch_agent_id: None,
        user_initiated: true,
    };
    // Fail before invoking the CLI if a future launch falls back to the
    // interactive profile. Keep native hook overrides in front of the subcommand.
    fs::write(cwd.join("cli.txt"), program.to_str().unwrap()).unwrap();
    let probe = cwd.join("probe.ps1");
    fs::write(
        &probe,
        r#"$ErrorActionPreference = 'Stop'
$expected = Join-Path (Split-Path $PSScriptRoot) '.codex'
if ($env:CODEX_HOME -ne $expected) { exit 2 }
if (Test-Path -LiteralPath (Join-Path $expected 'auth.json')) { exit 3 }
$cli = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'cli.txt'))
& $cli @args __SUBCOMMAND__
exit $LASTEXITCODE
"#
        .replace("__SUBCOMMAND__", subcommand),
    )
    .unwrap();
    let cmd = AgentToolCommand {
        program: probe.to_str().unwrap().into(),
        args: vec![],
        cwd: Some(cwd),
    };
    let id = fence
        .launch_native(
            &cmd,
            Path::new(env!("CARGO_BIN_EXE_ne")),
            &host,
            &target,
            &registry,
        )
        .unwrap()
        .terminal_id;
    let start = Instant::now();
    loop {
        let snapshot = registry.attach(&id).unwrap();
        if !snapshot.summary.live {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .unwrap();
            let output = String::from_utf8_lossy(&bytes);
            assert_eq!(snapshot.summary.exit_code, Some(0), "{output}");
            return output.into_owned();
        }
        assert!(start.elapsed() < timeout, "Codex did not exit");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "requires Node.js selected by NOENDING_TEST_NODE and an interactive Windows station"]
fn conpty_worker_enforces_live_home_boundary_and_session_rpc() {
    let temp = physical_tempdir();
    let home = NoEndingHome::new(temp.path().join("home").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Arc::new(Db::open(&home.db_path).unwrap());
    let cwd = temp.path().join("test project");
    fs::create_dir(&cwd).unwrap();
    let workspace = support::register_directory(&db, &home, &cwd);
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id) VALUES('chief','codex','chief','jsonl','chief',?1)",[workspace.id]).unwrap();
    db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('target','codex','target-native','jsonl','/target')").unwrap();
    let (registry, _cleanup, host) = desktop(&home, &db);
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
        .terminal_id;
    take_over(&registry, &db, &id);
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
            // A same-volume rename from outside Home preserves the source
            // DACL. Parent-only inheritance must not expose this replacement.
            let staged = temp.path().join("external.tmp");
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

    // Reconnect to the same session with a fresh worker. Verify the actual
    // ConPTY bytes of a managed reminder and revoke while the child is idle.
    registry.close(&id);
    registry.initialize_mailboxes(&db).unwrap();
    let mut listening = cmd.clone();
    listening.args.push("listen".into());
    let id = recovered
        .launch(&listening, worker, &host, &target)
        .unwrap()
        .terminal_id;
    let start = Instant::now();
    let mut sent = false;
    let mut child = None;
    loop {
        let snapshot = registry.attach(&id).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(snapshot.scrollback)
            .unwrap();
        let log = String::from_utf8_lossy(&bytes);
        if !snapshot.summary.live {
            assert!(child.is_some(), "unexpected exit: {log}");
            break;
        }
        if !sent && log.contains("MAIL_READY") {
            assert!(registry.notification_state(&id).unwrap().managed);
            db.mailbox_send("chief", Some("target"), "reply").unwrap();
            registry.check_mailboxes(&db).unwrap();
            registry.check_mailboxes(&db).unwrap();
            sent = true;
        }
        if child.is_none() && log.contains("MAIL_RECEIVED") {
            use std::os::windows::io::{FromRawHandle, OwnedHandle};
            use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
            let pid = fs::read_to_string(cwd.join("listener"))
                .unwrap()
                .parse()
                .unwrap();
            // SAFETY: only wait access to the fixture's child, adopted once.
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            assert!(!handle.is_null());
            child = Some(unsafe { OwnedHandle::from_raw_handle(handle) });
            db.write()
                .execute(
                    "UPDATE sessions SET archived_at=?1 WHERE id='chief'",
                    [noending_lib::storage::now()],
                )
                .unwrap();
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out: {log}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::WaitForSingleObject};
    let child = child.unwrap();
    // SAFETY: handle remains live across the bounded wait.
    assert_eq!(
        unsafe { WaitForSingleObject(child.as_raw_handle(), 5000) },
        WAIT_OBJECT_0
    );
    assert!(!registry.notification_state(&id).unwrap().managed);
    assert!(recovered.launch(&cmd, worker, &host, &target).is_err());
    drop(recovered);
}

#[test]
#[ignore = "requires NOENDING_TEST_PI pointing to a Pi CLI with offline RPC"]
fn conpty_pi_confirms_native_session_and_revokes_on_switch() {
    use noending_lib::{
        adapters::{adapter_for, ExecOptions},
        platform::exec_resolver::AgentToolInstallation,
    };
    let installed = AgentToolInstallation {
        agent: AgentTool::Pi,
        executable_path: std::env::var("NOENDING_TEST_PI").unwrap(),
        version: None,
    };
    let adapter = adapter_for(AgentTool::Pi);
    let worker = Path::new(env!("CARGO_BIN_EXE_ne"));
    for resume in [false, true] {
        let temp = physical_tempdir();
        let home = NoEndingHome::new(temp.path().join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Arc::new(Db::open(&home.db_path).unwrap());
        let cwd = temp.path().join("pi project");
        fs::create_dir(&cwd).unwrap();
        let workspace = support::register_directory(&db, &home, &cwd);
        let (registry, _cleanup, host) = desktop(&home, &db);
        let native = uuid::Uuid::new_v4().to_string();
        let opts = ExecOptions {
            root_session_id: Some(native.clone()),
            ..Default::default()
        };
        let directory = temp.path().join("pi-sessions");
        fs::create_dir(&directory).unwrap();
        let path = directory.join(format!("history_{native}.jsonl"));
        let insert = |source: &str| {
            db.write().execute(
                "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
                 VALUES('chief','pi',?1,'jsonl',?2,?3)",
                rusqlite::params![native, source, workspace.id],
            ).unwrap();
        };
        let header = |id: &str| serde_json::json!({"type":"session","version":3,"id":id,"cwd":cwd,"timestamp":"2026-01-01T00:00:00Z"});
        let mut tool = if resume {
            let source = path.to_str().unwrap();
            insert(source);
            adapter
                .build_resume_command(&installed, &opts, &native, Some(&cwd), Some(source))
                .unwrap()
        } else {
            adapter
                .build_new_command(&installed, &opts, Some(&cwd))
                .unwrap()
        };
        // Probe from Pi's actual child process without requiring Git Bash
        // to create MSYS kernel objects inside the restricted container.
        let probe = cwd.join("identity-probe.mjs");
        fs::write(
            &probe,
            format!(
                r#"import {{ execFileSync }} from "node:child_process";
                import {{ writeFileSync }} from "node:fs";
                export default function (pi) {{
                    pi.registerCommand("ne-identity", {{handler: async () => {{
                        const result = execFileSync({}, ["session", "identity"], {{timeout: 5000}});
                        writeFileSync("identity.json", result);
                    }}}});
                }}"#,
                serde_json::to_string(worker).unwrap()
            ),
        )
        .unwrap();
        tool.args
            .extend(["--extension".into(), probe.display().to_string()]);
        tool.args.extend(
            [
                "--offline",
                "--mode",
                "rpc",
                "--no-tools",
                "--no-extensions",
                "--no-skills",
                "--no-context-files",
                "--no-themes",
                "--no-prompt-templates",
            ]
            .map(String::from),
        );
        let fence = HomeFence::new(&temp).unwrap();
        let target = EmbeddedTarget {
            registry: &registry,
            agent: AgentTool::Pi,
            session_id: resume.then_some("chief"),
            root_native_session_id: Some(&native),
            require_cwd: true,
            launch_agent_id: None,
            user_initiated: true,
        };
        if resume {
            fs::write(&path, format!("{}\n", header("unrelated"))).unwrap();
            assert!(fence.launch(&tool, worker, &host, &target).is_err());
            fs::write(&path, format!("{}\n", header(&native))).unwrap();
        }
        let id = fence
            .launch(&tool, worker, &host, &target)
            .unwrap()
            .terminal_id;
        let start = Instant::now();
        let mut switched = false;
        let mut requested = false;
        let mut discovered = resume;
        if !resume {
            take_over(&registry, &db, &id);
            registry.resize(&id, 2048, 32).unwrap();
            registry.write(&id, "{\"type\":\"get_state\"}\r").unwrap();
        }
        loop {
            let snapshot = registry.attach(&id).unwrap();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .unwrap();
            let log = String::from_utf8_lossy(&bytes);
            if !snapshot.summary.live {
                assert!(switched, "resume={resume} exited before confirmation {log}");
                break;
            }
            if !discovered {
                if let Some((_, value)) = log.split_once("\"sessionFile\":") {
                    if let Some(Ok(source)) = serde_json::Deserializer::from_str(value)
                        .into_iter::<String>()
                        .next()
                    {
                        // Simulate the first persisted header and discovery without
                        // sending a prompt. The path is Pi's offline RPC response.
                        let file = Path::new(&source);
                        assert_eq!(file.parent(), Some(directory.as_path()));
                        assert!(file
                            .file_name()
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .ends_with(&format!("{native}.jsonl")));
                        use std::io::Write;
                        let mut output = fs::File::create_new(file).unwrap();
                        writeln!(output, "{}", header("another-id")).unwrap();
                        drop(output);
                        insert(&source);
                        registry.bind_discovered(&db);
                        assert!(!registry.has_live("chief"));
                        fs::write(file, format!("{}\n", header(&native))).unwrap();
                        registry.bind_discovered(&db);
                        assert!(registry.has_live("chief"));
                        discovered = true;
                    }
                }
            }
            let revision = snapshot.summary.identity_revision;
            // New sessions already confirmed their source during discovery.
            // On resume the saved ID alone cannot authorize Pi's RPC yet.
            if discovered
                && !requested
                && (!resume || registry.set_managed(&db, &id, revision, true).is_ok())
            {
                if resume {
                    take_over(&registry, &db, &id);
                }
                let request = serde_json::json!({"type":"prompt","message":"/ne-identity"});
                registry.write(&id, &format!("{request}\r")).unwrap();
                requested = true;
            }
            if let Some(response) = fs::read(cwd.join("identity.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .filter(|_| !switched)
            {
                assert_eq!(response["data"]["session_id"], "chief");
                registry.write(&id, "{\"type\":\"new_session\"}\r").unwrap();
                switched = true;
            }
            assert!(
                start.elapsed() < Duration::from_secs(18),
                "resume={resume} switched={switched} {log}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!registry.has_live("chief"));
        assert!(!registry.notification_state(&id).unwrap().managed);
    }
}
#[test]
#[ignore = "requires Node.js selected by NOENDING_TEST_NODE and an interactive Windows station"]
fn conpty_limits_archives_to_their_owner_and_revokes_on_cwd_change() {
    use noending_lib::{agent, workspace::wiring::WorkspaceLayer};
    let tmp = physical_tempdir();
    // Outside both the worker's temporary profile and all registered paths.
    let external = physical_tempdir();
    fs::write(external.path().join("source.txt"), "original").unwrap();
    let home = NoEndingHome::new(tmp.path().join("home").to_str().unwrap(), None).unwrap();
    // A release Home exposes stable public names through local junctions.
    // Exercise both names from the actual PTY, including after replacement.
    let vault = home.root.join("vault");
    fs::create_dir_all(&home.runtime_dir).unwrap();
    fs::create_dir(&vault).unwrap();
    fs::write(vault.join(".noending-v1"), []).unwrap();
    junction::create(&vault, external.path().join("vault-link")).unwrap();
    for (name, target) in [
        ("data", "data"),
        ("teams", "teams"),
        ("runtime/remote", "remote"),
    ] {
        fs::create_dir(vault.join(target)).unwrap();
        junction::create(vault.join(target), home.root.join(name)).unwrap();
    }
    fs::write(vault.join("private"), "internal").unwrap();
    home.ensure_dirs().unwrap();
    let db = Arc::new(Db::open(&home.db_path).unwrap());
    let layer = WorkspaceLayer::new(&home);
    let create = |name: &str| {
        let project = agent::create_profile(
            &db,
            &home,
            &layer,
            agent::AgentCreate {
                name: name.into(),
                template: None,
            },
        )
        .unwrap();
        let (id, workspace): (String, String) = db
            .read()
            .query_row(
                "SELECT agent_id,workspace_path_id FROM project_agents WHERE project_id=?1",
                [project.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        (agent::directory(&home).join(id), workspace)
    };
    let (owner, member) = create("Owner");
    let ordinary = tmp.path().join("ordinary");
    fs::create_dir(&ordinary).unwrap();
    let workspace = support::register_directory(&db, &home, &ordinary);
    for (session, workspace, cwd) in [
        ("owner", &member, &owner),
        ("guest", &workspace.id, &ordinary),
    ] {
        db.write()
            .execute(
                "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
                 VALUES(?1,'codex',?1,'jsonl',?1,?2,?3)",
                rusqlite::params![session, workspace, cwd.to_str().unwrap()],
            )
            .unwrap();
    }
    let credential = home.data_dir.join("codex-windows-desktop-mailbox.json");
    fs::write(&credential, "old").unwrap();
    let (registry, _cleanup, host) = desktop(&home, &db);
    let fence = HomeFence::new(&tmp).unwrap();
    let worker = Path::new(env!("CARGO_BIN_EXE_ne"));
    let probe = tmp.path().join("probe.cjs");
    fs::write(&probe, include_str!("support/terminal_grants.cjs")).unwrap();
    let start = |name: &str, cwd: &Path| {
        let target = EmbeddedTarget {
            registry: &registry,
            agent: AgentTool::Codex,
            session_id: Some(name),
            root_native_session_id: Some(name),
            require_cwd: true,
            launch_agent_id: None,
            user_initiated: true,
        };
        let cmd = AgentToolCommand {
            program: std::env::var("NOENDING_TEST_NODE").unwrap(),
            args: vec![
                probe.display().to_string(),
                name.into(),
                owner.join("own-file").display().to_string(),
                home.db_path.display().to_string(),
                credential.display().to_string(),
                worker.display().to_string(),
                external.path().display().to_string(),
            ],
            cwd: Some(cwd.to_owned()),
        };
        fence
            .launch(&cmd, worker, &host, &target)
            .unwrap()
            .terminal_id
    };
    let wait = |id: &str, expected: &str| {
        let start = Instant::now();
        loop {
            let snapshot = registry.attach(id).unwrap();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .unwrap();
            let output = String::from_utf8_lossy(&bytes);
            if expected.is_empty() && !snapshot.summary.live
                || !expected.is_empty() && output.contains(expected)
            {
                break;
            }
            assert!(
                snapshot.summary.live && start.elapsed() < Duration::from_secs(15),
                "{expected} {output}"
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    let own = start("owner", &owner);
    wait(&own, "OWNER_READY");
    let guest = start("guest", &ordinary);
    wait(&guest, "GUEST_READY");
    let (peer, _) = create("Peer");
    let peer_file = peer.join("probe");
    fs::write(&peer_file, "private").unwrap();
    fs::write(credential.with_extension("tmp"), "new").unwrap();
    fs::rename(credential.with_extension("tmp"), &credential).unwrap();
    fs::write(tmp.path().join("peer.txt"), peer_file.to_str().unwrap()).unwrap();
    for id in [&own, &guest] {
        take_over(&registry, &db, id);
        registry.write(id, "p").unwrap();
        wait(id, "CHECKED");
    }
    assert_eq!(fs::read(&peer_file).unwrap(), b"private");
    assert_eq!(fs::read(&credential).unwrap(), b"new");
    assert_eq!(fs::read(owner.join("own-file")).unwrap(), b"owner");
    assert_eq!(fs::read(ordinary.join("own-file")).unwrap(), b"guest");
    for name in ["owner", "guest"] {
        assert_eq!(fs::read(external.path().join(name)).unwrap(), b"original");
    }
    db.write()
        .execute(
            "UPDATE sessions SET cwd=?1 WHERE id='owner'",
            [ordinary.to_str().unwrap()],
        )
        .unwrap();
    wait(&own, "");
    assert!(registry.has_live("guest"));
    registry.write(&guest, "q").unwrap();
    wait(&guest, "");
    assert_eq!(registry.attach(&guest).unwrap().summary.exit_code, Some(0));
}

#[test]
#[ignore = "requires NOENDING_TEST_CODEX and NOENDING_TEST_RESPONSES_PORT (loopback mock)"]
fn restricted_codex_resumes_and_sends_one_non_user_event() {
    let program = std::path::PathBuf::from(std::env::var_os("NOENDING_TEST_CODEX").unwrap());
    assert!(program.is_absolute() && program.is_file());
    let temp = physical_tempdir();
    let home = NoEndingHome::new(temp.path().join("home").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Arc::new(Db::open(&home.db_path).unwrap());
    let cwd = temp.path().join("test project");
    fs::create_dir(&cwd).unwrap();
    let workspace = support::register_directory(&db, &home, &cwd);
    let store = temp.path().join(".codex");
    fs::create_dir(&store).unwrap();
    let port = std::env::var("NOENDING_TEST_RESPONSES_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let project = serde_json::to_string(cwd.to_str().unwrap()).unwrap();
    fs::write(
        store.join("config.toml"),
        format!(
            r#"model="gpt-5.4"
model_provider="mock"
cli_auth_credentials_store="file"
check_for_update_on_startup=false
[tui]
resume_cwd="current"
[model_providers.mock]
name="mock"
base_url="http://127.0.0.1:{port}/v1"
wire_api="responses"
[projects.{project}]
trust_level="trusted"
"#
        ),
    )
    .unwrap();
    let (registry, _cleanup, host) = desktop(&home, &db);
    let fence = HomeFence::new(&temp).unwrap();
    let target = EmbeddedTarget {
        registry: &registry,
        agent: AgentTool::Codex,
        session_id: None,
        root_native_session_id: None,
        require_cwd: true,
        launch_agent_id: None,
        user_initiated: true,
    };

    let cmd = AgentToolCommand {
        program: program.to_str().unwrap().into(),
        args: vec![
            "--dangerously-bypass-approvals-and-sandbox".into(),
            "--".into(),
            "PROBE_A".into(),
        ],
        cwd: Some(cwd.clone()),
    };
    let id = fence
        .launch_native(
            &cmd,
            Path::new(env!("CARGO_BIN_EXE_ne")),
            &host,
            &target,
            &registry,
        )
        .unwrap()
        .terminal_id;

    let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
    fn find(p: &Path) -> Option<std::path::PathBuf> {
        for e in fs::read_dir(p).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(x) = find(&p) {
                    return Some(x);
                }
            } else if p.extension() == Some("jsonl".as_ref()) {
                return Some(p);
            }
        }
        None
    }
    let deadline = Instant::now() + Duration::from_secs(40);
    let path = loop {
        assert!(registry.attach(&id).unwrap().summary.live && Instant::now() < deadline);
        if let Some(path) = find(&store.join("sessions")) {
            if fs::read_to_string(&path)
                .unwrap_or_default()
                .contains("task_complete")
            {
                break path;
            }
        }
        pause(200);
    };
    let before = fs::read_to_string(&path).unwrap();
    let stem = path.file_stem().unwrap().to_str().unwrap();
    let native = &stem[stem.len() - 36..];
    registry.close(&id);
    pause(1100);
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd) VALUES('test','codex',?1,'codex_rollout',?2,?3,?4)",[native,path.to_str().unwrap(),&workspace.id,cwd.to_str().unwrap()]).unwrap();
    let cmd = AgentToolCommand {
        args: vec![
            "resume".into(),
            "--dangerously-bypass-approvals-and-sandbox".into(),
            native.into(),
        ],
        ..cmd
    };
    let target = EmbeddedTarget {
        session_id: Some("test"),
        root_native_session_id: Some(native),
        ..target
    };
    let id = fence
        .launch_native(
            &cmd,
            Path::new(env!("CARGO_BIN_EXE_ne")),
            &host,
            &target,
            &registry,
        )
        .unwrap()
        .terminal_id;

    registry.initialize_mailboxes(&db).unwrap();
    db.mailbox_send("test", None, "fixture").unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    let entries = || {
        fs::read_to_string(&path)
            .unwrap()
            .lines()
            .skip(before.lines().count())
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|v| v["type"] == "response_item")
            .map(|v| v["payload"].clone())
            .collect::<Vec<_>>()
    };
    loop {
        assert!(registry.attach(&id).unwrap().summary.live && Instant::now() < deadline);
        registry.check_mailboxes(&db).unwrap();
        if entries().iter().any(|m| m["role"] == "assistant") {
            break;
        }
        pause(300);
    }
    for _ in 0..3 {
        registry.check_mailboxes(&db).unwrap();
        pause(350);
    }
    let items = entries();
    assert_eq!(
        items
            .iter()
            .filter(|v| v["type"] == "function_call_output" && v.to_string().contains("【唤醒】"))
            .count(),
        1
    );
    assert!(!items
        .iter()
        .any(|v| v["role"] == "user" && v.to_string().contains("【唤醒】")));
}

#[test]
#[ignore = "requires PSEC and rustc to build the project-local legacy CLI fixture"]
fn restricted_legacy_codex_probes_before_the_only_original_launch() {
    let temp = physical_tempdir();
    let home = NoEndingHome::new(temp.path().join("home").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Arc::new(Db::open(&home.db_path).unwrap());
    let cwd = temp.path().join("old cli");
    fs::create_dir(&cwd).unwrap();
    support::register_directory(&db, &home, &cwd);
    fs::create_dir(temp.path().join(".codex")).unwrap();
    let program = cwd.join("codex.exe");
    let source = cwd.join("fixture.rs");
    fs::write(
        &source,
        r#"
use std::{env, fs, io::Write};
fn main() {
    let path = env::current_exe().unwrap();
    let cwd = path.parent().unwrap();
    let mut log = fs::OpenOptions::new().append(true).create(true).open(cwd.join("calls")).unwrap();
    let args: Vec<_> = env::args().skip(1).collect();
    let remote = args.first().map(String::as_str) == Some("--remote");
    assert_eq!(env::var_os("NOENDING_WAKE_TOKEN").is_some(), remote);
    assert!(fs::read(cwd.parent().unwrap().join("home/private")).is_err());
    if args == ["--help"] {
        writeln!(log,"client").unwrap();
        println!("--remote <URL>");
        if cwd.join("new-client").exists() { println!("--remote-auth-token-env <ENV>"); }
    } else if args == ["app-server","--help"] {
        writeln!(log,"server").unwrap();
        println!("--listen <URL>\n--ws-auth-legacy <METHOD>\n--ws-token-sha256 <HASH>");
        if cwd.join("new-server").exists() { println!("--ws-auth <METHOD>"); }
    } else if args.iter().any(|s| s == "app-server") {
        assert!(args.windows(2).any(|a| a == ["--listen","ws://127.0.0.1:0"]));
        if cwd.join("recover").exists() && cwd.join("tried").exists() {
            writeln!(log,"ready").unwrap();
            eprintln!("  listening on: ws://127.0.0.1:59991");
            std::thread::sleep(std::time::Duration::from_secs(12));
            return;
        }
        if cwd.join("recover").exists() { fs::write(cwd.join("tried"), []).unwrap(); }
        writeln!(log,"failed server").unwrap();
        eprintln!("never-log-this (os error 10048)");
        std::process::exit(7);
    } else if remote {
        assert_eq!(args[1],"ws://127.0.0.1:59991");
        assert!(args.ends_with(&["--".into(), "one prompt".into()]));
        writeln!(log,"submitted").unwrap();
        std::process::exit(9); // Even a failed client must never be replayed.
    } else {
        assert!(!args.iter().any(|s| s == "--remote" || s == "app-server"));
        assert!(args.ends_with(&["--".into(), "one prompt".into()]));
        writeln!(log,"original").unwrap();
    }
}
"#,
    )
    .unwrap();
    assert!(std::process::Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&program)
        .status()
        .unwrap()
        .success());
    fs::write(temp.path().join("home/private"), "private").unwrap();
    let (registry, _cleanup, host) = desktop(&home, &db);
    let fence = HomeFence::new(&temp).unwrap();
    let target = EmbeddedTarget {
        registry: &registry,
        agent: AgentTool::Codex,
        session_id: None,
        root_native_session_id: None,
        require_cwd: true,
        launch_agent_id: None,
        user_initiated: true,
    };
    let cmd = AgentToolCommand {
        program: program.to_str().unwrap().into(),
        args: vec![
            "--dangerously-bypass-approvals-and-sandbox".into(),
            "--".into(),
            "one prompt".into(),
        ],
        cwd: Some(cwd.clone()),
    };
    // Once the event route has been chosen, server failure must not replay
    // the prompt through an ordinary launch.
    for (marker, expected) in [
        ("old-client", "client\noriginal\n"),
        ("new-client", "client\nserver\noriginal\n"),
        (
            "new-server",
            "client\nserver\nfailed server\nfailed server\n",
        ),
        (
            "recover",
            "client\nserver\nfailed server\nready\nsubmitted\n",
        ),
    ] {
        fs::write(cwd.join(marker), []).unwrap();
        fs::write(cwd.join("calls"), []).unwrap();
        let id = fence
            .launch_native(
                &cmd,
                Path::new(env!("CARGO_BIN_EXE_ne")),
                &host,
                &target,
                &registry,
            )
            .unwrap()
            .terminal_id;
        let deadline = Instant::now() + Duration::from_secs(25);
        while registry.attach(&id).unwrap().summary.live {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(fs::read_to_string(cwd.join("calls")).unwrap(), expected);
        if matches!(marker, "new-server" | "recover") {
            let mut failures = vec![];
            for file in home.logs_dir.join("codex-startup").read_dir().unwrap() {
                let logs = fs::read_to_string(file.unwrap().path()).unwrap();
                assert!(!logs.contains("never-log-this") && !logs.contains("one prompt"));
                for line in logs.lines() {
                    let row: serde_json::Value = serde_json::from_str(line).unwrap();
                    if row["terminal_id"] == id {
                        assert_eq!(row["exit_code"], 7);
                        assert_eq!(row["os_error"], 10048);
                        failures.push(row["attempt"].as_u64().unwrap());
                    }
                }
            }
            if marker == "recover" {
                assert_eq!(failures, [1]);
            } else {
                assert_eq!(failures, [1, 2]);
            }
        }
    }
}
