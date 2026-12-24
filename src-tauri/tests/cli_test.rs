//! Exercise standalone console/desktop process entries, JSON and installed names.
mod support;
use noending::{cli, storage::Db, workspace::home::NoEndingHome};
use noending_lib as noending;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
use support::mcp::Client;

struct Fixture {
    root: PathBuf,
    home: NoEndingHome,
    db: Option<Arc<Db>>,
    actor: Option<String>,
    host: Option<noending::session_control::DesktopHost>,
}
impl Fixture {
    fn new() -> Self {
        let temp = std::env::temp_dir().canonicalize().unwrap();
        // Keep the resolved temp directory, but strip Windows' verbatim prefix for Git and CLI paths.
        let temp = noending::workspace::normalize_path(temp.to_str().unwrap()).unwrap();
        let root = PathBuf::from(temp).join(format!(
            "noending-cli-process-{}",
            noending::storage::new_id()
        ));
        let home = NoEndingHome::new(root.join("数据 home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Arc::new(Db::open(&home.db_path).unwrap());
        Self {
            root,
            home,
            db: Some(db),
            actor: None,
            host: None,
        }
    }
    fn managed() -> Self {
        let mut fixture = Self::new();
        support::workspace_manager(fixture.db.as_ref().unwrap(), &fixture.home, "manager");
        fixture.host = Some(support::session_desktop(&fixture.home, &["manager"]));
        fixture.actor = Some("manager".into());
        fixture
    }
    fn run(&self, exe: &Path, args: &[&str]) -> (bool, Value) {
        self.run_as(exe, args, self.actor.as_deref())
    }
    fn run_as(&self, exe: &Path, args: &[&str], session: Option<&str>) -> (bool, Value) {
        let mut command = Command::new(exe);
        command
            .args(args)
            .env("NOENDING_HOME", &self.home.root)
            .env_remove("NOENDING_TERMINAL_ID")
            .env_remove("NOENDING_SESSION_ACCESS");
        if let Some(session) = session {
            support::session_credentials(&mut command, session);
        }
        let output = command.output().unwrap();
        let value = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
            panic!(
                "{e}: stdout={} stderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.success(), value)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.host.take());
        drop(self.db.take());
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
// Let Rust apply batch-file quoting on Windows. Passing a .cmd path as an
// ordinary cmd.exe /C argument uses the wrong escaping for paths with spaces.
fn installed_command(directory: &Path, name: &str) -> Command {
    #[cfg(not(windows))]
    let path = directory.join(name);
    #[cfg(windows)]
    let path = directory.join(format!("{name}.cmd"));
    Command::new(path)
}
#[test]
fn schema_rehearsal_neither_opens_a_home_nor_uses_terminal_rpc() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("unused");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ne"))
            .arg("dev-schema")
            .args(args)
            .env("NOENDING_HOME", &home)
            .env("NOENDING_TERMINAL_RPC_SOCKET", dir.path().join("absent"))
            .output()
            .unwrap();
        let response: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(response["ok"], out.status.success());
        assert!(!home.exists());
        response
    };
    let first = run(&[]);
    assert_eq!(first["ok"], true);
    let data = &first["data"];
    assert_eq!(data["result"], data["catalog"]);
    let changed = run(&["settings ADD COLUMN rehearsal TEXT"]);
    assert_eq!(changed["ok"], true);
    assert_eq!(changed["data"]["catalog"], data["catalog"]);
    assert_ne!(changed["data"]["result"], data["catalog"]);
    let addition = run(&["add-table:ideas"]);
    assert_eq!(addition["ok"], true);
    assert!(addition["data"]["without_table"].is_string());
    assert_ne!(addition["data"]["without_table"], data["catalog"]);
    assert_eq!(addition["data"]["result"], data["catalog"]);
    let combined = run(&["retire-session-summaries", "add-table:ideas"]);
    assert_eq!(combined["ok"], true);
    assert_eq!(combined["data"]["result"], data["catalog"]);
    assert_ne!(
        combined["data"]["before_retirement"],
        run(&["retire-session-summaries"])["data"]["before_retirement"]
    );
    assert_eq!(run(&[]), first);
    for args in [
        &["--home", "unused"][..],
        &["add-table:ideas; DROP TABLE settings"],
        &["add-table:missing_table"],
        &["retire-session-summaries", "add-table:settings"],
        &[
            "retire-session-summaries",
            "add-table:ideas",
            "settings ADD COLUMN extra",
        ],
        &["add-table:search_index"],
        &["add-table:search_index_data"],
        &["add-table:session_schedules"],
        &["add-table:ideas", "settings ADD COLUMN extra"],
        &["settings DROP COLUMN absent"],
        &["settings ADD COLUMN bad; COMMIT"],
    ] {
        assert_eq!(run(args)["ok"], false);
    }
}

#[test]
fn console_and_desktop_entries_share_json_contract_without_starting_another_app() {
    let f = Fixture::managed();
    for exe in [env!("CARGO_BIN_EXE_ne"), env!("CARGO_BIN_EXE_noending")] {
        let (success, help) = f.run(Path::new(exe), &["--help"]);
        assert!(success);
        assert_eq!(help["schema_version"], 1);
        assert_eq!(help["ok"], true);
        let (success, guide) = f.run(Path::new(exe), &["guide", "tasks"]);
        assert!(success, "{guide}");
        assert_eq!(guide["data"]["body"], include_str!("../guides/tasks.md"));
        let (success, ideas) = f.run(Path::new(exe), &["guide", "ideas"]);
        assert!(success, "{ideas}");
        assert_eq!(ideas["data"]["body"], include_str!("../guides/ideas.md"));
        let (success, error) = f.run(Path::new(exe), &["guide", "../AGENTS.md"]);
        assert!(!success);
        assert_eq!(error["error"]["code"], "invalid_arguments");
        let (success, status) = f.run(Path::new(exe), &["status"]);
        assert!(success);
        assert_eq!(status["data"]["connected"], true);
        assert_eq!(status["data"]["connector_revision"], 2);
        assert!(status["data"].get("api_revision").is_none());
        let capabilities = status["data"]["capabilities"].as_array().unwrap();
        for name in ["search", "dispatch", "freshness"] {
            assert!(capabilities.iter().any(|c| c == name), "{name}");
        }
        assert!(!capabilities.iter().any(|c| c == "summary"));
        for args in [
            &["session", "messages", "x"][..],
            &["agent", "self"],
            &["search", "--query", "x"],
            &["project", "list"],
            &["schedule", "list"],
            &["task", "list"],
            &["freshness"],
            &["wake", "pull", "--request-id", "a"],
            &["mailbox", "list"],
            &["request", "show", "a"],
            &["--connection", "unused", "status"],
        ] {
            let (success, error) = f.run(Path::new(exe), args);
            assert!(!success, "{args:?}: {error}");
            assert_eq!(error["error"]["code"], "invalid_arguments");
        }
    }
    let mut client = Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, "manager");
    let mut desktop = Client::for_session(env!("CARGO_BIN_EXE_noending"), &f.home.root, "manager");
    let freshness = client.ok("freshness", json!({}));
    assert_eq!(freshness["id"], "manager");
    assert_eq!(freshness["sessions"]["total"], 1);
    assert!(freshness.get("summary").is_none());
    let content = "literal $() `text`\n中文 ' quotes";
    let args =
        json!({"title":content,"description":"clear","project_ids":[],"request_id":"task-process"});
    let task = client.ok("task_create", args.clone());
    let id = task["task_id"].as_str().unwrap();
    assert_eq!(desktop.ok("task_create", args)["task_id"], id);
    assert_eq!(
        client.ok("request_get", json!({"id":"task-process"}))["response"]["data"]["task_id"],
        id
    );
    let update = desktop.call(
        "task_update",
        json!({"task_id":id,"description":"","version":1,"request_id":"process-clear"}),
    );
    assert_eq!(update["request_id"], "process-clear", "{update}");
    let persisted = f.db.as_ref().unwrap().get_workstream(id).unwrap().unwrap();
    assert_eq!(persisted.title, content);
    assert_eq!(persisted.description, "");
}

#[test]
fn task_project_updates_preserve_multiple_projects_and_reject_stale_versions() {
    let f = Fixture::managed();
    let mut c = Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, "manager");
    let projects: Vec<_> = ["first", "second"]
        .map(|name| {
            let path = f.root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            support::register_directory(f.db.as_ref().unwrap(), &f.home, &path).project_id
        })
        .into();
    let task = c.ok(
        "task_create",
        json!({"title":"review","description":"verify","project_ids":projects}),
    )["task_id"]
        .clone();
    for (version, linked) in [(1, &projects[..1]), (2, &projects[..])] {
        c.ok(
            "task_update",
            json!({"task_id":task,"version":version,"project_ids":linked}),
        );
        let mut expected = linked.to_vec();
        expected.sort();
        assert_eq!(
            c.ok("task_get", json!({"task_id":task}))["project_ids"],
            json!(expected)
        );
    }
    assert_eq!(
        c.call(
            "task_update",
            json!({"task_id":task,"version":1,"project_ids":[]})
        )["error"]["code"],
        "version_conflict"
    );
}

#[test]
fn installed_ne_and_noending_commands_work_and_do_not_overwrite_existing_files() {
    let f = Fixture::new();
    let app_directory = f.root.join("app with spaces");
    std::fs::create_dir_all(&app_directory).unwrap();
    let installed_exe = app_directory.join(if cfg!(windows) { "ne.exe" } else { "ne" });
    std::fs::copy(env!("CARGO_BIN_EXE_ne"), &installed_exe).unwrap();
    let missing = f.root.join("not-installed");
    let (success, status) = f.run(
        &installed_exe,
        &["cli", "status", "--dir", missing.to_str().unwrap()],
    );
    assert!(success);
    assert!(status["data"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["exists"] == false));
    assert!(!missing.exists());
    let directory = f.root.join("bin with space");
    let (success, result) = f.run(
        &installed_exe,
        &["cli", "install", "--dir", directory.to_str().unwrap()],
    );
    assert!(success);
    assert_eq!(result["data"]["commands"].as_array().unwrap().len(), 2);
    for name in ["ne", "noending"] {
        let output = installed_command(&directory, name)
            .args(["status"])
            .env("NOENDING_HOME", &f.home.root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["data"]["connected"], true);
    }
    let (success, error) = f.run(
        &installed_exe,
        &["cli", "install", "--dir", directory.to_str().unwrap()],
    );
    assert!(!success);
    assert_eq!(error["error"]["code"], "already_exists");
    let (success, status) = f.run(
        &installed_exe,
        &["cli", "status", "--dir", directory.to_str().unwrap()],
    );
    assert!(success);
    assert!(status["data"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["managed"] == true && s["matches_current"] == true));
    #[cfg(not(windows))]
    let launcher = directory.join("ne");
    #[cfg(windows)]
    let launcher = directory.join("ne.cmd");
    let original = std::fs::read_to_string(&launcher).unwrap();
    let outdated = original.replacen(" --cli", " --obsolete-cli", 1);
    assert_ne!(original, outdated);
    std::fs::write(&launcher, outdated).unwrap();
    let (success, _) = f.run(
        &installed_exe,
        &["cli", "update", "--dir", directory.to_str().unwrap()],
    );
    assert!(success);
    assert_eq!(std::fs::read_to_string(&launcher).unwrap(), original);
    std::fs::write(&launcher, "unrelated command").unwrap();
    for action in ["update", "uninstall"] {
        let (success, error) = f.run(
            &installed_exe,
            &["cli", action, "--dir", directory.to_str().unwrap()],
        );
        assert!(!success);
        assert_eq!(error["error"]["code"], "unmanaged_launcher");
        assert_eq!(
            std::fs::read_to_string(&launcher).unwrap(),
            "unrelated command"
        );
    }
    std::fs::write(&launcher, &original).unwrap();
    #[cfg(unix)]
    {
        let outside = f.root.join("outside-launcher");
        std::fs::write(&outside, &original).unwrap();
        std::fs::remove_file(&launcher).unwrap();
        std::os::unix::fs::symlink(&outside, &launcher).unwrap();
        for action in ["update", "uninstall"] {
            let (success, error) = f.run(
                &installed_exe,
                &["cli", action, "--dir", directory.to_str().unwrap()],
            );
            assert!(!success);
            assert_eq!(error["error"]["code"], "unmanaged_launcher");
            assert_eq!(std::fs::read_to_string(&outside).unwrap(), original);
        }
        std::fs::remove_file(&launcher).unwrap();
        std::fs::write(&launcher, &original).unwrap();
    }
    let (success, _) = f.run(
        &installed_exe,
        &["cli", "uninstall", "--dir", directory.to_str().unwrap()],
    );
    assert!(success);
    assert!(!launcher.exists());
    let (success, status) = f.run(&installed_exe, &["status"]);
    assert!(success);
    assert_eq!(status["data"]["home"], f.home.root.to_str().unwrap());
}

#[test]
#[cfg(debug_assertions)]
fn development_desktop_launchers_ignore_a_stale_sibling_console() {
    let f = Fixture::new();
    let app_directory = f.root.join("development app with spaces");
    std::fs::create_dir_all(&app_directory).unwrap();
    let desktop = app_directory.join(if cfg!(windows) {
        "noending.exe"
    } else {
        "noending"
    });
    std::fs::copy(env!("CARGO_BIN_EXE_noending"), &desktop).unwrap();
    let stale_console = app_directory.join(if cfg!(windows) { "ne.exe" } else { "ne" });
    std::fs::write(&stale_console, "unusable CLI left by another build").unwrap();

    let directory = f.root.join("private CLI entry");
    let (success, result) = f.run(
        &desktop,
        &["cli", "update", "--dir", directory.to_str().unwrap()],
    );
    assert!(success, "{result}");
    for name in ["ne", "noending"] {
        let output = installed_command(&directory, name)
            .args(["--home", f.home.root.to_str().unwrap(), "status"])
            .env("NOENDING_HOME", f.root.join("wrong-home"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["data"]["home"], f.home.root.to_str().unwrap());
    }
}

#[test]
fn workspace_launchers_use_their_explicit_home_and_literal_arguments() {
    let f = Fixture::managed();
    let directory = f.root.join("assistant's tools with spaces");
    cli::install_workspace_entry(
        &directory,
        &f.home.root,
        Path::new(env!("CARGO_BIN_EXE_ne")),
    )
    .unwrap();
    let content = "literal $() `text` 中文 ' quotes";
    for name in ["ne", "noending"] {
        let mut command = installed_command(&directory, name);
        support::session_credentials(&mut command, "manager");
        command
            .args(["mcp", "serve"])
            .env("NOENDING_HOME", f.root.join("wrong-home"));
        let mut c = Client::start(command);
        let result=c.ok("task_create",json!({"title":content,"description":"","project_ids":[],"request_id":"assistant-launcher"}));
        assert_eq!(
            f.db.as_ref()
                .unwrap()
                .get_workstream(result["task_id"].as_str().unwrap())
                .unwrap()
                .unwrap()
                .title,
            content
        );
    }
    assert_eq!(
        f.db.as_ref().unwrap().list_workstreams(None).unwrap().len(),
        1
    );
}
#[test]
fn concurrent_commands_initialize_one_home_and_replay_one_write_across_processes() {
    let f = Fixture::new();
    let home = f.root.join("fresh home");
    let first_reads: Vec<_> = (0..4)
        .map(|_| {
            Command::new(env!("CARGO_BIN_EXE_ne"))
                .arg("--home")
                .arg(&home)
                .arg("status")
                .env_remove("NOENDING_TERMINAL_ID")
                .env_remove("NOENDING_SESSION_ACCESS")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in first_reads {
        let output = child.wait_with_output().unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success(), "{result}");
        assert_eq!(result["data"]["connected"], true);
    }
    let isolated = NoEndingHome::new(home.to_str().unwrap(), None).unwrap();
    isolated.ensure_dirs().unwrap();
    support::workspace_manager(&Db::open(&isolated.db_path).unwrap(), &isolated, "manager");
    let _host = support::session_desktop(&isolated, &["manager"]);
    let request = json!({"title":"One durable task","description":"","project_ids":[],"request_id":"parallel-task"});
    let attempts: Vec<_> = (0..6)
        .map(|_| {
            let mut c = Client::for_session(env!("CARGO_BIN_EXE_ne"), &home, "manager");
            let args = request.clone();
            std::thread::spawn(move || c.call("task_create", args))
        })
        .collect();
    let mut completed = Vec::new();
    for attempt in attempts {
        let value = attempt.join().unwrap();
        if value["ok"] == true {
            completed.push(value["data"]["task_id"].clone())
        } else {
            assert_eq!(value["error"]["code"], "request_running", "{value}")
        }
    }
    assert!(!completed.is_empty());
    let mut c = Client::for_session(env!("CARGO_BIN_EXE_noending"), &home, "manager");
    let replay = c.ok("task_create", request);
    for id in completed {
        assert_eq!(id, replay["task_id"]);
    }
    let listed = c.call("task_list", json!({}));
    assert_eq!(listed["data"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["data"]["items"][0]["title"], "One durable task");
    assert!(f
        .db
        .as_ref()
        .unwrap()
        .list_workstreams(None)
        .unwrap()
        .is_empty());
}

#[test]
fn explicit_sync_ingests_only_the_selected_source_then_refreshes_one_session() {
    use noending::domain::AgentTool;
    use serde_json::json;
    use std::io::Write;
    let f = Fixture::new();
    let root = f.root.join("codex-source");
    let cwd = f.root.join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let transcript = root.join("rollout-test.jsonl");
    let meta = json!({"type":"session_meta","payload":{"id":"cli-sync-native","cwd":cwd}});
    let message = |id: &str, text: &str| json!({"type":"response_item","payload":{"type":"message","id":id,"role":"user","content":[{"type":"input_text","text":text}]}});
    std::fs::write(
        &transcript,
        format!("{meta}\n{}\n", message("m1", "First memory")),
    )
    .unwrap();
    let source =
        f.db.as_ref()
            .unwrap()
            .add_ingest_source(AgentTool::Codex, root.to_str().unwrap())
            .unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    let db = f.db.as_ref().unwrap();
    let (_, denied) = f.run(exe, &["sync", "--source", &source.id]);
    assert!(!denied["ok"].as_bool().unwrap());
    assert!(db.list_sessions(Default::default()).unwrap().is_empty());
    let (_, messages) = noending::ingestion::reconcile_source(db, &source, &|_| {}).unwrap();
    assert_eq!(messages, 1);
    let session = db.list_sessions(Default::default()).unwrap().pop().unwrap();
    let sid = &session.id;
    let project = support::register_directory(db, &f.home, &cwd);
    db.tx(|tx| {
        noending::storage::session_paths::attach_session_workspace_path_conn(
            tx,
            sid,
            Some(&project.id),
        )
    })
    .unwrap();
    let _host = support::session_desktop(&f.home, &[sid]);
    let mut c = Client::for_session(exe, &f.home.root, sid);
    let view = c.call("object_get", json!({"kind":"session","id":sid}));
    assert_eq!(view["data"]["working_directory"], cwd.to_str().unwrap());
    assert_eq!(view["data"]["project_id"], project.project_id);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&transcript)
        .unwrap();
    writeln!(file, "{}", message("m2", "New memory")).unwrap();
    drop(file);
    let old = c.call("session_messages", json!({"id":sid}));
    assert_eq!(old["data"]["through_sequence"], 1);
    assert_eq!(noending::ingestion::refresh_session(db, sid).unwrap(), 1);
    let latest = c.call("session_messages", json!({"id":sid}));
    assert_eq!(latest["data"]["through_sequence"], 2);
    assert_eq!(latest["data"]["messages"][1]["content"], "New memory");
}

#[test]
fn desktop_observer_sees_mcp_commits_and_cli_preserves_an_unsupported_database() {
    use std::time::Duration;
    let f = Fixture::managed();
    let (send, receive) = std::sync::mpsc::channel();
    let db = f.db.as_ref().unwrap().clone();
    let watcher = cli::watch_changes(db.clone(), move || {
        send.send(()).unwrap();
    });
    db.set_setting("local-change", "desktop").unwrap();
    assert!(receive.recv_timeout(Duration::from_millis(650)).is_err());
    Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, "manager").ok(
        "task_create",
        json!({"title":"Visible outside the CLI","description":"","project_ids":[]}),
    );
    receive
        .recv_timeout(Duration::from_secs(5))
        .expect("desktop refresh after external commit");
    assert_eq!(
        db.list_workstreams(None).unwrap()[0].title,
        "Visible outside the CLI"
    );
    watcher.shutdown();
    let other = f.root.join("unsupported-home");
    std::fs::create_dir_all(other.join("vault/data")).unwrap();
    let path = other.join("vault/data/noending.db");
    let unsupported = rusqlite::Connection::open(&path).unwrap();
    unsupported
        .pragma_update(
            None,
            "application_id",
            noending::storage::DATABASE_APPLICATION_ID,
        )
        .unwrap();
    unsupported
        .pragma_update(
            None,
            "user_version",
            noending::storage::DATABASE_FORMAT_VERSION + 1,
        )
        .unwrap();
    unsupported
        .execute_batch("CREATE TABLE preserved(value TEXT); INSERT INTO preserved VALUES('keep');")
        .unwrap();
    drop(unsupported);
    let bytes = std::fs::read(&path).unwrap();
    let (success, result) = f.run(
        Path::new(env!("CARGO_BIN_EXE_ne")),
        &["--home", other.to_str().unwrap(), "status"],
    );
    assert!(!success);
    assert_eq!(result["ok"], false);
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn runtime_probe_reports_cli_availability_without_starting_a_model() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::managed();
    let bin = f.root.join("agent-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let agent = bin.join("codex");
    std::fs::write(
        &agent,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
    printf '%s\n' 'codex-cli protocol-test'
    exit 0
fi
touch "$NE_TEST_MODEL_STARTED"
exit 1
"#,
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o700)).unwrap();
    let model_started = f.root.join("model-started");
    let mut paths = vec![bin];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(paths).unwrap();
    let run = |args: &[&str]| {
        let output = support::command_as(env!("CARGO_BIN_EXE_ne"), "manager")
            .args(args)
            .env("NOENDING_HOME", &f.home.root)
            .env("PATH", &path)
            .env("NE_TEST_MODEL_STARTED", &model_started)
            .output()
            .unwrap();
        let body: Value = serde_json::from_slice(&output.stdout).unwrap();
        (output.status.success(), body)
    };

    let (success, availability) = run(&["runtime", "list"]);
    assert!(success, "{availability}");
    let items = availability["data"]["items"].as_array().unwrap();
    let codex = items.iter().find(|item| item["tool"] == "codex").unwrap();
    assert_eq!(codex["cli_available"], true);
    assert_eq!(codex["executable_path"], agent.to_str().unwrap());
    assert_eq!(codex["version"], "codex-cli protocol-test");

    assert!(!model_started.exists());
}

fn rpc(client: &mut Client, name: &str, args: Value) -> (bool, Value) {
    let result = client.call(name, args);
    (result["ok"] == true, result)
}

#[test]
fn project_resolution_uses_explicit_directory_and_nearest_registered_path_without_creating_records()
{
    let f = Fixture::managed();
    let mut c = Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, "manager");
    let outer = f.root.join("outer");
    let inner = outer.join("inner");
    let nested = inner.join("src/components");
    std::fs::create_dir_all(&nested).unwrap();
    let db = f.db.as_ref().unwrap();
    support::register_directory(db, &f.home, &outer);
    let second = support::register_directory(db, &f.home, &inner);
    let pid = second.project_id.as_str();
    let (success, exact) = rpc(
        &mut c,
        "project_resolve",
        json!({"path":inner.to_str().unwrap()}),
    );
    assert!(success, "{exact}");
    assert_eq!(exact["data"]["project"]["id"], pid);
    assert_eq!(exact["data"]["matched_by"], "exact_path");
    let result = c.call("project_resolve", json!({"path":nested}));
    // Windows can report the working directory with its 8.3 spelling.
    let query_path = result["data"]["query_path"].as_str().unwrap();
    assert_eq!(
        std::fs::canonicalize(query_path).unwrap(),
        std::fs::canonicalize(&nested).unwrap()
    );
    assert_eq!(result["data"]["project"]["id"], pid);
    assert_eq!(result["data"]["matched_path"], inner.to_str().unwrap());
    assert_eq!(result["data"]["matched_by"], "ancestor_path");
    noending::workspace::project::set_project_archived(db, pid, true).unwrap();
    let (_, archived) = rpc(
        &mut c,
        "project_resolve",
        json!({"path":nested.to_str().unwrap()}),
    );
    assert_eq!(archived["error"]["code"], "permission_denied");
    assert_eq!(
        rpc(&mut c, "object_get", json!({"kind":"project","id":pid})).1["error"]["code"],
        "permission_denied"
    );
    noending::workspace::project::set_project_archived(db, pid, false).unwrap();
    let (_, unchanged) = rpc(&mut c, "object_get", json!({"kind":"project","id":pid}));
    assert_eq!(unchanged["data"]["paths"].as_array().unwrap().len(), 1);
    assert_eq!(
        unchanged["data"]["paths"][0]["canonical_path"],
        inner.to_str().unwrap()
    );
    let (_, unknown) = rpc(
        &mut c,
        "project_resolve",
        json!({"path":f.root.to_str().unwrap()}),
    );
    assert_eq!(unknown["data"]["found"], false);
    let (success, reserved) = rpc(
        &mut c,
        "project_resolve",
        json!({"path":f.home.data_dir.to_str().unwrap()}),
    );
    assert!(success);
    assert_eq!(reserved["data"]["found"], false);
    assert_eq!(reserved["data"]["reason"], "not_registered");
    let (success, missing) = rpc(
        &mut c,
        "project_resolve",
        json!({"path":f.root.join("missing").to_str().unwrap()}),
    );
    assert!(!success);
    assert_eq!(missing["error"]["code"], "invalid_arguments");
    let (_, projects) = rpc(
        &mut c,
        "object_list",
        json!({"kind":"project","scope":"all"}),
    );
    assert!(projects["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|project| project["id"] == pid));
    #[cfg(unix)]
    {
        let alias = f.root.join("registered-alias");
        let query = f.root.join("query-alias");
        std::os::unix::fs::symlink(&inner, &alias).unwrap();
        std::os::unix::fs::symlink(&inner, &query).unwrap();
        support::register_directory(db, &f.home, &alias);
        let (_, ambiguous) = rpc(
            &mut c,
            "project_resolve",
            json!({"path":query.to_str().unwrap()}),
        );
        assert_eq!(ambiguous["data"]["found"], false);
        assert_eq!(ambiguous["data"]["reason"], "ambiguous_paths");
        let (_, explicit) = rpc(
            &mut c,
            "project_resolve",
            json!({"path":inner.to_str().unwrap()}),
        );
        assert_eq!(explicit["data"]["project"]["id"], pid);
    }
}

/// Git is an explicit prerequisite; repository/worktree identity is checked
/// against real local Git state without authentication or a network remote.
#[test]
fn project_resolution_stops_at_unknown_repositories_and_recognizes_new_worktrees() {
    let f = Fixture::managed();
    let mut c = Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, "manager");
    let git = noending::platform::exec_resolver::resolve_executable("git")
        .expect("Git is required for repository boundary tests");
    let run_git = |cwd: &Path, args: &[&str]| {
        let output = Command::new(&git)
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let parent = f.root.join("parent");
    let repository = parent.join("repo");
    let deep = repository.join("src");
    std::fs::create_dir_all(&deep).unwrap();
    let db = f.db.as_ref().unwrap();
    support::register_directory(db, &f.home, &parent);
    run_git(&repository, &["init"]);
    let (success, blocked) = rpc(
        &mut c,
        "project_resolve",
        json!({"path":deep.to_str().unwrap()}),
    );
    assert!(success, "{blocked}");
    assert_eq!(blocked["data"]["found"], false);
    assert_eq!(blocked["data"]["reason"], "unregistered_repository");
    let registered = support::register_directory(db, &f.home, &repository);
    let pid = registered.project_id.as_str();
    run_git(
        &repository,
        &[
            "-c",
            "user.name=NoEnding Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "Fixture",
        ],
    );
    let worktree = f.root.join("unregistered-worktree");
    run_git(
        &repository,
        &["worktree", "add", "--detach", worktree.to_str().unwrap()],
    );
    let child = worktree.join("src");
    std::fs::create_dir_all(&child).unwrap();
    let (_, before_lookup) = rpc(&mut c, "object_get", json!({"kind":"project","id":pid}));
    let (success, resolved) = rpc(
        &mut c,
        "project_resolve",
        json!({"path":child.to_str().unwrap()}),
    );
    assert!(success, "{resolved}");
    assert_eq!(resolved["data"]["found"], true);
    assert_eq!(resolved["data"]["project"]["id"], pid);
    assert_eq!(resolved["data"]["matched_by"], "git_family");
    assert_eq!(resolved["data"]["matched_path"], worktree.to_str().unwrap());
    let (_, unchanged) = rpc(&mut c, "object_get", json!({"kind":"project","id":pid}));
    assert_eq!(unchanged["data"]["paths"], before_lookup["data"]["paths"]);
    assert!(unchanged["data"]["paths"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["canonical_path"] == repository.to_str().unwrap()));
    assert!(!unchanged["data"]["paths"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["canonical_path"] == worktree.to_str().unwrap()));
    // A broken .git entry is still a boundary and cannot inherit its parent.
    let broken = parent.join("broken-repo");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join(".git"), "gitdir: missing-git-dir\n").unwrap();
    let (success, unresolved) = rpc(
        &mut c,
        "project_resolve",
        json!({"path":broken.to_str().unwrap()}),
    );
    assert!(success, "{unresolved}");
    assert_eq!(unresolved["data"]["found"], false);
}

#[test]
fn session_control_uses_the_matching_desktop_and_replays_write_receipts() {
    use noending::session_control::{ControlCommand, DesktopHost};
    use serde_json::json;
    let mut f = Fixture::new();
    f.db.as_ref().unwrap().write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('bound-session','codex','bound-native','jsonl','/bound'),('other-session','codex','other-native','jsonl','/other'),('target','codex','target-native','jsonl','/target')").unwrap();
    support::workspace_manager(f.db.as_ref().unwrap(), &f.home, "bound-session");
    support::register_directory(
        f.db.as_ref().unwrap(),
        &f.home,
        &f.root.canonicalize().unwrap(),
    );
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    let (ok, missing) = f.run_as(exe, &["session", "identity"], Some("bound-terminal"));
    assert!(!ok);
    assert_eq!(missing["error"]["code"], "desktop_unavailable");
    let (ok, missing_context) = f.run(exe, &["session", "identity"]);
    assert!(!ok);
    assert_eq!(missing_context["error"]["code"], "terminal_context_missing");
    f.actor = Some("bound-terminal".into());
    // This fixture stands in for desktop business dispatch; process arguments,
    // Home routing and durable exactly-once launch receipts cross real IPC.
    let (submitted_tx, submitted_rx) = std::sync::mpsc::channel();
    let host = DesktopHost::start(&f.home, move |command, sender_terminal| match command {
        ControlCommand::Identity { claimed } => match sender_terminal.as_deref() {
            Some("bound-terminal") if claimed.as_deref().is_none_or(|id| id == "bound-session") => {
                Ok(json!({"session_id":"bound-session"}))
            }
            terminal => Err(cli::CliError {
                code: if terminal == Some("bound-terminal") {
                    "sender_identity_changed"
                } else if terminal == Some("pending-terminal") {
                    "sender_unbound"
                } else {
                    "sender_unavailable"
                }
                .into(),
                message: "terminal binding fixture".into(),
                details: None,
            }),
        },
        ControlCommand::List { session } => Ok(json!({"items":[],"session":session})),
        ControlCommand::VerifyAgentSession { access } => {
            match (sender_terminal.as_deref(), access.as_str()) {
                (Some("bound-terminal"), "test-access-bound-terminal") => {
                    Ok(json!({"session_id":"bound-session","identity_revision":0,"agent_id":null}))
                }
                (Some("pending-terminal"), "test-access-pending-terminal") => {
                    Ok(json!({"session_id":null,"identity_revision":0,"agent_id":null}))
                }
                _ => Err(cli::CliError {
                    code: "session_access_denied".into(),
                    message: "fixture credential refused".into(),
                    details: None,
                }),
            }
        }
        ControlCommand::Schedule { .. }
        | ControlCommand::UpgradeInstall { .. }
        | ControlCommand::Resume { .. }
        | ControlCommand::AgentSessionStatus { .. }
        | ControlCommand::StartAgent(_)
        | ControlCommand::Handoff { .. }
        | ControlCommand::Service { .. }
        | ControlCommand::VerifyAgentProfile { .. }
        | ControlCommand::VerifyTerminalIdentity { .. }
        | ControlCommand::RegisterCodexLaunch { .. }
        | ControlCommand::CallExternalSession { .. } => {
            unreachable!()
        }
        ControlCommand::Start(options) => {
            let terminal_id = noending::storage::new_id();
            if options.message.as_deref() == Some("disconnect fixture") {
                submitted_tx.send(terminal_id.clone()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Ok(json!({"terminal_id":terminal_id,"options":options}))
        }
    })
    .unwrap();
    assert!(DesktopHost::start(&f.home, |_, _| Ok(json!({}))).is_err());
    for executable in [env!("CARGO_BIN_EXE_ne"), env!("CARGO_BIN_EXE_noending")] {
        for (terminal, expected) in [
            ("bound-terminal", None),
            ("pending-terminal", Some("sender_unbound")),
            ("closed-terminal", Some("session_access_denied")),
        ] {
            let output = support::command_as(executable, terminal)
                .args(["session", "identity"])
                .env("NOENDING_HOME", &f.home.root)
                .env("NOENDING_TERMINAL_ID", terminal)
                .output()
                .unwrap();
            let value: Value = serde_json::from_slice(&output.stdout).unwrap();
            if let Some(code) = expected {
                assert!(!output.status.success(), "{value}");
                assert_eq!(value["error"]["code"], code);
            } else {
                assert!(output.status.success(), "{value}");
                assert_eq!(value["data"]["session_id"], "bound-session");
            }
        }
        for (terminal, expected) in [
            ("bound-terminal", None),
            ("pending-terminal", Some("sender_unbound")),
            ("closed-terminal", Some("session_access_denied")),
        ] {
            let value = Client::for_session(executable, &f.home.root, terminal).call(
                "mailbox_send",
                json!({"to":"target","message":"bound sender message"}),
            );
            if let Some(code) = expected {
                assert_eq!(value["error"]["code"], code, "{value}");
            } else {
                assert_eq!(value["ok"], true, "{value}");
            }
        }
    }
    let received =
        f.db.as_ref()
            .unwrap()
            .mailbox_list("target", "all", None, 50)
            .unwrap();
    assert_eq!(received.items.len(), 2);
    assert!(received
        .items
        .iter()
        .all(|m| m.sender_session_id == "bound-session"));
    for args in [
        vec!["session", "identity", "--from-session", "forged"],
        vec!["session", "identity", "--request-id", "not-a-write"],
    ] {
        let (ok, rejected) = f.run(exe, &args);
        assert!(!ok);
        assert_eq!(rejected["error"]["code"], "invalid_arguments");
    }
    let mut c = Client::for_session(exe, &f.home.root, "bound-terminal");
    assert_eq!(
        c.ok("session_terminals", json!({"session":"bound-session"}))["session"],
        "bound-session"
    );
    let literal = "中文😀\n$(echo inert) `text` 'quotes' --option";
    let args = json!({"tool":"codex","cwd":f.root,"message":literal,"runtime":{"model":"test-model"},"request_id":"start-once"});
    let first = c.ok("session_start", args.clone());
    assert_eq!(first["options"]["message"], literal);
    assert_eq!(first["options"]["runtime"]["model"], "test-model");
    let mut again = Client::for_session(
        env!("CARGO_BIN_EXE_noending"),
        &f.home.root,
        "bound-terminal",
    );
    assert_eq!(
        again.ok("session_start", args)["terminal_id"],
        first["terminal_id"]
    );
    assert_eq!(
        c.ok("request_get", json!({"id":"start-once"}))["response"]["data"]["terminal_id"],
        first["terminal_id"]
    );
    let params = json!({"tool":"codex","cwd":f.root,"message":"disconnect fixture"});
    again.begin("tools/call",json!({"name":"workspace_write","arguments":{"name":"session_start","arguments":params,"request_id":"disconnected-launch"}}));
    let launched_id = submitted_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    drop(again);
    let mut params = params;
    params["request_id"] = json!("disconnected-launch");
    let recovered = c.ok("session_start", params);
    assert_eq!(recovered["terminal_id"], launched_id);
    drop(c);
    let other = Fixture::new();
    let (ok, wrong_home) = other.run_as(exe, &["session", "identity"], Some("bound-terminal"));
    assert!(!ok);
    assert_eq!(wrong_home["error"]["code"], "desktop_unavailable");
    drop(host);
    let (ok, closed) = f.run_as(exe, &["session", "identity"], Some("bound-terminal"));
    assert!(!ok);
    assert_eq!(closed["error"]["code"], "desktop_unavailable");
}

#[test]
fn restricted_terminal_cli_runs_through_desktop_without_opening_home() {
    let f = Fixture::new();
    let db = f.db.as_ref().unwrap();
    support::workspace_manager(db, &f.home, "manager");
    db.write()
        .execute_batch(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
        VALUES('target','codex','target-native','jsonl','/target')",
        )
        .unwrap();
    let host = support::session_desktop(&f.home, &["manager", "target"]);
    let exe = env!("CARGO_BIN_EXE_ne");

    #[cfg(target_os = "macos")]
    {
        let credential = f.home.root.join("credentials").join("test-secret");
        std::fs::create_dir(credential.parent().unwrap()).unwrap();
        std::fs::write(&credential, "fixture-value").unwrap();
        for file in [
            &f.home.db_path,
            &f.home.runtime_dir.join("desktop-control.json"),
            &credential,
        ] {
            assert!(file.is_file());
            let probe = support::deny_home_file_access(&f.home, "/bin/cat")
                .arg(file)
                .output()
                .unwrap();
            assert!(!probe.status.success());
            assert!(probe.stdout.is_empty());
        }
    }

    let run = |args: &[&str], session: &str| {
        let output = support::restricted_session_command(&f.home, &host, exe, session)
            .args(args)
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    assert_eq!(
        run(&["service", "status"], "manager")["data"]["state"],
        "running"
    );
    for action in ["start", "stop", "restart"] {
        assert_eq!(
            run(&["service", action], "manager")["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        run(&["session", "identity"], "manager")["data"]["session_id"],
        "manager"
    );
    assert_eq!(run(&["session", "permissions"], "manager")["ok"], true);
    assert_eq!(
        run(&["mailbox", "list"], "manager")["error"]["code"],
        "invalid_arguments"
    );
}

#[test]
fn service_commands_leave_a_stopped_home_untouched_and_only_start_can_launch() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().join("absent home");
    for exe in [env!("CARGO_BIN_EXE_ne"), env!("CARGO_BIN_EXE_noending")] {
        let service = |args: &[&str], ok: bool| {
            let output = Command::new(exe)
                .env_remove("NOENDING_TERMINAL_ID")
                .env_remove("NOENDING_SESSION_ACCESS")
                .env_remove("NOENDING_TERMINAL_RPC_SOCKET")
                .arg("--home")
                .arg(&home)
                .arg("service")
                .args(args)
                .output()
                .unwrap();
            let response: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(output.status.success(), ok, "{response}");
            response
        };
        assert_eq!(
            service(&["status", "--json"], true)["data"]["state"],
            "stopped"
        );
        assert_eq!(service(&["stop"], true)["data"]["state"], "stopped");
        assert_eq!(
            service(&["restart"], false)["error"]["code"],
            "service_stopped"
        );
        for args in [
            &["switch", "dev"][..],
            &["restart", "--use", "installed"],
            &["stop", "--force"],
            &["start", "--watch"],
            &["status", "--connection", "foreign"],
        ] {
            assert_eq!(service(args, false)["error"]["code"], "invalid_arguments");
        }
        assert!(!home.exists());
    }
}

#[test]
fn agent_session_start_rejects_other_agents_and_forged_launch_context() {
    let f = Fixture::managed();
    let mut c = Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, "manager");
    let member =
        f.db.as_ref()
            .unwrap()
            .get_setting("agent.preset.mora.id")
            .unwrap()
            .unwrap();
    let valid = json!({"tool":"codex","message":"验证会话启动","agent_id":member});
    let mut reject = |patch: Value, code: &str| {
        let mut args = valid.clone();
        for (k, v) in patch.as_object().unwrap() {
            args[k] = v.clone()
        }
        let result = c.call("agent_session_start", args);
        assert_eq!(result["error"]["code"], code, "{patch}: {result}");
    };
    reject(
        json!({"agent_id":noending::storage::new_id()}),
        "permission_denied",
    );
    for extra in [
        json!({"agent_id":"not-an-id"}),
        json!({"message":""}),
        json!({"tool":"unknown"}),
        json!({"cwd":f.root}),
        json!({"runtime":{}}),
        json!({"from_session_id":"manager"}),
        json!({"sender_agent_id":member}),
    ] {
        reject(extra, "invalid_arguments");
    }
}
