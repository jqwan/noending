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
        f.add_agent_session("manager");
        f.actor.set("manager".into()).unwrap();
        f
    }
    fn add_agent_session(&self, session: &str) -> String {
        let agent = uuid::Uuid::new_v4();
        let directory = crate::agent::directory(&self.home).join(agent.to_string());
        std::fs::create_dir_all(&directory).unwrap();
        let layer = crate::workspace::wiring::WorkspaceLayer::new(&self.home);
        let observation = layer
            .projection()
            .observer()
            .observe(directory.to_str().unwrap());
        let path = self
            .db()
            .tx(|tx| crate::workspace::project::create_profile_directory_conn(tx, &observation))
            .unwrap();
        crate::storage::agent_profiles::register(&self.db().write(), agent, &path).unwrap();
        self.db().write().execute(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
             VALUES (?3,'codex',?3,'jsonl',?3,?1,?2)",
            [path.id.as_str(),path.canonical_path.as_str(),session],
        ).unwrap();
        path.project_id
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
        self.call_as(self.actor.get().unwrap(), name, args)
    }
    fn call_as(&self, actor: &str, name: &str, args: Value) -> CliResult<Value> {
        let (command, id) = crate::mcp::test_command(name, args)?;
        let service = service::Service::from_verified_host(
            &self.home,
            self.db.as_ref().unwrap().clone(),
            actor.to_owned(),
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
        self.ingest_role(id, content, message, offset, SessionMessageRole::User);
    }
    fn ingest_role(
        &self,
        id: &str,
        content: &str,
        message: &str,
        offset: u64,
        role: SessionMessageRole,
    ) {
        self.db()
            .commit_ingest(
                id,
                &[ParsedSessionMessage {
                    source_message_id: Some(message.into()),
                    role,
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
    let f = Fixture::new();
    f.session();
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
    let args = json!({"title":"Only once","description":"private"});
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
        f.call("inbox_receive", json!({"request_id":id}))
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
    let create = json!({"title":"Release","description":"test","request_id":"one"});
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
    let mut args = json!({"task_id":id,"item_id":item["item_id"],"revision":item["revision"],"status":"completed"});
    assert_eq!(
        f.call("item_update", args.clone()).unwrap_err().code,
        "version_conflict"
    );
    args["revision"] = started["revision"].clone();
    let completed = f.call("item_update", args).unwrap();
    assert_eq!(completed["status"], "completed");
    let detail = f.call("task_get", json!({"task_id":id})).unwrap();
    assert_eq!(detail["items"][0]["status"], "completed");
    assert_eq!(detail["items"][0]["self_completed"], true);
    assert!(detail["items"][0].get("conclusion").is_none());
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
fn agent_project_listing_and_permissions_follow_the_verified_session() {
    let f = Fixture::managed();
    let other_project = f.add_agent_session("other");
    let ordinary = f.session();
    let project = |session| {
        f.db()
            .get_session(session)
            .unwrap()
            .unwrap()
            .project_id
            .unwrap()
    };
    let own = project("manager");
    let ordinary_id = project(&ordinary);
    for session in ["manager", "other", ordinary.as_str()] {
        let list = f
            .call_as(session, "object_list", json!({"kind":"project"}))
            .unwrap();
        let count = f
            .call_as(
                session,
                "object_list",
                json!({"kind":"project","count_only":true}),
            )
            .unwrap();
        let projects = list["items"].as_array().unwrap();
        assert_eq!(projects.len(), 3);
        assert_eq!(count["count"], projects.len());
        assert!(projects
            .iter()
            .any(|p| p["id"] == ordinary_id && p["is_agent"] == false));
        for id in [&own, &other_project] {
            assert!(projects
                .iter()
                .any(|p| p["id"] == *id && p["is_agent"] == true));
        }
    }

    let rows = f
        .call_as(
            &ordinary,
            "object_list",
            json!({"kind":"session","project":own}),
        )
        .unwrap();
    let contact = &rows["items"][0];
    assert_eq!(contact["id"], "manager");
    assert!(contact["state"].is_string());
    assert_eq!(contact["project_id"], own);
    assert!(contact.get("native_id").is_none());
    assert!(contact.get("working_directory").is_none());
    crate::agent_runtime::store::remember_launch(
        f.db(),
        "manager",
        "manager",
        AgentTool::Codex,
        "codex::test-model",
    );
    let detail = f
        .call_as(
            &ordinary,
            "object_get",
            json!({"kind":"session","id":"manager"}),
        )
        .unwrap();
    assert_eq!(detail["model"], "test-model");
    assert_eq!(detail["state"], contact["state"]);
    assert!(detail.get("working_directory").is_none());
    assert!(contact.get("model").is_some());
    assert_eq!(
        f.call_as(
            &ordinary,
            "object_list",
            json!({"kind":"session","project":own,"title":"not-matched","count_only":true})
        )
        .unwrap()["count"],
        0
    );
    let task = f
        .call(
            "task_create",
            json!({"title":"跨项目任务","description":"","request_id":"private"}),
        )
        .unwrap();
    let id = &task["task_id"];
    let permissions = |session| {
        f.call_as(session, "session_permissions", json!({"task":id}))
            .unwrap()
    };
    let owner = permissions("manager");
    assert_eq!(owner["supports_auto_assign"], true);
    assert_eq!(owner["task"], json!({"id":id,"read":true,"manage":true}));
    let visible = json!({"id":id,"read":true,"manage":false});
    assert_eq!(permissions("other")["task"], visible);
    assert_eq!(permissions(&ordinary)["task"], visible);
    for session in ["other", ordinary.as_str()] {
        let tasks = f
            .call_as(session, "task_list", json!({"scope":"all"}))
            .unwrap();
        assert!(tasks["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["id"] == id.as_str().unwrap()));
    }
    let project_permissions = |session: &str, project: &str| {
        f.call_as(session, "session_permissions", json!({"project":project}))
            .unwrap()["project"]
            .clone()
    };
    assert_eq!(project_permissions("manager", &own)["read_history"], true);
    assert_eq!(project_permissions("manager", &other_project)["read"], true);
    assert_eq!(
        project_permissions("manager", &other_project)["read_history"],
        true
    );
    assert_eq!(
        f.call_as(
            "manager",
            "object_get",
            json!({"kind":"project","id":other_project})
        )
        .unwrap()["project"]["id"],
        other_project
    );
    assert_eq!(
        project_permissions("manager", &ordinary_id)["can_launch"],
        false
    );
    assert_eq!(project_permissions("manager", &own)["can_launch"], true);
    assert_eq!(
        project_permissions(&ordinary, &ordinary_id)["can_launch"],
        true
    );
    f.db()
        .write()
        .execute(
            "INSERT INTO workstreams(id,title,status,lead_session_id,created_at,updated_at)
             VALUES('shared','Shared','active','manager','now','now')",
            [],
        )
        .unwrap();
    f.db()
        .write()
        .execute(
            "INSERT INTO workstream_projects(workstream_id,project_id) VALUES('shared',?1)",
            [&ordinary_id],
        )
        .unwrap();
    assert_eq!(
        project_permissions("manager", &ordinary_id)["can_launch"],
        true
    );
    // Disabling the plugin also revokes the lead's cross-project launch rights.
    f.db()
        .set_setting("plugins.noending.codex", "disabled")
        .unwrap();
    let disabled = super::access::Access::load(f.db(), &f.home, "manager").unwrap();
    assert!(!disabled.can_launch_in(&ordinary_id));
    assert!(!disabled.manages_task("shared"));
    f.db()
        .set_setting("plugins.noending.codex", "enabled")
        .unwrap();
    assert_eq!(
        project_permissions("manager", &ordinary_id)["can_launch"],
        true
    );
    f.db()
        .write()
        .execute(
            "UPDATE workstreams SET status='completed' WHERE id='shared'",
            [],
        )
        .unwrap();
    assert_eq!(
        project_permissions("manager", &ordinary_id)["can_launch"],
        false
    );
    assert_eq!(
        f.call("session_messages", json!({"id":"other"})).unwrap()["messages"],
        json!([])
    );
    for (name, args) in [
        ("session_terminals", json!({"session":"other"})),
        ("session_resume", json!({"id":"other"})),
        ("session_messages", json!({"id":"peer:remote:other"})),
    ] {
        assert_eq!(
            f.call(name, args).unwrap_err().code,
            "permission_denied",
            "{name}"
        );
    }

    // Detaching does not change the session ID or transfer task ownership.
    crate::storage::session_paths::attach_session_workspace_path_conn(
        &f.db().write(),
        "manager",
        None,
    )
    .unwrap();
    let detached = permissions("manager");
    assert_eq!(detached["task"], json!({"id":id,"read":true,"manage":true}));
    assert_eq!(detached["can_dispatch"], true);
    assert_eq!(detached["supports_auto_assign"], false);
    assert_eq!(
        f.call("request_get", json!({"id":"private"})).unwrap()["response"]["data"]["task_id"],
        *id
    );
}

#[test]
fn history_views_are_scoped_to_a_snapshot_not_the_live_terminal() {
    let f = Fixture::managed();
    let id = f.session();
    let reply = || {
        f.call("session_messages", json!({"id":id, "view":"latest_reply"}))
            .unwrap()
    };
    assert_eq!(reply()["messages"], json!([]));
    f.ingest_role(&id, "older", "m2", 100, SessionMessageRole::Assistant);
    f.ingest(&id, "question", "m3", 200);
    f.ingest_role(&id, "progress", "m4", 300, SessionMessageRole::Assistant);
    f.ingest_role(
        &id,
        &"字".repeat(2001),
        "m5",
        400,
        SessionMessageRole::Assistant,
    );
    let recent = reply();
    let msg = &recent["messages"][0];
    assert_eq!(msg["sequence"], 5);
    let tail = f
        .call(
            "session_messages",
            json!({"id":id,"content_cursor":msg["next_content_cursor"]}),
        )
        .unwrap();
    assert_eq!(tail["message"]["content"], "字");
    let first = f
        .call(
            "session_messages",
            json!({"id":id,"view":"latest_turn","limit":2}),
        )
        .unwrap();
    assert_eq!(first["messages"][0]["content"], "question");
    assert_eq!(first["messages"][1]["content"], "progress");
    f.ingest(&id, "pending", "m6", 500);
    let next = f
        .call(
            "session_messages",
            json!({"id":id,"cursor":first["next_cursor"]}),
        )
        .unwrap();
    assert_eq!(next["messages"], recent["messages"]);
    let pending = f
        .call("session_messages", json!({"id":id,"view":"latest_turn"}))
        .unwrap();
    assert_eq!(pending["messages"].as_array().unwrap().len(), 1);
    assert_eq!(pending["messages"][0]["content"], "pending");
    f.ingest_role(&id, "  \t\n", "m7", 600, SessionMessageRole::Assistant);
    assert_eq!(reply()["messages"][0]["sequence"], 5);
    for extra in [
        json!({"query":"p"}),
        json!({"to":3}),
        json!({"from":1}),
        json!({"cursor":first["next_cursor"]}),
        json!({"content_cursor":msg["next_content_cursor"]}),
    ] {
        let mut args = extra;
        args["id"] = json!(id);
        args["view"] = json!("latest_turn");
        assert_eq!(
            f.call("session_messages", args).unwrap_err().code,
            "invalid_arguments"
        );
    }
}

#[test]
fn history_search_defaults_to_own_project_and_crosses_only_local_projects() {
    let f = Fixture::managed();
    let id = f.session();
    let project = f
        .db()
        .get_session(&id)
        .unwrap()
        .unwrap()
        .project_id
        .unwrap();
    f.ingest(&id, "crossproject first", "m2", 100);
    f.ingest(&id, "crossproject second", "m3", 200);
    let search = |mut args: Value| {
        args["query"] = json!("crossproject");
        f.call("session_search", args)
    };
    assert_eq!(search(json!({})).unwrap()["items"], json!([]));
    assert_eq!(
        search(json!({"project":project})).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        search(json!({"project":project,"all_projects":true}))
            .unwrap_err()
            .code,
        "invalid_arguments"
    );
    assert_eq!(
        search(json!({"project":"peer:foreign:project"}))
            .unwrap_err()
            .code,
        "permission_denied"
    );
    let all = search(json!({"all_projects":true,"limit":1})).unwrap();
    assert_eq!(all["items"][0]["session_id"], id);
    let cursor = &all["next_cursor"];
    assert!(cursor.is_string());
    assert_eq!(
        search(json!({"cursor":cursor})).unwrap_err().code,
        "invalid_cursor"
    );
    assert_eq!(
        search(json!({"cursor":cursor,"all_projects":true})).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    crate::storage::session_paths::attach_session_workspace_path_conn(&f.db().write(), &id, None)
        .unwrap();
    assert_eq!(
        search(json!({"all_projects":true})).unwrap()["items"],
        json!([])
    );
    assert_eq!(
        f.call_as(&id, "session_search", json!({"query":"crossproject"}))
            .unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    f.db().write().execute_batch("INSERT OR IGNORE INTO projects(id,name,created_at,updated_at) VALUES ('noending-system','internal','now','now');").unwrap();
    assert_eq!(
        search(json!({"project":"noending-system"}))
            .unwrap_err()
            .code,
        "permission_denied"
    );
    assert_eq!(
        f.call("session_messages", json!({"id":id}))
            .unwrap_err()
            .code,
        "permission_denied"
    );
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
fn inbox_receive_requires_a_request_id_and_replays_only_the_callers_batch() {
    let f = Fixture::new();
    let actor = f.session();
    for args in [
        json!({}),
        json!({"request_id":"pull-1","session":"other"}),
        json!({"request_id":"pull-1","limit":1}),
    ] {
        assert_eq!(
            f.call("inbox_receive", args).unwrap_err().code,
            "invalid_arguments"
        );
    }
    assert!(
        service::connector_command(json!({"action":"inbox_receive","session":"other"})).is_err()
    );
    assert!(service::connector_command(json!({"action":"inbox_receive"})).is_ok());
    let pull = |id| f.call("inbox_receive", json!({"request_id":id}));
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
