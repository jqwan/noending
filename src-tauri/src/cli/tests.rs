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
    fn call(&self, name: &str, args: Value) -> CliResult<Value> {
        let (command, id) = crate::mcp::test_command(name, args)?;
        let service = service::Service::from_verified_host(
            &self.home,
            self.db.as_ref().unwrap().clone(),
            self.actor.get().unwrap().clone(),
        )?;
        let command = match id.clone() {
            Some(request_id) => service::Command::ExecuteOnce {
                request_id,
                command: Box::new(command),
            },
            None => command,
        };
        let mut response = service.dispatch(command)?;
        if let Some(id) = id {
            response["request_id"] = json!(id);
        }
        Ok(response)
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
fn mcp_resolves_exact_native_identity_across_agents_and_archive_states() {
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
        f.call(
            "session_resolve",
            json!({"tool":"codex","native_id":native}),
        )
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
            f.call(
                "session_resolve",
                json!({"tool":spelling,"native_id":native})
            )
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
            f.call("session_resolve", json!({"tool":agent,"native_id":id}))
                .unwrap_err()
                .code,
            "not_found"
        );
    }
    for args in [
        json!({"native_id":native}),
        json!({"tool":"codex"}),
        json!({"tool":"unknown","native_id":native}),
        json!({"tool":"codex","native_id":" "}),
    ] {
        assert_eq!(
            f.call("session_resolve", args).unwrap_err().code,
            "invalid_arguments"
        );
    }
    let separate = Fixture::new();
    separate.session();
    assert_eq!(
        separate
            .call(
                "session_resolve",
                json!({"tool":"codex","native_id":native})
            )
            .unwrap_err()
            .code,
        "not_found"
    );
}

#[test]
fn mcp_history_pages_messages_and_continues_long_content_across_appends() {
    let f = Fixture::new();
    let id = f.session();
    f.ingest(&id, "第二条", "m2", 100);
    f.ingest(&id, "第三条", "m3", 200);
    let first = f
        .call("session_messages", json!({"id":&id,"limit":2}))
        .unwrap();
    assert_eq!(first["messages"].as_array().unwrap().len(), 2);
    assert_eq!(first["messages"][0]["sequence"], 2);
    assert_eq!(first["messages"][1]["content"], "第三条");
    let cursor = first["next_cursor"].as_str().unwrap();
    f.ingest(&id, "查询开始后新增", "m4", 300);
    let next = f
        .call("session_messages", json!({"id":&id,"cursor":cursor}))
        .unwrap();
    assert_eq!(next["through_sequence"], 3);
    assert_eq!(next["messages"].as_array().unwrap().len(), 1);
    assert_eq!(next["messages"][0]["sequence"], 1);
    assert_eq!(next["messages"][0]["content"], "甲".repeat(2000));
    assert_eq!(next["messages"][0]["truncated"], true);
    assert!(next["next_cursor"].is_null());
    let body_cursor = next["messages"][0]["next_content_cursor"].as_str().unwrap();
    let body = f
        .call(
            "session_messages",
            json!({"id":&id,"content_cursor":body_cursor}),
        )
        .unwrap();
    assert_eq!(body["message"]["content"], "乙");
    assert_eq!(
        body["message"]["message_id"],
        next["messages"][0]["message_id"]
    );
    assert_eq!(body["message"]["truncated"], false);
    assert!(body["message"]["next_content_cursor"].is_null());

    let range = f
        .call(
            "session_messages",
            json!({"id":&id,"from":2,"to":3,"limit":1}),
        )
        .unwrap();
    assert_eq!(range["messages"][0]["content"], "第二条");
    let next_range = f
        .call(
            "session_messages",
            json!({"id":&id,"cursor":range["next_cursor"].as_str().unwrap()}),
        )
        .unwrap();
    assert_eq!(next_range["messages"][0]["content"], "第三条");
    assert!(next_range["next_cursor"].is_null());
    let search = f
        .call("session_messages", json!({"id":&id,"query":"甲乙"}))
        .unwrap();
    assert_eq!(search["items"].as_array().unwrap().len(), 1);
    assert_eq!(search["items"][0]["sequence"], 1);
    assert!(search["items"][0]["snippet"]
        .as_str()
        .unwrap()
        .contains("甲乙"));
    let all = f.call("session_messages", json!({"id":&id})).unwrap();
    assert_eq!(all["through_sequence"], 4);
    let other = f.session();
    assert_eq!(
        f.call("session_messages", json!({"id":&other,"limit":1}))
            .unwrap()["messages"][0]["sequence"],
        1
    );
    assert_eq!(
        f.call("session_messages", json!({"id":&other,"cursor":cursor}))
            .unwrap_err()
            .code,
        "invalid_cursor"
    );
    f.ingest(&id, "历史改写", "replacement", 0);
    assert_eq!(
        f.call("session_messages", json!({"id":&id,"cursor":cursor}))
            .unwrap_err()
            .code,
        "stale_cursor"
    );
    assert_eq!(
        f.call(
            "session_messages",
            json!({"id":&id,"content_cursor":body_cursor})
        )
        .unwrap_err()
        .code,
        "stale_cursor"
    );
}

#[test]
fn task_targets_keep_workspace_and_project_filters_distinct() {
    for args in [
        json!({"task_id":"t"}),
        json!({"task_id":"t","project_id":"peer:abc:p"}),
        json!({"task_id":"t","workspace_id":"abc","after":5,"limit":2}),
    ] {
        let (service::Command::TaskSpaceRead { name, args: actual }, _) =
            crate::mcp::test_command("task_targets", args.clone()).unwrap()
        else {
            panic!()
        };
        assert_eq!(name, "task_targets");
        assert_eq!(actual, args);
    }
}

#[test]
fn committed_task_replays_after_lost_response_and_missing_evidence_never_recreates_it() {
    use sha2::{Digest, Sha256};
    let mut f = Fixture::managed();
    let args = json!({"title":"Only once","description":"private","project_ids":[]});
    let id = "commit-gap";
    let digest = Sha256::digest(serde_json::to_vec(&("task_create", &args)).unwrap());
    let mut committed = None;
    let error = receipts::execute_task(
        receipts::Request {
            db: f.db(),
            home: &f.home,
            session: "manager",
            id,
        },
        "task_create",
        &digest,
        None,
        || {
            committed = Some(
                crate::workspace::task_space::write(
                    f.db(),
                    Some("manager"),
                    "task_create",
                    &args,
                    id,
                )
                .unwrap(),
            );
            panic!("lost reply after commit")
        },
    )
    .unwrap_err();
    assert_eq!(error.code, "request_interrupted");
    let committed = committed.unwrap();
    drop(f.db.take());
    f.db = Some(Arc::new(Db::open(&f.home.db_path).unwrap()));
    let show = || f.call("request_get", json!({"id":id})).unwrap();
    assert_eq!(show()["response"]["data"], committed);
    let mut input = args;
    input["request_id"] = json!(id);
    let retry = || f.call("task_create", input.clone());
    assert_eq!(retry().unwrap()["task_id"], committed["task_id"]);
    assert_eq!(
        f.call("mailbox_receive", json!({"request_id":id}))
            .unwrap_err()
            .code,
        "request_conflict"
    );
    // Permanent deletion can cascade to the task result, but not the key.
    assert_eq!(
        f.db()
            .write()
            .execute(
                "UPDATE cli_requests SET result=NULL WHERE actor='manager' AND request_id=?1",
                [id]
            )
            .unwrap(),
        1
    );
    assert_eq!(show()["status"], "interrupted");
    assert_eq!(retry().unwrap_err().code, "request_interrupted");
    assert_eq!(f.db().list_workstreams(None).unwrap().len(), 1);
}

#[test]
fn external_intent_survives_a_failed_result_write_without_repeating_the_effect() {
    let f = Fixture::new();
    let actor = f.session();
    let id = "install-once";
    let payload =
        br#"{"action":"session_control","command":{"action":"upgrade_install","package":"test"}}"#;
    let calls = std::cell::Cell::new(0);
    let show = || receipts::show_for(f.db(), &f.home, id, &actor).unwrap();
    let execute = || {
        receipts::execute_for(f.db(), &f.home, id, Some(&actor), payload, || {
            calls.set(calls.get() + 1);
            assert_eq!(show()["status"], "running");
            Ok(json!({"started":true}))
        })
    };
    f.db()
        .write()
        .execute_batch(
            "CREATE TRIGGER fail_result BEFORE UPDATE ON cli_requests
         BEGIN SELECT RAISE(ABORT,'result unavailable'); END;",
        )
        .unwrap();
    assert_eq!(execute().unwrap_err().code, "request_interrupted");
    f.db()
        .write()
        .execute_batch("DROP TRIGGER fail_result")
        .unwrap();
    assert_eq!(show()["status"], "interrupted");
    assert_eq!(execute().unwrap_err().code, "request_interrupted");
    assert_eq!(calls.get(), 1);
}

#[test]
fn task_writes_are_versioned_and_reject_forged_identity_or_mail_links() {
    let f = Fixture::managed();
    let create =
        json!({"title":"Release","description":"test","project_ids":[],"request_id":"one"});
    let task = f.call("task_create", create.clone()).unwrap();
    assert_eq!(task, f.call("task_create", create.clone()).unwrap());
    let id = task["task_id"].as_str().unwrap();
    assert_eq!(
        f.call("request_get", json!({"id":"one"})).unwrap()["response"]["data"]["task_id"],
        id
    );
    let mut conflict = create;
    conflict["title"] = json!("other");
    assert_eq!(
        f.call("task_create", conflict).unwrap_err().code,
        "request_conflict"
    );
    let item = f
        .call("item_create", json!({"task_id":id,"title":"验收"}))
        .unwrap();
    let start = json!({"task_id":id,"item_id":item["item_id"],"revision":item["revision"],"status":"active"});
    let started = f.call("item_update", start.clone()).unwrap();
    assert_eq!(started["status"], "active");
    let mut args = json!({"task_id":id,"item_id":item["item_id"],"revision":item["revision"],"approved":true,"text":"passed"});
    assert_eq!(
        f.call("task_review", args.clone()).unwrap_err().code,
        "version_conflict"
    );
    args["revision"] = started["revision"].clone();
    let reviewed = f.call("task_review", args.clone()).unwrap();
    assert_eq!(reviewed["status"], "completed");
    let detail = f.call("task_get", json!({"task_id":id})).unwrap();
    assert_eq!(detail["items"][0]["status"], "completed");
    assert_eq!(detail["items"][0]["conclusion"], "passed");
    assert_eq!(detail["dispatches"], json!([]));
    assert_eq!(
        f.call("task_list", json!({"mine":true})).unwrap()["items"][0]["id"],
        id
    );
    assert_eq!(
        f.call("mailbox_send", json!({"to":"x","message":"y","task":id}))
            .unwrap_err()
            .code,
        "invalid_arguments"
    );
    for field in [
        "actor",
        "owner_agent_id",
        "lead_session_id",
        "transfer_session_id",
    ] {
        let forged = json!({"title":"bad","description":"x",(field):"other"});
        assert_eq!(
            f.call("task_create", forged.clone()).unwrap_err().code,
            "invalid_arguments"
        );
    }
    for invalid in [
        json!({"lead_session_id":" "}),
        json!({"lead_session_id":"other","action":"force"}),
        json!({"transfer_session_id":"other"}),
        json!({"action":"accept"}),
    ] {
        let mut args = invalid;
        args["task_id"] = json!(id);
        args["version"] = json!(1);
        args["text"] = json!("handoff");
        assert_eq!(
            f.call("task_transfer", args.clone()).unwrap_err().code,
            "invalid_arguments",
            "{args}"
        );
    }
}

#[test]
fn mcp_lists_paginate_without_losing_sessions() {
    let f = Fixture::new();
    let other = f.session();
    let sid = f.session();
    let first = f
        .call("object_list", json!({"kind":"session","limit":1}))
        .unwrap();
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = f
        .call(
            "object_list",
            json!({"kind":"session","limit":1,"cursor":cursor}),
        )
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
        f.call("object_list", json!({"kind":"session","count_only":true}))
            .unwrap(),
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
        let result = f
            .call("object_list", json!({"kind":"session","tool":spelling}))
            .unwrap();
        assert_eq!(result["items"].as_array().unwrap().len(), 1);
        assert_eq!(result["items"][0]["id"], claude);
        assert_eq!(
            f.call(
                "object_list",
                json!({"kind":"session","count_only":true,"tool":spelling})
            )
            .unwrap()["count"],
            1
        );
    }
    crate::lifecycle::archive_session(f.db(), &sid).unwrap();
    assert_eq!(
        f.call("object_list", json!({"kind":"session","count_only":true}))
            .unwrap()["count"],
        2
    );
    assert_eq!(
        f.call(
            "object_list",
            json!({"kind":"session","count_only":true,"scope":"all"})
        )
        .unwrap()["count"],
        3
    );
    assert_eq!(
        f.call(
            "object_list",
            json!({"kind":"session","count_only":true,"scope":"archived"})
        )
        .unwrap()["count"],
        1
    );
    assert_eq!(
        f.call(
            "object_list",
            json!({"kind":"session","count_only":true,"limit":1})
        )
        .unwrap_err()
        .code,
        "invalid_arguments"
    );
}
#[test]
fn standalone_cli_allows_status_but_rejects_desktop_operations() {
    assert!(execute(&["--help".into()]).unwrap()["usage"].is_array());
    let f = Fixture::new();
    let run = |args: &[&str]| {
        execute(
            &["--home".to_string(), f.home.root_str().to_owned()]
                .into_iter()
                .chain(args.iter().map(|a| a.to_string()))
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        run(&["status"]).unwrap()["home"],
        f.home.root.to_str().unwrap()
    );
    for args in [
        vec!["session", "archive", "id"],
        vec!["project", "unarchive", "id"],
        vec!["sync"],
        vec!["path", "register", "--path", "/tmp"],
        vec!["mcp", "serve", "--connection", "unused"],
        vec!["summary", "config", "show"],
        vec!["summary", "config", "set", "--tool", "codex"],
        vec!["extraction", "inputs"],
        vec!["extraction", "submit", "--connection", "unused"],
    ] {
        assert_eq!(run(&args).unwrap_err().code, "invalid_arguments");
    }
}

#[test]
fn mcp_global_search_filters_before_paging_and_excludes_retired_messages() {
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
        .call(
            "session_search",
            json!({"query":"needle","project":&project,"limit":1}),
        )
        .unwrap();
    assert_eq!(first["items"][0]["session_id"], target);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = f
        .call(
            "session_search",
            json!({"query":"needle","project":&project,"limit":1,"cursor":cursor}),
        )
        .unwrap();
    assert_eq!(second["end"], true);
    let mut sequences = vec![
        first["items"][0]["sequence"].as_i64().unwrap(),
        second["items"][0]["sequence"].as_i64().unwrap(),
    ];
    sequences.sort();
    assert_eq!(sequences, vec![2, 3]);
    assert_eq!(
        f.call("session_search", json!({"query":"needle","cursor":cursor}))
            .unwrap_err()
            .code,
        "invalid_cursor"
    );
    let archived_hits = f
        .call(
            "session_search",
            json!({"query":"needle","scope":"archived"}),
        )
        .unwrap();
    assert_eq!(archived_hits["items"].as_array().unwrap().len(), 1);
    assert_eq!(archived_hits["items"][0]["session_id"], archived);
    assert_eq!(
        f.call("session_search", json!({"query":"%","project":&project}))
            .unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        f.call("object_list", json!({"kind":"session","title":"%"}))
            .unwrap()["items"],
        json!([])
    );
    f.ingest(&target, "replacement", "new", 0);
    assert_eq!(
        f.call(
            "session_search",
            json!({"query":"needle","project":&project})
        )
        .unwrap()["items"],
        json!([])
    );
}

#[test]
fn summary_mcp_uses_the_verified_recipient_for_delegated_submissions() {
    use crate::context::{delegation, interactive::Mode};

    let f = Fixture::managed();
    let sid = f.session();
    delegation::send(f.db(), &f.home, &sid, Mode::Update, "manager", "delegate").unwrap();
    let latest = || delegation::latest(f.db(), &f.home, &sid).unwrap().unwrap();
    let mail = latest().message_id;
    let context = f
        .call("summary_context", json!({"kind":"session","id":&sid}))
        .unwrap();
    let id = context["context_id"].as_str().unwrap();
    for input in context["inputs"].as_array().unwrap() {
        let name = input["name"].as_str().unwrap();
        let page = f
            .call("summary_input", json!({"context_id":id,"input":name}))
            .unwrap();
        assert_eq!(page["end"], true);
    }
    let submission = json!({
        "reply": {"status":"completed"},
        "results": {format!("session-{sid}"): {"summary":{"items":[{"title":"会话结论","description":"","details":[]}]}}}
    });
    let submit = |actor: &str| {
        f.call("summary_submit",json!({"context_id":id,"reply":submission["reply"],"results":submission["results"],"delegation":mail,"from_session":actor}))
    };
    assert_eq!(submit(&sid).unwrap_err().code, "identity_mismatch");
    assert_eq!(submit("manager").unwrap()["status"], "updated");
    assert_eq!(latest().state, "saved");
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
    let session = json!({"items":[
        {"title":"路径同步","description":"保留目录","details":["literal_% 的文件保持不变"]},
        {"title":"窗口修复","description":"路径同步后的行为","details":[]}
    ]});
    seed_summary(f.db(), &sid, 1, serde_json::from_value(session).unwrap()).unwrap();
    let first = f
        .call("summary_search", json!({"query":"路径同步","limit":1}))
        .unwrap();
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    let mut hits = first["items"].as_array().unwrap().clone();
    let mut page = first;
    while let Some(cursor) = page["next_cursor"].as_str() {
        page = f
            .call(
                "summary_search",
                json!({"query":"路径同步","limit":1,"cursor":cursor}),
            )
            .unwrap();
        hits.extend(page["items"].as_array().unwrap().clone());
    }
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|h| h["kind"] != "project"));
    assert!(f
        .call("summary_get", json!({"kind":"project","id":&pid}))
        .is_err());
    assert!(f
        .call("summary_context", json!({"kind":"project","id":&pid}))
        .is_err());
    assert!(f
        .call(
            "summary_search",
            json!({"kind":"project","query":"路径同步"})
        )
        .is_err());
    assert!(f.call("agent_publish", json!({})).is_err());
    assert_eq!(
        hits.iter().filter(|hit| hit["kind"] == "session").count(),
        2
    );
    let detail = f
        .call(
            "summary_get",
            json!({"kind":"session","id":&sid,"item":2,"revision":1}),
        )
        .unwrap();
    assert_eq!(detail["item"]["title"], "窗口修复");
    assert!(detail.get("summary").is_none());
    assert_eq!(
        f.call("summary_search", json!({"query":"literal_%"}))
            .unwrap()["items"][0]["item_number"],
        1
    );
    assert_eq!(
        f.call("summary_search", json!({"query":"路径同步","project":&pid}))
            .unwrap()["items"][0]["id"],
        sid
    );
    assert_eq!(
        f.call("summary_search", json!({"query":"details"}))
            .unwrap()["items"],
        json!([])
    );
    let cursor = f
        .call("summary_search", json!({"query":"路径同步","limit":1}))
        .unwrap()["next_cursor"]
        .as_str()
        .unwrap()
        .to_string();
    seed_summary(
        f.db(),
        &sid,
        2,
        serde_json::from_value(
            json!({"items":[{"title":"合并后的路径事项","description":"已精简","details":[]}]}),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        f.call(
            "summary_search",
            json!({"query":"路径同步","cursor":&cursor})
        )
        .unwrap_err()
        .code,
        "stale_cursor"
    );
    assert_eq!(
        f.call(
            "summary_get",
            json!({"kind":"session","id":&sid,"item":2,"revision":1})
        )
        .unwrap_err()
        .code,
        "stale_result"
    );
    assert_eq!(
        f.call(
            "summary_get",
            json!({"kind":"session","id":&sid,"item":1,"revision":2})
        )
        .unwrap()["item"]["title"],
        "合并后的路径事项"
    );
}

#[test]
fn mcp_summary_item_ids_locate_renamed_items_after_reordering_and_guard_stale_versions() {
    let f = Fixture::new();
    let sid = f.session();
    let created=seed_summary(f.db(), &sid, 1, serde_json::from_value(json!({"items":[{"title":"同步策略","description":"保持内容","details":[]},{"title":"其他结论","description":"独立事项","details":[]}]})).unwrap()).unwrap();
    let id = created.items[0].id.clone();
    let mut reordered = created;
    reordered.items.reverse();
    reordered.items[1].title = "同步策略已修正".into();
    seed_summary(f.db(), &sid, 2, reordered).unwrap();
    let read = f
        .call(
            "summary_get",
            json!({"kind":"session","id":&sid,"item_id":&id,"revision":2}),
        )
        .unwrap();
    assert_eq!(read["item_id"], id);
    assert_eq!(read["item_number"], 2);
    assert_eq!(read["item"]["title"], "同步策略已修正");
    assert_eq!(
        f.call(
            "summary_get",
            json!({"kind":"session","id":&sid,"item_id":&id,"revision":1})
        )
        .unwrap_err()
        .code,
        "stale_result"
    );
    assert!(f
        .call(
            "summary_get",
            json!({"kind":"session","id":&sid,"item_id":&id,"item":1,"revision":2})
        )
        .is_err());
    let search = f
        .call("summary_search", json!({"query":"同步策略已修正"}))
        .unwrap();
    assert_eq!(search["items"][0]["item_id"], id);
}

pub fn seed_summary(
    db: &crate::storage::Db,
    id: &str,
    revision: i64,
    summary: crate::domain::Summary,
) -> crate::error::Result<crate::domain::Summary> {
    let summary = summary.resolve_ids()?;
    let generation = db.get_session_ingest_state(id)?.0;
    let conn = db.write();
    conn.execute("INSERT INTO session_contexts(session_id,summary,revision,ingest_generation,updated_at) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(session_id) DO UPDATE SET summary=?2,revision=?3",rusqlite::params![id,summary,revision,generation,crate::storage::now()])?;
    Ok(summary)
}

#[test]
fn mailbox_receive_requires_a_request_id_and_replays_only_the_callers_batch() {
    let f = Fixture::new();
    let actor = f.session();
    for args in [
        json!({}),
        json!({"request_id":"pull-1","session":"other"}),
        json!({"request_id":"pull-1","limit":1}),
    ] {
        assert_eq!(
            f.call("mailbox_receive", args).unwrap_err().code,
            "invalid_arguments"
        );
    }
    assert!(
        service::connector_command(json!({"action":"mailbox_receive","session":"other"})).is_err()
    );
    let pull = |id| f.call("mailbox_receive", json!({"request_id":id}));
    let first = pull("pull-1").unwrap();
    assert_eq!(first["items"], json!([]));
    assert_eq!(first["request_id"], "pull-1");
    assert!(f
        .db()
        .read()
        .query_row(
            "SELECT sequences IS NULL AND digest IS NULL AND more=0 AND retry_after_ms IS NULL
         FROM mailbox_receive_receipts WHERE session_id=? AND request_id='pull-1'",
            [&actor],
            |r| r.get::<_, bool>(0)
        )
        .unwrap());
    let letter = f.db().mailbox_send(&actor, None, "new mail").unwrap();
    assert_eq!(pull("pull-1").unwrap(), first);
    let next = pull("pull-2").unwrap();
    assert_eq!(next["items"][0]["from"], "system");
    assert_eq!(next["items"][0]["id"], letter.id);
    assert_eq!(next["items"][0]["body"], "new mail");
    assert_eq!(f.db().mailbox_unread(&actor).unwrap(), 0);
    assert_eq!(pull("pull-2").unwrap(), next);
    assert_eq!(pull("pull-3").unwrap()["items"], json!([]));
    let receipt = f.call("request_get", json!({"id":"pull-2"})).unwrap();
    assert_eq!(receipt["response"]["data"]["items"], next["items"]);

    f.db()
        .write()
        .execute(
            "UPDATE sessions SET archived_at=?1 WHERE id=?2",
            rusqlite::params![now(), actor],
        )
        .unwrap();
    assert_eq!(pull("pull-2").unwrap_err().code, "permission_denied");
    assert_eq!(
        f.call("request_get", json!({"id":"pull-2"}))
            .unwrap_err()
            .code,
        "permission_denied"
    );
}

#[test]
fn schedule_mcp_binds_the_verified_caller_and_replays_only_its_own_write() {
    use crate::schedules::api::ScheduleCommand;
    use crate::session_control::{dispatch_verified, ControlCommand};
    let f = Fixture::new();
    let actor = f.session();
    assert!(crate::mcp::test_command("schedule_list", json!({"session":"other"})).is_err());
    assert!(crate::mcp::test_command(
        "schedule_create",
        json!({"name":"a","description":"b","frequency":{"kind":"once","at":"08:00"}})
    )
    .is_err());
    let (service::Command::SessionControl{command},request_id)=crate::mcp::test_command("schedule_create",json!({"name":"a","description":"b","frequency":{"kind":"once","at":1893456000_i64},"request_id":"prompt-1"})).unwrap() else {panic!()};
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
