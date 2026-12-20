use super::*;
use crate::domain::{AgentTool, ParsedSessionMessage, SessionMessageRole, SourceCursorUpdate};
use crate::storage::{now, Db};
use crate::workspace::home::NoEndingHome;
use std::sync::Arc;

#[test]
fn launch_failures_distinguish_io_rejection_from_an_initial_message_that_may_have_started() {
    let unsent = CliError::from(crate::error::AppError::Io(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "agent executable missing",
    )));
    assert_eq!(unsent.code, "io_error");
    let uncertain = CliError::from(crate::error::AppError::AgentLaunchUncertain(
        "setup failed after process creation".into(),
    ));
    assert_eq!(uncertain.code, "delivery_uncertain");
}

struct Fixture {
    root: PathBuf,
    home: NoEndingHome,
    db: Option<Arc<Db>>,
    actor: std::cell::OnceCell<String>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("noending-cli-{}", crate::storage::new_id()));
        let home = NoEndingHome::new(root.join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Arc::new(Db::open(&home.db_path).unwrap());
        Self {
            root,
            home,
            db: Some(db),
            actor: Default::default(),
        }
    }
    fn managed() -> Self {
        let f = Self::new();
        let agent = uuid::Uuid::new_v4();
        let directory = crate::agent::directory(&f.home).join(agent.to_string());
        std::fs::create_dir_all(&directory).unwrap();
        let layer = crate::workspace::wiring::WorkspaceLayer::new(&f.home);
        let observation = layer
            .projection()
            .observer()
            .observe(directory.to_str().unwrap());
        let path = f
            .db()
            .tx(|tx| crate::workspace::project::create_profile_directory_conn(tx, &observation))
            .unwrap();
        crate::storage::agent_profiles::register(&f.db().write(), agent, &path).unwrap();
        f.db()
            .set_setting(crate::agent::MORA_PRESET_ID, &agent.to_string())
            .unwrap();
        f.db().write().execute(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
             VALUES ('manager','codex','manager','jsonl','manager',?1)",
            [path.id],
        ).unwrap();
        f.actor.set("manager".into()).unwrap();
        f
    }
    fn register(&self, directory: &Path) -> crate::domain::WorkspacePath {
        let layer = crate::workspace::wiring::WorkspaceLayer::new(&self.home);
        let projection = layer.projection();
        let observation = projection.observer().observe(directory.to_str().unwrap());
        crate::workspace::project::ensure_workspace_path(
            self.db(),
            &observation,
            projection.policy(),
        )
        .unwrap()
    }
    fn db(&self) -> &Db {
        self.db.as_ref().unwrap()
    }
    fn call(&self, args: &[&str]) -> CliResult<Value> {
        let mut argv = vec![
            "--home".into(),
            self.home.root.to_string_lossy().into_owned(),
        ];
        argv.extend(args.iter().map(|s| s.to_string()));
        let Some(actor) = self.actor.get() else {
            return execute(&argv);
        };
        match arguments::parse(&argv)? {
            arguments::Invocation::Request {
                command,
                request_id,
                ..
            } => {
                let service = service::Service::from_verified_host(
                    &self.home,
                    self.db.as_ref().unwrap().clone(),
                    actor.clone(),
                )?;
                let mut result = service.dispatch(serde_json::from_value(command)?)?;
                if let Some(id) = request_id {
                    result["request_id"] = json!(id);
                }
                Ok(result)
            }
            other => execute_invocation(other),
        }
    }
    fn session(&self) -> String {
        let id = self
            .db()
            .upsert_logical_session(
                AgentTool::Codex,
                &crate::storage::new_id(),
                None,
                Some("测试会话"),
                None,
                None,
                None,
                None,
                None,
                "test",
                "/test/source",
                &json!({}),
            )
            .unwrap()
            .0;
        let directory = self.root.join("fixture-project");
        std::fs::create_dir_all(&directory).unwrap();
        let path = self.register(&directory).id;
        self.actor.get_or_init(|| id.clone());
        crate::storage::session_paths::attach_session_workspace_path_conn(
            &self.db().write(),
            &id,
            Some(&path),
        )
        .unwrap();
        self.ingest(&id, &format!("{}乙", "甲".repeat(2000)), "m1", 0);
        id
    }
    fn ingest(&self, id: &str, content: &str, message: &str, offset: u64) {
        self.db()
            .commit_ingest(
                id,
                &[ParsedSessionMessage {
                    source_message_id: Some(message.into()),
                    role: SessionMessageRole::User,
                    ts: Some(now()),
                    content: content.into(),
                }],
                &SourceCursorUpdate {
                    file_identity: "test".into(),
                    generation: 0,
                    byte_offset: offset + 100,
                    last_seen_size: offset + 100,
                    mtime: None,
                    start_byte_offset: offset,
                    prefix_hash: String::new(),
                },
            )
            .unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.db.take());
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
#[test]
fn cli_resolves_exact_native_identity_across_agents_and_archive_states() {
    let f = Fixture::new();
    let sid = f.session();
    let session = f.db().get_session(&sid).unwrap().unwrap();
    let native = &session.root_native_session_id;
    let other = f
        .db()
        .upsert_logical_session(
            AgentTool::ClaudeCode,
            native,
            None,
            Some("同原生 ID 的其他 运行工具"),
            None,
            None,
            None,
            None,
            None,
            "test",
            "/test/other",
            &json!({}),
        )
        .unwrap()
        .0;
    crate::storage::session_paths::attach_session_workspace_path_conn(
        &f.db().write(),
        &other,
        session.workspace_path_id.as_deref(),
    )
    .unwrap();
    let resolve = || {
        f.call(&[
            "session",
            "resolve",
            "--tool",
            "codex",
            "--native-id",
            native,
        ])
        .unwrap()
    };
    let found = resolve();
    assert_eq!(found["id"], sid);
    assert_eq!(found["tool"], "codex");
    assert_eq!(found["native_id"], *native);
    assert_eq!(found["project_id"], session.project_id.unwrap());
    assert!(found["archived_at"].is_null());
    crate::lifecycle::archive_session(f.db(), &sid).unwrap();
    let archived = resolve();
    assert_eq!(archived["id"], sid);
    assert!(archived["archived_at"].is_string());
    for spelling in ["claude", "claude_code"] {
        assert_eq!(
            f.call(&[
                "session",
                "resolve",
                "--tool",
                spelling,
                "--native-id",
                native
            ])
            .unwrap()["id"],
            other
        );
    }
    for (agent, id) in [
        ("pi", native.as_str()),
        ("codex", sid.as_str()),
        ("codex", "unseen-native"),
    ] {
        assert_eq!(
            f.call(&["session", "resolve", "--tool", agent, "--native-id", id])
                .unwrap_err()
                .code,
            "not_found"
        );
    }
    for args in [
        vec!["session", "resolve", "--native-id", native],
        vec!["session", "resolve", "--tool", "codex"],
        vec![
            "session",
            "resolve",
            "--tool",
            "unknown",
            "--native-id",
            native,
        ],
        vec!["session", "resolve", "--tool", "codex", "--native-id", " "],
    ] {
        assert_eq!(f.call(&args).unwrap_err().code, "invalid_arguments");
    }
    let separate = Fixture::new();
    separate.session();
    assert_eq!(
        separate
            .call(&[
                "session",
                "resolve",
                "--tool",
                "codex",
                "--native-id",
                native
            ])
            .unwrap_err()
            .code,
        "not_found"
    );
}

#[test]
fn cli_history_pages_messages_and_continues_long_content_across_appends() {
    let f = Fixture::new();
    let id = f.session();
    f.ingest(&id, "第二条", "m2", 100);
    f.ingest(&id, "第三条", "m3", 200);
    let first = f
        .call(&["session", "messages", &id, "--limit", "2"])
        .unwrap();
    assert_eq!(first["messages"].as_array().unwrap().len(), 2);
    assert_eq!(first["messages"][0]["sequence"], 2);
    assert_eq!(first["messages"][1]["content"], "第三条");
    let cursor = first["next_cursor"].as_str().unwrap();
    f.ingest(&id, "查询开始后新增", "m4", 300);
    let next = f
        .call(&["session", "messages", &id, "--cursor", cursor])
        .unwrap();
    assert_eq!(next["through_sequence"], 3);
    assert_eq!(next["messages"].as_array().unwrap().len(), 1);
    assert_eq!(next["messages"][0]["sequence"], 1);
    assert_eq!(next["messages"][0]["content"], "甲".repeat(2000));
    assert_eq!(next["messages"][0]["truncated"], true);
    assert!(next["next_cursor"].is_null());
    let body_cursor = next["messages"][0]["next_content_cursor"].as_str().unwrap();
    let body = f
        .call(&["session", "messages", &id, "--content-cursor", body_cursor])
        .unwrap();
    assert_eq!(body["message"]["content"], "乙");
    assert_eq!(
        body["message"]["message_id"],
        next["messages"][0]["message_id"]
    );
    assert_eq!(body["message"]["truncated"], false);
    assert!(body["message"]["next_content_cursor"].is_null());

    let range = f
        .call(&[
            "session", "messages", &id, "--from", "2", "--to", "3", "--limit", "1",
        ])
        .unwrap();
    assert_eq!(range["messages"][0]["content"], "第二条");
    let next_range = f
        .call(&[
            "session",
            "messages",
            &id,
            "--cursor",
            range["next_cursor"].as_str().unwrap(),
        ])
        .unwrap();
    assert_eq!(next_range["messages"][0]["content"], "第三条");
    assert!(next_range["next_cursor"].is_null());
    let search = f
        .call(&["session", "search", &id, "--query", "甲乙"])
        .unwrap();
    assert_eq!(search["items"].as_array().unwrap().len(), 1);
    assert_eq!(search["items"][0]["sequence"], 1);
    assert!(search["items"][0]["snippet"]
        .as_str()
        .unwrap()
        .contains("甲乙"));
    let all = f.call(&["session", "messages", &id]).unwrap();
    assert_eq!(all["through_sequence"], 4);
    let other = f.session();
    assert_eq!(
        f.call(&["session", "messages", &other, "--limit", "1"])
            .unwrap()["messages"][0]["sequence"],
        1
    );
    assert_eq!(
        f.call(&["session", "messages", &other, "--cursor", cursor])
            .unwrap_err()
            .code,
        "invalid_cursor"
    );
    f.ingest(&id, "历史改写", "replacement", 0);
    assert_eq!(
        f.call(&["session", "messages", &id, "--cursor", cursor])
            .unwrap_err()
            .code,
        "stale_cursor"
    );
    assert_eq!(
        f.call(&["session", "messages", &id, "--content-cursor", body_cursor])
            .unwrap_err()
            .code,
        "stale_cursor"
    );
}

#[test]
fn cli_write_retries_reuse_receipts_and_reject_a_different_operation() {
    let f = Fixture::managed();
    let args = [
        "task",
        "create",
        "--title",
        "Receipt task",
        "--request-id",
        "task-1",
    ];
    let first = f.call(&args).unwrap();
    let second = f.call(&args).unwrap();
    assert_eq!(first["task"]["id"], second["task"]["id"]);
    assert_eq!(first["request_id"], "task-1");
    assert_eq!(
        f.call(&["task", "list"]).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let receipt = f.call(&["request", "show", "task-1"]).unwrap();
    assert_eq!(receipt["status"], "completed");
    assert_eq!(receipt["response"]["ok"], true);
    assert_eq!(
        receipt["response"]["data"]["task"]["id"],
        first["task"]["id"]
    );
    assert_eq!(
        f.call(&[
            "task",
            "create",
            "--title",
            "Other task",
            "--request-id",
            "task-1"
        ])
        .unwrap_err()
        .code,
        "request_conflict"
    );
    assert_eq!(
        f.call(&["task", "list"]).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let task = first["task"]["id"].as_str().unwrap();
    let item = crate::workspace::task_items::create(
        f.db(),
        task,
        crate::workspace::task_items::CreateItem {
            title: "Receipt progress".into(),
            description: None,
        },
    )
    .unwrap();
    let patch = f.root.join("receipt-work.json");
    std::fs::write(&patch, r#"{"description":"Verified scope"}"#).unwrap();
    let patch = patch.to_str().unwrap();
    let args = [
        "task",
        "item",
        "update",
        task,
        "--item-id",
        &item.id,
        "--revision",
        "99",
        "--file",
        patch,
        "--request-id",
        "future-revision",
    ];
    assert_eq!(f.call(&args).unwrap_err().code, "stale_result");
    assert_eq!(
        f.call(&["request", "show", "future-revision"]).unwrap()["response"]["error"]["code"],
        "stale_result"
    );
    f.call(&[
        "task",
        "item",
        "update",
        task,
        "--item-id",
        &item.id,
        "--revision",
        "1",
        "--file",
        patch,
    ])
    .unwrap();
    assert_eq!(f.call(&args).unwrap_err().code, "stale_result");
    assert_eq!(
        f.call(&[
            "task",
            "item",
            "update",
            task,
            "--item-id",
            &item.id,
            "--revision",
            "2",
            "--file",
            patch,
            "--request-id",
            "fresh-edit"
        ])
        .unwrap()["revision"],
        3
    );
}
#[test]
fn cli_lists_paginate_without_losing_sessions() {
    let f = Fixture::new();
    let sid = f.session();
    let other = f.session();
    let first = f.call(&["session", "list", "--limit", "1"]).unwrap();
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = f
        .call(&["session", "list", "--limit", "1", "--cursor", cursor])
        .unwrap();
    let mut ids = vec![
        first["items"][0]["id"].as_str().unwrap().to_string(),
        second["items"][0]["id"].as_str().unwrap().to_string(),
    ];
    ids.sort();
    let mut expected = vec![sid.clone(), other];
    expected.sort();
    assert_eq!(ids, expected);
    assert_eq!(second["end"], true);
    assert_eq!(
        f.call(&["session", "count"]).unwrap(),
        json!({"kind":"session","scope":"unarchived","count":2})
    );
    let claude = f
        .db()
        .upsert_logical_session(
            AgentTool::ClaudeCode,
            "cli-claude",
            None,
            Some("Claude 会话"),
            None,
            None,
            None,
            None,
            None,
            "test",
            "/test/claude",
            &json!({}),
        )
        .unwrap()
        .0;
    let path = f.db().get_session(&sid).unwrap().unwrap().workspace_path_id;
    crate::storage::session_paths::attach_session_workspace_path_conn(
        &f.db().write(),
        &claude,
        path.as_deref(),
    )
    .unwrap();
    for spelling in ["claude", "claude_code"] {
        let result = f.call(&["session", "list", "--tool", spelling]).unwrap();
        assert_eq!(result["items"].as_array().unwrap().len(), 1);
        assert_eq!(result["items"][0]["id"], claude);
        assert_eq!(
            f.call(&["session", "count", "--tool", spelling]).unwrap()["count"],
            1
        );
    }
    crate::lifecycle::archive_session(f.db(), &sid).unwrap();
    assert_eq!(f.call(&["session", "count"]).unwrap()["count"], 2);
    assert_eq!(
        f.call(&["session", "count", "--scope", "all"]).unwrap()["count"],
        3
    );
    assert_eq!(
        f.call(&["session", "count", "--scope", "archived"])
            .unwrap()["count"],
        1
    );
    assert_eq!(
        f.call(&["session", "count", "--limit", "1"])
            .unwrap_err()
            .code,
        "invalid_arguments"
    );
}
#[test]
fn cli_help_and_standalone_status_do_not_need_a_desktop_connection() {
    assert!(execute(&["--help".into()]).unwrap()["usage"].is_array());
    let f = Fixture::new();
    assert_eq!(
        f.call(&["status"]).unwrap()["home"],
        f.home.root.to_str().unwrap()
    );
    for args in [
        vec!["job", "list"],
        vec!["status", "--connection", "unused"],
        vec!["extraction", "inputs"],
        vec!["extraction", "submit", "--connection", "unused"],
    ] {
        assert_eq!(f.call(&args).unwrap_err().code, "invalid_arguments");
    }
}

#[test]
fn cli_project_reads_and_task_project_edits_keep_unconsumed_material_pending() {
    let mut f = Fixture::managed();
    let directory = f.root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    let path = f.register(&directory);
    let task = f
        .call(&[
            "task",
            "create",
            "--title",
            "项目任务",
            "--project",
            &path.project_id,
        ])
        .unwrap();
    let tid = task["task"]["id"].as_str().unwrap();

    let pid = &path.project_id;
    let sid = f.session();
    f.db()
        .tx(|tx| {
            crate::storage::session_paths::attach_session_workspace_path_conn(
                tx,
                &sid,
                Some(&path.id),
            )
        })
        .unwrap();
    link_project(&f, tid, &sid);
    assert!(f.call(&["project", "list"]).unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == *pid));
    assert_eq!(
        f.call(&["task", "list", "--project", pid]).unwrap()["items"][0]["id"],
        tid
    );
    assert_eq!(
        f.call(&["session", "list", "--project", pid]).unwrap()["items"][0]["id"],
        sid
    );
    assert_eq!(
        f.call(&["project", "show", pid]).unwrap()["paths"][0]["canonical_path"],
        directory.to_str().unwrap()
    );
    f.ingest(&sid, "projectquery unique", "m2", 100);
    // Both an active agent and a session in the project may search its messages.
    assert_eq!(
        f.call(&["search", "--query", "projectquery", "--project", pid])
            .unwrap()["items"][0]["session_id"],
        sid
    );
    f.actor = sid.clone().into();
    let hits = f
        .call(&[
            "search",
            "--query",
            "projectquery",
            "--project",
            pid,
            "--tool",
            "codex",
        ])
        .unwrap();
    assert_eq!(hits["items"].as_array().unwrap().len(), 1);
    assert_eq!(hits["items"][0]["session_id"], sid);
    assert_eq!(hits["items"][0]["sequence"], 2);
    assert_eq!(
        f.call(&[
            "search",
            "--query",
            "projectquery",
            "--project",
            pid,
            "--tool",
            "claude"
        ])
        .unwrap()["items"],
        json!([])
    );
    for (kind, title, id) in [
        ("session", "测试", sid.as_str()),
        ("task", "项目任务", tid),
        ("project", "project", pid.as_str()),
    ] {
        let found = f
            .call(&[
                kind,
                "list",
                "--title",
                title,
                "--path",
                directory.to_str().unwrap(),
            ])
            .unwrap();
        assert_eq!(found["items"].as_array().unwrap().len(), 1);
        assert_eq!(found["items"][0]["id"], id);
        assert_eq!(
            f.call(&[kind, "list", "--title", "不存在的名称"]).unwrap()["items"],
            json!([])
        );
    }
    for (kind, id) in [("task", tid), ("project", pid.as_str())] {
        seed_summary(
            f.db(),
            kind,
            id,
            1,
            crate::domain::Summary::single("项目结论"),
        )
        .unwrap();
        let view = f.call(&[kind, "summary", id]).unwrap();
        assert_eq!(view["revision"], 1);
        assert_eq!(view["pending"], kind == "project");
    }

    assert!(
        crate::storage::project_context_repo::frontiers(&f.db().read(), pid)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn cli_global_search_filters_before_paging_and_excludes_retired_messages() {
    let f = Fixture::new();
    let target = f.session();
    let archived = f.session();
    f.ingest(&target, "needle_first 100%", "m2", 100);
    f.ingest(&target, "needle_second", "m3", 200);
    f.ingest(&target, "prefixneedlesuffix", "m4", 300);
    f.ingest(&archived, "needle_archived", "m2", 100);
    f.db()
        .write()
        .execute(
            "UPDATE sessions SET archived_at=?1 WHERE id=?2",
            rusqlite::params![now(), archived],
        )
        .unwrap();
    let project = f
        .db()
        .get_session(&target)
        .unwrap()
        .unwrap()
        .project_id
        .unwrap();
    let first = f
        .call(&[
            "search",
            "--query",
            "needle",
            "--project",
            &project,
            "--limit",
            "1",
        ])
        .unwrap();
    assert_eq!(first["items"][0]["session_id"], target);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = f
        .call(&[
            "search",
            "--query",
            "needle",
            "--project",
            &project,
            "--limit",
            "1",
            "--cursor",
            cursor,
        ])
        .unwrap();
    assert_eq!(second["end"], true);
    let mut sequences = vec![
        first["items"][0]["sequence"].as_i64().unwrap(),
        second["items"][0]["sequence"].as_i64().unwrap(),
    ];
    sequences.sort();
    assert_eq!(sequences, vec![2, 3]);
    assert_eq!(
        f.call(&["search", "--query", "needle", "--cursor", cursor])
            .unwrap_err()
            .code,
        "invalid_cursor"
    );
    let archived_hits = f
        .call(&["search", "--query", "needle", "--scope", "archived"])
        .unwrap();
    assert_eq!(archived_hits["items"].as_array().unwrap().len(), 1);
    assert_eq!(archived_hits["items"][0]["session_id"], archived);
    assert_eq!(
        f.call(&["search", "--query", "%", "--project", &project])
            .unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        f.call(&["session", "list", "--title", "%"]).unwrap()["items"],
        json!([])
    );
    f.ingest(&target, "replacement", "new", 0);
    assert_eq!(
        f.call(&["search", "--query", "needle", "--project", &project])
            .unwrap()["items"],
        json!([])
    );
}

#[test]
fn task_decision_only_exposes_room_reference_to_its_run_members() {
    let f = Fixture::managed();
    let task = f.call(&["task", "create", "--title", "计划"]).unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    f.db()
        .write()
        .execute(
            "INSERT INTO collaboration_rooms(id,task_id,selected_members,created_at,updated_at)
         VALUES('room',?1,'[]','now','now')",
            [&task],
        )
        .unwrap();
    f.db()
        .write()
        .execute_batch(
            "INSERT INTO collaboration_runs(id,room_id,status,started_at)
         VALUES('run','room','active','now');
         INSERT INTO collaboration_messages(id,room_id,run_id,seq,kind,body,created_at)
         VALUES('msg','room','run',7,'text','private conversation','now')",
        )
        .unwrap();
    let decide = || {
        f.call(&[
            "task",
            "space",
            "write",
            &task,
            "--input",
            r#"{"kind":"decision","text":"采用方案一","room_id":"room","message_seq":7}"#,
        ])
    };
    let history = || {
        f.call(&[
            "task",
            "space",
            "read",
            &task,
            "--input",
            r#"{"kind":"history"}"#,
        ])
        .unwrap()["activities"][0]["data"]
            .clone()
    };
    assert_eq!(decide().unwrap_err().code, "permission_denied");
    f.db()
        .write()
        .execute(
            "INSERT INTO collaboration_run_members(run_id,session_id,wake_method)
        VALUES('run','manager','terminal')",
            [],
        )
        .unwrap();
    decide().unwrap();
    assert_eq!(history()["message_seq"], 7);
    f.db()
        .write()
        .execute(
            "DELETE FROM collaboration_run_members WHERE run_id='run'",
            [],
        )
        .unwrap();
    assert_eq!(history(), json!({"text":"采用方案一"}));
}

#[test]
fn cli_task_space_pages_the_latest_activity_and_recovers_committed_results() {
    use sha2::{Digest, Sha256};
    let f = Fixture::managed();
    let create = |title| {
        f.call(&["task", "create", "--title", title]).unwrap()["task"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let a = create("前端");
    let b = create("服务");
    let page = |after: i64| {
        f.call(&[
            "task",
            "space",
            "read",
            "--input",
            &json!({"kind":"changes","limit":1,"after":after}).to_string(),
        ])
        .unwrap()
    };
    let first = page(0);
    assert_eq!(first["has_more"], true);
    assert_eq!(first["items"][0]["id"], a);
    let second = page(first["cursor"].as_i64().unwrap());
    assert_eq!(second["has_more"], false);
    assert_eq!(second["items"][0]["id"], b);
    let cursor = second["cursor"].as_i64().unwrap();
    assert_eq!(page(cursor)["items"], json!([]));
    let idle = f
        .call(&[
            "task",
            "space",
            "read",
            "--input",
            r#"{"kind":"changes","view":"executing"}"#,
        ])
        .unwrap();
    assert_eq!(idle["items"], json!([]));
    assert_eq!(
        idle["cursor"], cursor,
        "a filtered final page skips unrelated changes"
    );
    let config =
        json!({"kind":"configure","priority":"urgent","criteria":"交付验收","status":"active"})
            .to_string();
    let args = [
        "task",
        "space",
        "write",
        &a,
        "--request-id",
        "configure-once",
        "--input",
        &config,
    ];
    let reply = f.call(&args).unwrap();
    let info = f.call(&["task", "space", "read", &a]).unwrap();
    assert_eq!(info["criteria"], "交付验收");
    assert_eq!(page(cursor)["items"][0]["priority"], "urgent");

    // Recreate the crash window after SQL commit and before receipt finalization.
    let path = f
        .home
        .runtime_dir
        .join("cli-requests/sessions")
        .join(format!("{:x}", Sha256::digest(b"manager")))
        .join(format!("{:x}.json", Sha256::digest(b"configure-once")));
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["result"] = Value::Null;
    std::fs::write(&path, record.to_string()).unwrap();
    let found = f.call(&["request", "show", "configure-once"]).unwrap();
    assert_eq!(found["status"], "completed");
    assert_eq!(
        found["response"]["data"]["activity_id"],
        reply["activity_id"]
    );
    assert_eq!(f.call(&args).unwrap(), reply);
    let mut conflict = args;
    conflict[3] = &b;
    assert_eq!(f.call(&conflict).unwrap_err().code, "request_conflict");
    assert_eq!(page(cursor)["cursor"], reply["activity_id"]);

    let path = f.root.join("action.json");
    std::fs::write(
        &path,
        json!({"kind":"save_document","title":"计划","body":"# 方案\n可验收","item_ids":[]})
            .to_string(),
    )
    .unwrap();
    let doc = f
        .call(&[
            "task",
            "space",
            "write",
            &a,
            "--file",
            path.to_str().unwrap(),
        ])
        .unwrap();
    assert_eq!(doc["version"], 1);
    let docs = f
        .call(&[
            "task",
            "space",
            "read",
            &a,
            "--input",
            r#"{"kind":"documents","search":"验收"}"#,
        ])
        .unwrap();
    assert_eq!(docs["items"][0]["id"], doc["id"]);
    assert!(docs["items"][0].get("body").is_none());
    f.call(&["task", "archive", &a]).unwrap();
    assert_eq!(page(cursor)["items"][0]["visibility"], "archived");
    assert_eq!(f.call(&args).unwrap_err().code, "permission_denied");
    assert!(f
        .call(&[
            "task",
            "space",
            "read",
            &a,
            "--input",
            r#"{"kind":"changes"}"#
        ])
        .is_err());
    assert!(f.call(&["task", "space", "write", &a]).is_err());
}

#[test]
fn cli_task_partial_edits_and_archive_preserve_task_and_session_data() {
    let mut f = Fixture::managed();
    let task = f
        .call(&[
            "task",
            "create",
            "--title",
            "OldTaskMarker",
            "--description",
            "KeepDescriptionMarker",
        ])
        .unwrap();
    let tid = task["task"]["id"].as_str().unwrap();
    let sid = f.session();
    link_project(&f, tid, &sid);
    assert_eq!(
        f.call(&["task", "archive", tid]).unwrap()["task"]["visibility"],
        "archived"
    );
    let args = [
        "task",
        "update",
        tid,
        "--title",
        "NewTaskMarker",
        "--request-id",
        "task-patch",
    ];
    assert!(f.call(&args[..5]).is_err());
    assert_eq!(
        f.db().get_workstream(tid).unwrap().unwrap().title,
        "OldTaskMarker"
    );
    assert!(f.call(&["task", "list"]).unwrap()["items"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        f.call(&["task", "list", "--scope", "archived"]).unwrap()["items"][0]["id"],
        tid
    );
    assert_eq!(
        f.call(&["task", "unarchive", tid]).unwrap()["task"]["visibility"],
        "normal"
    );
    let updated = f.call(&args).unwrap();
    f.call(&args).unwrap();
    assert_eq!(updated["task"]["title"], "NewTaskMarker");
    assert_eq!(updated["task"]["description"], "KeepDescriptionMarker");
    assert_eq!(updated["task"]["visibility"], "normal");
    assert_eq!(updated["task"]["created_at"], task["task"]["created_at"]);
    assert!(f.call(&["task", "update", tid, "--title", " "]).is_err());
    assert_eq!(
        f.call(&["task", "update", tid]).unwrap_err().code,
        "invalid_arguments"
    );
    f.call(&["task", "update", tid, "--description", ""])
        .unwrap();
    let task = f.db().get_workstream(tid).unwrap().unwrap();
    assert_eq!(task.title, "NewTaskMarker");
    assert_eq!(task.description, "");
    assert_eq!(task.visibility, "normal");
    assert_eq!(f.call(&["task", "list"]).unwrap()["items"][0]["id"], tid);

    let agent_messages = f.call(&["session", "messages", &sid]).unwrap();
    f.actor = f.session().into();
    let original_messages = f.call(&["session", "messages", &sid]).unwrap();
    assert_eq!(agent_messages["messages"], original_messages["messages"]);
    let original_summary = f.call(&["session", "summary", &sid]).unwrap();
    let archive = [
        "session",
        "archive",
        &sid,
        "--request-id",
        "session-archive",
    ];
    assert_eq!(f.call(&archive).unwrap_err().code, "invalid_arguments");
    let archived = crate::lifecycle::archive_session(f.db(), &sid).unwrap();
    assert!(archived.archived_at.is_some());
    assert!(f.call(&["session", "list"]).unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["id"] != sid));
    assert_eq!(
        f.call(&["session", "list", "--scope", "archived"]).unwrap()["items"][0]["id"],
        sid
    );
    assert_eq!(
        f.call(&["session", "messages", &sid]).unwrap(),
        original_messages
    );
    assert_eq!(
        f.call(&["session", "summary", &sid]).unwrap(),
        original_summary
    );
    crate::lifecycle::restore_session(f.db(), &sid).unwrap();
    assert!(f.call(&["session", "show", &sid]).unwrap()["archived_at"].is_null());
}

#[test]
fn cli_task_project_edits_preserve_session_project_and_directory() {
    let f = Fixture::managed();
    let sid = f.session();
    let pid = f
        .db()
        .get_session(&sid)
        .unwrap()
        .unwrap()
        .project_id
        .unwrap();
    let task = f
        .call(&["task", "create", "--title", "Scope", "--project", &pid])
        .unwrap();
    let tid = task["task"]["id"].as_str().unwrap();
    assert_eq!(
        f.call(&["task", "project", "list", tid]).unwrap()["items"][0]["id"],
        pid
    );
    f.call(&["task", "project", "set", tid]).unwrap();
    assert!(f.call(&["task", "project", "list", tid]).unwrap()["items"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        f.db().get_session(&sid).unwrap().unwrap().project_id,
        Some(pid)
    );
    assert!(f.root.join("fixture-project").is_dir());
}

fn link_project(f: &Fixture, task: &str, session: &str) {
    let project = f
        .db()
        .get_session(session)
        .unwrap()
        .unwrap()
        .project_id
        .unwrap();
    crate::workspace::workstream::set_workstream_projects(f.db(), task, &[project]).unwrap();
}

#[test]
fn summary_items_are_searchable_by_content_scope_and_kind_and_readable_at_a_revision() {
    let f = Fixture::managed();
    let sid = f.session();
    let pid = f
        .db()
        .get_session(&sid)
        .unwrap()
        .unwrap()
        .project_id
        .unwrap();
    let task = f
        .call(&["task", "create", "--title", "同步任务", "--project", &pid])
        .unwrap();
    let tid = task["task"]["id"].as_str().unwrap();
    let session = json!({"items":[
        {"title":"路径同步","description":"保留目录","details":["literal_% 的文件保持不变"]},
        {"title":"窗口修复","description":"路径同步后的行为","details":[]}
    ]});
    let topic = json!({"items":[{"title":"项目与任务","description":"路径同步","details":["CaseSensitiveWord"]}]});
    for (kind, id, body) in [
        ("session", sid.as_str(), &session),
        ("task", tid, &topic),
        ("project", pid.as_str(), &topic),
    ] {
        seed_summary(
            f.db(),
            kind,
            id,
            1,
            serde_json::from_value(body.clone()).unwrap(),
        )
        .unwrap();
    }
    let first = f
        .call(&["summary", "search", "--query", "路径同步", "--limit", "1"])
        .unwrap();
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    let mut hits = first["items"].as_array().unwrap().clone();
    let mut page = first;
    while let Some(cursor) = page["next_cursor"].as_str() {
        page = f
            .call(&[
                "summary",
                "search",
                "--query",
                "路径同步",
                "--limit",
                "1",
                "--cursor",
                cursor,
            ])
            .unwrap();
        hits.extend(page["items"].as_array().unwrap().clone());
    }
    assert_eq!(hits.len(), 4);
    assert_eq!(
        hits.iter().filter(|hit| hit["kind"] == "session").count(),
        2
    );
    let detail = f
        .call(&["session", "summary", &sid, "--item", "2", "--revision", "1"])
        .unwrap();
    assert_eq!(detail["item"]["title"], "窗口修复");
    assert!(detail.get("summary").is_none());
    assert_eq!(
        f.call(&["summary", "search", "--query", "literal_%"])
            .unwrap()["items"][0]["item_number"],
        1
    );
    assert_eq!(
        f.call(&[
            "summary",
            "search",
            "--query",
            "casesensitiveword",
            "--kind",
            "task",
            "--project",
            &pid
        ])
        .unwrap()["items"][0]["id"],
        tid
    );
    assert_eq!(
        f.call(&["summary", "search", "--query", "details"])
            .unwrap()["items"],
        json!([])
    );
    crate::workspace::workstream::archive_workstream(f.db(), tid).unwrap();
    assert_eq!(
        f.call(&["summary", "search", "--query", "路径同步", "--kind", "task"])
            .unwrap()["items"],
        json!([])
    );
    assert_eq!(
        f.call(&[
            "summary",
            "search",
            "--query",
            "路径同步",
            "--kind",
            "task",
            "--scope",
            "archived"
        ])
        .unwrap()["items"][0]["id"],
        tid
    );
    let cursor = f
        .call(&["summary", "search", "--query", "路径同步", "--limit", "1"])
        .unwrap()["next_cursor"]
        .as_str()
        .unwrap()
        .to_string();
    seed_summary(
        f.db(),
        "session",
        &sid,
        2,
        serde_json::from_value(
            json!({"items":[{"title":"合并后的路径事项","description":"已精简","details":[]}]}),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        f.call(&[
            "summary",
            "search",
            "--query",
            "路径同步",
            "--cursor",
            &cursor
        ])
        .unwrap_err()
        .code,
        "stale_cursor"
    );
    assert_eq!(
        f.call(&["session", "summary", &sid, "--item", "2", "--revision", "1"])
            .unwrap_err()
            .code,
        "stale_result"
    );
    assert_eq!(
        f.call(&["session", "summary", &sid, "--item", "1", "--revision", "2"])
            .unwrap()["item"]["title"],
        "合并后的路径事项"
    );
}

#[test]
fn desktop_only_commands_are_not_cli_operations() {
    for args in [
        "path register --path /tmp",
        "sync",
        "source list",
        "summary config set --tool none",
        "summary config show",
        "task item delete id --item-id item --revision 1",
        "session archive id",
        "project unarchive id",
    ] {
        assert!(
            arguments::parse(
                &args
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            )
            .is_err(),
            "{args}"
        );
    }
}

#[test]
fn cli_summary_item_ids_locate_renamed_items_after_reordering_and_guard_stale_versions() {
    let f = Fixture::new();
    let sid = f.session();
    let created=seed_summary(f.db(), "session", &sid, 1, serde_json::from_value(json!({"items":[{"title":"同步策略","description":"保持内容","details":[]},{"title":"其他结论","description":"独立事项","details":[]}]})).unwrap()).unwrap();
    let id = created.items[0].id.clone();
    let mut reordered = created;
    reordered.items.reverse();
    reordered.items[1].title = "同步策略已修正".into();
    seed_summary(f.db(), "session", &sid, 2, reordered).unwrap();
    let read = f
        .call(&[
            "session",
            "summary",
            &sid,
            "--item-id",
            &id,
            "--revision",
            "2",
        ])
        .unwrap();
    assert_eq!(read["item_id"], id);
    assert_eq!(read["item_number"], 2);
    assert_eq!(read["item"]["title"], "同步策略已修正");
    assert_eq!(
        f.call(&[
            "session",
            "summary",
            &sid,
            "--item-id",
            &id,
            "--revision",
            "1"
        ])
        .unwrap_err()
        .code,
        "stale_result"
    );
    assert!(f
        .call(&[
            "session",
            "summary",
            &sid,
            "--item-id",
            &id,
            "--item",
            "1",
            "--revision",
            "2"
        ])
        .is_err());
    let search = f
        .call(&["summary", "search", "--query", "同步策略已修正"])
        .unwrap();
    assert_eq!(search["items"][0]["item_id"], id);
}

#[test]
fn concurrent_session_notes_keep_both_authors_and_recheck_archival_on_write() {
    use crate::workspace::{task_items, workstream};
    use service::{Command, Service};
    let f = Fixture::new();
    let actors = [f.session(), f.session()];
    let task = workstream::create_workstream(f.db(), "复验", "", &[]).unwrap();
    let item = task_items::create(
        f.db(),
        &task.id,
        task_items::CreateItem {
            title: "验收".into(),
            description: None,
        },
    )
    .unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let workers = actors.each_ref().map(|actor| {
        let db = Arc::new(Db::open(&f.home.db_path).unwrap());
        let service = Service::from_verified_host(&f.home, db, actor.clone()).unwrap();
        let command = Command::ExecuteOnce {
            request_id: "verify".into(),
            command: Box::new(Command::AppendTaskItemNote {
                task: task.id.clone(),
                item_id: item.id.clone(),
                text: "完成".into(),
            }),
        };
        let ready = barrier.clone();
        std::thread::spawn(move || {
            ready.wait();
            service.dispatch(command).unwrap()
        })
    });
    let mut revisions = workers.map(|worker| worker.join().unwrap()["revision"].as_i64().unwrap());
    revisions.sort();
    assert_eq!(revisions, [2, 3]);
    // Simulate an archive after authorization, before the append transaction.
    assert!(task_items::can_execute(&f.db().read(), &task.id, &actors[0]).unwrap());
    crate::lifecycle::archive_session(f.db(), &actors[0]).unwrap();
    assert!(
        task_items::append_from_session(f.db(), &task.id, &item.id, "迟到", &actors[0]).is_err()
    );
    workstream::archive_workstream(f.db(), &task.id).unwrap();
    assert!(
        task_items::append_from_session(f.db(), &task.id, &item.id, "迟到", &actors[1]).is_err()
    );
    let mut stored = task_items::list(f.db(), &task.id).unwrap().remove(0);
    assert_eq!(stored.revision, 3);
    stored.details.sort();
    let mut expected = actors.map(|actor| format!("【会话 {actor}】 完成"));
    expected.sort();
    assert_eq!(stored.details, expected);
}

#[test]
fn cli_work_items_use_independent_revisions_and_receipts_without_rewriting_summaries() {
    let f = Fixture::managed();
    let task = f.call(&["task", "create", "--title", "工作事项"]).unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let file = f.root.join("work.json");
    std::fs::write(&file, r#"{"title":"实现","description":"通过回归"}"#).unwrap();
    let args = [
        "task",
        "item",
        "create",
        &task,
        "--file",
        file.to_str().unwrap(),
        "--request-id",
        "create-work",
    ];
    let created = f.call(&args).unwrap();
    assert_eq!(f.call(&args).unwrap(), created);
    let id = created["id"].as_str().unwrap();
    assert_eq!(created["details"], json!([]));
    std::fs::write(&file, r#"{"details":["验证通过"]}"#).unwrap();
    let updated = f
        .call(&[
            "task",
            "item",
            "update",
            &task,
            "--item-id",
            id,
            "--revision",
            "1",
            "--file",
            file.to_str().unwrap(),
        ])
        .unwrap();
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["details"], json!(["验证通过"]));
    let mut noted = f
        .call(&[
            "task",
            "item",
            "note",
            &task,
            "--item-id",
            id,
            "--text",
            "Windows 待验证",
            "--request-id",
            "note-work",
        ])
        .unwrap();
    assert_eq!(noted["revision"], 3);
    assert_eq!(
        noted["details"],
        json!(["验证通过", "【会话 manager】 Windows 待验证"])
    );
    std::fs::write(&file, r#"{"description":"旧草稿"}"#).unwrap();
    assert_eq!(
        f.call(&[
            "task",
            "item",
            "update",
            &task,
            "--item-id",
            id,
            "--revision",
            "2",
            "--file",
            file.to_str().unwrap(),
        ])
        .unwrap_err()
        .code,
        "stale_result"
    );
    noted.as_object_mut().unwrap().remove("request_id");
    assert_eq!(
        f.call(&["task", "item", "list", &task]).unwrap()["items"],
        json!([noted])
    );
    let summary = f.call(&["task", "summary", &task]).unwrap();
    assert_eq!(summary["revision"], 0);
    assert!(summary["summary"].is_null());
    let delete = [
        "task",
        "item",
        "delete",
        &task,
        "--item-id",
        id,
        "--revision",
        "3",
        "--request-id",
        "delete-work",
    ];
    assert_eq!(f.call(&delete).unwrap_err().code, "invalid_arguments");
    crate::workspace::task_items::delete(f.db(), &task, id, 3).unwrap();
    assert_eq!(
        f.call(&["task", "item", "list", &task]).unwrap()["items"],
        json!([])
    );
}

pub fn seed_summary(
    db: &crate::storage::Db,
    kind: &str,
    id: &str,
    revision: i64,
    summary: crate::domain::Summary,
) -> crate::error::Result<crate::domain::Summary> {
    let summary = summary.resolve_ids()?;
    let generation = if kind == "session" {
        db.get_session_ingest_state(id)?.0
    } else {
        0
    };
    let conn = db.write();
    match kind {
        "session" => {
            conn.execute("INSERT INTO session_contexts(session_id,summary,revision,ingest_generation,updated_at) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(session_id) DO UPDATE SET summary=?2,revision=?3",rusqlite::params![id,summary,revision,generation,crate::storage::now()])?;
        }
        "task" => {
            conn.execute("INSERT INTO workstream_context_state(workstream_id,summary,context_revision) VALUES(?1,?2,?3) ON CONFLICT(workstream_id) DO UPDATE SET summary=?2,context_revision=?3",rusqlite::params![id,summary,revision])?;
        }
        "project" => {
            conn.execute("INSERT INTO project_context_state(project_id,summary,context_revision) VALUES(?1,?2,?3) ON CONFLICT(project_id) DO UPDATE SET summary=?2,context_revision=?3",rusqlite::params![id,summary,revision])?;
        }
        _ => panic!("invalid fixture kind"),
    }
    Ok(summary)
}

#[test]
fn schedule_cli_binds_the_verified_caller_and_replays_only_its_own_write() {
    use crate::schedules::api::ScheduleCommand;
    use crate::session_control::{dispatch_verified, ControlCommand};
    let f = Fixture::new();
    let actor = f.session();
    let parse =
        |args: &[&str]| arguments::parse(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
    assert!(parse(&["schedule", "list", "--session", "other"]).is_err());
    assert!(parse(&[
        "schedule",
        "create",
        "--name",
        "a",
        "--message",
        "b",
        "--at",
        "08:00"
    ])
    .is_err());
    let arguments::Invocation::Request {
        command,
        request_id,
        ..
    } = parse(&[
        "schedule",
        "create",
        "--name",
        "a",
        "--message",
        "b",
        "--at",
        "2030-01-01T08:00:00+08:00",
        "--request-id",
        "prompt-1",
    ])
    .unwrap()
    else {
        panic!()
    };
    let service::Command::ExecuteOnce { command, .. } = serde_json::from_value(command).unwrap()
    else {
        panic!()
    };
    let service::Command::SessionControl { command } = *command else {
        panic!()
    };
    let calls = std::cell::Cell::new(0);
    let submit = || {
        dispatch_verified(
            &f.home,
            f.db(),
            &actor,
            command.clone(),
            request_id.as_deref(),
            |c| {
                calls.set(calls.get() + 1);
                let ControlCommand::Schedule {
                    verified_session: Some(owner),
                    operation: ScheduleCommand::Create(def),
                } = c
                else {
                    panic!()
                };
                assert_eq!(owner, actor);
                assert_eq!(
                    def.frequency,
                    Some(crate::schedules::Frequency::Once { at: 1893456000 })
                );
                Ok(json!({"created":true}))
            },
        )
    };
    assert_eq!(submit().unwrap(), json!({"created":true}));
    assert_eq!(submit().unwrap(), json!({"created":true}));
    assert_eq!(calls.get(), 1);
    f.db()
        .write()
        .execute(
            "UPDATE sessions SET archived_at=?1 WHERE id=?2",
            rusqlite::params![now(), actor],
        )
        .unwrap();
    assert_eq!(submit().unwrap_err().code, "permission_denied");
}
