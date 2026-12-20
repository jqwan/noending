//! Exercise standalone console/desktop process entries, JSON and installed names.
mod support;
use noending::{cli, storage::Db, workspace::home::NoEndingHome};
use noending_lib as noending;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

struct Fixture {
    root: PathBuf,
    home: NoEndingHome,
    db: Option<Arc<Db>>,
    actor: Option<String>,
    host: Option<noending::session_control::DesktopHost>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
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
        support::workspace_manager(fixture.db.as_ref().unwrap(), &fixture.home, "chief");
        fixture.host = Some(support::session_desktop(&fixture.home, &["chief"]));
        fixture.actor = Some("chief".into());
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
fn console_and_desktop_entries_share_json_contract_without_starting_another_app() {
    let f = Fixture::managed();
    for exe in [env!("CARGO_BIN_EXE_ne"), env!("CARGO_BIN_EXE_noending")] {
        let (success, help) = f.run(Path::new(exe), &["--help"]);
        assert!(success);
        assert_eq!(help["schema_version"], 1);
        assert_eq!(help["ok"], true);
        let (success, status) = f.run(Path::new(exe), &["status"]);
        assert!(success);
        assert_eq!(status["data"]["connected"], true);
        assert!(status["data"]["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|capability| capability == "room"));
        let (success, freshness) = f.run(Path::new(exe), &["freshness"]);
        assert!(success, "{freshness}");
        assert_eq!(freshness["data"]["id"], "chief");
        let (success, error) = f.run(Path::new(exe), &["session", "delete", "unknown"]);
        assert!(!success);
        assert_eq!(error["ok"], false);
        assert_eq!(error["error"]["code"], "invalid_arguments");
        let (success, summary_help) = f.run(Path::new(exe), &["summary", "--help"]);
        assert!(success);
        let usage = summary_help["data"]["usage"].as_array().unwrap();
        assert!(usage
            .iter()
            .any(|entry| entry.as_str().unwrap().starts_with("ne summary context ")));
        for action in ["update", "regenerate"] {
            let retired = format!("ne summary {action} ");
            assert!(!usage
                .iter()
                .any(|entry| entry.as_str().unwrap().starts_with(&retired)));
            let (success, response) = f.run(
                Path::new(exe),
                &["summary", action, "session", "session-id"],
            );
            assert!(!success, "{response}");
            assert_eq!(response["error"]["code"], "invalid_arguments");
        }
    }
    // Native executable arguments retain multiline content on both platforms.
    let content = "literal $() `text`\n中文 ' quotes";
    let (_, added) = f.run(
        Path::new(env!("CARGO_BIN_EXE_ne")),
        &[
            "task",
            "create",
            "--title",
            content,
            "--request-id",
            "task-process",
        ],
    );
    assert_eq!(added["data"]["task"]["title"], content);
    let (success, repeated) = f.run(
        Path::new(env!("CARGO_BIN_EXE_noending")),
        &[
            "task",
            "create",
            "--title",
            content,
            "--request-id",
            "task-process",
        ],
    );
    assert!(success);
    assert_eq!(repeated["data"]["task"]["id"], added["data"]["task"]["id"]);
    let (success, receipt) = f.run(
        Path::new(env!("CARGO_BIN_EXE_ne")),
        &["request", "show", "task-process"],
    );
    assert!(success);
    assert_eq!(
        receipt["data"]["response"]["data"]["task"]["id"],
        added["data"]["task"]["id"]
    );
    assert_eq!(
        f.db.as_ref().unwrap().list_workstreams(None).unwrap().len(),
        1
    );
    let (success, created) = f.run(
        Path::new(env!("CARGO_BIN_EXE_ne")),
        &[
            "task",
            "create",
            "--title",
            "ProcessTask",
            "--description",
            "Clear me",
        ],
    );
    assert!(success);
    let tid = created["data"]["task"]["id"].as_str().unwrap();
    let (success, updated) = f.run(
        Path::new(env!("CARGO_BIN_EXE_noending")),
        &[
            "task",
            "update",
            tid,
            "--description",
            "",
            "--request-id",
            "process-clear",
        ],
    );
    assert!(success);
    assert_eq!(updated["data"]["request_id"], "process-clear");
    let persisted = f.db.as_ref().unwrap().get_workstream(tid).unwrap().unwrap();
    assert_eq!(persisted.title, "ProcessTask");
    assert_eq!(persisted.description, "");
}
#[test]
fn task_project_options_preserve_multiple_projects_and_reject_ambiguous_filters() {
    let f = Fixture::managed();
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    let mut projects = Vec::new();
    for name in ["first", "second"] {
        let path = f.root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        let registered = support::register_directory(f.db.as_ref().unwrap(), &f.home, &path);
        projects.push(registered.project_id);
    }
    let (ok, created) = f.run(
        exe,
        &[
            "task",
            "create",
            "--title",
            "Cross-project collaboration",
            "--project",
            &projects[0],
            "--project",
            &projects[1],
        ],
    );
    assert!(ok, "{created}");
    let task = created["data"]["task"]["id"].as_str().unwrap();
    let assert_projects = |expected: &[String]| {
        let (ok, view) = f.run(exe, &["task", "project", "list", task]);
        assert!(ok, "{view}");
        let mut actual: Vec<_> = view["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect();
        actual.sort();
        let mut expected = expected.to_vec();
        expected.sort();
        assert_eq!(actual, expected);
    };
    assert_projects(&projects);
    let (ok, removed) = f.run(
        exe,
        &["task", "project", "set", task, "--project", &projects[0]],
    );
    assert!(ok, "{removed}");
    assert_projects(&projects[..1]);
    let (ok, restored) = f.run(
        exe,
        &[
            "task",
            "project",
            "set",
            task,
            "--project",
            &projects[0],
            "--project",
            &projects[1],
        ],
    );
    assert!(ok, "{restored}");
    assert_projects(&projects);
    let (ok, ambiguous) = f.run(
        exe,
        &[
            "task",
            "list",
            "--project",
            &projects[0],
            "--project",
            &projects[1],
        ],
    );
    assert!(!ok, "{ambiguous}");
    assert_eq!(ambiguous["error"]["code"], "invalid_arguments");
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
fn agent_and_bundled_launchers_use_their_explicit_home_and_literal_arguments() {
    let mut f = Fixture::managed();
    let directory = f.root.join("assistant's tools with spaces");
    cli::install_workspace_entry(
        &directory,
        &f.home.root,
        Path::new(env!("CARGO_BIN_EXE_ne")),
    )
    .unwrap();
    let mut entries = Vec::new();
    for (name, prepare) in [(
        "noending",
        noending::skills::prepare_noending_skill
            as fn(&Db, &NoEndingHome, &Path) -> noending::error::Result<()>,
    )] {
        prepare(
            f.db.as_ref().unwrap(),
            &f.home,
            Path::new(env!("CARGO_BIN_EXE_ne")),
        )
        .unwrap();
        let skill = f.home.root.join("skills").join(name);
        let access: Value =
            serde_json::from_slice(&std::fs::read(skill.join("references/access.json")).unwrap())
                .unwrap();
        let entry = PathBuf::from(access["cli"].as_str().unwrap());
        assert!(entry.is_file());
        let status = Command::new(&entry)
            .arg("status")
            .current_dir(&f.root)
            .env("NOENDING_HOME", f.root.join("wrong-home"))
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let value: Value = serde_json::from_slice(&status.stdout).unwrap();
        assert_eq!(value["data"]["home"], access["home"]);
        entries.push(entry);
    }
    // Batch files cannot carry CR/LF arguments; the native entries cover those above.
    let content = "literal $() `text` 中文 ' quotes";
    let mut directories = vec![directory.as_path()];
    directories.extend(entries.iter().map(|entry| entry.parent().unwrap()));
    for directory in directories {
        for name in ["ne", "noending"] {
            let mut command = installed_command(&directory, name);
            support::session_credentials(&mut command, "chief");
            let output = command
                .args([
                    "task",
                    "create",
                    "--title",
                    content,
                    "--request-id",
                    "assistant-launcher",
                ])
                .env("NOENDING_HOME", f.root.join("wrong-home"))
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let result: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(result["data"]["task"]["title"], content);
        }
    }
    assert_eq!(
        f.db.as_ref().unwrap().list_workstreams(None).unwrap().len(),
        1
    );
    // Relocation preserves source links while rebinding the private command.
    let relocated =
        NoEndingHome::new(f.root.join("relocated home").to_str().unwrap(), None).unwrap();
    relocated.ensure_dirs().unwrap();
    drop(f.host.take());
    drop(f.db.take());
    std::fs::remove_dir(&relocated.data_dir).unwrap();
    std::fs::rename(&f.home.data_dir, &relocated.data_dir).unwrap();
    let db = Db::open(&relocated.db_path).unwrap();
    noending::skills::prepare_noending_skill(&db, &relocated, Path::new(env!("CARGO_BIN_EXE_ne")))
        .unwrap();
    for entry in entries {
        let status = Command::new(entry)
            .arg("status")
            .env("NOENDING_HOME", &f.home.root)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let result: Value = serde_json::from_slice(&status.stdout).unwrap();
        assert_eq!(result["data"]["home"], relocated.root.to_str().unwrap());
    }
    assert_eq!(db.list_workstreams(None).unwrap().len(), 1);
    assert_eq!(
        noending::skills::load_skill_registry(&db)
            .unwrap()
            .sources
            .len(),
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
    support::workspace_manager(&Db::open(&isolated.db_path).unwrap(), &isolated, "chief");
    let _host = support::session_desktop(&isolated, &["chief"]);
    let mut f = f;
    f.actor = Some("chief".into());
    let children: Vec<_> = (0..6)
        .map(|_| {
            support::command_as(env!("CARGO_BIN_EXE_ne"), "chief")
                .arg("--home")
                .arg(&home)
                .args([
                    "task",
                    "create",
                    "--title",
                    "One durable task",
                    "--request-id",
                    "parallel-task",
                ])
                .env("NOENDING_HOME", &f.home.root)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut completed = Vec::new();
    for child in children {
        let output = child.wait_with_output().unwrap();
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        if output.status.success() {
            completed.push(value["data"]["task"]["id"].as_str().unwrap().to_owned());
        } else {
            assert_eq!(value["error"]["code"], "request_running", "{value}");
        }
    }
    assert!(!completed.is_empty());
    let (success, replay) = f.run(
        Path::new(env!("CARGO_BIN_EXE_noending")),
        &[
            "--home",
            home.to_str().unwrap(),
            "task",
            "create",
            "--title",
            "One durable task",
            "--request-id",
            "parallel-task",
        ],
    );
    assert!(success, "{replay}");
    for id in completed {
        assert_eq!(replay["data"]["task"]["id"], id);
    }
    let (success, listed) = f.run(
        Path::new(env!("CARGO_BIN_EXE_ne")),
        &["--home", home.to_str().unwrap(), "task", "list"],
    );
    assert!(success, "{listed}");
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
    let (_, view) = f.run_as(exe, &["session", "show", sid], Some(sid));
    assert_eq!(view["data"]["working_directory"], cwd.to_str().unwrap());
    assert_eq!(view["data"]["project_id"], project.project_id);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&transcript)
        .unwrap();
    writeln!(file, "{}", message("m2", "New memory")).unwrap();
    drop(file);
    let (_, old) = f.run_as(exe, &["session", "messages", sid], Some(sid));
    assert_eq!(old["data"]["through_sequence"], 1);
    assert_eq!(noending::ingestion::refresh_session(db, sid).unwrap(), 1);
    let (_, latest) = f.run_as(exe, &["session", "messages", sid], Some(sid));
    assert_eq!(latest["data"]["through_sequence"], 2);
    assert_eq!(latest["data"]["messages"][1]["content"], "New memory");
}

#[test]
fn desktop_observer_sees_cli_commits_and_cli_preserves_an_unsupported_database() {
    use std::time::Duration;
    let f = Fixture::managed();
    let (send, receive) = std::sync::mpsc::channel();
    let db = f.db.as_ref().unwrap().clone();
    let catalog = serde_json::to_value(noending::agent::list_teams(&db, &f.home).unwrap()).unwrap();
    let watcher = cli::watch_changes(db.clone(), &f.home, move || {
        send.send(()).unwrap();
    });
    db.set_setting("local-change", "desktop").unwrap();
    assert!(receive.recv_timeout(Duration::from_millis(650)).is_err());
    let (success, added) = f.run(
        Path::new(env!("CARGO_BIN_EXE_ne")),
        &["task", "create", "--title", "Visible outside the CLI"],
    );
    assert!(success, "{added}");
    receive
        .recv_timeout(Duration::from_secs(5))
        .expect("desktop refresh after external commit");
    assert_eq!(
        db.list_workstreams(None).unwrap()[0].title,
        "Visible outside the CLI"
    );
    noending::agent::change_team(
        &db,
        &f.home,
        serde_json::from_value(catalog["teams"][0].clone()).unwrap(),
        noending::agent::TeamEdit::Update {
            input: noending::agent::TeamInput {
                labels: Default::default(),
                name: "Renamed workspace team".into(),
                description: String::new(),
                guidelines: String::new(),
            },
        },
    )
    .unwrap();
    receive
        .recv_timeout(Duration::from_secs(5))
        .expect("desktop refresh after a file-only team update");
    watcher.shutdown();
    let other = f.root.join("unsupported-home");
    std::fs::create_dir_all(other.join("data")).unwrap();
    let path = other.join("data/noending.db");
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
fn runtime_probe_and_summary_configuration_do_not_start_a_model() {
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
        let output = support::command_as(env!("CARGO_BIN_EXE_ne"), "chief")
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
    let codex = availability["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["tool"] == "codex")
        .unwrap();
    assert_eq!(codex["cli_available"], true);
    assert_eq!(codex["supports_extraction"], true);
    assert_eq!(codex["executable_path"], agent.to_str().unwrap());
    assert_eq!(codex["version"], "codex-cli protocol-test");

    let (success, configured) = run(&[
        "summary",
        "config",
        "set",
        "--tool",
        "codex",
        "--model",
        "protocol-model",
        "--effort",
        "high",
    ]);
    assert!(!success, "{configured}");
    assert_eq!(configured["error"]["code"], "invalid_arguments");
    let (success, configuration) = run(&["summary", "config", "show"]);
    assert!(!success, "{configuration}");
    assert_eq!(configuration["error"]["code"], "invalid_arguments");
    assert!(f
        .db
        .as_ref()
        .unwrap()
        .get_setting("context.extraction")
        .unwrap()
        .is_none());

    assert!(!model_started.exists());
}

#[test]
fn project_resolution_uses_cwd_and_nearest_registered_path_without_creating_records() {
    let f = Fixture::managed();
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    let outer = f.root.join("outer");
    let inner = outer.join("inner");
    let nested = inner.join("src/components");
    std::fs::create_dir_all(&nested).unwrap();
    let db = f.db.as_ref().unwrap();
    support::register_directory(db, &f.home, &outer);
    let second = support::register_directory(db, &f.home, &inner);
    let pid = second.project_id.as_str();
    let (success, exact) = f.run(
        exe,
        &["project", "resolve", "--path", inner.to_str().unwrap()],
    );
    assert!(success, "{exact}");
    assert_eq!(exact["data"]["project"]["id"], pid);
    assert_eq!(exact["data"]["matched_by"], "exact_path");
    let output = support::command_as(exe, "chief")
        .args(["project", "resolve"])
        .current_dir(&nested)
        .env("NOENDING_HOME", &f.home.root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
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
    let (_, archived) = f.run(
        exe,
        &["project", "resolve", "--path", nested.to_str().unwrap()],
    );
    assert_eq!(archived["data"]["project"]["visibility"], "archived");
    let (_, unchanged) = f.run(exe, &["project", "show", pid]);
    assert_eq!(unchanged["data"]["paths"].as_array().unwrap().len(), 1);
    assert_eq!(
        unchanged["data"]["paths"][0]["canonical_path"],
        inner.to_str().unwrap()
    );
    let (_, unknown) = f.run(
        exe,
        &["project", "resolve", "--path", f.root.to_str().unwrap()],
    );
    assert_eq!(unknown["data"]["found"], false);
    let (success, reserved) = f.run(
        exe,
        &[
            "project",
            "resolve",
            "--path",
            f.home.data_dir.to_str().unwrap(),
        ],
    );
    assert!(success);
    assert_eq!(reserved["data"]["found"], false);
    assert_eq!(reserved["data"]["reason"], "not_registered");
    let (success, missing) = f.run(
        exe,
        &[
            "project",
            "resolve",
            "--path",
            f.root.join("missing").to_str().unwrap(),
        ],
    );
    assert!(!success);
    assert_eq!(missing["error"]["code"], "invalid_arguments");
    let (_, projects) = f.run(exe, &["project", "list", "--scope", "all"]);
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
        let (_, ambiguous) = f.run(
            exe,
            &["project", "resolve", "--path", query.to_str().unwrap()],
        );
        assert_eq!(ambiguous["data"]["found"], false);
        assert_eq!(ambiguous["data"]["reason"], "ambiguous_paths");
        let (_, explicit) = f.run(
            exe,
            &["project", "resolve", "--path", inner.to_str().unwrap()],
        );
        assert_eq!(explicit["data"]["project"]["id"], pid);
    }
}

/// Git is an explicit prerequisite; repository/worktree identity is checked
/// against real local Git state without authentication or a network remote.
#[test]
fn project_resolution_stops_at_unknown_repositories_and_recognizes_new_worktrees() {
    let f = Fixture::managed();
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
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
    let (success, blocked) = f.run(
        exe,
        &["project", "resolve", "--path", deep.to_str().unwrap()],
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
    let (_, before_lookup) = f.run(exe, &["project", "show", pid]);
    let (success, resolved) = f.run(
        exe,
        &["project", "resolve", "--path", child.to_str().unwrap()],
    );
    assert!(success, "{resolved}");
    assert_eq!(resolved["data"]["found"], true);
    assert_eq!(resolved["data"]["project"]["id"], pid);
    assert_eq!(resolved["data"]["matched_by"], "git_family");
    assert_eq!(resolved["data"]["matched_path"], worktree.to_str().unwrap());
    let (_, unchanged) = f.run(exe, &["project", "show", pid]);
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
    let (success, unresolved) = f.run(
        exe,
        &["project", "resolve", "--path", broken.to_str().unwrap()],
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
    let (ok, missing) = f.run_as(exe, &["session", "terminals"], Some("bound-terminal"));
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
            let mut command = Command::new(executable);
            command.args([
                "mailbox",
                "send",
                "--session",
                "target",
                "--message",
                "bound sender message",
            ]);
            support::session_credentials(&mut command, terminal);
            let output = command.env("NOENDING_HOME", &f.home.root).output().unwrap();
            let value: Value = serde_json::from_slice(&output.stdout).unwrap();
            if let Some(code) = expected {
                assert!(!output.status.success(), "{value}");
                assert_eq!(value["error"]["code"], code);
            } else {
                assert!(output.status.success(), "{value}");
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
        .all(|m| m.sender_session_id.as_deref() == Some("bound-session")));
    for args in [
        vec!["session", "identity", "--from-session", "forged"],
        vec!["session", "identity", "--request-id", "not-a-write"],
    ] {
        let (ok, rejected) = f.run(exe, &args);
        assert!(!ok);
        assert_eq!(rejected["error"]["code"], "invalid_arguments");
    }
    let (ok, list) = f.run(exe, &["session", "terminals", "--session", "bound-session"]);
    assert!(ok, "{list}");
    assert_eq!(list["data"]["session"], "bound-session");
    let (ok, literal_option) = f.run(
        exe,
        &[
            "session",
            "new",
            "--tool",
            "codex",
            "--cwd",
            f.root.to_str().unwrap(),
            "--message",
            "--model is message text",
        ],
    );
    assert!(ok, "{literal_option}");
    assert_eq!(
        literal_option["data"]["options"]["message"],
        "--model is message text"
    );
    assert!(literal_option["data"]["options"]["runtime"].is_null());
    let file = f.root.join("消息.txt");
    let literal = "中文😀\n$(echo inert) `text` 'quotes' --option";
    std::fs::write(&file, literal).unwrap();
    let args = [
        "session",
        "new",
        "--tool",
        "codex",
        "--cwd",
        f.root.to_str().unwrap(),
        "--model",
        "test-model",
        "--file",
        file.to_str().unwrap(),
        "--request-id",
        "start-once",
    ];
    let (ok, first) = f.run(exe, &args);
    assert!(ok, "{first}");
    assert_eq!(first["data"]["options"]["message"], literal);
    assert_eq!(first["data"]["options"]["runtime"]["model"], "test-model");
    let (ok, replay) = f.run(Path::new(env!("CARGO_BIN_EXE_noending")), &args);
    assert!(ok, "{replay}");
    assert_eq!(first["data"]["terminal_id"], replay["data"]["terminal_id"]);
    let (ok, receipt) = f.run(exe, &["request", "show", "start-once"]);
    assert!(ok, "{receipt}");
    assert_eq!(
        receipt["data"]["response"]["data"]["terminal_id"],
        first["data"]["terminal_id"]
    );
    let disconnect_args = [
        "session",
        "new",
        "--tool",
        "codex",
        "--cwd",
        f.root.to_str().unwrap(),
        "--message",
        "disconnect fixture",
        "--request-id",
        "disconnected-launch",
    ];
    let mut disconnected = support::command_as(exe, "bound-terminal")
        .args(disconnect_args)
        .env("NOENDING_HOME", &f.home.root)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let launched_id = submitted_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    disconnected.kill().unwrap();
    disconnected.wait().unwrap();
    let (ok, recovered) = f.run(exe, &disconnect_args);
    assert!(ok, "{recovered}");
    assert_eq!(
        recovered["data"]["terminal_id"], launched_id,
        "disconnecting the client must not repeat the desktop action"
    );
    let other = Fixture::new();
    let (ok, wrong_home) = other.run_as(exe, &["session", "terminals"], Some("bound-terminal"));
    assert!(!ok);
    assert_eq!(wrong_home["error"]["code"], "desktop_unavailable");
    drop(host);
    let (ok, closed) = f.run(exe, &["session", "terminals"]);
    assert!(!ok);
    assert_eq!(closed["error"]["code"], "desktop_unavailable");
}

#[test]
fn mailbox_cli_authenticates_ordinary_sessions_and_attributes_sends() {
    let (f, exe, _host) = mailbox_wait_fixture();
    let db = f.db.as_ref().unwrap();
    let (_, denied) = f.run(&exe, &["mailbox", "peers"]);
    assert_eq!(denied["error"]["code"], "session_access_required");
    let (_, invalid) = f.run_as(
        &exe,
        &["mailbox", "peers", "--session", "target"],
        Some("sender"),
    );
    assert_eq!(invalid["error"]["code"], "invalid_arguments");
    let send = [
        "mailbox",
        "send",
        "--session",
        "target",
        "--message",
        "中文 body",
        "--request-id",
        "mail-once",
    ];
    let (ok, err) = f.run(&exe, &send);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "session_access_required");
    let mut old_send = send.to_vec();
    old_send.extend(["--from-session", "sender"]);
    let (ok, rejected) = f.run_as(&exe, &old_send, Some("sender"));
    assert!(!ok);
    assert_eq!(rejected["error"]["code"], "invalid_arguments");
    let (_, self_mail) = f.run_as(
        &exe,
        &[
            "mailbox",
            "send",
            "--session",
            "sender",
            "--message",
            "self mail",
        ],
        Some("sender"),
    );
    assert_eq!(self_mail["error"]["message"], "不能给自己发送信箱消息");
    assert_eq!(db.mailbox_list("target", "all", None, 50).unwrap().total, 0);

    let (ok, sent) = f.run_as(&exe, &send, Some("sender"));
    assert!(ok, "{sent}");
    let (ok, replay) = f.run_as(&exe, &send, Some("sender"));
    assert!(ok, "{replay}");
    assert_eq!(sent["data"], replay["data"]);
    let mid = sent["data"]["message_id"].as_str().unwrap();
    let read_args = [
        "mailbox",
        "read",
        "--session",
        "target",
        "--message-id",
        mid,
    ];
    let (_, denied) = f.run_as(&exe, &read_args, Some("sender"));
    assert_eq!(denied["error"]["code"], "identity_mismatch");
    let (ok, read) = f.run_as(&exe, &read_args, Some("target"));
    assert!(ok, "{read}");
    assert_eq!(read["data"]["sender_session_id"], "sender");
    assert_eq!(read["data"]["body"], "中文 body");
    let reply = [
        "mailbox",
        "reply",
        "--message-id",
        mid,
        "--message",
        "原路回复",
        "--request-id",
        "cli-reply",
    ];
    let mut forged = reply.to_vec();
    forged.extend(["--session", "sender"]);
    assert_eq!(
        f.run_as(&exe, &forged, Some("target")).1["error"]["code"],
        "invalid_arguments"
    );
    let (ok, receipt) = f.run_as(&exe, &reply, Some("target"));
    assert!(ok, "{receipt}");
    assert_eq!(receipt["data"]["session"], "sender");
    assert_eq!(f.run_as(&exe, &reply, Some("target")).1, receipt);
    assert_eq!(db.mailbox_unread("sender").unwrap(), 1);
    let answer = db
        .mailbox_read("sender", receipt["data"]["message_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(answer.sender_session_id.as_deref(), Some("target"));
    assert_eq!(answer.body, "原路回复");
    assert!(read["data"]["read_at"].is_null());

    let mark = [
        "mailbox",
        "mark",
        "--session",
        "target",
        "--message-id",
        mid,
        "--revision",
        "1",
        "--state",
        "read",
    ];
    let mut old_mark = mark.to_vec();
    old_mark.extend(["--from-session", "target"]);
    let (ok, rejected) = f.run_as(&exe, &old_mark, Some("target"));
    assert!(!ok);
    assert_eq!(rejected["error"]["code"], "invalid_arguments");
    let (ok, implicit) = f.run_as(
        &exe,
        &["mailbox", "read", "--message-id", mid],
        Some("target"),
    );
    assert!(ok, "{implicit}");
    assert_eq!(implicit, read);
    let implicit_mark = [&mark[..2], &mark[4..]].concat();
    let (ok, marked) = f.run_as(&exe, &implicit_mark, Some("target"));
    assert!(ok, "{marked}");
    let (ok, page) = f.run_as(
        &exe,
        &["mailbox", "list", "--session", "target"],
        Some("target"),
    );
    assert!(ok, "{page}");
    assert_eq!(page["data"]["unread"], 0);
    assert_eq!(page["data"]["total"], 1);
    assert_eq!(f.run_as(&exe, &["mailbox", "list"], Some("target")).1, page);
}

fn mailbox_wait_fixture() -> (Fixture, PathBuf, noending::session_control::DesktopHost) {
    let f = Fixture::new();
    f.db
        .as_ref()
        .unwrap()
        .write()
        .execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('sender','codex','sender','jsonl','/sender'),('target','codex','target','jsonl','/target')")
        .unwrap();
    let host = support::session_desktop(&f.home, &["sender", "target"]);
    (f, PathBuf::from(env!("CARGO_BIN_EXE_ne")), host)
}

fn spawn_mailbox_wait(exe: &Path, f: &Fixture, timeout: Option<&str>) -> std::process::Child {
    let mut args = vec!["mailbox", "wait", "--session", "target"];
    args.extend(timeout.iter().flat_map(|t| ["--timeout", t]));
    let mut command = Command::new(exe);
    support::session_credentials(&mut command, "target");
    command
        .args(&args)
        .env("NOENDING_HOME", &f.home.root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

fn wait_for_exit(
    child: &mut std::process::Child,
    bound: std::time::Duration,
) -> std::process::ExitStatus {
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(
            start.elapsed() < bound,
            "mailbox wait did not finish within {bound:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn child_stdout(child: &mut std::process::Child) -> String {
    use std::io::Read;
    let mut text = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

#[test]
fn restricted_terminal_cli_runs_through_desktop_without_opening_home() {
    let f = Fixture::new();
    let db = f.db.as_ref().unwrap();
    support::workspace_manager(db, &f.home, "chief");
    db.write()
        .execute_batch(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
        VALUES('target','codex','target-native','jsonl','/target')",
        )
        .unwrap();
    let host = support::session_desktop(&f.home, &["chief", "target"]);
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
    let home = f.home.root.to_str().unwrap();
    assert_eq!(
        run(&["service", "status"], "chief")["data"]["state"],
        "running"
    );
    for action in ["start", "stop", "restart"] {
        assert_eq!(
            run(&["service", action], "chief")["error"]["code"],
            "permission_denied"
        );
    }
    let created = run(
        &["--home", home, "task", "create", "--title", "受限终端任务"],
        "chief",
    );
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["data"]["task"]["title"], "受限终端任务");
    let listed = run(&["task", "list"], "chief");
    assert_eq!(
        listed["data"]["items"][0]["id"],
        created["data"]["task"]["id"]
    );
    assert_eq!(
        run(&["session", "identity"], "chief")["data"]["session_id"],
        "chief"
    );
    assert_eq!(
        run(&["mailbox", "list", "--session", "target"], "chief")["error"]["code"],
        "identity_mismatch"
    );
    assert_eq!(
        run(&["--home", "/wrong-home", "status"], "chief")["error"]["code"],
        "identity_mismatch"
    );

    let mut waiter = support::restricted_session_command(&f.home, &host, exe, "target")
        .args(["mailbox", "wait", "--session", "target", "--timeout", "10"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(waiter.try_wait().unwrap().is_none());
    let (changed, changed_event) = std::sync::mpsc::channel();
    let _watcher = cli::watch_changes(db.clone(), &f.home, move || {
        let _ = changed.send(());
    });
    let args = [
        "mailbox",
        "send",
        "--session",
        "target",
        "--message",
        "通过桌面转交",
        "--request-id",
        "terminal-rpc-send",
    ];
    let sent = run(&args, "chief");
    assert_eq!(sent["ok"], true, "{sent}");
    assert_eq!(run(&args, "chief")["data"], sent["data"]);
    assert!(wait_for_exit(&mut waiter, std::time::Duration::from_secs(5)).success());
    let received: Value = serde_json::from_str(&child_stdout(&mut waiter)).unwrap();
    assert_eq!(received["data"]["items"][0]["sender_session_id"], "chief");
    assert_eq!(received["data"]["items"].as_array().unwrap().len(), 1);
    changed_event
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("desktop did not observe the proxied mail write");

    let denied = support::restricted_session_command(&f.home, &host, exe, "chief")
        .env("NOENDING_SESSION_ACCESS", "wrong-proof")
        .arg("status")
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&denied.stdout).unwrap()["error"]["code"],
        "session_access_denied"
    );
    let mut stale = support::restricted_session_command(&f.home, &host, exe, "chief");
    drop(host);
    let stopped = stale.arg("status").output().unwrap();
    assert!(!stopped.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&stopped.stdout).unwrap()["error"]["code"],
        "desktop_unavailable"
    );
    assert!(!f.home.root.join("wrong-home").exists());
}

#[test]
fn mailbox_wait_returns_existing_unread_immediately_and_leaves_them_unread() {
    let (f, exe, _host) = mailbox_wait_fixture();
    let db = f.db.as_ref().unwrap();
    db.mailbox_send("target", Some("sender"), "第一封").unwrap();
    db.mailbox_send("target", Some("sender"), "second").unwrap();
    let started = std::time::Instant::now();
    let (ok, waited) = f.run_as(
        &exe,
        &["mailbox", "wait", "--timeout", "30"],
        Some("target"),
    );
    assert!(ok, "{waited}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "existing unread must return without waiting for the bound"
    );
    assert_eq!(waited["data"]["status"], "messages");
    let items = waited["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["body"], "第一封");
    assert!(items[0]["read_at"].is_null());
    assert!(items[0]["revision"].is_i64());
    assert_eq!(
        db.mailbox_list("target", "unread", None, 50)
            .unwrap()
            .unread,
        2
    );
}

#[test]
fn mailbox_wait_sleeps_until_another_process_delivers_and_prints_only_the_final_batch() {
    let (f, exe, _host) = mailbox_wait_fixture();
    let mut child = spawn_mailbox_wait(&exe, &f, None);
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert!(
        child.try_wait().unwrap().is_none(),
        "an empty mailbox must keep waiting instead of returning an empty result"
    );
    let sent_at = std::time::Instant::now();
    let (ok, sent) = f.run_as(
        &exe,
        &[
            "mailbox",
            "send",
            "--session",
            "target",
            "--message",
            "跨进程投递",
        ],
        Some("sender"),
    );
    assert!(ok, "{sent}");
    let status = wait_for_exit(&mut child, std::time::Duration::from_secs(10));
    assert!(status.success());
    assert!(
        sent_at.elapsed() < std::time::Duration::from_secs(5),
        "delivery must wake the waiter promptly, not on a long period"
    );
    let stdout = child_stdout(&mut child);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "waiting must not print periodic output: {stdout}"
    );
    let value: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(value["data"]["status"], "messages");
    assert_eq!(value["data"]["items"][0]["body"], "跨进程投递");
    assert_eq!(value["data"]["unread"], 1);
}

#[test]
fn mailbox_wait_validates_limit_and_timeout_at_entry_instead_of_waiting() {
    let (f, exe, _host) = mailbox_wait_fixture();
    for limit in ["0", "101"] {
        let (ok, rejected) = f.run_as(
            &exe,
            &[
                "mailbox",
                "wait",
                "--session",
                "target",
                "--timeout",
                "1",
                "--limit",
                limit,
            ],
            Some("target"),
        );
        assert!(!ok, "limit {limit}: {rejected}");
        assert_eq!(rejected["error"]["code"], "invalid_arguments");
    }
    let (ok, rejected) = f.run_as(
        &exe,
        &[
            "mailbox",
            "wait",
            "--session",
            "target",
            "--timeout",
            "18446744073709551615",
        ],
        Some("target"),
    );
    assert!(!ok, "{rejected}");
    assert_eq!(rejected["error"]["code"], "invalid_arguments");
}

#[test]
fn mailbox_wait_reports_timeout_after_the_server_bound_without_empty_progress() {
    let (f, exe, _host) = mailbox_wait_fixture();
    let started = std::time::Instant::now();
    let (ok, waited) = f.run_as(
        &exe,
        &["mailbox", "wait", "--session", "target", "--timeout", "1"],
        Some("target"),
    );
    assert!(ok, "{waited}");
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(900),
        "the server-side bound must actually wait"
    );
    assert_eq!(waited["data"]["status"], "timeout");
    assert_eq!(waited["data"]["items"].as_array().unwrap().len(), 0);
    assert_eq!(waited["data"]["unread"], 0);
}

#[test]
#[cfg(unix)]
fn mailbox_wait_ends_as_cancelled_on_interrupt_and_keeps_unread_for_later_requests() {
    let (f, exe, _host) = mailbox_wait_fixture();
    let db = f.db.as_ref().unwrap();
    let mut child = spawn_mailbox_wait(&exe, &f, Some("60"));
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert!(
        child.try_wait().unwrap().is_none(),
        "the waiter must still be waiting when interrupted"
    );
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    assert_eq!(unsafe { kill(child.id() as i32, 2) }, 0, "SIGINT delivery");
    let status = wait_for_exit(&mut child, std::time::Duration::from_secs(5));
    assert!(!status.success());
    let value: Value = serde_json::from_str(&child_stdout(&mut child)).unwrap();
    assert_eq!(value["error"]["code"], "cancelled");
    db.mailbox_send("target", Some("sender"), "取消后投递不丢失")
        .unwrap();
    assert_eq!(
        db.mailbox_list("target", "unread", None, 50)
            .unwrap()
            .unread,
        1
    );
    let (ok, waited) = f.run_as(
        &exe,
        &["mailbox", "wait", "--session", "target", "--timeout", "30"],
        Some("target"),
    );
    assert!(ok, "{waited}");
    assert_eq!(waited["data"]["status"], "messages");
    assert_eq!(waited["data"]["items"][0]["body"], "取消后投递不丢失");
}

#[test]
fn mailbox_wait_fails_clearly_when_the_recipient_session_is_deleted_mid_wait() {
    let (f, exe, _host) = mailbox_wait_fixture();
    let db = f.db.as_ref().unwrap();
    let mut child = spawn_mailbox_wait(&exe, &f, Some("60"));
    std::thread::sleep(std::time::Duration::from_millis(800));
    db.write()
        .execute("DELETE FROM sessions WHERE id='target'", [])
        .unwrap();
    let status = wait_for_exit(&mut child, std::time::Duration::from_secs(5));
    assert!(!status.success());
    let value: Value = serde_json::from_str(&child_stdout(&mut child)).unwrap();
    assert_eq!(value["error"]["code"], "not_found");
}

#[test]
fn cli_current_session_extracts_shared_collaboration_messages_without_a_model() {
    let f = Fixture::managed();
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    let (_, created) = f.run(
        exe,
        &["task", "create", "--title", "Scope of current session"],
    );
    let id = created["data"]["task"]["id"].as_str().unwrap();
    let db = f.db.as_ref().unwrap();
    let timestamp = noending::storage::now();
    db.write().execute("INSERT INTO collaboration_rooms(id,task_id,selected_members,created_at,updated_at) VALUES(?1,?1,'[]',?2,?2)",rusqlite::params![id,timestamp]).unwrap();
    db.write().execute("INSERT INTO collaboration_runs(id,room_id,status,started_at) VALUES(?1,?1,'stopped',?2)",rusqlite::params![id,timestamp]).unwrap();
    db.write().execute("INSERT INTO collaboration_run_members(run_id,session_id,wake_method) VALUES(?1,'chief','desktop')",[id]).unwrap();
    db.write().execute("INSERT INTO collaboration_messages(id,room_id,run_id,seq,kind,body,created_at) VALUES('message',?1,?1,1,'text','Members agreed on the protocol',?2)",rusqlite::params![id,timestamp]).unwrap();
    db.set_setting("context.extraction", r#"{"tool":"none"}"#)
        .unwrap();
    let (ok, c) = f.run(
        exe,
        &["summary", "context", "task", id, "--mode", "regenerate"],
    );
    assert!(ok, "{c}");
    let cid = c["data"]["context_id"].as_str().unwrap();
    let (ok, page) = f.run(
        exe,
        &[
            "summary",
            "read",
            cid,
            "--input",
            &format!("task-{id}.jsonl"),
        ],
    );
    assert!(ok, "{page}");
    assert_eq!(
        page["data"]["records"][0]["record"]["title"],
        "Scope of current session"
    );
    assert_eq!(page["data"]["end"], true);
    assert_eq!(
        page["data"]["records"][1]["record"]["content"],
        "Members agreed on the protocol"
    );
    let file = f.root.join("submission.json");
    std::fs::write(&file,serde_json::json!({"reply":{"status":"completed"},"results":{format!("task-{id}"):{"summary":{"items":[{"title":"Confirmed collaboration decision","description":"Read from shared messages","details":[]}]}}}}).to_string()).unwrap();
    let args = [
        "summary",
        "submit",
        cid,
        "--file",
        file.to_str().unwrap(),
        "--request-id",
        "self-extraction",
    ];
    let mut incomplete = args[..5].to_vec();
    incomplete.extend(["--delegation", "missing-letter"]);
    let (ok, rejected) = f.run(exe, &incomplete);
    assert!(!ok);
    assert_eq!(rejected["error"]["code"], "invalid_arguments");
    incomplete.extend(["--from-session", "missing-session"]);
    let (ok, rejected) = f.run(exe, &incomplete);
    assert!(!ok);
    assert_eq!(rejected["error"]["code"], "identity_mismatch");
    let (ok, out) = f.run(exe, &args);
    assert!(ok, "{out}");
    assert_eq!(out["data"]["status"], "updated");
    let (ok, retry) = f.run(exe, &args);
    assert!(ok);
    assert_eq!(retry, out);
    let (ok, summary) = f.run(exe, &["task", "summary", id]);
    assert!(ok);
    assert_eq!(summary["data"]["processed_through_seq"], 1);
    assert_eq!(summary["data"]["pending_messages"], 0);
    assert_eq!(
        summary["data"]["summary"]["items"][0]["title"],
        "Confirmed collaboration decision"
    );
}

#[test]
fn progress_note_cli_appends_literal_text_and_replays_without_overwriting_existing_progress() {
    let mut f = Fixture::new();
    let db = f.db.as_ref().unwrap();
    db.write()
        .execute_batch(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
         VALUES ('worker','codex','worker','jsonl','/worker')",
        )
        .unwrap();
    f.host = Some(support::session_desktop(&f.home, &["worker"]));
    f.actor = Some("worker".into());
    let task =
        noending::workspace::workstream::create_workstream(db, "CLI notes", "goal", &[]).unwrap();
    let item = noending::workspace::task_items::create(
        db,
        &task.id,
        noending::workspace::task_items::CreateItem {
            title: "保留成果".into(),
            description: None,
        },
    )
    .unwrap();
    noending::workspace::task_items::append_note(db, &task.id, &item.id, "先前已核实的成果")
        .unwrap();
    let activity: String = db
        .read()
        .query_row(
            "SELECT created_at FROM task_activities WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
            [&task.id],
            |r| r.get(0),
        )
        .unwrap();
    let text = "--literal \"引号\" $(保留文字)\n验证边界";
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    let (ok, brief) = f.run(exe, &["task", "show", &task.id]);
    assert!(ok, "{brief}");
    assert_eq!(
        brief["data"],
        serde_json::json!({"task":{"id":task.id,"title":"CLI notes","description":"goal"}})
    );
    let (ok, list) = f.run(exe, &["task", "list", "--scope", "all"]);
    assert!(ok, "{list}");
    assert_eq!(
        list["data"]["items"][0],
        serde_json::json!({"id":task.id,"title":task.title,"updated_at":activity})
    );
    let (ok, summary) = f.run(exe, &["task", "summary", &task.id]);
    assert!(ok, "{summary}");
    assert_eq!(summary["data"]["id"], task.id);
    for args in [
        vec!["task", "project", "list", &task.id],
        vec!["task", "update", &task.id, "--title", "改目标"],
    ] {
        let (ok, response) = f.run(exe, &args);
        assert!(!ok, "{response}");
        assert_eq!(response["error"]["code"], "permission_denied");
    }
    let signed = format!("【会话 worker】 {text}");
    let (ok, forged) = f.run(
        exe,
        &[
            "task",
            "item",
            "note",
            &task.id,
            "--item-id",
            &item.id,
            "--text",
            "代写",
            "--author",
            "chief",
        ],
    );
    assert!(!ok);
    assert_eq!(forged["error"]["code"], "invalid_arguments");
    for exe in [env!("CARGO_BIN_EXE_ne"), env!("CARGO_BIN_EXE_noending")] {
        let (ok, out) = f.run(
            Path::new(exe),
            &[
                "task",
                "item",
                "note",
                &task.id,
                "--item-id",
                &item.id,
                "--text",
                text,
                "--request-id",
                "append-literal",
            ],
        );
        assert!(ok, "{out}");
        assert_eq!(out["data"]["revision"], 3);
        assert_eq!(
            out["data"]["details"],
            serde_json::json!(["先前已核实的成果", signed])
        );
    }
    let (ok, items) = f.run(
        Path::new(env!("CARGO_BIN_EXE_ne")),
        &["task", "item", "list", &task.id],
    );
    assert!(ok);
    assert_eq!(
        items["data"]["items"][0]["details"],
        serde_json::json!(["先前已核实的成果", signed])
    );
}

#[test]
fn collaboration_room_cli_queries_send_and_enforces_coordinator_stop() {
    let f = Fixture::new();
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    let (ok, missing) = f.run(exe, &["room", "resolve", "--task", "missing"]);
    assert!(!ok);
    assert_eq!(missing["error"]["code"], "session_access_required");
    let db = f.db.as_ref().unwrap();
    db.write()
        .execute_batch(
            "INSERT INTO workstreams(id,title,created_at,updated_at) VALUES('task1','协作任务','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');
             INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES
               ('coord','codex','nc','jsonl','/nc'),('peer','codex','np','jsonl','/np'),('outsider','codex','no','jsonl','/no');
             INSERT INTO projects(id,name,created_at,updated_at) VALUES ('room-project','Room project','now','now');
             INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES ('room-path','/room-fixture','room-project');
             UPDATE sessions SET workspace_path_id='room-path' WHERE id IN ('coord','peer');
             INSERT INTO workstream_projects(workstream_id,project_id) VALUES ('task1','room-project');",
        )
        .unwrap();
    use noending_lib::storage::collaboration::SelectedMember;
    let started = db
        .collaboration_start(
            "task1",
            &[
                SelectedMember {
                    session_id: "coord".into(),
                    wake_method: "desktop".into(),
                },
                SelectedMember {
                    session_id: "peer".into(),
                    wake_method: "desktop".into(),
                },
            ],
            Some("coord"),
            None,
            Some("开始吧"),
            "start-1",
        )
        .unwrap();
    let room = started.room.id.clone();
    let run = started.run.id.clone();

    let _host = support::session_desktop(&f.home, &["coord", "peer", "outsider"]);
    let (ok, view) = f.run_as(exe, &["room", "show", &room], Some("peer"));
    assert!(ok, "{view}");
    assert_eq!(view["data"]["run"]["status"], "starting");
    assert_eq!(view["data"]["members"].as_array().unwrap().len(), 2);
    assert_eq!(view["data"]["members"][0]["session_id"], "coord");
    assert_eq!(view["data"]["members"][0]["wake_method"], "desktop");

    let (ok, inbox) = f.run_as(
        exe,
        &["mailbox", "list", "--session", "coord", "--state", "unread"],
        Some("coord"),
    );
    assert!(ok, "{inbox}");
    let header = &inbox["data"]["items"][0];
    assert!(header.get("body").is_none());
    let (ok, letter) = f.run_as(
        exe,
        &[
            "mailbox",
            "read",
            "--message-id",
            header["id"].as_str().unwrap(),
        ],
        Some("coord"),
    );
    assert!(ok, "{letter}");
    let prompt = letter["data"]["body"].as_str().unwrap();
    assert!(
        prompt.contains(&run) && prompt.contains("NoEnding Skill 的协作指南"),
        "the invitation can be read in the member's mailbox: {inbox}"
    );

    let (ok, page) = f.run_as(
        exe,
        &["room", "messages", &room, "--run", &run],
        Some("peer"),
    );
    assert!(ok, "{page}");
    let items = page["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "start notice + first user message");
    assert_eq!(items[0]["kind"], "start");

    // Speaking requires a live participation: join first, then report.
    let join = ["room", "join", &room, "--run", &run];
    let (ok, denied) = f.run(exe, &join);
    assert!(!ok);
    assert_eq!(denied["error"]["code"], "session_access_required");
    let mut old = join.to_vec();
    old.extend(["--from-session", "coord"]);
    let (ok, denied) = f.run_as(exe, &old, Some("peer"));
    assert!(!ok);
    assert_eq!(denied["error"]["code"], "invalid_arguments");
    let (ok, joined) = f.run_as(exe, &["room", "join", &room, "--run", &run], Some("peer"));
    assert!(ok, "{joined}");
    assert!(
        joined["data"]["notice"]
            .as_str()
            .is_some_and(|n| n.contains("room wait")),
        "the join answer names the next action: {joined}"
    );

    let (ok, sent) = f.run_as(
        exe,
        &[
            "room",
            "send",
            &room,
            "--run",
            &run,
            "--message",
            "成员汇报",
        ],
        Some("peer"),
    );
    assert!(ok, "{sent}");
    assert_eq!(sent["data"]["sender_session_id"], "peer");

    let (ok, rejected) = f.run_as(
        exe,
        &[
            "room",
            "send",
            &room,
            "--run",
            &run,
            "--message",
            "外人发言",
        ],
        Some("outsider"),
    );
    assert!(!ok, "{rejected}");

    let (ok, denied) = f.run_as(exe, &["room", "stop", &room, "--run", &run], Some("peer"));
    assert!(!ok, "{denied}");
    assert_eq!(denied["error"]["code"], "operation_rejected");

    let (ok, stopped) = f.run_as(exe, &["room", "stop", &room, "--run", &run], Some("coord"));
    assert!(ok, "{stopped}");
    assert_eq!(stopped["data"]["run"]["status"], "stopped");
    let (ok, page) = f.run_as(exe, &["room", "messages", &room], Some("peer"));
    assert!(ok, "{page}");
    let last = page["data"]["items"].as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "stop");
    assert_eq!(last["sender_session_id"], "coord");

    let (ok, closed) = f.run_as(
        exe,
        &[
            "room",
            "send",
            &room,
            "--run",
            &run,
            "--message",
            "停后发言",
        ],
        Some("peer"),
    );
    assert!(!ok, "{closed}");
    assert_eq!(closed["error"]["code"], "run_inactive");
}

#[test]
fn collaboration_participation_survives_across_real_cli_processes() {
    let f = Fixture::new();
    let db = f.db.as_ref().unwrap();
    db.write()
        .execute_batch(
            "INSERT INTO workstreams(id,title,created_at,updated_at) VALUES('task1','协作任务','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');
             INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES
               ('coord','codex','nc','jsonl','/nc'),('peer','codex','np','jsonl','/np');
             INSERT INTO projects(id,name,created_at,updated_at) VALUES ('room-project','Room project','now','now');
             INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES ('room-path','/room-fixture','room-project');
             UPDATE sessions SET workspace_path_id='room-path' WHERE id IN ('coord','peer');
             INSERT INTO workstream_projects(workstream_id,project_id) VALUES ('task1','room-project');",
        )
        .unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    use noending_lib::storage::collaboration::SelectedMember;
    let started = db
        .collaboration_start(
            "task1",
            &[
                SelectedMember {
                    session_id: "coord".into(),
                    wake_method: "desktop".into(),
                },
                SelectedMember {
                    session_id: "peer".into(),
                    wake_method: "desktop".into(),
                },
            ],
            None,
            None,
            None,
            "start-1",
        )
        .unwrap();
    let room = started.room.id.clone();
    let run = started.run.id.clone();

    let _host = support::session_desktop(&f.home, &["coord", "peer"]);

    // Join in one process: the claim persists and the resident listener starts.
    let (ok, joined) = f.run_as(exe, &["room", "join", &room, "--run", &run], Some("peer"));
    assert!(ok, "{joined}");
    let lease = joined["data"]["connection_id"].as_str().unwrap();
    let listen = ["room", "listen", &room, "--run", &run, "--lease-id", lease];
    let (ok, denied) = f.run(exe, &listen);
    assert!(!ok);
    assert_eq!(denied["error"]["code"], "session_access_required");
    let (ok, denied) = f.run_as(exe, &listen, Some("coord"));
    assert!(!ok);
    assert_eq!(denied["error"]["code"], "identity_mismatch");

    // A second join reuses the resident lease across processes.
    let (ok, rejoined) = f.run_as(exe, &["room", "join", &room, "--run", &run], Some("peer"));
    assert!(ok, "{rejoined}");
    // A fresh lease is reused across processes: same connection id, and the
    // reusing joiner reports it so no second resident listener spawns.
    assert_eq!(rejoined["data"]["reused"], true);
    assert_eq!(
        joined["data"]["connection_id"], rejoined["data"]["connection_id"],
        "re-joining reuses the live lease"
    );

    // The lease is live right after joining (heartbeat written at claim).
    let (ok, view) = f.run_as(exe, &["room", "show", &room], Some("peer"));
    assert!(ok, "{view}");
    let member = view["data"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["session_id"] == "peer")
        .unwrap();
    assert_eq!(member["connection_state"], "connected");
    assert_eq!(member["phase"], Value::Null);

    // Cross a real heartbeat period. A timestamp written only by join is
    // insufficient proof that the spawned listener survived its parent.
    let first_heartbeat = member["last_heartbeat_at"].clone();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let (ok, current) = f.run_as(exe, &["room", "show", &room], Some("peer"));
        assert!(ok, "{current}");
        let peer = current["data"]["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["session_id"] == "peer")
            .unwrap();
        if peer["last_heartbeat_at"] != first_heartbeat {
            assert_eq!(peer["connection_state"], "connected");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "resident listener never renewed after join: {current}"
        );
    }

    // Controlled clock: a heartbeat older than the 30s window is disconnected.
    db.write()
        .execute(
            "UPDATE collaboration_participations SET last_heartbeat_at=?1",
            [chrono_now_minus(31)],
        )
        .unwrap();
    let (ok, view) = f.run_as(exe, &["room", "show", &room], Some("peer"));
    assert!(ok, "{view}");
    let member = view["data"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["session_id"] == "peer")
        .unwrap();
    assert_eq!(member["connection_state"], "disconnected");

    // Ack the start notice so nothing is pending, then wait with nothing
    // pending honours the server bound distinguishably.
    let (ok, acked) = f.run_as(
        exe,
        &["room", "ack", &room, "--run", &run, "--through-seq", "1"],
        Some("peer"),
    );
    assert!(ok, "{acked}");
    let (ok, waited) = f.run_as(
        exe,
        &["room", "wait", &room, "--run", &run, "--timeout", "1"],
        Some("peer"),
    );
    assert!(ok, "{waited}");
    assert_eq!(waited["data"]["status"], "timeout");

    // A delivery from another process wakes the waiter with the batch.
    db.collaboration_join(
        &room,
        &run,
        "coord",
        "cli",
        "cli-coord",
        &noending_lib::storage::now(),
    )
    .unwrap();
    let sent = db
        .collaboration_send(&room, &run, Some("coord"), "来自负责人", "m1")
        .unwrap();
    let (ok, waited) = f.run_as(
        exe,
        &["room", "wait", &room, "--run", &run, "--timeout", "10"],
        Some("peer"),
    );
    assert!(ok, "{waited}");
    assert_eq!(waited["data"]["status"], "messages");
    assert_eq!(waited["data"]["items"][0]["id"], sent.id);

    // Ack the handled position, then leave; the lease reports left.
    let (ok, acked) = f.run_as(
        exe,
        &[
            "room",
            "ack",
            &room,
            "--run",
            &run,
            "--through-seq",
            &sent.seq.to_string(),
        ],
        Some("peer"),
    );
    assert!(ok, "{acked}");
    let (ok, left) = f.run_as(exe, &["room", "leave", &room, "--run", &run], Some("peer"));
    assert!(ok, "{left}");
    let (ok, view) = f.run_as(exe, &["room", "show", &room], Some("peer"));
    assert!(ok, "{view}");
    let member = view["data"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["session_id"] == "peer")
        .unwrap();
    assert_eq!(member["connection_state"], "left");

    // A stopped run ends waits gracefully instead of erroring. The
    // coordinator joins first so its participation exists.
    db.collaboration_join(
        &room,
        &run,
        "coord",
        "cli",
        "cli-resident",
        &(chrono::Utc::now() - chrono::Duration::seconds(30)).to_rfc3339(),
    )
    .unwrap();
    db.collaboration_stop(&room, &run, None, "stop-1").unwrap();
    let (ok, waited) = f.run_as(
        exe,
        &["room", "wait", &room, "--run", &run, "--timeout", "5"],
        Some("coord"),
    );
    assert!(ok, "{waited}");
    assert_eq!(waited["data"]["status"], "stopped");
    //coord never joined; participation missing → join_required comes first
}

fn chrono_now_minus(seconds: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::seconds(seconds)).to_rfc3339()
}

#[test]
fn cli_session_start_forwards_working_directory_and_rejects_task_options() {
    use noending::session_control::{ControlCommand, DesktopHost};

    let mut f = Fixture::new();
    support::workspace_manager(f.db.as_ref().unwrap(), &f.home, "chief");
    support::register_directory(
        f.db.as_ref().unwrap(),
        &f.home,
        &f.root.canonicalize().unwrap(),
    );
    f.actor = Some("chief".into());
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    let cwd = f.root.to_str().unwrap();
    let (success, missing) = f.run(exe, &["session", "new", "--tool", "pi"]);
    assert!(!success);
    assert_eq!(missing["error"]["code"], "invalid_arguments");
    assert!(missing["error"]["message"]
        .as_str()
        .unwrap()
        .contains("cwd"));
    let (success, unsupported) = f.run(exe, &["assistant", "list"]);
    assert!(!success, "{unsupported}");
    assert_eq!(unsupported["error"]["code"], "invalid_arguments");

    let (success, unsupported) = f.run(
        exe,
        &[
            "session",
            "new",
            "--agent-id",
            "project-id",
            "--tool",
            "pi",
            "--cwd",
            cwd,
        ],
    );
    assert!(!success, "{unsupported}");
    assert_eq!(unsupported["error"]["code"], "invalid_arguments");
    assert!(unsupported["error"]["message"]
        .as_str()
        .unwrap()
        .contains("agent-id"));

    let (success, unsupported) = f.run(
        exe,
        &[
            "session", "new", "--tool", "pi", "--task", "task-id", "--cwd", cwd,
        ],
    );
    assert!(!success, "{unsupported}");
    assert_eq!(unsupported["error"]["code"], "invalid_arguments");
    assert!(unsupported["error"]["message"]
        .as_str()
        .unwrap()
        .contains("task"));

    let _host = DesktopHost::start(&f.home, |command, caller| match command {
        ControlCommand::VerifyAgentSession { access }
            if caller.as_deref() == Some("chief") && access == "test-access-chief" =>
        {
            Ok(serde_json::json!({"session_id":"chief","identity_revision":0,"agent_id":null}))
        }
        ControlCommand::Start(options) => Ok(serde_json::to_value(options).unwrap()),
        _ => panic!("unexpected control request"),
    })
    .unwrap();
    let (success, started) = f.run(
        exe,
        &[
            "session",
            "new",
            "--cwd",
            cwd,
            "--tool",
            "pi",
            "--model",
            "one-time-model",
        ],
    );
    assert!(success, "{started}");
    assert_eq!(
        started["data"]["cwd"],
        noending_lib::workspace::resolver::physical_directory(cwd).unwrap()
    );
    assert_eq!(started["data"]["tool"], "pi");
    assert_eq!(started["data"]["runtime"]["model"], "one-time-model");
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
fn agent_session_start_requires_chief_for_others_and_no_caller_supplied_launch_context() {
    use noending::{
        agent::{self, TeamEdit},
        workspace::workstream::create_workstream,
    };
    let f = Fixture::new();
    let db = f.db.as_ref().unwrap();
    support::workspace_manager(db, &f.home, "chief");
    let preset = |name: &str| {
        db.get_setting(&format!("agent.preset.{name}.id"))
            .unwrap()
            .unwrap()
    };
    let member = preset("ned");
    let ordinary = f.root.join("ordinary");
    std::fs::create_dir(&ordinary).unwrap();
    let project = support::register_directory(db, &f.home, &ordinary.canonicalize().unwrap());
    let task = create_workstream(
        db,
        "调度边界",
        "",
        std::slice::from_ref(&project.project_id),
    )
    .unwrap();
    let team = || {
        serde_json::to_value(agent::list_teams(db, &f.home).unwrap()).unwrap()["teams"][0].clone()
    };
    for (name, kind, target) in [
        ("tet", "project_lead", &project.project_id),
        ("iris", "task_lead", &task.id),
    ] {
        let agent = preset(name);
        let current = team();
        let seat = current["positions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == kind && p["target_id"] == target.as_str())
            .unwrap();
        let edit = TeamEdit::Appoint {
            position_id: serde_json::from_value(seat["id"].clone()).unwrap(),
            agent_id: agent.parse().unwrap(),
        };
        agent::change_team(db, &f.home, serde_json::from_value(current).unwrap(), edit).unwrap();
    }
    for name in ["tet", "iris", "quinn"] {
        let inserted = db.write().execute(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
             SELECT ?1,'codex',?1,'jsonl',?1,workspace_path_id FROM project_agents WHERE agent_id=?2",
            [name, &preset(name)],
        ).unwrap();
        assert_eq!(inserted, 1);
    }
    let peer = db
        .upsert_logical_session_unchecked(
            noending::domain::AgentTool::Codex,
            "peer",
            None,
            Some(&project.canonical_path),
            Some(&project.id),
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let _host = support::session_desktop(&f.home, &["chief", "tet", "iris", "quinn", &peer]);
    let exe = Path::new(env!("CARGO_BIN_EXE_ne"));
    let reject = |actor: &str, target: &str, args: &[&str], code: &str| {
        let mut command = vec!["agent", "start", target];
        command.extend_from_slice(args);
        let (ok, result) = f.run_as(exe, &command, Some(actor));
        assert!(!ok, "{result}");
        assert_eq!(
            result["error"]["code"], code,
            "{actor} {command:?}: {result}"
        );
    };
    let valid = ["--tool", "codex", "--message", "验证团队调度"];
    for actor in ["tet", "iris", "quinn", &peer] {
        reject(actor, &member, &valid, "permission_denied");
    }
    reject(
        "chief",
        &noending::storage::new_id(),
        &valid,
        "permission_denied",
    );
    reject("chief", "not-an-id", &valid, "invalid_arguments");
    for args in [
        &["--tool", "codex"][..],
        &["--message", "任务"],
        &["--tool", "codex", "--message", "  "],
        &["--tool", "unknown", "--message", "任务"],
    ] {
        reject("chief", &member, args, "invalid_arguments");
    }
    for extra in [
        ["--cwd", project.canonical_path.as_str()],
        ["--runtime", "{}"],
        ["--from-session-id", "chief"],
        ["--sender-agent-id", &member],
        ["--file", "another.txt"],
    ] {
        let mut args = valid.to_vec();
        args.extend(extra);
        reject("chief", &member, &args, "invalid_arguments");
    }
    let current = team();
    let chief = current["positions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "chief")
        .unwrap();
    let edit = TeamEdit::Dismiss {
        position_id: serde_json::from_value(chief["id"].clone()).unwrap(),
        agent_id: preset("mora").parse().unwrap(),
    };
    agent::change_team(db, &f.home, serde_json::from_value(current).unwrap(), edit).unwrap();
    reject("chief", &member, &valid, "permission_denied");
}
