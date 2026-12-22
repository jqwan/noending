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
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("noending-cli-{}", crate::storage::new_id()));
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
        f.db().write().execute(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
             VALUES ('manager','codex','manager','jsonl','manager',?1,?2)",
            [path.id,path.canonical_path],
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
    let f = Fixture::managed();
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
fn task_writes_are_versioned_and_old_or_forged_routes_are_rejected() {
    let f = Fixture::managed();
    let create = [
        "task",
        "create",
        "--input",
        r#"{"title":"Release","description":"test","project_ids":[]}"#,
        "--request-id",
        "one",
    ];
    let task = f.call(&create).unwrap();
    assert_eq!(task, f.call(&create).unwrap());
    let id = task["task_id"].as_str().unwrap();
    assert_eq!(
        f.call(&["request", "show", "one"]).unwrap()["response"]["data"]["task_id"],
        id
    );
    let mut conflict = create;
    conflict[3] = r#"{"title":"other","description":"test","project_ids":[]}"#;
    assert_eq!(f.call(&conflict).unwrap_err().code, "request_conflict");
    let item = f
        .call(&[
            "task",
            "item",
            "create",
            id,
            "--input",
            r#"{"title":"验收"}"#,
        ])
        .unwrap();
    let start = json!({"item_id":item["item_id"],"revision":item["revision"],"status":"active"});
    let started = f
        .call(&["task", "item", "update", id, "--input", &start.to_string()])
        .unwrap();
    assert_eq!(started["status"], "active");
    let mut args = json!({"item_id":item["item_id"],"revision":item["revision"],"approved":true,"text":"passed"});
    assert_eq!(
        f.call(&["task", "review", id, "--input", &args.to_string()])
            .unwrap_err()
            .code,
        "version_conflict"
    );
    args["revision"] = started["revision"].clone();
    let reviewed = f
        .call(&["task", "review", id, "--input", &args.to_string()])
        .unwrap();
    assert_eq!(reviewed["status"], "completed");
    let detail = f.call(&["task", "show", id]).unwrap();
    assert_eq!(detail["items"][0]["status"], "completed");
    assert_eq!(detail["items"][0]["conclusion"], "passed");
    assert_eq!(detail["dispatches"], json!([]));
    assert_eq!(
        f.call(&["task", "list", "--mine"]).unwrap()["items"][0]["id"],
        id
    );
    for retired in [
        "team show",
        "room join x",
        "task space read x",
        "task item note x",
        "task item review x",
        "task count",
        "task project list x",
        "mailbox send --session x --message y --task id",
    ] {
        assert_eq!(
            f.call(&retired.split_whitespace().collect::<Vec<_>>())
                .unwrap_err()
                .code,
            "invalid_arguments",
            "{retired}"
        );
    }
    let forged = r#"{"title":"bad","description":"x","project_ids":[],"actor":"user"}"#;
    assert_eq!(
        f.call(&["task", "create", "--input", forged])
            .unwrap_err()
            .code,
        "invalid_arguments"
    );
}

#[test]
fn cli_lists_paginate_without_losing_sessions() {
    let f = Fixture::new();
    let other = f.session();
    let sid = f.session();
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
        .call(&[
            "task",
            "create",
            "--input",
            &json!({"title":"同步任务","description":"同步","project_ids":[pid]}).to_string(),
        ])
        .unwrap();
    let tid = task["task_id"].as_str().unwrap();
    let session = json!({"items":[
        {"title":"路径同步","description":"保留目录","details":["literal_% 的文件保持不变"]},
        {"title":"窗口修复","description":"路径同步后的行为","details":[]}
    ]});
    let topic = json!({"items":[{"title":"项目与任务","description":"路径同步","details":["CaseSensitiveWord"]}]});
    for (kind, id, body) in [("session", sid.as_str(), &session), ("task", tid, &topic)] {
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
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|h| h["kind"] != "project"));
    assert!(f.call(&["project", "summary", &pid]).is_err());
    assert!(f.call(&["summary", "context", "project", &pid]).is_err());
    assert!(f
        .call(&[
            "summary",
            "search",
            "--kind",
            "project",
            "--query",
            "路径同步"
        ])
        .is_err());
    assert!(f.call(&["agent", "publish"]).is_err());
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
    f.db()
        .write()
        .execute(
            "UPDATE workstreams SET visibility='archived' WHERE id=?1",
            [tid],
        )
        .unwrap();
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
        _ => panic!("invalid fixture kind"),
    }
    Ok(summary)
}

#[test]
fn wake_pull_requires_a_request_id_and_replays_only_the_callers_batch() {
    let f = Fixture::new();
    let actor = f.session();
    for args in [
        "wake pull",
        "wake pull other --request-id pull-1",
        "wake pull --session other --request-id pull-1",
        "wake pull --limit 1 --request-id pull-1",
    ] {
        assert_eq!(
            f.call(&args.split_whitespace().collect::<Vec<_>>())
                .unwrap_err()
                .code,
            "invalid_arguments"
        );
    }
    assert!(service::connector_command(json!({"action":"wake_pull","session":"other"})).is_err());
    let pull = |id| f.call(&["wake", "pull", "--request-id", id]);
    let first = pull("pull-1").unwrap();
    assert_eq!(first["events"], json!([]));
    assert_eq!(first["request_id"], "pull-1");
    let letter = f.db().mailbox_send(&actor, None, "new mail").unwrap();
    assert_eq!(pull("pull-1").unwrap(), first);
    let next = pull("pull-2").unwrap();
    assert_eq!(next["events"][0]["type"], "mail");
    assert_eq!(next["events"][0]["message_id"], letter.id);
    assert_eq!(pull("pull-2").unwrap(), next);
    let receipt = f.call(&["request", "show", "pull-2"]).unwrap();
    assert_eq!(receipt["response"]["data"]["events"], next["events"]);

    f.db()
        .write()
        .execute(
            "UPDATE sessions SET archived_at=?1 WHERE id=?2",
            rusqlite::params![now(), actor],
        )
        .unwrap();
    assert_eq!(pull("pull-2").unwrap_err().code, "permission_denied");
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
