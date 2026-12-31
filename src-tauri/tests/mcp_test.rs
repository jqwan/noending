//! Real stdio process boundary: no desktop app, no model or external account.
mod support;
use noending_lib::{domain::AgentTool, storage::Db, workspace::home::NoEndingHome};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use support::mcp::Client;

struct Fixture {
    root: PathBuf,
    home: NoEndingHome,
}
// After a disconnect the client must recover the committed domain result.
// The common key stores neither a second result nor a copy of the message.
fn assert_domain_receipt(db: &Db, session: &str, request: &str) {
    assert!(db
        .read()
        .query_row(
            "SELECT result IS NULL AND length(digest)=32 FROM cli_requests
         WHERE actor=?1 AND request_id=?2",
            [session, request],
            |row| row.get::<_, bool>(0),
        )
        .unwrap());
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("noending-mcp-{}", noending_lib::storage::new_id()));
        let home = NoEndingHome::new(root.join("数据 home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        Self { root, home }
    }
    fn command(&self, exe: &str) -> Command {
        let mut command = Command::new(exe);
        command
            .args(["--home", self.home.root.to_str().unwrap(), "mcp", "serve"])
            .env("NOENDING_HOME", self.root.join("wrong-home"))
            .env_remove("NOENDING_EXTERNAL_HOST")
            .env_remove("NOENDING_CODEX_LAUNCH_KEY")
            .env_remove("NOENDING_TERMINAL_ID")
            .env_remove("NOENDING_TERMINAL_RPC_SOCKET")
            .env_remove("NOENDING_SESSION_ACCESS");
        command
    }
    fn manager(&self) -> noending_lib::session_control::DesktopHost {
        let db = Db::open(&self.home.db_path).unwrap();
        support::workspace_manager(&db, &self.home, "manager");
        support::session_desktop(&self.home, &["manager"])
    }
    fn start(&self) -> Client {
        Client::start(self.command(env!("CARGO_BIN_EXE_ne")))
    }
    fn start_as(&self, session: &str) -> Client {
        let mut command = self.command(env!("CARGO_BIN_EXE_ne"));
        support::session_credentials(&mut command, session);
        Client::start(command)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

// Exercise an unmodified, previously shipped stdio binary against this
// build's authenticated terminal transport. No installed Home is opened.
#[test]
#[ignore = "set NOENDING_TEST_V1_NE to the previous signed v1 executable"]
fn v1_connector_uses_current_scoped_tools_without_reloading() {
    let program = std::env::var_os("NOENDING_TEST_V1_NE").unwrap();
    let f = Fixture::new();
    let host = f.manager();
    let mut command = support::terminal_rpc_command(&f.home, &host, program, "manager");
    command.args(["--home", f.home.root.to_str().unwrap(), "mcp", "serve"]);
    // The published v1 binary supplies its own initialization text.
    let (mut client, initialized) = Client::connect(command);
    assert!(initialized["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("workspace_tools"));
    let catalog = client.ok("workspace_tools", json!({}));
    assert_eq!(catalog["connector_revision"], 1);
    assert!(catalog.get("api_revision").is_none());
    assert!(!catalog["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "task_assign"));
    assert_eq!(client.ok("mailbox_list", json!({}))["unread"], 0);
    assert_eq!(
        client.call_with_meta("object_list", json!({"kind":"project"}), None)["ok"],
        true
    );
    assert_eq!(
        client.call("team_self", json!({}))["error"]["code"],
        "tool_unavailable"
    );
    let schema = client.ok("workspace_tools", json!({"name":"task_create"}));
    assert_eq!(schema["tool"]["via"], "workspace_write");
    let args = json!({"name":"task_create","arguments":{"title":"首次投递","description":""},"request_id":"legacy-request"});
    let task = client.ok("workspace_write", args.clone());
    assert!(task["task_id"].is_string());
    let refreshed = client.ok("workspace_tools", json!({}));
    assert!(refreshed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "task_assign"));
    assert_eq!(
        client.ok("workspace_write", args)["task_id"],
        task["task_id"]
    );
    assert_eq!(
        client.ok(
            "workspace_read",
            json!({"name":"task_get","arguments":{"task_id":task["task_id"]}})
        )["items"],
        json!([])
    );
    assert_eq!(
        client.call("mailbox_list", json!({"session":"not-manager"}))["error"]["code"],
        "identity_mismatch"
    );
}

#[test]
fn embedded_terminal_mcp_routes_tools_and_wait_through_the_host() {
    let program = std::ffi::OsStr::new(env!("CARGO_BIN_EXE_ne"));
    let fixture = Fixture::new();
    let db = Db::open(&fixture.home.db_path).unwrap();
    support::workspace_manager(&db, &fixture.home, "manager");
    db.write()
        .execute_batch(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
        VALUES('reply','codex','reply-native','jsonl','/reply')",
        )
        .unwrap();
    let host = support::session_desktop(&fixture.home, &["manager", "reply"]);
    let command = |session| {
        let mut command = support::terminal_rpc_command(&fixture.home, &host, program, session);
        command.args([
            "--home",
            fixture.home.root.to_str().unwrap(),
            "mcp",
            "serve",
        ]);
        command
    };
    let mut manager = Client::start(command("manager"));
    let mut reply = Client::start(command("reply"));
    let catalog = manager.request("tools/list", json!({}));
    let services: Vec<_> = catalog["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|spec| spec["name"].as_str())
        .filter(|n| n.starts_with("service_"))
        .collect();
    assert_eq!(services, ["service_status"]);
    let entry = |name| {
        catalog["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|spec| spec["name"] == name)
            .unwrap()
    };
    for (name, read) in [
        ("workspace_tools", true),
        ("workspace_read", true),
        ("workspace_write", false),
    ] {
        let spec = entry(name);
        assert_eq!(spec["annotations"]["readOnlyHint"], read);
        assert_eq!(
            spec["inputSchema"]["properties"]["request_id"].is_object(),
            !read
        );
        for field in spec["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .values()
        {
            assert!(field.is_object(), "{name}: {field}");
        }
    }
    assert_eq!(
        entry("workspace_write")["annotations"]["openWorldHint"],
        true
    );
    let memory = manager.ok("workspace_tools", json!({"guide":"memory"}));
    assert_eq!(memory["name"], "ne-recall");
    let recall = memory["body"].as_str().unwrap();
    assert!(recall.contains("session_messages") && recall.contains("session_search"));
    assert!(!recall.contains("summary_"));
    assert_eq!(
        manager.call("workspace_tools", json!({"guide":"extraction"}))["error"]["code"],
        "invalid_arguments"
    );
    let guide = manager.ok("workspace_tools", json!({"guide":"tasks"}));
    assert_eq!(guide["name"], "ne-task");
    let flow = guide["body"].as_str().unwrap();
    for step in [
        "task_list",
        "task_create",
        "task_update",
        "item_create",
        "item_update",
        "task_assign",
        "dispatch",
        "task_review",
        "task_close",
    ] {
        assert!(flow.contains(step), "{step}");
    }
    let execution = manager.ok("workspace_tools", json!({"guide":"execution"}));
    let worker = execution["body"].as_str().unwrap();
    assert!(worker.contains("dispatch_id") && worker.contains("不另建任务"));
    assert!(worker.contains("task_report") && worker.contains("request_get"));
    let dispatch = manager.ok("workspace_tools", json!({"guide":"dispatch"}));
    assert!(dispatch["body"].as_str().unwrap().contains("task_assign"));
    assert!(guide.get("pages").is_none());
    let index = manager.ok("workspace_tools", json!({"guide":"index"}));
    assert!(!index["pages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "access" || p == "mailbox" || p == "brief" || p == "extraction"));
    assert_eq!(
        manager.call("workspace_tools", json!({"guide":"../access.json"}))["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        manager.call(
            "workspace_tools",
            json!({"guide":"tasks","name":"task_create"})
        )["error"]["code"],
        "invalid_arguments"
    );
    db.set_setting("plugins.noending.codex", "disabled")
        .unwrap();
    for name in ["workspace_tools", "mailbox_list"] {
        assert_eq!(
            manager.call(name, json!({}))["error"]["code"],
            "plugin_disabled"
        );
    }
    db.set_setting("plugins.noending.codex", "enabled").unwrap();
    let additional = manager.ok("workspace_tools", json!({}));
    {
        let deferred = additional["tools"].as_array().unwrap();
        for name in [
            "session_start_status",
            "freshness",
            "object_list",
            "object_get",
            "project_resolve",
            "session_search",
            "session_messages",
        ] {
            assert!(
                deferred
                    .iter()
                    .any(|t| t["name"] == name && t["via"] == "workspace_read"),
                "{name}"
            );
        }
        for tool in deferred
            .iter()
            .chain(catalog["result"]["tools"].as_array().unwrap())
        {
            assert!(!tool["name"].as_str().unwrap().starts_with("summary_"));
        }
        for (via, name) in [
            ("workspace_read", "summary_get"),
            ("workspace_read", "summary_search"),
            ("workspace_read", "summary_context"),
            ("workspace_read", "summary_input"),
            ("workspace_write", "summary_submit"),
        ] {
            assert_eq!(
                manager.call(via, json!({"name":name}))["error"]["code"],
                "tool_unavailable",
                "{name}"
            );
        }
        assert_eq!(
            entry("inbox_receive")["annotations"]["destructiveHint"],
            false
        );
        for name in ["inbox_receive", "mailbox_reply"] {
            assert_eq!(entry(name)["annotations"]["readOnlyHint"], false);
        }
        assert!(deferred
            .iter()
            .any(|d| d["name"] == "task_create" && d["via"] == "workspace_write"));
        for tool in catalog["result"]["tools"].as_array().unwrap() {
            assert!(tool.get("outputSchema").is_none());
            assert!(!deferred.iter().any(|d| d["name"] == tool["name"]));
        }
        for name in ["mailbox_list", "mailbox_read", "mailbox_wait"] {
            let schema = &entry(name)["inputSchema"];
            assert!(schema["properties"]["session"].is_object());
            assert!(!schema["required"]
                .as_array()
                .is_some_and(|keys| keys.iter().any(|k| k == "session")));
        }
        let permissions = manager.ok("session_permissions", json!({}));
        assert_eq!(permissions["can_lead"], true);
        assert_eq!(permissions["can_dispatch"], false);
        assert!(permissions.get("api_revision").is_none());
        assert_eq!(manager.ok("mailbox_list", json!({}))["unread"], 0);
        assert!(additional.get("api_revision").is_none());
        assert_eq!(additional["connector_revision"], 2);
    }
    assert_eq!(
        manager.call("workspace_read", json!({"name":"mailbox_list"}))["error"]["code"],
        "direct_tool_required"
    );
    for name in [
        "service_stop",
        "agent_publish",
        "workspace_read",
        "workspace_write",
        "workspace_tools",
        "execute_once",
    ] {
        assert_eq!(
            manager.call("workspace_write", json!({"name":name}))["error"]["code"],
            "tool_unavailable"
        );
    }
    assert_eq!(
        manager.call(
            "workspace_read",
            json!({"name":"future","direct":[],"threadId":"reply"})
        )["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(manager.ok("service_status", json!({}))["state"], "running");
    for name in ["service_start", "service_stop", "service_restart"] {
        assert_eq!(
            manager.request("tools/call", json!({"name":name,"arguments":{}}))["error"]["code"],
            -32602
        );
    }
    assert_eq!(
        manager.ok("session_identity", json!({}))["session_id"],
        "manager"
    );
    assert_eq!(
        manager.call("mailbox_list", json!({"session":"reply"}))["error"]["code"],
        "identity_mismatch"
    );
    let task = manager.ok(
        "workspace_write",
        json!({"name":"task_create","arguments":{"title":"代理任务","description":""}}),
    );
    let pending = manager.begin(
        "tools/call",
        json!({"name":"mailbox_wait", "arguments":{"session":"manager", "timeout_seconds":10}}),
    );
    assert_eq!(
        manager.ok("task_get", json!({"task_id":task["task_id"]}))["items"],
        json!([])
    );
    let sent = reply.ok(
        "mailbox_send",
        json!({"to":"manager", "message":"已核对任务"}),
    );
    let waited = manager.response(pending);
    let waited = &waited["result"]["structuredContent"]["data"];
    assert_eq!(waited["status"], "messages");
    let message = waited["items"][0]["id"].as_str().unwrap();
    let read = manager.ok(
        "mailbox_read",
        json!({"session":"manager", "message_id":message}),
    );
    assert_eq!(read["sender_session_id"], "reply");
    assert_eq!(read["body"], "已核对任务");
    assert_eq!(sent["message_id"], message);
    let response = manager.ok(
        "workspace_write",
        json!({"name":"mailbox_reply",
        "arguments":{"reply_to":message,"message":"已收到"}}),
    );
    assert_eq!(response["session"], "reply");
    assert_eq!(
        reply.ok("mailbox_read", json!({"message_id":response["message_id"]}))["sender_session_id"],
        "manager"
    );
    // Changing the outer method cannot bypass discovery or grant permissions.
    for name in ["item_create", "task_update", "task_assign"] {
        let error = reply.call(
            "workspace_write",
            json!({"name":name,"arguments":{"task_id":task["task_id"]}}),
        );
        assert_eq!(error["error"]["code"], "permission_denied");
    }

    manager.finish();
    reply.finish();
    assert!(!fixture.home.root.join("wrong-home").exists());
}

#[test]
#[cfg(any(windows, target_os = "macos"))]
fn zcode_connector_without_a_verified_launch_rejects_session_calls() {
    let fixture = Fixture::new();
    let mut command = fixture.command(env!("CARGO_BIN_EXE_ne"));
    command.env("NOENDING_EXTERNAL_HOST", "zcode");
    let mut client = Client::start(command);
    assert!(
        !fixture.home.db_path.exists(),
        "external connectors must not open or migrate SQLite"
    );
    let args = json!({});
    let metadata = |session, scoped| {
        Some(json!({
            "session_id": session,
            "com.zcode/request-context": {"session_id": scoped},
        }))
    };
    assert_eq!(
        client.call_with_meta("session_identity", args.clone(), metadata("one", "two"))["error"]
            ["code"],
        "session_context_missing",
    );
    assert_eq!(
        client.call_with_meta("session_identity", args, metadata("one", "one"))["error"]["code"],
        if cfg!(windows) {
            "session_access_required"
        } else {
            "service_stopped"
        },
    );
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn native_host_metadata_without_verified_launch_cannot_access_mailbox() {
    let fixture = Fixture::new();
    let root = "68d7c14c-66b6-4b26-bb23-80faeb059c16";
    let other = "1a661450-4447-40f0-b0d0-02ac0ae2fcaf";
    let qoder = |scoped| {
        json!({
            "com.qoder/turnContext": {"sessionId": root},
            "com.qoder/sessionResourceContext": {"sessionId": scoped},
        })
    };
    let cases = [
        #[cfg(target_os = "macos")]
        (
            "claude_code",
            json!({"sessionId":root}),
            json!({"claudecode/toolUseId":"toolu_test"}),
        ),
        #[cfg(windows)]
        ("qoder_windows", qoder(other), qoder(root)),
        ("qoder_cn", qoder(other), qoder(root)),
        (
            "antigravity",
            json!({"antigravity.google/conversation_id": root}),
            json!({
                "antigravity.google/root_conversation_id": root,
                "antigravity.google/conversation_id": other,
            }),
        ),
        (
            "workbuddy",
            json!({"workbuddy.ai/conversationId": root}),
            json!({
                "workbuddy.ai/conversationId": root,
                "workbuddy.ai/requestId": "request",
                "workbuddy.ai/messageId": "message",
            }),
        ),
    ];
    for (host, invalid, valid) in cases {
        let mut command = fixture.command(env!("CARGO_BIN_EXE_ne"));
        command.env("NOENDING_EXTERNAL_HOST", host);
        let mut client = Client::start(command);
        assert_eq!(
            client.call_with_meta("session_identity", json!({}), Some(invalid))["error"]["code"],
            "session_context_missing",
            "{host}",
        );
        for (tool, parameters) in [
            ("session_identity", json!({})),
            ("workspace_tools", json!({})),
            ("workspace_read", json!({"name":"future"})),
            ("workspace_write", json!({"name":"future"})),
            ("mailbox_list", json!({"session": root, "state": "all"})),
            ("mailbox_send", json!({"to": other, "message": "fixture"})),
        ] {
            assert_eq!(
                client.call_with_meta(tool, parameters, Some(valid.clone()))["error"]["code"],
                if cfg!(target_os = "macos") {
                    "service_stopped"
                } else {
                    "session_access_required"
                },
                "{host} {tool}",
            );
        }
    }
}

#[test]
#[cfg(not(any(windows, target_os = "macos")))]
fn unsupported_zcode_desktop_connector_cannot_start_mcp() {
    let fixture = Fixture::new();
    let output = fixture
        .command(env!("CARGO_BIN_EXE_ne"))
        .env("NOENDING_EXTERNAL_HOST", "zcode")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "disabled connector must not serve a catalog"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("需要从 NoEnding 启动并核验 ZCode 的正式桌面会话"),
        "{output:?}"
    );
}

#[test]
fn stdio_catalog_is_public_and_workspace_records_require_a_verified_session() {
    let f = Fixture::new();
    for exe in [env!("CARGO_BIN_EXE_ne"), env!("CARGO_BIN_EXE_noending")] {
        let mut client = Client::start(f.command(exe));
        let catalog = client.request("tools/list", json!({}));
        let tools = catalog["result"]["tools"].as_array().unwrap();
        // WorkBuddy rejects the entire tools/list if any input property is a boolean schema.
        for tool in tools {
            if let Some(properties) = tool["inputSchema"]["properties"].as_object() {
                for (name, schema) in properties {
                    assert!(schema.is_object(), "{}.{name}: {schema}", tool["name"]);
                }
            }
        }
        for item in tools {
            let name = item["name"].as_str().unwrap();
            assert!(
                name.starts_with("service_") || matches!(name, "status" | "runtime_list"),
                "{name}"
            );
        }
        let status = client.ok("status", json!({}));
        assert_eq!(status["connector_revision"], 2);
        assert!(status.get("api_revision").is_none());
        for name in [
            "object_list",
            "workspace_write",
            "task_create",
            "session_identity",
        ] {
            let denied = client.request("tools/call", json!({"name":name,"arguments":{}}));
            assert_eq!(denied["error"]["code"], -32602);
        }

        client.finish();
    }
    assert!(!f.root.join("wrong-home").exists());
    // Startup failures must stay on stderr, with no one-shot CLI JSON on stdout.
    let bad_home = f.root.join("not-a-directory");
    std::fs::write(&bad_home, "file").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ne"))
        .args(["mcp", "serve", "--home", bad_home.to_str().unwrap()])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
}

#[test]
fn source_queries_do_not_scan_and_explicit_sync_exposes_paginated_history_and_evidence() {
    let f = Fixture::new();
    let source_dir = f.root.join("source");
    let cwd = f.root.join("project");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let meta = json!({"type":"session_meta","payload":{"id":"mcp-native-session","cwd":cwd}});
    let message = |id: &str, role: &str, text: &str| json!({"type":"response_item","payload":{"type":"message","id":id,"role":role,"content":[{"type":if role=="user" {"input_text"} else {"output_text"},"text":text}]}});
    let transcript = source_dir.join("rollout-test.jsonl");
    let first_prefix = format!("First evidence{}", "甲".repeat(1986));
    std::fs::write(
        &transcript,
        format!(
            "{meta}\n{}\n{}\n",
            message("m1", "user", &format!("{first_prefix}乙")),
            message("m2", "assistant", "Second evidence")
        ),
    )
    .unwrap();
    let db = Db::open(&f.home.db_path).unwrap();
    let source = db
        .add_ingest_source(AgentTool::Codex, source_dir.to_str().unwrap())
        .unwrap();
    assert!(db.list_sessions(Default::default()).unwrap().is_empty());
    noending_lib::ingestion::reconcile_source(&db, &source, &|_| {}).unwrap();
    let sid = db
        .list_sessions(Default::default())
        .unwrap()
        .pop()
        .unwrap()
        .id;
    let project = support::register_directory(&db, &f.home, &cwd);
    db.tx(|tx| {
        noending_lib::storage::session_paths::attach_session_workspace_path_conn(
            tx,
            &sid,
            Some(&project.id),
        )
    })
    .unwrap();
    support::workspace_manager(&db, &f.home, "reader");
    let _host = support::session_desktop(&f.home, &[&sid, "reader"]);
    let mut client = f.start_as(&sid);
    let sessions = client.ok("object_list", json!({"kind":"session"}));
    let id = sessions["items"][0]["id"].clone();
    let resolved = client.ok(
        "session_resolve",
        json!({"tool":"codex","native_id":"mcp-native-session"}),
    );
    assert_eq!(resolved["id"], id);
    assert_eq!(resolved["native_id"], "mcp-native-session");
    assert_eq!(resolved["project_id"], sessions["items"][0]["project_id"]);
    assert_eq!(
        client.ok(
            "object_list",
            json!({"kind":"session","project":resolved["project_id"]})
        )["items"][0]["id"],
        id
    );
    let first = client.ok("session_messages", json!({"id":id,"limit":1}));
    assert_eq!(first["messages"][0]["content"], "Second evidence");
    assert!(first["next_cursor"].is_string());
    let second = client.ok(
        "session_messages",
        json!({"id":id,"cursor":first["next_cursor"]}),
    );
    assert_eq!(second["messages"][0]["content"], first_prefix);
    assert!(second["next_cursor"].is_null());
    let hits = client.ok("session_search", json!({"query":"Second evidence"}));
    assert_eq!(hits["items"][0]["session_id"], id);
    let snippet = client.ok("session_messages", json!({"id":id,"query":"Second"}));
    assert_eq!(snippet["items"][0]["snippet"], "Second evidence");
    let full = client.ok("session_messages", json!({"id":id,"from":1,"to":1}));
    assert_eq!(full["messages"][0]["content"], first_prefix);
    let rest = client.ok(
        "session_messages",
        json!({"id":id,"content_cursor":full["messages"][0]["next_content_cursor"]}),
    );
    assert_eq!(rest["message"]["content"], "乙");
    assert_eq!(rest["message"]["sequence"], 1);
    assert!(rest["message"]["next_content_cursor"].is_null());
    // A different project can look up this source without joining a task.
    let mut reader = f.start_as("reader");
    let directory = reader.ok(
        "object_list",
        json!({"kind":"session","project":project.project_id}),
    );
    assert_eq!(directory["items"][0]["id"], id);
    assert!(directory["items"][0].get("title").is_some());
    assert!(directory["items"][0].get("model").is_some());
    assert!(directory["items"][0]["state"].is_string());
    assert_eq!(
        reader.ok("session_search", json!({"query":"Second evidence"}))["items"],
        json!([])
    );
    let found = reader.ok(
        "session_search",
        json!({"query":"Second evidence","all_projects":true}),
    );
    assert_eq!(found["items"][0]["session_id"], id);
    let reply = reader.ok("session_messages", json!({"id":id,"view":"latest_reply"}));
    assert_eq!(reply["messages"], first["messages"]);
    assert!(reply["next_cursor"].is_null());
    let turn = reader.ok("session_messages", json!({"id":id,"view":"latest_turn"}));
    assert_eq!(turn["messages"].as_array().unwrap().len(), 2);
    assert_eq!(turn["messages"][0]["role"], "user");
    assert_eq!(turn["messages"][1]["role"], "assistant");
    assert_eq!(
        reader.call("session_terminals", json!({"session":id}))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        reader.call("mailbox_list", json!({"session":id}))["error"]["code"],
        "identity_mismatch"
    );
    reader.finish();
    client.finish();
}

#[test]
fn mcp_session_controls_replay_desktop_receipts_across_connections() {
    use noending_lib::session_control::{ControlCommand, DesktopHost};
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('sender','codex','sender-native','jsonl','/sender'),('target','codex','target-native','jsonl','/target')").unwrap();
    support::workspace_manager(&db, &f.home, "sender");
    let own = support::register_directory(&db, &f.home, &f.root.canonicalize().unwrap());
    let outside = f.root.join("other-project");
    std::fs::create_dir(&outside).unwrap();
    let other = support::register_directory(&db, &f.home, &outside.canonicalize().unwrap());
    db.write()
        .execute(
            "UPDATE sessions SET workspace_path_id=?1,cwd=?2 WHERE id='target'",
            [&own.id, &own.canonical_path],
        )
        .unwrap();
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id) VALUES('other','codex','other-native','jsonl','/other',?1)",[&other.id]).unwrap();
    let _host=DesktopHost::start(&f.home,move|command,sender_terminal|match command {
        ControlCommand::List{session}=>Ok(json!({"items":[],"session":session})),
        ControlCommand::VerifyAgentSession{access} if sender_terminal.as_deref()==Some("caller-terminal") && access=="test-access-caller-terminal" => Ok(json!({"session_id":"sender","identity_revision":0,"agent_id":null})),
        ControlCommand::VerifyAgentSession{..}|ControlCommand::VerifyTerminalIdentity{..}
        |ControlCommand::SessionStartStatus{..}|ControlCommand::Handoff{..}|ControlCommand::Service{..}|ControlCommand::RegisterCodexLaunch{..}|ControlCommand::CallExternalSession{..}=>unreachable!(),
        ControlCommand::UpgradeInstall{verified_session,package}=>Ok(json!({"owner":verified_session,"terminal":sender_terminal,"package":package,"run":noending_lib::storage::new_id()})),
        ControlCommand::Schedule{verified_session,operation}=>Ok(json!({"owner":verified_session,"operation":operation,"run":noending_lib::storage::new_id()})),
        ControlCommand::Resume{session,target}=>Ok(json!({"session":session,"target":target,"terminal_id":noending_lib::storage::new_id()})),
        ControlCommand::Start(p)=>Ok(json!({"terminal_id":noending_lib::storage::new_id(),"options":p,"caller_terminal":sender_terminal})),
        ControlCommand::Identity{claimed}=>if claimed.as_deref().is_none_or(|id|id=="sender") {
            Ok(json!({"session_id":"sender"}))
        } else {
            Err(noending_lib::cli::CliError{code:"sender_identity_changed".into(),message:"fixture binding mismatch".into(),details:None})
        },
    }).unwrap();
    let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
    support::session_credentials(&mut command, "caller-terminal");
    let mut client = Client::start(command);
    assert_eq!(
        client.ok("session_terminals", json!({"session":"sender"}))["session"],
        "sender"
    );
    // The scheduler gets the signed caller, and the same logical write
    // through two MCP connections must not result in a second call.
    let created = client.ok(
        "schedule_create",
        json!({"name":"复核","description":"检查进展","request_id":"cross-schedule"}),
    );
    assert_eq!(created["owner"], "sender");
    assert_eq!(created["operation"]["op"], "create");
    let mut reconnected =
        Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, "caller-terminal");
    let upgrade = json!({"package":"/test/NoEnding.app","request_id":"install-1"});
    let accepted = client.ok("upgrade_install", upgrade.clone());
    assert_eq!(accepted["owner"], "sender");
    assert_eq!(accepted["terminal"], "caller-terminal");
    assert_eq!(reconnected.ok("upgrade_install", upgrade), accepted);
    assert_eq!(
        client.call(
            "upgrade_install",
            json!({"package":"/other","verified_session":"other","request_id":"install-2"})
        )["ok"],
        false
    );
    let response = reconnected.call(
        "schedule_create",
        json!({"name":"复核","description":"检查进展","request_id":"cross-schedule"}),
    );
    assert_eq!(response["request_id"], "cross-schedule");
    assert_eq!(response["data"], created, "{response}");
    assert_eq!(client.ok("schedule_list", json!({}))["owner"], "sender");
    // Invalid prompts must fail before launching or reserving the request ID.
    let check_prompt = |client: &mut Client, name: &str, valid: &Value| {
        for message in [
            None,
            Some(Value::Null),
            Some(json!("")),
            Some(json!(" \t\n\u{3000}")),
            Some(json!("before\0after")),
        ] {
            let mut args = valid.clone();
            if let Some(value) = message {
                args["message"] = value;
            } else {
                args.as_object_mut().unwrap().remove("message");
            }
            let response = client.call(name, args.clone());
            assert_eq!(
                response["error"]["code"], "invalid_arguments",
                "{name} {args}: {response}"
            );
        }
        let spec = client.ok("workspace_tools", json!({"name":name}));
        let schema = &spec["tool"]["arguments_schema"];
        assert!(schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("message")));
        let message = &schema["properties"]["message"];
        assert_eq!(message["type"], "string");
        assert_eq!(message["minLength"], 1);
        assert!(message["pattern"].is_string());
    };
    client.ok(
        "task_create",
        json!({"title":"Launch","description":"","project_ids":[own.project_id]}),
    );
    let cwd = f.root.to_str().unwrap();
    let arguments = json!({
        "cwd": cwd,
        "tool": "codex",
        "message": "  literal 中文\n$()\n",
        "request_id": "mcp-start"
    });
    check_prompt(&mut client, "session_start", &arguments);
    let spec = client.ok("workspace_tools", json!({"name":"session_start"}));
    let target = &spec["tool"]["arguments_schema"]["properties"]["target"];
    assert_eq!(target["enum"], json!(["embedded", "terminal"]));
    assert_eq!(target["default"], "embedded");
    let mut desktop = arguments.clone();
    desktop["target"] = json!("desktop");
    assert_eq!(
        client.call("session_start", desktop)["error"]["code"],
        "unsupported_target"
    );
    let start = client.ok("session_start", arguments.clone());
    assert_eq!(start["options"]["message"], arguments["message"]);
    let replay = reconnected.ok("session_start", arguments.clone());
    assert_eq!(start["terminal_id"], replay["terminal_id"]);
    let mut changed = arguments;
    changed["message"] = json!("different prompt");
    assert_eq!(
        client.call("session_start", changed)["error"]["code"],
        "request_conflict"
    );
    assert_eq!(start["caller_terminal"], "caller-terminal");
    assert_eq!(
        start["options"]["cwd"],
        noending_lib::workspace::resolver::physical_directory(cwd).unwrap()
    );
    let receipt = reconnected.call("request_get", json!({"id":"mcp-start"}));
    assert_eq!(
        receipt["data"]["response"]["data"]["terminal_id"],
        start["terminal_id"]
    );

    let profile = support::session_agent(&db, "sender");
    let archive = noending_lib::agent::directory(&f.home).join(&profile);
    assert!(!archive.join("IDENTITY.md").exists());
    let project_id = db
        .get_session("sender")
        .unwrap()
        .unwrap()
        .project_id
        .unwrap();
    let project =
        |client: &mut Client| client.ok("object_get", json!({"kind":"project","id":project_id}));
    let info = project(&mut client);
    assert_eq!(info["is_agent"], true);
    assert_eq!(info["agent"]["id"], profile);
    assert!(info["agent"]["warning"].is_null());
    std::fs::remove_file(archive.join("AGENTS.md")).unwrap();
    assert!(project(&mut client)["agent"]["warning"].is_string());
    assert!(!archive.join("AGENTS.md").exists());
    std::fs::write(archive.join("AGENTS.md"), "").unwrap();
    assert!(project(&mut client)["agent"]["warning"].is_null());
    let cwd = archive.to_str().unwrap();
    let own_session = db
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "own-history",
            None,
            Some(cwd),
            Some(&noending_lib::workspace::path_identity_of(cwd).unwrap()),
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let perms = client.ok("session_permissions", json!({"project":project_id}));
    assert_eq!(perms["project"]["can_launch"], true);
    let args = json!({"project_id":project_id,"tool":"codex","message":"继续我的工作","target":"terminal","request_id":"own-start"});
    let started = client.ok("session_start", args);
    assert_eq!(started["options"]["target"], "terminal");
    assert_eq!(
        std::path::Path::new(started["options"]["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        archive.canonicalize().unwrap()
    );
    assert_eq!(client.call("session_start",json!({"project_id":project_id,"cwd":cwd.to_owned()+"/missing","tool":"codex","message":"x"}))["ok"],false);
    let resumed = client.ok(
        "session_resume",
        json!({"id":own_session,"request_id":"own-resume"}),
    );
    assert_eq!(resumed["session"], own_session);
    assert_eq!(resumed["target"], "embedded");
    assert_eq!(
        client.ok(
            "session_resume",
            json!({"id":own_session,"target":"desktop"})
        )["target"],
        "desktop"
    );
    let reply = reconnected.call(
        "session_resume",
        json!({"id":own_session,"request_id":"own-resume"}),
    );
    reconnected.finish();
    assert_eq!(reply["request_id"], "own-resume");
    assert_eq!(reply["data"]["session"], own_session);
    assert_eq!(reply["data"]["terminal_id"], resumed["terminal_id"]);
    db.write()
        .execute(
            "UPDATE sessions SET cwd=?1 WHERE id=?2",
            [&other.canonical_path, &own_session],
        )
        .unwrap();
    assert_eq!(
        client.call("session_resume", json!({"id":own_session}))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        client.ok("session_resume", json!({"id":"target"}))["session"],
        "target"
    );
    db.write()
        .execute(
            "UPDATE sessions SET archived_at='archived' WHERE id='sender'",
            [],
        )
        .unwrap();
    assert_eq!(
        client.call("session_resume", json!({"id":"target"}))["error"]["code"],
        "permission_denied"
    );
    client.finish();
}

#[test]
fn mailbox_peers_preserve_remote_scope_without_local_authority() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    let actor = noending_lib::storage::new_id();
    let peer = noending_lib::storage::new_id();
    let address = format!("peer:{}:{actor}", peer);
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES(?1,'codex','local','jsonl','/local')",[&actor]).unwrap();
    let _host = support::session_desktop(&f.home, &[&actor]);
    let mut local = f.start_as(&actor);
    let empty = local.ok("mailbox_peers", json!({}));
    assert_eq!(empty, json!({"contacts":[],"sent":[]}));
    // Even an identical UUID in both Homes is never a local sender.
    {
        let (seq, kind, label) = (1, "remote_session", "远程会话");
        let mid = noending_lib::storage::new_id();
        db.write().execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at,peer_id,remote_id,remote_seq,remote_epoch)
            VALUES(?1,?2,?3,'远程来信','2026-01-01T00:00:00Z',?4,?5,?6,?7)",rusqlite::params![mid,actor,address,peer,noending_lib::storage::new_id(),seq,noending_lib::storage::new_id()]).unwrap();
        let mail = local.ok("mailbox_read", json!({"session":actor,"message_id":mid}));
        assert_eq!(mail["sender_authority"]["kind"], kind);
        assert!(mail["sender_authority"].get("current_positions").is_none());
        let hits = noending_lib::search::messages::mailbox(&db, &actor, &mid)
            .unwrap()
            .items;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title.as_deref(), Some(label));
        assert_eq!(mail["sender_authority"]["link_id"], peer);
        // Remote mail must not fall back to an identical local UUID.
        assert_eq!(
            local.call(
                "mailbox_reply",
                json!({"reply_to":mid,"message":"missing grant"})
            )["error"]["code"],
            "permission_denied"
        );
        assert_eq!(mail["sender_session_id"], address);
        assert!(mail.get("sender").is_none());
    }
    let before = db.mailbox_unread(&actor).unwrap();
    let send = json!({"to":address,"message":"unlinked","request_id":"peer-test"});
    assert_eq!(
        local.call("mailbox_send", send.clone())["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        local.ok("request_get", json!({"id":"peer-test"}))["response"]["error"]["code"],
        "permission_denied"
    );
    let mut forged = send;
    forged["user"] = json!(true);
    assert_eq!(
        local.call("mailbox_send", forged)["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(db.mailbox_unread(&actor).unwrap(), before);
    local.finish();
}

#[test]
fn mailbox_tools_verify_the_ordinary_session_and_use_its_identity_for_receipts() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('sender','codex','sender','jsonl','/sender'),('target','codex','target','jsonl','/target')").unwrap();
    let _host = support::session_desktop(&f.home, &["sender", "target"]);
    let mut public = f.start();
    for (tool, args) in [
        (
            "mailbox_send",
            json!({"to":"target","message":"omitted sender"}),
        ),
        ("mailbox_peers", json!({})),
        (
            "mailbox_reply",
            json!({"reply_to":"id","message":"unverified"}),
        ),
        ("mailbox_list", json!({})),
        ("mailbox_list", json!({"session":"target"})),
        (
            "mailbox_read",
            json!({"session":"target","message_id":"letter"}),
        ),
        (
            "mailbox_mark",
            json!({"session":"target","message_id":"letter","revision":1,"state":"read"}),
        ),
        (
            "mailbox_wait",
            json!({"session":"target","timeout_seconds":0}),
        ),
    ] {
        assert_eq!(
            public.request("tools/call", json!({"name":tool,"arguments":args}))["error"]["code"],
            -32602
        );
    }
    let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
    command.env("NOENDING_TERMINAL_ID", "sender");
    let mut terminal_id_only = Client::start(command);
    assert_eq!(
        terminal_id_only.request("tools/call",json!({"name":"mailbox_send","arguments":{"to":"target","message":"no terminal credential"}}))["error"]["code"], -32602

    );
    terminal_id_only.finish();

    let mut sender = f.start_as("sender");
    let mut recipient = f.start_as("target");
    assert_eq!(
        sender.call("mailbox_peers", json!({"session":"target"}))["error"]["code"],
        "invalid_arguments"
    );
    let args = json!({"to":"target","message":"persisted text","request_id":"mailbox-once"});
    // A failed insert is a completed *request*, never a delivery. Even after
    // the cause clears, replay must return that error without sending again.
    db.write()
        .execute_batch(
            "CREATE TRIGGER fail_delivery BEFORE INSERT ON mailbox_messages
         BEGIN SELECT RAISE(ABORT, 'test insert failure'); END;",
        )
        .unwrap();
    let mut failed = args.clone();
    failed["request_id"] = json!("mailbox-failed");
    let error = sender.call("mailbox_send", failed.clone());
    db.write()
        .execute_batch("DROP TRIGGER fail_delivery")
        .unwrap();
    let receipt = sender.ok("request_get", json!({"id":"mailbox-failed"}));
    assert_eq!(receipt["status"], "completed");
    assert_eq!(receipt["response"]["ok"], false);
    assert_eq!(receipt["response"]["error"], error["error"]);
    assert!(receipt["response"]["data"]["message_id"].is_null());
    assert_eq!(sender.call("mailbox_send", failed)["error"], error["error"]);
    let mut old_send = args.clone();
    old_send["from_session"] = json!("sender");
    assert_eq!(
        sender.call("mailbox_send", old_send)["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(db.mailbox_list("target", "all", None, 50).unwrap().total, 0);
    let sent = sender.ok("mailbox_send", args.clone());
    let mid = sent["message_id"].as_str().unwrap();
    assert_domain_receipt(&db, "sender", "mailbox-once");
    sender.finish();
    let mut sender = f.start_as("sender");
    assert_eq!(sender.ok("mailbox_send", args.clone()), sent);
    assert_eq!(db.mailbox_unread("target").unwrap(), 1);
    let mut modified = args;
    modified["message"] = json!("modified");
    assert_eq!(
        sender.call("mailbox_send", modified)["error"]["code"],
        "request_conflict"
    );
    assert_eq!(
        sender.ok("request_get", json!({"id":"mailbox-once"}))["response"]["data"]["message_id"],
        mid
    );
    assert_eq!(
        recipient.call("request_get", json!({"id":"mailbox-once"}))["error"]["code"],
        "not_found"
    );
    assert_eq!(
        public.request(
            "tools/call",
            json!({"name":"request_get","arguments":{"id":"mailbox-once"}})
        )["error"]["code"],
        -32602
    );
    let read = json!({"session":"target","message_id":mid});
    assert_eq!(
        sender.call("mailbox_read", read.clone())["error"]["code"],
        "identity_mismatch"
    );
    assert_eq!(
        recipient.ok("mailbox_list", json!({})),
        recipient.ok("mailbox_list", json!({"session":"target","state":"unread"}))
    );
    assert_eq!(
        sender.call("mailbox_list", json!({"session":"target"}))["error"]["code"],
        "identity_mismatch"
    );
    assert_eq!(
        sender.call("mailbox_send", json!({"message":"missing recipient"}))["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(db.mailbox_unread("target").unwrap(), 1);
    assert_eq!(
        recipient.call("mailbox_read", json!({"message_id":mid,"peek":true}))["ok"],
        false
    );
    assert_eq!(db.mailbox_unread("target").unwrap(), 1);
    let mail = recipient.ok("mailbox_read", read.clone());
    assert_eq!(
        mail,
        recipient.ok("mailbox_read", json!({"message_id":mid}))
    );
    assert_eq!(mail["sender_session_id"], "sender");
    assert_eq!(mail["sender_authority"]["kind"], "session");
    assert_eq!(mail["sender_authority"]["session_id"], "sender");
    assert_eq!(mail["body"], "persisted text");
    assert!(mail.get("kind").is_none() && mail.get("origin").is_none());
    assert_eq!(mail["reply_required"], true);
    assert!(mail.get("dispatch_id").is_none());
    for feedback in ["review", "blocked", "normal", "invalid"] {
        assert_eq!(
            recipient.call(
                "mailbox_reply",
                json!({"reply_to":mid,"message":"invalid","feedback":feedback})
            )["ok"],
            false
        );
    }
    for kind in ["instruction", "review", "blocked", "invalid"] {
        assert_eq!(
            recipient.call(
                "mailbox_reply",
                json!({"reply_to":mid,"message":"invalid","kind":kind})
            )["ok"],
            false
        );
    }
    assert_eq!(
        sender.call(
            "mailbox_send",
            json!({"to":"target","message":"invalid","kind":"instruction"})
        )["ok"],
        false
    );
    let reply = json!({"reply_to":mid,"message":"reply"});
    assert_eq!(sender.call("mailbox_reply", reply.clone())["ok"], false);
    let mut invalid = reply.clone();
    invalid["session"] = json!("sender");
    assert_eq!(
        recipient.call("mailbox_reply", invalid)["error"]["code"],
        "invalid_arguments"
    );
    let mut once = reply.clone();
    once["request_id"] = json!("reply-once");
    let receipt = recipient.ok("mailbox_reply", once.clone());
    assert_eq!(receipt["session"], "sender");
    assert_domain_receipt(&db, "target", "reply-once");
    assert_eq!(
        recipient.ok("request_get", json!({"id":"reply-once"}))["response"]["data"]["message_id"],
        receipt["message_id"]
    );
    assert_eq!(
        sender.ok("mailbox_read", json!({"message_id":receipt["message_id"]}))["sender_session_id"],
        "target"
    );
    db.write()
        .execute(
            "UPDATE sessions SET archived_at='now' WHERE id='sender'",
            [],
        )
        .unwrap();
    assert_eq!(recipient.call("mailbox_reply", reply)["ok"], false);
    assert_eq!(recipient.ok("mailbox_reply", once.clone()), receipt);
    db.write()
        .execute("UPDATE sessions SET archived_at=NULL WHERE id='sender'", [])
        .unwrap();
    once["reply_to"] = json!(noending_lib::storage::new_id());
    assert_eq!(
        recipient.call("mailbox_reply", once)["error"]["code"],
        "request_conflict"
    );
    assert_eq!(db.mailbox_unread("sender").unwrap(), 0);
    assert!(mail["read_at"].is_string());
    assert_eq!(mail["revision"], 2);
    assert_eq!(
        recipient.request("tools/call", json!({"name":"mailbox_mark","arguments":{}}))["error"]
            ["code"],
        -32602
    );
    assert_eq!(
        recipient.ok("mailbox_list", json!({"session":"target"}))["unread"],
        0
    );
    assert!(recipient.ok("mailbox_read", read)["read_at"].is_string());
    assert_eq!(db.mailbox_list("target", "all", None, 50).unwrap().total, 1);
    let pending = json!({"state":"pending_reply"});
    assert_eq!(
        recipient.ok("mailbox_list", pending.clone())["items"],
        json!([])
    );
    let mut send = |required: bool, request: &str| {
        sender.ok("mailbox_send",json!({"to":"target","message":"question","reply_required":required,"request_id":request}))
    };
    let question = send(true, "question-1");
    let note = send(false, "notice-1");
    let batch = recipient.ok("inbox_receive", json!({"request_id":"questions"}));
    assert_eq!(batch["items"][0]["id"], question["message_id"]);
    let hint = batch["hint"].as_str().unwrap();
    assert!(hint.contains("mailbox_reply") && hint.contains("reply_required=true"));
    assert!(!hint.contains("feedback="));
    assert_eq!(batch["items"][0]["body"], "question");
    assert_eq!(batch["items"][1]["id"], note["message_id"]);
    assert_eq!(batch["items"][1]["reply_required"], false);
    assert_eq!(batch["items"][0]["type"], "mail");
    let owed = recipient.ok("mailbox_list", pending.clone());
    assert_eq!(owed["items"].as_array().unwrap().len(), 1);
    assert_eq!(owed["items"][0]["id"], question["message_id"]);
    let follow = recipient.ok(
        "mailbox_reply",
        json!({"reply_to":question["message_id"],"message":"clarify","reply_required":true}),
    );
    assert_eq!(
        recipient.ok("mailbox_list", pending.clone())["items"],
        json!([])
    );
    let follow_id = &follow["message_id"];
    let received = sender.ok("inbox_receive", json!({"request_id":"follow-up"}));
    assert_eq!(received["items"][0]["reply_to"], question["message_id"]);
    assert_eq!(
        sender.ok("mailbox_list", pending.clone())["items"][0]["id"],
        *follow_id
    );
    sender.ok(
        "mailbox_reply",
        json!({"reply_to":follow_id,"message":"done"}),
    );
    let end = recipient.ok("inbox_receive", json!({"request_id":"last"}));
    assert_eq!(end["items"][0]["reply_to"], *follow_id);
    assert_eq!(end["items"][0]["reply_required"], false);
    assert!(end.get("hint").is_none());
    for client in [&mut sender, &mut recipient] {
        assert_eq!(
            client.ok("mailbox_list", pending.clone())["items"],
            json!([])
        );
    }
    assert_eq!(
        recipient.ok("inbox_receive", json!({"request_id":"questions"})),
        batch
    );
    let notice = db.mailbox_send("target", None, "请转给 sender").unwrap();
    assert_eq!(
        recipient.call(
            "mailbox_reply",
            json!({"reply_to":notice.id,"message":"no sender"})
        )["ok"],
        false
    );
    assert_eq!(db.mailbox_unread("sender").unwrap(), 0);
    sender.finish();
    recipient.finish();
    public.finish();
}

#[test]
fn mailbox_wait_returns_unread_immediately_and_reports_server_timeout_without_marking_read() {
    let f = Fixture::new();
    f.home.ensure_dirs().unwrap();
    let db = Db::open(&f.home.db_path).unwrap();
    db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('sender','codex','sender','jsonl','/sender'),('target','codex','target','jsonl','/target')").unwrap();
    let _host = support::session_desktop(&f.home, &["sender", "target"]);
    let mut sender = f.start_as("sender");
    let mut c = f.start_as("target");
    let waited = c.ok(
        "mailbox_wait",
        json!({"session":"target","timeout_seconds":1}),
    );
    assert_eq!(waited["status"], "timeout");
    assert_eq!(waited["items"].as_array().unwrap().len(), 0);
    let sent = sender.ok(
        "mailbox_send",
        json!({"to":"target","message":"等待后返回"}),
    );
    assert_eq!(
        sender.call(
            "mailbox_wait",
            json!({"session":"target","timeout_seconds":0})
        )["error"]["code"],
        "identity_mismatch"
    );
    let waited = c.ok("mailbox_wait", json!({"timeout_seconds":30}));
    assert_eq!(waited["status"], "messages");
    assert_eq!(waited["items"][0]["id"], sent["message_id"]);
    assert!(waited["items"][0].get("body").is_none());
    assert!(waited["items"][0]["read_at"].is_null());
    assert_eq!(
        db.mailbox_list("target", "unread", None, 50)
            .unwrap()
            .unread,
        1
    );
    c.finish();
    sender.finish();
}

#[test]
fn mailbox_wait_cancels_one_request_and_ends_promptly_on_disconnect() {
    let f = Fixture::new();
    f.home.ensure_dirs().unwrap();
    let db = Db::open(&f.home.db_path).unwrap();
    db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('sender','codex','sender','jsonl','/sender'),('target','codex','target','jsonl','/target')").unwrap();
    let _host = support::session_desktop(&f.home, &["sender", "target"]);
    let mut sender = f.start_as("sender");
    let mut c = f.start_as("target");
    let id = c.begin(
        "tools/call",
        json!({"name":"mailbox_wait","arguments":{"session":"target"}}),
    );
    std::thread::sleep(Duration::from_millis(500));
    c.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}}));
    // rmcp suppresses the response of a cancelled request; the cancelled wait
    // must not wedge the connection and later requests must keep working.
    std::thread::sleep(Duration::from_millis(500));
    let sent = sender.ok(
        "mailbox_send",
        json!({"to":"target","message":"取消后照常"}),
    );
    let waited = c.ok(
        "mailbox_wait",
        json!({"session":"target","timeout_seconds":30}),
    );
    assert_eq!(waited["status"], "messages");
    assert_eq!(waited["items"][0]["id"], sent["message_id"]);
    let opened = c.ok(
        "mailbox_read",
        json!({"message_id":waited["items"][0]["id"]}),
    );
    assert!(opened["read_at"].is_string());
    let _id = c.begin(
        "tools/call",
        json!({"name":"mailbox_wait","arguments":{"session":"target"}}),
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        c.child.try_wait().unwrap().is_none(),
        "the second wait must be in flight before the disconnect"
    );
    // Closing the transport must end the in-flight wait. rmcp drains handlers
    // for up to 5s on stdin EOF before our shutdown cancellation runs, so the
    // close-out is bounded by that drain plus the fast flag-based shutdown —
    // the wait must not hang the server process indefinitely.
    drop(c.input.take());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = c.child.try_wait().unwrap() {
            assert!(status.success(), "MCP exited with {status}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "MCP kept running after the client disconnected"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn project_directory_filters_agents_without_requiring_project_membership() {
    use noending_lib::{agent, workspace};

    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    let first = "00000000-0000-4000-8000-000000000001";
    let second = "00000000-0000-4000-8000-000000000002";
    let archived = "00000000-0000-4000-8000-000000000003";
    let other = "00000000-0000-4000-8000-000000000004";
    let duplicate_name = "Édit 交付";
    {
        let conn = db.write();
        conn.execute(
            "INSERT INTO projects(id,name,created_at,updated_at) VALUES ('ordinary','Édit 普通项目','now','now')",
            [],
        )
        .unwrap();
        for (project, id, name, visibility) in [
            ("first", first, duplicate_name, "normal"),
            ("second", second, duplicate_name, "normal"),
            ("archived", archived, "Édit 归档", "archived"),
            ("other", other, "A 发布顾问", "normal"),
        ] {
            let path = agent::directory(&f.home).join(id);
            let path = path.to_str().unwrap();
            let path_id = workspace::path_identity_of(path).unwrap();
            conn.execute(
                "INSERT INTO projects(id,name,visibility,created_at,updated_at) VALUES (?1,?2,?3,'now','now')",
                [project, name, visibility],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES (?1,?2,?3)",
                [path_id.as_str(), path, project],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO project_agents(project_id,workspace_path_id,agent_id) VALUES (?1,?2,?3)",
                [project, path_id.as_str(), id],
            )
            .unwrap();
        }
    }

    let mut public = f.start();
    assert_eq!(
        public.request(
            "tools/call",
            json!({"name":"object_list","arguments":{"kind":"project"}})
        )["error"]["code"],
        -32602
    );
    let session = db
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "directory-reader",
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let _host = support::session_desktop(&f.home, &[&session]);
    let mut client = f.start_as(&session);
    let directory = client.ok("workspace_tools", json!({}));
    assert!(directory["tools"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| !t["name"].as_str().unwrap().starts_with("agent_")));
    let agents = client.ok(
        "object_list",
        json!({"kind":"project","is_agent":true,"title":"交付"}),
    );
    assert_eq!(agents["items"].as_array().unwrap().len(), 2);
    assert_eq!(agents["items"][0]["id"], "first");
    assert_eq!(agents["items"][1]["id"], "second");
    assert_eq!(
        client.ok(
            "object_list",
            json!({"kind":"project","is_agent":false,"count_only":true})
        )["count"],
        1
    );
    assert_eq!(
        client.ok(
            "object_list",
            json!({"kind":"project","is_agent":true,"count_only":true})
        )["count"],
        3
    );
    assert_eq!(
        client.ok("object_list", json!({"kind":"session","project":"first"}))["items"],
        json!([])
    );
    assert!(client
        .ok("object_get", json!({"kind":"project","id":"first"}))
        .get("paths")
        .is_none());
    assert_eq!(
        client.call("object_list", json!({"kind":"session","is_agent":true}))["ok"],
        false
    );
}

// This starts a real desktop service. Keep its binaries and all tool roots in
// a disposable user directory so it cannot adopt the developer's Home.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "starts a headless macOS app and signed connectors in a temporary Home"]
fn managed_connector_wakes_once_after_quit_and_still_requires_host_identity() {
    use std::{fs, path::Path};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let bin = dir.join("debug");
    let user = dir.join("user");
    let home = user.join("service test");
    let codex = user.join(".codex");
    fs::create_dir_all(codex.join("packages/app-server-daemon")).unwrap();
    fs::create_dir_all(user.join("tmp")).unwrap();
    fs::create_dir(&bin).unwrap();
    let cli = bin.join("ne");
    fs::copy(env!("CARGO_BIN_EXE_ne"), &cli).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_noending"), bin.join("noending")).unwrap();
    let isolated = |exe: &Path| {
        let mut cmd = Command::new(exe);
        cmd.current_dir(&user)
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOME", &user)
            .env("CODEX_HOME", &codex)
            .env("NOENDING_HOME", &home)
            .env("TMPDIR", user.join("tmp"))
            .env("LANG", "en_US.UTF-8")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("HTTP_PROXY", "http://127.0.0.1:1");
        for key in ["USER", "LOGNAME"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd
    };
    let service = |op: &str| {
        let raw = isolated(&cli).args(["service", op]).output().unwrap();
        assert!(raw.status.success(), "{raw:?}");
        serde_json::from_slice::<Value>(&raw.stdout).unwrap()["data"].clone()
    };
    struct Cleanup(Command);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.0.args(["service", "stop"]).output();
        }
    }
    let _cleanup = Cleanup(isolated(&cli));
    assert_eq!(service("start")["window_open"], false);
    let status = isolated(&cli).arg("status").output().unwrap();
    assert!(status.status.success(), "{status:?}");
    let revision = serde_json::from_slice::<Value>(&status.stdout).unwrap()["data"]
        ["connector_revision"]
        .as_u64()
        .unwrap();
    use sha2::Digest;
    let build = sha2::Sha256::digest(fs::read(bin.join("noending")).unwrap());
    let connector = home.join(format!(
        "vault/data/desktop-connector/api-v{revision}-{build:x}/ne"
    ));
    let ready = home.join("runtime/codex-native-desktop.json");
    let end = Instant::now() + Duration::from_secs(15);
    while !connector.is_file() || !ready.is_file() {
        assert!(Instant::now() < end, "connector unavailable");
        std::thread::sleep(Duration::from_millis(80));
    }
    assert_eq!(service("stop")["state"], "stopped");
    let mut clients: Vec<_> = (0..3)
        .map(|_| {
            let mut cmd = isolated(&connector);
            cmd.env("NOENDING_EXTERNAL_HOST", "codex")
                .arg("--home")
                .arg(&home)
                .args(["mcp", "serve"]);
            Client::start(cmd)
        })
        .collect();
    // Even complete script-call metadata from a plain stdio client cannot
    // substitute for a verified Codex process and live native recording.
    let thread = noending_lib::storage::new_id();
    let meta = json!({
        "threadId":thread, "sessionId":thread,
        "callId":format!("exec-{}",uuid::Uuid::new_v4()),
        "itemId":format!("ctc_{}",uuid::Uuid::new_v4().simple()),
        "x-codex-turn-metadata":{
            "session_id":thread,"thread_id":thread,"thread_source":"user",
            "turn_id":noending_lib::storage::new_id()
        }
    });
    let c = &mut clients[0];
    let listing = c.request("tools/list", json!({}));
    let tools = listing["result"]["tools"].as_array().unwrap();
    for name in [
        "workspace_tools",
        "workspace_read",
        "workspace_write",
        "session_permissions",
        "mailbox_reply",
        "inbox_receive",
    ] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing {name}");
    }
    assert!(tools
        .iter()
        .all(|t| !t["name"].as_str().unwrap().starts_with("task_")));
    assert!(serde_json::to_string(tools).unwrap().chars().count() < 21000);
    assert_eq!(c.ok("service_status", json!({}))["state"], "stopped");
    assert_eq!(
        c.call("session_identity", json!({}))["error"]["code"],
        "session_context_missing"
    );
    for tool in ["workspace_tools", "workspace_read", "workspace_write"] {
        let args = if tool == "workspace_tools" {
            json!({})
        } else {
            json!({"name":"future"})
        };
        assert_eq!(
            c.call(tool, args)["error"]["code"],
            "session_context_missing"
        );
    }
    for query in ["runtime_list", "status"] {
        assert_eq!(
            c.call_with_meta(query, json!({}), Some(meta.clone()))["error"]["code"],
            "service_stopped"
        );
    }
    assert_eq!(service("status")["state"], "stopped");
    let ids: Vec<_> = clients
        .iter_mut()
        .map(|c| {
            c.begin(
                "tools/call",
                json!({"name":"workspace_read","arguments":{"name":"mailbox_peers"},"_meta":meta}),
            )
        })
        .collect();
    for (c, id) in clients.iter_mut().zip(ids) {
        let reply = c.response(id);
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["code"], "session_access_required",
            "{reply}"
        );
    }
    for (name, args) in [
        ("workspace_tools", json!({})),
        ("workspace_read", json!({"name":"future"})),
        ("workspace_write", json!({"name":"future"})),
    ] {
        assert_eq!(
            clients[0].call_with_meta(name, args, Some(meta.clone()))["error"]["code"],
            "session_access_required"
        );
    }
    let first = service("status");
    assert_eq!(first["state"], "running");
    assert_eq!(first["window_open"], false);
    // Keep the MCP clients alive. A direct child of ne would still have
    // that connector as its parent, even with a separate process group.
    let parent = Command::new("/bin/ps")
        .args(["-p", &first["pid"].to_string(), "-o", "ppid="])
        .output()
        .unwrap();
    assert!(parent.status.success());
    assert_eq!(String::from_utf8_lossy(&parent.stdout).trim(), "1");
    assert_eq!(first["home"].as_str(), home.to_str());
    for c in &mut clients {
        assert_eq!(
            c.ok("service_status", json!({}))["instance_id"],
            first["instance_id"]
        );
    }
    let c = &mut clients[0];
    assert_eq!(c.ok("service_stop", json!({}))["state"], "stopped");
    assert_eq!(
        c.call_with_meta("session_identity", json!({}), Some(meta))["error"]["code"],
        "session_access_required"
    );
    let second = service("status");
    assert_eq!(second["state"], "running");
    assert_eq!(second["window_open"], false);
    assert_ne!(first["instance_id"], second["instance_id"]);
    drop(clients);
    assert_eq!(service("status")["instance_id"], second["instance_id"]);
    let restarted = service("restart");
    assert_ne!(restarted["instance_id"], second["instance_id"]);
    assert_eq!(restarted["window_open"], false);
    assert_eq!(restarted["home"], first["home"]);
    assert_eq!(service("stop")["state"], "stopped");
}

#[test]
fn codex_metadata_without_a_trusted_launch_cannot_use_the_mailbox() {
    let f = Fixture::new();
    let db = std::sync::Arc::new(Db::open(&f.home.db_path).unwrap());
    let session = db
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "untrusted-thread",
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let _host = noending_lib::session_control::DesktopHost::start_with_external_sessions(
        &f.home,
        db,
        |_, _| unreachable!(),
        || {},
    )
    .unwrap();
    let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
    command
        .env("NOENDING_EXTERNAL_HOST", "codex")
        .env_remove("NOENDING_CODEX_LAUNCH_KEY");
    let mut client = Client::start(command);
    let catalog = client.request("tools/list", json!({}));
    let names: std::collections::BTreeSet<_> = catalog["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    for tool in [
        "workspace_read",
        "workspace_write",
        "mailbox_list",
        "mailbox_read",
        "mailbox_send",
        "request_get",
        "session_identity",
    ] {
        assert!(names.contains(tool), "{tool}");
    }
    for (tool, arguments) in [
        ("session_identity", json!({})),
        ("task_create", json!({"title":"未核验","description":""})),
        ("mailbox_list", json!({"session":session})),
        ("mailbox_send", json!({"to":session,"message":"untrusted"})),
    ] {
        assert_eq!(
            client.call_with_meta(
                if tool == "task_create" {
                    "workspace_write"
                } else {
                    tool
                },
                if tool == "task_create" {
                    json!({"name":tool,"arguments":arguments})
                } else {
                    arguments
                },
                Some(json!({"threadId":"untrusted-thread"}))
            )["error"]["code"],
            if cfg!(target_os = "macos") {
                "desktop_unavailable"
            } else {
                "session_access_required"
            }
        );
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn desktop_support_is_automatic_for_new_and_previously_disabled_tools() {
    use noending_lib::session_control::DesktopHost;
    let f = Fixture::new();
    let db = std::sync::Arc::new(Db::open(&f.home.db_path).unwrap());
    #[cfg(target_os = "macos")]
    let tools = [
        (AgentTool::Codex, "codex-desktop-mailbox"),
        (AgentTool::Qoder, "qoder-cn-native-session"),
        (AgentTool::Dsh, "dsh-desktop-session"),
        (AgentTool::ZCode, "zcode-native-session"),
        (AgentTool::Antigravity, "antigravity-native-session"),
        (AgentTool::WorkBuddy, "workbuddy-native-session"),
    ];
    #[cfg(windows)]
    let tools = [
        (AgentTool::Codex, "codex-windows-desktop-mailbox"),
        (AgentTool::Qoder, "qoder-windows-desktop-mailbox"),
        (AgentTool::Dsh, "dsh-desktop-session"),
        (AgentTool::ZCode, "zcode-native-session"),
        (AgentTool::Antigravity, "antigravity-native-session"),
        (AgentTool::WorkBuddy, "workbuddy-native-session"),
    ];
    for legacy in [false, true] {
        if legacy {
            for (_, name) in tools {
                std::fs::write(
                    f.home.data_dir.join(format!("{name}.json")),
                    r#"{"enabled":false,"tickets":[],"active":null,"excluded_sessions":["blocked"]}"#,
                )
                .unwrap();
            }
        }
        let host = DesktopHost::start_with_external_sessions(
            &f.home,
            db.clone(),
            |_, _| unreachable!(),
            || {},
        )
        .unwrap();
        for (tool, _) in tools {
            let status = host.desktop_launch_status(tool).unwrap();
            assert!(status.enabled, "{tool:?}, legacy={legacy}");
            assert!(!status.connected);
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn legacy_launch_keys_and_matching_metadata_cannot_grant_macos_access() {
    use noending_lib::session_control::DesktopHost;
    use std::sync::Arc;
    let f = Fixture::new();
    let db = Arc::new(Db::open(&f.home.db_path).unwrap());
    let host = DesktopHost::start_with_external_sessions(
        &f.home,
        db.clone(),
        |_, _| unreachable!(),
        || {},
    )
    .unwrap();
    for (agent, key, metadata) in [
        (
            AgentTool::Codex,
            "NOENDING_CODEX_LAUNCH_KEY",
            json!({"threadId":"same-id"}),
        ),
        (
            AgentTool::Dsh,
            "NOENDING_DSH_LAUNCH_KEY",
            json!({"sessionId":"same-id"}),
        ),
    ] {
        db.upsert_logical_session_unchecked(agent, "same-id", None, None, None, None, None, None)
            .unwrap();
        assert!(host.issue_desktop_launch_key(agent).unwrap().is_none());
        let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
        command
            .env("NOENDING_EXTERNAL_HOST", agent.as_str())
            .env(key, "A".repeat(43));
        let mut client = Client::start(command);
        let status = host.desktop_launch_status(agent).unwrap();
        assert!(status.enabled);
        assert!(!status.connected);
        assert_eq!(
            client.call_with_meta("session_identity", json!({}), Some(metadata))["error"]["code"],
            "desktop_unavailable"
        );
    }
}

#[test]
fn service_catalog_and_probes_work_without_a_desktop_or_a_database() {
    for external in [false, true] {
        let fixture = Fixture::new();
        let mut command = fixture.command(env!("CARGO_BIN_EXE_ne"));
        command.env_remove("NOENDING_TERMINAL_RPC_SOCKET");
        if external {
            command.env("NOENDING_EXTERNAL_HOST", "codex");
        }
        let (mut client, initialized) = Client::connect(command);
        let catalog = client.request("tools/list", json!({}));
        let tools = catalog["result"]["tools"].as_array().unwrap();
        let guidance = initialized["result"]["instructions"].as_str();
        assert_eq!(guidance.is_some(), external);
        if let Some(guidance) = guidance {
            let tool = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap();
            for key in [
                "inbox_receive",
                "workspace_tools",
                "核心数据库",
                "恢复快照",
                "身份凭证",
                "本次明确授权",
            ] {
                assert!(guidance.contains(key), "missing {key}");
            }
            let lookup = tool("workspace_tools")["description"].as_str().unwrap();
            for page in ["tasks", "ideas"] {
                assert!(lookup.contains(&format!(r#""guide":"{page}""#)));
            }
            let read = tool("mailbox_read");
            assert_eq!(read["annotations"]["readOnlyHint"], false);
            assert_eq!(read["annotations"]["destructiveHint"], false);
            let receive = tool("inbox_receive");
            assert_eq!(receive["annotations"]["readOnlyHint"], false);
            assert_eq!(receive["inputSchema"]["required"], json!(["request_id"]));
            assert!(receive["description"].as_str().unwrap().contains("接单"));
            assert_eq!(tool("mailbox_list")["annotations"]["readOnlyHint"], true);
            for (op, required) in [("mailbox_send", true), ("mailbox_reply", false)] {
                assert_eq!(
                    tool(op)["inputSchema"]["properties"]["reply_required"]["default"],
                    required
                );
            }
        }
        for tool in [
            "service_status",
            "service_start",
            "service_stop",
            "service_restart",
        ] {
            let entry = tools.iter().find(|t| t["name"] == tool).unwrap();
            assert_eq!(
                entry["annotations"]["readOnlyHint"],
                tool == "service_status"
            );
        }
        assert_eq!(client.ok("service_status", json!({}))["state"], "stopped");
        #[cfg(target_os = "macos")]
        if external {
            let metadata = Some(json!({"threadId":"probe"}));
            for name in ["status", "runtime_list"] {
                assert_eq!(
                    client.call_with_meta(name, json!({}), metadata.clone())["error"]["code"],
                    "service_stopped"
                );
            }
            assert_eq!(
                client.call("session_identity", json!({}))["error"]["code"],
                "session_context_missing"
            );
            assert_eq!(client.ok("service_status", json!({}))["state"], "stopped");
        }
        assert_eq!(client.ok("service_stop", json!({}))["state"], "stopped");
        assert_eq!(
            client.call("service_restart", json!({}))["error"]["code"],
            "service_stopped"
        );
        assert_eq!(
            client.call("service_start", json!({"path":"/tmp/other"}))["error"]["code"],
            "invalid_arguments"
        );
        assert_eq!(
            client.call("service_stop", json!({"force":true}))["error"]["code"],
            "invalid_arguments"
        );
        client.finish();
        assert!(!fixture.home.db_path.exists());
    }
}

#[test]
fn task_item_contract_separates_updates_from_review() {
    let f = Fixture::new();
    let _host = f.manager();
    let mut lead = f.start_as("manager");
    let created = lead.ok(
        "task_create",
        json!({"title":"Check","description":"","items":[{"title":"Verify"}]}),
    );
    let task = &created["task_id"];
    let internal = lead.ok("task_get", json!({"task_id":task}));
    let work = lead.ok("task_list", json!({"scope":"leading"}));
    assert!(work["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == *task && t.get("description").is_none()));
    assert_eq!(
        lead.call("task_list", json!({"scope":"leading","mine":true}))["error"]["code"],
        "invalid_arguments"
    );
    for args in [
        json!({}),
        json!({"session_id":"other","dispatch_id":"d"}),
        json!({"dispatch_id":"d","task_id":task}),
        json!({"task_id":task,"after":1}),
        json!({"dispatch_id":"d","before":1}),
        json!({"dispatch_id":"d","limit":1}),
    ] {
        assert_eq!(
            lead.call("task_get", args)["error"]["code"],
            "invalid_arguments"
        );
    }
    assert_eq!(internal["projects"].as_array().unwrap().len(), 1);
    assert_eq!(internal["projects"][0]["is_agent"], true);
    assert_eq!(internal["lead_session_id"], "manager");
    let item = &created["items"][0];
    let id = &item["item_id"];
    let revision = &item["revision"];
    for (name, fields) in [
        ("task_get", "after before dispatch_id limit task_id"),
        ("item_update", "item_id revision status task_id title"),
        (
            "task_review",
            "approved head item_id merge reply_id target_head task_id text",
        ),
        ("task_merge", "head project_id target_head task_id version"),
    ] {
        let spec = lead.ok("workspace_tools", json!({"name":name}));
        let mut keys: Vec<_> = spec["tool"]["arguments_schema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys.join(" "), fields, "{name}");
    }
    for status in ["pending", "review", "blocked"] {
        let args = json!({"task_id":task,"item_id":id,"revision":revision,"status":status});
        assert_eq!(
            lead.call("item_update", args)["error"]["code"],
            "invalid_arguments"
        );
    }
    for (operation, args) in [
        (
            "item_create",
            json!({"task_id":task,"title":"test","description":"old"}),
        ),
        (
            "item_update",
            json!({"task_id":task,"item_id":id,"revision":revision,"description":"old"}),
        ),
        (
            "task_merge",
            json!({"task_id":task,"version":1,"head":"without-target"}),
        ),
        (
            "task_review",
            json!({"task_id":task,"item_id":id,"approved":true}),
        ),
        (
            "task_assign",
            json!({"task_id":task,"assignments":[{"item_id":id,"session_id":"worker"}]}),
        ),
    ] {
        assert_eq!(
            lead.call(operation, args)["error"]["code"],
            "invalid_arguments",
            "{operation}"
        );
    }
    let cancelled = lead.ok(
        "item_update",
        json!({"task_id":task,"item_id":id,"revision":revision,"status":"cancelled"}),
    );
    let detail = lead.ok("task_get", json!({"task_id":task}));
    assert_eq!(detail["items"][0]["self_completed"], false);
    let reopened = lead.ok(
        "item_update",
        json!({"task_id":task,"item_id":id,"revision":cancelled["revision"],"status":"active"}),
    );
    lead.ok(
        "item_update",
        json!({"task_id":task,"item_id":id,"revision":reopened["revision"],"status":"completed"}),
    );
    let detail = lead.ok("task_get", json!({"task_id":task}));
    let saved = &detail["items"][0];
    assert_eq!(saved["status"], "completed");
    assert_eq!(saved["self_completed"], true);
    assert!(saved.get("description").is_none() && saved.get("conclusion").is_none());
    assert_eq!(saved["blocked"], false);
    assert_eq!(detail["counts"]["blocked"], 0);
    assert_eq!(detail["counts"]["replies"], 0);
    lead.finish();
}

#[test]
fn verified_unbound_session_can_lead_and_handoff_without_an_agent() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    let directory = f.root.join("work");
    std::fs::create_dir_all(&directory).unwrap();
    let path = support::register_directory(&db, &f.home, &directory);
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
        VALUES('worker','codex','worker','jsonl','worker',?1,?2),
              ('lead','workbuddy','lead','jsonl','lead',NULL,NULL),
              ('next','codex','next','jsonl','next',NULL,NULL)",
        rusqlite::params![path.id,path.canonical_path]).unwrap();
    let _host = support::session_desktop(&f.home, &["lead", "next", "worker"]);
    let mut lead = f.start_as("lead");
    let mut next = f.start_as("next");
    let mut worker = f.start_as("worker");
    let project = json!({"project":path.project_id});
    let before = lead.ok("session_permissions", project.clone());
    assert_eq!(before["can_lead"], true);
    assert_eq!(before["can_dispatch"], false);
    assert_eq!(before["supports_instruction"], false);
    assert_eq!(before["supports_auto_start"], false);
    assert_eq!(before["project"]["can_launch"], false);
    assert_eq!(
        lead.ok("object_list", json!({"kind":"project"}))["items"][0]["id"],
        path.project_id
    );
    let create = lead.ok("workspace_tools", json!({"name":"task_create"}));
    let schema = &create["tool"]["arguments_schema"]["properties"];
    assert!(schema.get("lead_session_id").is_none() && schema.get("owner_agent_id").is_none());
    for ids in [json!([]), json!(["peer:remote:project"])] {
        assert_eq!(
            lead.call(
                "task_create",
                json!({"title":"Without local project","description":"","project_ids":ids})
            )["error"]["code"],
            "invalid_arguments"
        );
    }
    let done=lead.ok("task_create",json!({"title":"No profile","description":"share","project_ids":[path.project_id],"request_id":"create-standalone"}));
    let id = done["task_id"].as_str().unwrap();
    let by_id = json!({"task_id":id});
    let task = json!({"task":id});
    let details = lead.ok("task_get", by_id.clone());
    assert_eq!(details["lead_session_id"], "lead");
    assert!(details.get("owner_agent_id").is_none());
    assert!(details.get("transfer_agent_id").is_none());
    let after = lead.ok("session_permissions", project.clone());
    assert_eq!(after["can_dispatch"], true);
    assert_eq!(after["project"]["can_launch"], true);
    assert_eq!(before["project"]["read_history"], true);
    assert_eq!(after["project"]["read_history"], true);
    assert_eq!(
        lead.ok("session_messages", json!({"id":"worker"}))["messages"],
        json!([])
    );
    let targets = lead.ok("workspace_tools", json!({"name":"task_targets"}));
    let schema = &targets["tool"]["arguments_schema"];
    assert_eq!(schema["required"], json!(["task_id"]));
    assert!(schema["properties"]["workspace_id"].is_object());
    let local = lead.ok("task_targets", by_id.clone());
    assert!(local.get("paths").is_none());
    let candidates = local["items"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    assert!(candidates.contains(&json!({"session_id":"next","tool":"codex","project_id":null})));
    let project_targets = lead.ok(
        "task_targets",
        json!({"task_id":id,"project_id":path.project_id}),
    );
    assert_eq!(
        project_targets["items"],
        json!([{"session_id":"worker","tool":"codex","project_id":path.project_id}])
    );
    assert!(project_targets.get("paths").is_none());
    assert_eq!(
        lead.call(
            "task_targets",
            json!({"task_id":id,"project_id":path.project_id,"workspace_id":"link"})
        )["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(next.ok("task_list", json!({}))["items"][0]["id"], id);

    assert_eq!(
        next.ok("session_permissions", task.clone())["task"]["read"],
        true
    );
    let transfer = lead.ok("workspace_tools", json!({"name":"task_transfer"}));
    let schema = &transfer["tool"]["arguments_schema"]["properties"];
    assert!(schema.get("action").is_none());
    assert!(schema.get("lead_session_id").is_some());
    let handoff = json!({"task_id":id,"version":details["version"],"lead_session_id":"next","text":"finish verification","request_id":"transfer-once"});
    assert_eq!(
        worker.call("task_transfer", handoff.clone())["error"]["code"],
        "permission_denied"
    );
    let result = lead.ok("task_transfer", handoff);
    assert_eq!(result["task_id"], id);
    assert_eq!(result["lead_session_id"], "next");
    assert_eq!(result["handoff_sent"], true);
    assert!(db.read().query_row("SELECT json_extract(result,'$.Ok.handoff_sent') AND length(digest)=32 FROM cli_requests WHERE actor='lead' AND request_id='transfer-once'",[],|r|r.get::<_,bool>(0)).unwrap());
    let receipt = lead.ok("request_get", json!({"id":"transfer-once"}));
    assert_eq!(
        receipt["response"]["data"],
        json!({"task_id":id,"lead_session_id":"next","version":result["version"],"handoff_sent":true})
    );
    assert!(!receipt.to_string().contains("finish verification"));
    let current = next.ok("task_get", by_id.clone());
    assert_eq!(current["version"], result["version"]);
    assert_eq!(current["lead_session_id"], "next");
    assert_eq!(current["can_manage"], true);
    let permissions = next.ok("session_permissions", task);
    assert_eq!(permissions["task"]["manage"], true);
    assert_eq!(
        next.ok("task_list", json!({"mine":true}))["items"][0]["id"],
        id
    );
    assert_eq!(
        lead.ok("task_list", json!({}))["items"][0]["can_manage"],
        false
    );
    assert_eq!(
        lead.ok("session_permissions", project)["project"]["can_launch"],
        false
    );
    assert_eq!(
        lead.ok("request_get", json!({"id":"create-standalone"}))["response"]["data"]["task_id"],
        id
    );
    let pull = |recipient: &mut Client, request: &str| {
        recipient.ok("inbox_receive", json!({"request_id":request}))["items"].clone()
    };
    let letters = pull(&mut next, "pull-handoff");
    assert_eq!(letters.as_array().unwrap().len(), 1);
    let notice = &letters[0];
    assert_eq!(notice["reply_required"], false);
    assert_eq!(notice["from"], "lead");
    assert_eq!(next.ok("mailbox_list", json!({}))["unread"], 0);
    assert_eq!(notice["body"], "finish verification");
    assert_eq!(notice["task_id"], id);
    assert_eq!(notice["subject"], "任务交接 · No profile");
    assert_domain_receipt(&db, "next", "pull-handoff");
    assert_eq!(
        next.ok("request_get", json!({"id":"pull-handoff"}))["response"]["data"]["items"],
        letters
    );
    assert_eq!(pull(&mut next, "pull-handoff"), letters);
    assert_eq!(pull(&mut next, "pull-again"), json!([]));
    assert_eq!(pull(&mut worker, "pull-other"), json!([]));

    next.ok("task_transfer",json!({"task_id":id,"lead_session_id":"worker","version":current["version"],"text":"back to project"}));
    let letters = pull(&mut worker, "pull-return-handoff");
    assert_eq!(letters.as_array().unwrap().len(), 1);
    let letter = &letters[0];
    assert_eq!(letter["from"], "next");
    assert!(letter["body"].as_str().unwrap().contains("back to project"));
    assert_eq!(worker.ok("task_get", by_id)["can_manage"], true);
    assert_eq!(next.ok("task_list", json!({}))["items"][0]["id"], id);
    lead.finish();
    next.finish();
    worker.finish();
}

#[test]
fn ordinary_session_starts_collaboration_from_an_empty_project() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    let directory = f.root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    let path = support::register_directory(&db, &f.home, &directory);
    for actor in ["developer", "reviewer"] {
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
          VALUES(?1,'codex',?1,'jsonl',?1,?2,?3)",rusqlite::params![actor,path.id,path.canonical_path]).unwrap();
    }
    let host = support::session_desktop(&f.home, &["developer", "reviewer"]);
    let start = |session| {
        let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
        support::session_credentials(&mut command, session);
        command.env(
            "NOENDING_TERMINAL_RPC_SOCKET",
            host.terminal_rpc_socket().expect("desktop RPC host"),
        );
        Client::start(command)
    };
    let mut lead = start("developer");
    let mut peer = start("reviewer");
    let list = json!({"project_id":path.project_id});
    // Even without a local task, a worker needs the dispatch lookup.
    assert_eq!(
        peer.ok("workspace_tools", json!({"name":"task_get"}))["tool"]["via"],
        "workspace_read"
    );
    let none = peer.ok("task_list", json!({"scope":"assigned"}));
    assert_eq!(none["items"], json!([]));
    assert!(none.get("hint").is_none());
    let empty = lead.ok("task_list", list.clone());
    assert_eq!(empty["items"], json!([]));
    assert!(empty.get("hint").is_none());
    let lookup = json!({"name":"task_assign"});
    assert_eq!(
        lead.call("workspace_tools", lookup.clone())["error"]["code"],
        "permission_denied"
    );
    let task = lead.ok(
        "task_create",
        json!({
            "title":"空白页重试","description":"无数据时显示空状态并允许重试",
            "items":[{"title":"实现空状态"},{"title":"独立复核重试行为"}]
        }),
    );
    assert_eq!(
        lead.ok("workspace_tools", lookup)["tool"]["via"],
        "workspace_write"
    );
    let batch = lead.ok(
        "task_assign",
        json!({"task_id":task["task_id"],"assignments":[{
            "instruction":"check","item_id":task["items"][1]["item_id"],"session_id":"reviewer"
        }]}),
    );
    assert_eq!(batch["assignments"][0]["delivery"], "queued");
    let personal = peer.ok("task_list", json!({"mine":true}));
    assert_eq!(personal["items"], json!([]));
    assert!(personal.get("hint").is_none());
    let shared = peer.ok("task_list", list);
    assert_eq!(shared["items"].as_array().unwrap().len(), 1);
    assert_eq!(shared["items"][0]["id"], task["task_id"]);
    assert_eq!(shared["items"][0]["lead_session_id"], "developer");
    assert_eq!(shared["items"][0]["can_manage"], false);

    // The desktop scheduler normally confirms delivery. Exercise the two real
    // clients against that boundary without launching a model in the fixture.
    let round = &batch["assignments"][0]["dispatch_id"];
    db.write().execute("UPDATE dispatches SET delivery='delivered',attempted_at='now',confirmed_at='now' WHERE id=?",
        [round.as_str().unwrap()]).unwrap();
    let assigned = json!({"scope":"assigned"});
    let letters = json!({"dispatch_id":round});
    assert_eq!(peer.ok("task_list", assigned.clone())["items"], json!([]));
    assert_eq!(peer.call("task_get", letters.clone())["ok"], false);
    let order = peer.ok("inbox_receive", json!({"request_id":"new-task"}));
    assert_eq!(
        peer.ok("task_list", assigned.clone())["items"][0]["dispatch_id"],
        *round
    );
    assert_eq!(
        peer.ok("task_get", letters.clone())["letters"][0]["body"],
        "check"
    );
    assert_eq!(order["items"][0]["dispatch_id"], *round);
    let hint = order["hint"].as_str().unwrap();
    assert!(hint.contains("task_report") && hint.contains("help"));
    assert!(!hint.contains("mailbox_reply"));
    let details = || json!({"task_id":task["task_id"]});
    let report = |action: &str, key: &str| json!({"dispatch_id":round,"action":action,"message":"验证中","request_id":key});
    let progress = report("progress", "temp-progress");
    assert_eq!(lead.call("task_report", progress.clone())["ok"], false);
    peer.ok("task_report", progress.clone());
    assert_eq!(db.read().query_row("SELECT count(*) FROM cli_requests WHERE actor='reviewer' AND request_id='temp-progress'",[],|row|row.get::<_,i64>(0)).unwrap(),0);
    assert!(lead.ok("task_get", details())["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["progress"]["message"] == "验证中"));
    assert_eq!(lead.ok("mailbox_list", json!({}))["unread"], 0);
    let help = peer.ok("task_report", report("help", "ask"));
    let letter = lead.ok("inbox_receive", json!({"request_id":"help-received"}));
    assert_eq!(letter["items"][0]["reply_required"], true);
    assert_eq!(letter["items"][0]["id"], help["message_id"]);
    assert_eq!(letter["items"][0]["type"], "help");
    let hint = letter["hint"].as_str().unwrap();
    assert!(hint.contains("task_append") && !hint.contains("mailbox_reply"));
    assert_eq!(
        lead.call("mailbox_read", json!({"message_id":help["message_id"]}))["ok"],
        false
    );
    assert_eq!(
        lead.call(
            "mailbox_reply",
            json!({"reply_to":help["message_id"],"message":"不走普通回信"})
        )["ok"],
        false
    );
    assert_eq!(
        lead.ok("mailbox_list", json!({"state":"pending_reply"}))["total"],
        0
    );
    let answer =
        json!({"reply_to":help["message_id"],"instruction":"可以继续","request_id":"answer-1"});
    assert_eq!(peer.call("task_append", answer.clone())["ok"], false);
    let sent_answer = lead.ok("task_append", answer.clone());
    assert!(sent_answer.get("hint").is_none());
    assert_eq!(sent_answer, lead.ok("task_append", answer));
    assert_eq!(
        lead.call(
            "task_append",
            json!({"reply_to":help["message_id"],"instruction":"重复"})
        )["ok"],
        false
    );
    assert_eq!(lead.ok("task_get", details())["counts"]["blocked"], 1);
    let received = peer.ok("inbox_receive", json!({"request_id":"answer-read"}));
    assert_eq!(received["items"].as_array().unwrap().len(), 1);
    assert_eq!(received["items"][0]["type"], "answer");
    assert_eq!(received["items"][0]["answer_to"], help["message_id"]);
    assert_eq!(
        received["items"][0]["supplement_to"],
        order["items"][0]["id"]
    );
    assert_eq!(lead.ok("task_get", details())["counts"]["blocked"], 0);
    let submit = report("submit", "deliver");
    let sent = peer.ok("task_report", submit.clone());
    for action in ["help", "progress", "submit"] {
        let e = peer.call("task_report", report(action, action));
        assert_eq!(e["error"]["details"]["status"], "review", "{e}");
        assert_eq!(e["error"]["details"]["next"], "mailbox_send");
    }
    assert!(lead.ok("task_get", details())["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i.get("progress").is_none()));
    assert_eq!(peer.ok("task_list", assigned)["items"], json!([]));
    assert_eq!(peer.call("task_get", letters.clone())["ok"], false);
    assert!(lead.ok("task_get", letters.clone())["letter"].is_null());
    let review = lead.ok("inbox_receive", json!({"request_id":"review-received"}));
    assert_eq!(
        lead.ok("task_get", letters)["letter"]["id"],
        sent["message_id"]
    );
    assert_eq!(review["items"][0]["id"], sent["message_id"]);
    assert_eq!(review["items"][0]["type"], "submission");
    assert_eq!(
        lead.call(
            "mailbox_reply",
            json!({"reply_to":sent["message_id"],"message":"不能回信验收"})
        )["ok"],
        false
    );
    let hint = review["hint"].as_str().unwrap();
    assert!(hint.contains("task_review") && !hint.contains("mailbox_reply"));
    lead.ok("task_review",json!({"task_id":task["task_id"],"item_id":task["items"][1]["item_id"],"reply_id":sent["message_id"],"approved":true}));
    assert_eq!(sent, peer.ok("task_report", submit));
    assert_eq!(
        peer.call("task_report", report("progress", "late"))["error"]["details"]["status"],
        "completed"
    );
}

#[test]
fn project_unlink_changes_default_listing_without_revoking_history_or_granting_management() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "manager");
    let directory = f.root.join("work");
    std::fs::create_dir_all(&directory).unwrap();
    let path = support::register_directory(&db, &f.home, &directory);
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
        VALUES('worker','codex','worker','jsonl','worker',?1,?2)",rusqlite::params![path.id,path.canonical_path]).unwrap();
    let _host = support::session_desktop(&f.home, &["manager", "worker"]);
    let mut manager = f.start_as("manager");
    let mut worker = f.start_as("worker");
    let visible = |client: &mut Client, name: &str| {
        client.ok("workspace_tools", json!({}))["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == name)
    };
    let created=manager.ok("task_create",json!({"title":"Shared task","description":"Goal","project_ids":[path.project_id],"request_id":"one"}));
    let task = created["task_id"].as_str().unwrap();
    let query = json!({"task_id":task});
    assert!(!visible(&mut worker, "item_create"));
    let manager_task = manager.ok("task_get", query.clone());
    assert_eq!(worker.ok("task_get", query.clone())["can_manage"], false);
    let checked = json!({"task_id":task,"version":manager_task["version"],"reviewed_through":manager_task["activity_cursor"]});
    assert_eq!(
        worker.call("task_update", checked.clone())["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        manager.ok("task_update", checked.clone())["reviewed_through"],
        manager_task["activity_cursor"]
    );
    assert_eq!(
        worker.call("object_list", json!({"kind":"task"}))["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        worker.call(
            "mailbox_send",
            json!({"to":"manager","message":"pretend","task_id":task})
        )["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        worker.call(
            "workspace_write",
            json!({"name":"item_create","arguments":{"task_id":task,"title":"pretend"}})
        )["error"]["code"],
        "permission_denied"
    );

    let item = manager.ok("item_create", json!({"task_id":task,"title":"Review"}));
    assert_eq!(
        manager.call("task_update", checked)["error"]["code"],
        "version_conflict"
    );
    let spec = manager.ok("workspace_tools", json!({"name":"task_assign"}));
    let schema = &spec["tool"]["arguments_schema"];
    let entry = &schema["properties"]["assignments"]["items"];
    let assignment = entry["$ref"].as_str().map_or(entry, |reference| {
        schema
            .pointer(reference.strip_prefix('#').unwrap())
            .unwrap()
    });
    assert_eq!(assignment["required"], json!(["item_id", "instruction"]));
    for key in [
        "project_id",
        "tool",
        "session_id",
        "revision",
        "independent_review",
    ] {
        assert!(assignment["properties"][key].is_object(), "{key}");
    }
    // Reach the domain version check without relying on a live pool of idle sessions.
    let automatic = json!({"task_id":task,"version":0,"assignments":[{
        "instruction":"check","item_id":item["item_id"],"project_id":path.project_id,"tool":"codex","revision":item["revision"],"independent_review":true
    }]});
    assert_eq!(
        manager.call("task_assign", automatic)["error"]["code"],
        "version_conflict"
    );
    let mut issue = json!({"task_id":task,"assignments":[{"instruction":"check","item_id":item["item_id"],"session_id":"worker"}],"request_id":"dispatch"});
    let batch = manager.ok("task_assign", issue.clone());
    let queued = &batch["assignments"][0];
    assert_eq!(queued["delivery"], "queued");
    assert_eq!(manager.ok("task_assign", issue.clone()), batch);
    issue["assignments"][0]["session_id"] = json!("changed");
    assert_eq!(
        manager.call("task_assign", issue)["error"]["code"],
        "request_conflict"
    );
    let dispatch = json!({"task_id":task,"dispatch_id":queued["dispatch_id"]});
    let shared = worker.ok("task_get", json!({"task_id":task}));
    assert_eq!(shared["dispatches"][0]["delivery"], "queued");
    assert_eq!(shared["dispatches"][0].get("approved"), Some(&Value::Null));
    assert!(shared["dispatches"][0].get("message_id").is_none());
    assert_eq!(worker.ok("mailbox_list", json!({}))["unread"], 0);
    let mut cancel = dispatch;
    cancel["reason"] = json!("changed scope");
    assert_eq!(manager.ok("task_stop", cancel)["delivery"], "revoked");

    let round = queued["dispatch_id"].as_str().unwrap();
    assert_eq!(
        worker.ok(
            "task_list",
            json!({"dispatch_id":round,"visibility":"normal"})
        )["items"][0]["id"],
        task
    );
    assert_eq!(
        worker.ok(
            "task_list",
            json!({"dispatch_id":round,"visibility":"archived"})
        )["items"],
        json!([])
    );
    assert_eq!(
        manager.call(
            "task_update",
            json!({"task_id":task,"version":manager_task["version"],"project_ids":[]})
        )["error"]["code"],
        "invalid_arguments"
    );
    assert!(worker.ok("task_get", query.clone())["id"].is_string());
    db.upsert_project(&support::project("remaining".into(), "Remaining"))
        .unwrap();
    manager.ok(
        "task_update",
        json!({"task_id":task,"version":manager_task["version"],"project_ids":["remaining"]}),
    );
    assert!(visible(&mut worker, "task_get"));
    assert_eq!(worker.ok("task_get", query)["can_manage"], false);
    assert_eq!(
        worker.call("item_create", json!({"task_id":task,"title":"forged"}))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        worker.ok("task_list", json!({"scope":"all"}))["items"][0]["id"],
        task
    );
    assert_eq!(
        worker.ok("task_list", json!({"project_id":"remaining"}))["items"][0]["id"],
        task
    );
    assert_eq!(
        worker.ok("session_messages", json!({"id":"manager"}))["messages"],
        json!([])
    );
    assert_eq!(worker.ok("task_list", json!({}))["items"], json!([]));
    assert_eq!(
        manager.ok("task_get", json!({"task_id":task}))["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(visible(&mut worker, "task_create"));
    assert!(!visible(&mut worker, "task_assign"));
    assert!(visible(&mut worker, "task_projects"));
    assert_eq!(worker.ok("task_projects", json!({}))["items"], json!([]));
    let work = worker.ok(
        "task_create",
        json!({"title":"普通负责人","description":"验证","request_id":"ordinary-create"}),
    );
    let id = &work["task_id"];
    let detail = worker.ok("task_get", json!({"task_id":id}));
    assert_eq!(detail["can_manage"], true);
    assert_eq!(detail["lead_session_id"], "worker");
    assert_eq!(detail["project_ids"], json!([path.project_id]));
    assert!(visible(&mut worker, "task_assign"));
    assert!(visible(&mut worker, "session_start"));
    assert!(!visible(&mut worker, "agent_session_start"));
    let targets = worker.ok("task_targets", json!({"task_id":id}));
    assert_eq!(targets["items"].as_array().unwrap().len(), 1);
    assert_eq!(targets["items"][0]["session_id"], "manager");
    assert_eq!(
        worker.ok(
            "task_targets",
            json!({"task_id":id,"project_id":path.project_id})
        )["items"],
        json!([])
    );
    assert_eq!(
        manager.ok("task_get", json!({"task_id":id}))["can_manage"],
        false
    );
    worker.finish();
    manager.finish();
}

#[test]
fn mcp_requires_full_letter_ids_for_read_and_reply_even_when_prefixes_match() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    let first = "acde0012-1111-4000-8111-111111111111";
    let second = "acde0012-2222-4000-8222-222222222222";
    let short = &first[..8];
    for actor in ["one", "two", "reader"] {
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES(?1,'codex',?1,'jsonl','/test')",[actor]).unwrap();
    }
    for (id, from) in [(first, "one"), (second, "two")] {
        db.write().execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at) VALUES(?1,'reader',?2,?2,'2026-01-01T00:00:00Z')",[id,from]).unwrap();
    }
    let _desktop = support::session_desktop(&f.home, &["reader"]);
    let mut reader = f.start_as("reader");
    let read = reader.ok("mailbox_read", json!({"message_id":first}));
    assert_eq!(read["body"], "one");
    let other = reader.call("mailbox_read", json!({"message_id":second}));
    assert_eq!(other["data"]["body"], "two");
    for failure in [
        reader.call("mailbox_read", json!({"message_id":short})),
        reader.call(
            "mailbox_reply",
            json!({"reply_to":short,"message":"checked"}),
        ),
    ] {
        assert_eq!(failure["error"]["code"], "invalid_arguments", "{failure}");
    }
    assert_eq!(db.mailbox_unread("reader").unwrap(), 0);
    assert_eq!(
        db.mailbox_unread("one").unwrap() + db.mailbox_unread("two").unwrap(),
        0
    );
    assert!(read["read_at"].is_string());
    assert!(other["data"]["read_at"].is_string());
    let a = reader.ok(
        "mailbox_reply",
        json!({"reply_to":first,"message":"checked"}),
    );
    let b = reader.ok(
        "mailbox_reply",
        json!({"reply_to":second,"message":"checked"}),
    );
    assert_eq!(a["session"], "one");
    assert_eq!(b["session"], "two");
    assert_ne!(a["message_id"], b["message_id"]);
    for letter in [&a, &b] {
        let id = letter["message_id"].as_str().unwrap();
        assert_eq!(uuid::Uuid::parse_str(id).unwrap().to_string(), id);
    }
    reader.finish();
}

#[test]
fn library_is_shared_but_its_source_and_revisions_are_verified() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "manager");
    let directory = f.root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    let path = support::register_directory(&db, &f.home, &directory);
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd,title)
      VALUES('worker','codex','worker','jsonl','worker',?1,?2,'private-title')",rusqlite::params![path.id,path.canonical_path]).unwrap();
    let _host = support::session_desktop(&f.home, &["manager", "worker"]);
    let mut manager = f.start_as("manager");
    let mut worker = f.start_as("worker");
    let catalog = worker.ok("workspace_tools", json!({}));
    let guide = worker.ok("workspace_tools", json!({"guide":"ideas"}));
    assert_eq!(guide["name"], "ne-idea");
    for op in ["idea_list", "idea_get", "idea_create", "idea_update"] {
        assert!(guide["body"].as_str().unwrap().contains(op));
        assert!(catalog["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == op));
    }
    assert!(!catalog.to_string().contains("idea_delete"));
    let anonymous = f.start().request(
        "tools/call",
        json!({"name":"workspace_read","arguments":{"name":"idea_list","arguments":{}}}),
    );
    assert_eq!(anonymous["error"]["code"], -32602);
    let create = json!({"title":"  Git 工作树 ","request_id":"record-one"});
    assert_eq!(
        worker.call(
            "idea_create",
            json!({"title":"x","source_session_id":"manager"})
        )["error"]["code"],
        "invalid_arguments"
    );
    let created = worker.ok("idea_create", create.clone());
    assert_eq!(worker.ok("idea_create", create), created);
    let id = &created["id"];
    let original = manager.ok("idea_get", json!({"id":id}));
    assert_eq!(original["title"], "Git 工作树");
    assert_eq!(original["body"], "");
    assert_eq!(original["source_session_id"], "worker");
    assert!(!original.to_string().contains("private-title"));
    assert_eq!(original["project_id"], path.project_id);
    let append = json!({"id":id,"append":"避免并发覆盖","revision":original["revision"],"request_id":"evidence"});
    let result = manager.ok("idea_update", append.clone());
    assert_eq!(result["revision"], 2);
    assert_eq!(manager.ok("idea_update", append), result);
    assert_eq!(
        worker.call("idea_update", json!({"id":id,"revision":1,"title":"old"}))["error"]["code"],
        "version_conflict"
    );
    let changed = worker.ok("idea_get", json!({"id":id}));
    assert_eq!(changed["source_session_id"], "worker");
    assert_eq!(changed["body"], "避免并发覆盖");
    let hits = manager.ok(
        "idea_list",
        json!({"project_id":path.project_id,"query":"并发"}),
    );
    assert_eq!(hits["items"].as_array().unwrap().len(), 1);
    assert_eq!(hits["items"][0]["id"], *id);
    assert!(hits["items"][0].get("body").is_none());
    assert_eq!(
        worker.call("idea_create", json!({"title":"bad","project_id":"missing"}))["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        worker.call("idea_create", json!({"title":"  "}))["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        worker.call(
            "idea_create",
            json!({"title":"Changed","request_id":"record-one"})
        )["error"]["code"],
        "request_conflict"
    );
    let other = worker.ok("idea_create", json!({"title":"No project","project_id":""}));
    assert_eq!(
        worker.ok("idea_get", json!({"id":other["id"]}))["project_id"],
        Value::Null
    );
    assert_eq!(worker.ok("idea_list", json!({"limit":1}))["next_cursor"], 1);
    assert_eq!(
        manager.ok("idea_list", json!({"after":1}))["items"][0]["id"],
        *id
    );
}

#[test]
fn workbench_scopes_panels_and_registration_writes_to_verified_sessions() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "owner");
    db.write()
        .execute(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
        VALUES('other','codex','other','jsonl','other')",
            [],
        )
        .unwrap();
    let _host = support::session_desktop(&f.home, &["owner", "other"]);
    let mut owner = f.start_as("owner");
    let mut other = f.start_as("other");
    let guide = owner.ok("workspace_tools", json!({"guide":"workbench"}));
    let catalog = owner.ok("workspace_tools", json!({}));
    for name in [
        "panel_list",
        "panel_open",
        "panel_close",
        "app_list",
        "app_register",
        "app_update",
        "app_remove",
    ] {
        let via = if name.ends_with("_list") {
            "workspace_read"
        } else {
            "workspace_write"
        };
        assert!(guide["body"].as_str().unwrap().contains(name));
        assert!(catalog["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == name && t["via"] == via));
    }
    for name in ["app_trust", "panel_update"] {
        assert_eq!(
            owner.call("workspace_write", json!({"name":name}))["error"]["code"],
            "tool_unavailable"
        );
    }
    assert_eq!(
        owner.call("panel_list", json!({"session_id":"other"}))["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        owner.call(
            "panel_open",
            json!({"panel":{"title":"shell","kind":"terminal"}})
        )["error"]["code"],
        "permission_denied"
    );

    let mut app = json!({"name":"图表","kind":"service","directory":f.root,"start":["server","{port}"],"url":"http://127.0.0.1:{port}/"});
    app["trusted"] = json!(true);
    assert_eq!(
        owner.call("app_register", json!({"app":app}))["error"]["code"],
        "invalid_arguments"
    );
    app.as_object_mut().unwrap().remove("trusted");
    let register = json!({"request_id":"register-app","app":app});
    let saved = owner.ok("app_register", register.clone());
    assert_eq!(owner.ok("app_register", register), saved);
    let id = &saved["id"];
    let listed = other.ok("app_list", json!({}));
    assert_eq!(listed["apps"].as_array().unwrap().len(), 1);
    assert_eq!(listed["apps"][0]["trusted"], true);
    assert_eq!(owner.ok("app_list", json!({}))["apps"][0]["editable"], true);
    assert_eq!(owner.ok("panel_list", json!({}))["panels"], json!([]));
    assert_eq!(listed["apps"][0]["editable"], false);
    for key in ["start", "directory", "url"] {
        assert!(listed["apps"][0].get(key).is_none());
    }
    app["id"] = id.clone();
    app["name"] = json!("分析");
    assert_eq!(
        other.call("app_update", json!({"app":app}))["error"]["code"],
        "permission_denied"
    );
    owner.ok("app_update", json!({"app":app}));
    let renamed = owner.ok("app_list", json!({}));
    assert_eq!(renamed["apps"][0]["name"], "分析");
    assert_eq!(renamed["apps"][0]["trusted"], true);
    app["start"] = json!(["replacement", "{port}"]);
    owner.ok("app_update", json!({"app":app}));
    assert_eq!(owner.ok("app_list", json!({}))["apps"][0]["trusted"], false);
    let open = json!({"request_id":"open-tab","panel":{"kind":"app","title":"预览","app_id":id}});
    let created = owner.ok("panel_open", open.clone());
    assert_eq!(owner.ok("panel_open", open), created);
    assert_eq!(
        owner.ok("panel_list", json!({}))["panels"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(other.ok("panel_list", json!({}))["panels"], json!([]));
    assert_eq!(
        other.call("panel_close", json!({"id":created["id"]}))["error"]["code"],
        "not_found"
    );
    assert_eq!(
        other.call("app_remove", json!({"id":id}))["error"]["code"],
        "permission_denied"
    );
    owner.ok("panel_close", json!({"id":created["id"]}));
    owner.ok("app_remove", json!({"id":id}));
    assert_eq!(owner.ok("app_list", json!({}))["apps"], json!([]));
    assert_eq!(owner.ok("panel_list", json!({}))["panels"], json!([]));
    owner.finish();
    other.finish();
}
