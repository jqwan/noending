//! Real stdio process boundary: no desktop app, no model or external account.
mod support;
use noending_lib::{domain::AgentTool, storage::Db, workspace::home::NoEndingHome};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

struct Fixture {
    root: PathBuf,
    home: NoEndingHome,
}
impl Fixture {
    fn interrupt_receipt(&self, session: &str, request: &str) {
        // Simulate a process exit after SQLite commits but before the outer
        // receipt is synced. Neither the query nor the retry should write again.
        use sha2::{Digest, Sha256};
        let receipt_path = self
            .home
            .runtime_dir
            .join("cli-requests/sessions")
            .join(format!("{:x}", Sha256::digest(session.as_bytes())))
            .join(format!("{:x}.json", Sha256::digest(request.as_bytes())));
        let mut envelope: Value =
            serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
        envelope["result"] = Value::Null;
        std::fs::write(&receipt_path, serde_json::to_vec(&envelope).unwrap()).unwrap();
    }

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
    let mut command = support::restricted_session_command(&f.home, &host, program, "manager");
    command.args(["--home", f.home.root.to_str().unwrap(), "mcp", "serve"]);
    let mut client = Client::start(command);
    let catalog = client.ok("workspace_tools", json!({}));
    assert_eq!(catalog["connector_revision"], 1);
    assert!(catalog.get("api_revision").is_none());
    assert!(!catalog["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "task_assign"));
    assert_eq!(client.ok("mailbox_list", json!({}))["unread"], 0);
    client.ok("object_list", json!({"kind":"project"}));
    assert_eq!(
        client.call("team_self", json!({}))["error"]["code"],
        "tool_unavailable"
    );
    let schema = client.ok("workspace_tools", json!({"name":"task_create"}));
    assert_eq!(schema["tool"]["via"], "workspace_write");
    let args = json!({"name":"task_create","arguments":{"title":"首次投递","description":"","project_ids":[]},"request_id":"legacy-request"});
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
fn restricted_terminal_mcp_routes_tools_and_wait_through_the_host() {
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
        let mut command =
            support::restricted_session_command(&fixture.home, &host, program, session);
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
    for (page, skill) in [
        ("mailbox", "ne-mail"),
        ("brief", "ne-brief"),
        ("memory", "ne-recall"),
        ("extraction", "ne-extract"),
    ] {
        let result = manager.ok("workspace_tools", json!({"guide":page}));
        assert_eq!(result["name"], skill);
        assert!(result["body"]
            .as_str()
            .unwrap()
            .contains(&format!("name: {skill}")));
    }
    let guide = manager.ok("workspace_tools", json!({"guide":"tasks"}));
    assert_eq!(guide["name"], "ne-task");
    assert!(guide["body"]
        .as_str()
        .unwrap()
        .contains("references/dispatch.md"));
    let dispatch = manager.ok("workspace_tools", json!({"guide":"dispatch"}));
    assert!(dispatch["body"].as_str().unwrap().contains("task_assign"));
    assert!(!guide["pages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "access"));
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
        assert!(deferred
            .iter()
            .any(|d| d["name"] == "task_create" && d["via"] == "workspace_write"));
        for tool in catalog["result"]["tools"].as_array().unwrap() {
            assert!(tool.get("outputSchema").is_none());
            assert!(!deferred.iter().any(|d| d["name"] == tool["name"]));
        }
        for name in [
            "mailbox_list",
            "mailbox_read",
            "mailbox_mark",
            "mailbox_wait",
        ] {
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
        manager.call("workspace_read", json!({"name":"agent_list"}))["error"]["code"],
        "direct_tool_required"
    );
    for name in [
        "service_stop",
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
        json!({"name":"task_create","arguments":{"title":"代理任务","description":"","project_ids":[]}}),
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

struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Value>,
    pending: HashMap<Value, Value>,
    serial: u32,
}
impl Client {
    fn start(mut command: Command) -> Self {
        let external = command
            .get_envs()
            .any(|(key, value)| key == "NOENDING_EXTERNAL_HOST" && value.is_some());
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, output) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let line = line.unwrap();
                let value = serde_json::from_str(&line)
                    .unwrap_or_else(|error| panic!("Non-protocol stdout: {error}: {line}"));
                if tx.send(value).is_err() {
                    break;
                }
            }
        });
        let mut client = Self {
            child,
            input,
            output,
            pending: HashMap::new(),
            serial: 0,
        };
        let initialized = client.request(
            "initialize",
            json!({
                "protocolVersion":"2025-11-25", "capabilities":{},
                "clientInfo":{"name":"noending-integration-test","version":"1"}
            }),
        );
        assert_eq!(
            initialized["result"]["protocolVersion"], "2025-11-25",
            "{initialized}"
        );
        assert_eq!(initialized["result"]["serverInfo"]["name"], "noending");
        let guidance = initialized["result"]["instructions"].as_str().unwrap();
        if external {
            // Hosts can repeat these instructions for every tool they expose.
            assert!(guidance.contains("NoEnding Skill"));
            assert!(guidance.chars().count() <= 256, "{guidance}");
            for phrase in [
                "NoEnding",
                "session_identity",
                "permissions",
                "user authorization",
                "request_id",
                "arguments",
                "request_get",
            ] {
                assert!(guidance.contains(phrase), "missing {phrase}");
            }
        } else {
            assert!(guidance.contains("mailbox_read") && guidance.contains("mailbox_send"));
        }
        client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        client
    }
    fn send(&mut self, value: Value) {
        writeln!(self.input.as_mut().unwrap(), "{value}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }
    fn begin(&mut self, method: &str, params: Value) -> Value {
        self.serial += 1;
        let id = json!(self.serial);
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        id
    }
    fn response(&mut self, id: Value) -> Value {
        if let Some(value) = self.pending.remove(&id) {
            return value;
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let value = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("MCP response timed out or stdout closed");
            if value["id"] == id {
                return value;
            }
            if value.get("id").is_some() {
                self.pending.insert(value["id"].clone(), value);
            }
        }
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.begin(method, params);
        self.response(id)
    }
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        // Exercise the same on-demand envelope as an embedded host. Direct tools
        // remain direct and malformed public calls use request() below.
        let via = match name {
            "agent_health" | "session_resolve" | "session_terminals" | "schedule_list"
            | "mailbox_peers" | "summary_context" | "summary_input" | "task_get"
            | "task_targets" | "task_projects" | "task_list" => "workspace_read",
            "session_resume"
            | "session_start"
            | "agent_session_start"
            | "schedule_create"
            | "mailbox_reply"
            | "summary_submit"
            | "task_create"
            | "task_update"
            | "task_transfer"
            | "item_create"
            | "item_update"
            | "task_review"
            | "task_assign"
            | "task_stop" => "workspace_write",
            _ => return self.call_with_meta(name, arguments, None),
        };
        let mut args = arguments;
        let id = args.as_object_mut().unwrap().remove("request_id");
        let mut envelope = json!({"name":name,"arguments":args});
        if let Some(id) = id {
            envelope["request_id"] = id;
        }
        self.call_with_meta(via, envelope, None)
    }
    fn call_with_meta(&mut self, name: &str, arguments: Value, meta: Option<Value>) -> Value {
        let mut params = json!({"name":name,"arguments":arguments});
        if let Some(meta) = meta {
            params["_meta"] = meta;
        }
        let response = self.request("tools/call", params);
        assert!(response.get("error").is_none(), "{response}");
        let result = &response["result"];
        let content = result["structuredContent"].clone();
        assert_eq!(
            result["isError"],
            !content["ok"].as_bool().unwrap(),
            "{response}"
        );
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, content);
        content
    }
    fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let value = self.call(name, arguments);
        assert_eq!(value["ok"], true, "{name}: {value}");
        value["data"].clone()
    }
    fn finish(&mut self) {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "MCP exited with {status}");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "MCP did not exit after stdin closed"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        while let Ok(value) = self.output.try_recv() {
            assert!(
                value.get("jsonrpc").is_some(),
                "Unexpected trailing output: {value}"
            );
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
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
    let message = |id: &str, text: &str| json!({"type":"response_item","payload":{"type":"message","id":id,"role":"user","content":[{"type":"input_text","text":text}]}});
    let transcript = source_dir.join("rollout-test.jsonl");
    let first_prefix = format!("First evidence{}", "甲".repeat(1986));
    std::fs::write(
        &transcript,
        format!(
            "{meta}\n{}\n{}\n",
            message("m1", &format!("{first_prefix}乙")),
            message("m2", "Second evidence")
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
    let _host = support::session_desktop(&f.home, &[&sid]);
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
    client.finish();
}

#[test]
fn mcp_session_controls_share_desktop_receipts_with_cli() {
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
        ControlCommand::VerifyAgentSession{..}|ControlCommand::VerifyAgentProfile{..}|ControlCommand::VerifyTerminalIdentity{..}
        |ControlCommand::AgentSessionStatus{..}|ControlCommand::StartAgent(_)|ControlCommand::Handoff{..}|ControlCommand::Service{..}|ControlCommand::RegisterCodexLaunch{..}|ControlCommand::CallExternalSession{..}=>unreachable!(),
        ControlCommand::Schedule{verified_session,operation}=>Ok(json!({"owner":verified_session,"operation":operation,"run":noending_lib::storage::new_id()})),
        ControlCommand::Resume{session}=>Ok(json!({"session":session,"terminal_id":noending_lib::storage::new_id()})),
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
    // through CLI and MCP must not result in a second call.
    let created = client.ok(
        "schedule_create",
        json!({"name":"复核","description":"检查进展","request_id":"cross-schedule"}),
    );
    assert_eq!(created["owner"], "sender");
    assert_eq!(created["operation"]["op"], "create");
    let replay = support::command_as(env!("CARGO_BIN_EXE_ne"), "caller-terminal")
        .env("NOENDING_HOME", &f.home.root)
        .args([
            "schedule",
            "create",
            "--name",
            "复核",
            "--message",
            "检查进展",
            "--request-id",
            "cross-schedule",
        ])
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert!(replay.status.success(), "{response}");
    let mut expected = created;
    expected["request_id"] = json!("cross-schedule");
    assert_eq!(response["data"], expected, "{response}");
    assert_eq!(client.ok("schedule_list", json!({}))["owner"], "sender");
    let cwd = f.root.to_str().unwrap();
    let arguments = json!({
        "cwd": cwd,
        "tool": "codex",
        "message": "literal 中文\n$()",
        "request_id": "mcp-start"
    });
    let start = client.ok("session_start", arguments.clone());
    let replay = client.ok("session_start", arguments);
    assert_eq!(start["terminal_id"], replay["terminal_id"]);
    assert_eq!(start["caller_terminal"], "caller-terminal");
    assert_eq!(
        start["options"]["cwd"],
        noending_lib::workspace::resolver::physical_directory(cwd).unwrap()
    );
    let output = support::command_as(env!("CARGO_BIN_EXE_ne"), "caller-terminal")
        .env("NOENDING_HOME", &f.home.root)
        .args(["request", "show", "mcp-start"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        receipt["data"]["response"]["data"]["terminal_id"],
        start["terminal_id"]
    );

    let profile = db.get_setting("agent.preset.mora.id").unwrap().unwrap();
    let archive = noending_lib::agent::directory(&f.home).join(&profile);
    assert!(!archive.join("IDENTITY.md").exists());
    let health = |client: &mut Client| client.ok("agent_health", json!({"id":profile}));
    assert_eq!(health(&mut client)["missing"], json!([]));
    std::fs::remove_file(archive.join("AGENTS.md")).unwrap();
    assert_eq!(health(&mut client)["missing"], json!(["AGENTS.md"]));
    let card = client.ok("agent_get", json!({"id":profile}));
    assert_eq!(card["name"], "Mora");
    assert!(card["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["session_id"] == "sender" && c.get("tasks").is_none()));
    let project_id = db
        .list_projects()
        .unwrap()
        .into_iter()
        .find(|p| p.name == "Mora")
        .unwrap()
        .id;
    noending_lib::agent::prepare_profile_files(&db, &f.home, &project_id).unwrap();
    assert_eq!(health(&mut client)["missing"], json!([]));
    assert!(!archive.join("IDENTITY.md").exists());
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
    let perms = client.ok("session_permissions", json!({}));
    assert_eq!(perms["agent_session_start"], true);

    assert_eq!(perms["own_session_resume"], true);
    let prompt = "继续我的工作";
    let self_start = client.ok(
        "agent_session_start",
        json!({
            "agent_id":profile,"tool":"codex","message":prompt,"request_id":"own-start"
        }),
    );
    assert_eq!(self_start["options"]["message"], prompt);
    let resumed = client.ok(
        "session_resume",
        json!({"id":own_session,"request_id":"own-resume"}),
    );
    assert_eq!(resumed["session"], own_session);
    let replay = support::command_as(env!("CARGO_BIN_EXE_ne"), "caller-terminal")
        .env("NOENDING_HOME", &f.home.root)
        .args([
            "session",
            "resume",
            &own_session,
            "--request-id",
            "own-resume",
        ])
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert!(replay.status.success(), "{reply}");
    assert_eq!(reply["data"]["request_id"], "own-resume");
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
fn mailbox_peers_preserve_remote_scope_across_cli_and_mcp_without_local_authority() {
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
    let cli = support::command_as(env!("CARGO_BIN_EXE_ne"), &actor)
        .arg("--home")
        .arg(&f.home.root)
        .args(["mailbox", "peers"])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stdout)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&cli.stdout).unwrap()["data"],
        empty
    );

    // Even an identical UUID in both Homes is never a local sender.
    for (seq, kind, label) in [
        (1, "remote_session", "远程会话"),
        (2, "remote_user", "远程用户"),
    ] {
        let mid = noending_lib::storage::new_id();
        db.write().execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at,origin,peer_id,remote_id,remote_seq)
            VALUES(?1,?2,?3,'远程来信','2026-01-01T00:00:00Z',?4,?5,?6,?7)",rusqlite::params![mid,actor,address,kind,peer,noending_lib::storage::new_id(),seq]).unwrap();
        let mail = local.ok("mailbox_read", json!({"session":actor,"message_id":mid}));
        assert_eq!(mail["sender_authority"]["kind"], kind);
        assert!(mail["sender_authority"].get("current_positions").is_none());
        let hits = noending_lib::search::messages::mailbox(&db, &actor, &mid)
            .unwrap()
            .items;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title.as_deref(), Some(label));
        assert_eq!(mail["sender_authority"]["link_id"], peer);
        // Neither ordinary nor user mail may fall back to an identical local UUID.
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
    f.interrupt_receipt("sender", "mailbox-once");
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
    let mail = recipient.ok("mailbox_read", read.clone());
    assert_eq!(
        mail,
        recipient.ok("mailbox_read", json!({"message_id":mid}))
    );
    assert_eq!(mail["sender_session_id"], "sender");
    assert_eq!(mail["sender_authority"]["kind"], "session");
    assert_eq!(mail["sender_authority"]["session_id"], "sender");
    assert_eq!(mail["body"], "persisted text");
    assert_eq!(mail["kind"], "normal");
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
    f.interrupt_receipt("target", "reply-once");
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
    assert_eq!(db.mailbox_unread("sender").unwrap(), 1);
    assert!(mail["read_at"].is_null());
    let mark =
        json!({"session":"target","message_id":mid,"revision":mail["revision"],"state":"read"});
    assert_eq!(
        sender.call("mailbox_mark", mark.clone())["error"]["code"],
        "identity_mismatch"
    );
    let mut old_mark = mark.clone();
    old_mark["from_session"] = json!("target");
    assert_eq!(
        recipient.call("mailbox_mark", old_mark)["error"]["code"],
        "invalid_arguments"
    );
    let mut explicit = mark;
    explicit["request_id"] = json!("mark-once");
    let mut implicit = explicit.clone();
    implicit.as_object_mut().unwrap().remove("session");
    assert_eq!(
        recipient.ok("mailbox_mark", implicit),
        recipient.ok("mailbox_mark", explicit)
    );
    assert_eq!(
        recipient.ok("mailbox_list", json!({"session":"target"}))["unread"],
        0
    );
    assert!(recipient.ok("mailbox_read", read)["read_at"].is_string());
    assert_eq!(db.mailbox_list("target", "all", None, 50).unwrap().total, 1);
    let notice = db.mailbox_send("target", None, "请转给 sender").unwrap();
    assert_eq!(
        recipient.call(
            "mailbox_reply",
            json!({"reply_to":notice.id,"message":"no sender"})
        )["ok"],
        false
    );
    assert_eq!(db.mailbox_unread("sender").unwrap(), 1);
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
    assert_eq!(waited["items"][0]["body"], "等待后返回");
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
    c.ok(
        "mailbox_mark",
        json!({"session":"target","message_id":waited["items"][0]["id"],"revision":waited["items"][0]["revision"],"state":"read"}),
    );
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
fn current_session_extraction_uses_scoped_mcp_pages_and_commits_without_an_agent() {
    let f = Fixture::new();

    let db = Db::open(&f.home.db_path).unwrap();
    let (session, _) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "native",
        &[support::parsed_message(
            "m1",
            noending_lib::domain::SessionMessageRole::User,
            "MCP extraction",
        )],
    );
    let id = session.id.as_str();
    let _host = support::session_desktop(&f.home, &[id]);
    let mut client = f.start_as(id);

    let c = client.call(
        "summary_context",
        json!({"kind":"session","id":id,"mode":"regenerate"}),
    );
    assert_eq!(c["ok"], true, "{c}");
    let cid = c["data"]["context_id"].as_str().unwrap();
    let page = client.call(
        "summary_input",
        json!({"context_id":cid,"input":format!("session-{id}.jsonl")}),
    );
    assert_eq!(page["ok"], true, "{page}");
    assert_eq!(page["data"]["end"], true);
    assert!(page["data"]["records"]
        .to_string()
        .contains("MCP extraction"));

    let out=client.call("summary_submit",json!({"context_id":cid,"reply":{"status":"completed"},"results":{format!("session-{id}"):{"summary":{"items":[{"title":"MCP goal","description":"Goal","details":[]}]}}}}));
    assert_eq!(out["ok"], true, "{out}");
    let summary = client.call("summary_get", json!({"kind":"session","id":id}));
    assert_eq!(summary["data"]["freshness"]["pending_messages"], 0);
    assert_eq!(summary["data"]["processed_through_seq"], 1);
    assert_eq!(summary["data"]["summary"]["items"][0]["title"], "MCP goal");
    // All summary entry points must reject unsupported kinds before lookup.
    for (tool, args) in [
        ("summary_context", json!({"kind":"task","id":id})),
        ("summary_get", json!({"kind":"task","id":id})),
        ("summary_search", json!({"kind":"task","query":"MCP goal"})),
    ] {
        assert_eq!(
            client.call(tool, args)["error"]["code"],
            "invalid_arguments",
            "{tool}"
        );
    }
}

#[test]
fn agent_extracts_a_named_session_only_with_its_own_verified_context() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "writer");
    let directory = f.root.join("ordinary");
    std::fs::create_dir_all(&directory).unwrap();
    let path = support::register_directory(&db, &f.home, &directory);
    let (target, _) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "selected",
        &[support::parsed_message(
            "m1",
            noending_lib::domain::SessionMessageRole::User,
            "selected input",
        )],
    );
    let id = target.id.as_str();
    db.write()
        .execute(
            "UPDATE sessions SET workspace_path_id=?1,cwd=?2 WHERE id=?3",
            rusqlite::params![path.id, path.canonical_path, id],
        )
        .unwrap();
    let _host = support::session_desktop(&f.home, &["writer", id]);
    let mut agent = f.start_as("writer");
    let mut owner = f.start_as(id);
    let ctx = agent.ok(
        "summary_context",
        json!({"kind":"session","id":id,"mode":"update"}),
    );
    let input = json!({"context_id":ctx["context_id"],"input":ctx["inputs"][0]["name"],"cursor":0});
    assert_eq!(owner.call("summary_input", input.clone())["ok"], false);
    assert_eq!(
        owner.call("summary_context", json!({"kind":"session","id":"writer"}))["ok"],
        false
    );
    let page = agent.ok("summary_input", input);
    assert!(page["records"].to_string().contains("selected input"));
    assert_eq!(page["end"], true);
    let key = ctx["result_key"].as_str().unwrap();
    assert_eq!(key, format!("session-{id}"));
    agent.ok("summary_submit",json!({"context_id":ctx["context_id"],"reply":{"status":"completed"},
        "results":{(key):{"summary":{"items":[{"title":"selected summary","description":"verified","details":[]}]}}}}));
    let result = owner.ok("summary_get", json!({"kind":"session","id":id}));
    assert_eq!(result["summary"]["items"][0]["title"], "selected summary");
    assert_eq!(result["processed_through_seq"], 1);
}

#[test]
fn agent_directory_finds_active_recipients_with_a_verified_session() {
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

    let matches = json!([
        {"id":first,"name":duplicate_name},
        {"id":second,"name":duplicate_name}
    ]);
    let mut public = f.start();
    for (tool, args) in [
        ("agent_list", json!({})),
        ("agent_get", json!({"id":first})),
        ("object_list", json!({"count_only":true,"kind":"project"})),
    ] {
        assert_eq!(
            public.request("tools/call", json!({"name":tool,"arguments":args}))["error"]["code"],
            -32602
        );
    }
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
    assert_eq!(
        client.ok("agent_list", json!({})),
        json!([
            {"id":other,"name":"A 发布顾问"},
            matches[0],
            matches[1]
        ])
    );
    assert_eq!(client.ok("agent_list", json!({"name":" édit "})), matches);
    assert_eq!(
        client.ok("agent_list", json!({"name":"没有匹配"})),
        json!([])
    );
    let card = client.ok("agent_get", json!({"id":matches[0]["id"]}));
    assert_eq!(card["id"], first);
    assert_eq!(card["name"], duplicate_name);
    assert!(card.get("intro").is_none());
    assert!(card.get("revision").is_none());
    assert_eq!(card["contacts"], json!([]));
    client.finish();

    let output = support::command_as(env!("CARGO_BIN_EXE_ne"), &session)
        .args([
            "--home",
            f.home.root.to_str().unwrap(),
            "agent",
            "list",
            "--name",
            "交付",
        ])
        .output()
        .unwrap();
    let listing: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{listing}");
    assert_eq!(listing["data"], matches);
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
        "data/desktop-connector/api-v{revision}-{build:x}/ne"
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
        "agent_get",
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
        "mailbox_mark",
        "mailbox_read",
        "mailbox_send",
        "request_get",
        "session_identity",
    ] {
        assert!(names.contains(tool), "{tool}");
    }
    for (tool, arguments) in [
        ("session_identity", json!({})),
        (
            "task_create",
            json!({"title":"未核验","description":"","project_ids":[]}),
        ),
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
        let mut client = Client::start(command);
        let catalog = client.request("tools/list", json!({}));
        let tools = catalog["result"]["tools"].as_array().unwrap();
        if external {
            for (name, term) in [
                ("mailbox_read", "mailbox_reply"),
                ("mailbox_send", "mailbox_peers"),
                ("mailbox_mark", "revision"),
                ("workspace_tools", "session permissions"),
            ] {
                let tool = tools.iter().find(|t| t["name"] == name).unwrap();
                assert!(
                    tool["description"].as_str().unwrap().contains(term),
                    "{name} missing {term}"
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
    let item = &created["items"][0];
    let id = &item["item_id"];
    let revision = &item["revision"];
    for (name, fields) in [
        (
            "item_update",
            "description item_id revision status task_id text title",
        ),
        (
            "task_review",
            "approved item_id reply_id revision task_id text",
        ),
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
    for status in ["pending", "review", "blocked", "completed"] {
        let args = json!({"task_id":task,"item_id":id,"revision":revision,"status":status});
        assert_eq!(
            lead.call("item_update", args)["error"]["code"],
            "invalid_arguments"
        );
    }
    let mut review =
        json!({"task_id":task,"item_id":id,"revision":revision,"approved":true,"text":"verified"});
    let mut forged = review.clone();
    forged["actor"] = json!("user");
    assert_eq!(
        lead.call("task_review", forged)["error"]["code"],
        "invalid_arguments"
    );
    let cancelled = lead.ok(
        "item_update",
        json!({"task_id":task,"item_id":id,"revision":revision,"status":"cancelled","text":"duplicate"}),
    );
    let detail = lead.ok("task_get", json!({"task_id":task}));
    assert_eq!(detail["items"][0]["conclusion"], "duplicate");
    let reopened = lead.ok(
        "item_update",
        json!({"task_id":task,"item_id":id,"revision":cancelled["revision"],"status":"active"}),
    );
    review["revision"] = reopened["revision"].clone();
    lead.ok("task_review", review);
    let detail = lead.ok("task_get", json!({"task_id":task}));
    let saved = &detail["items"][0];
    assert_eq!(saved["status"], "completed");
    assert_eq!(saved["conclusion"], "verified");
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
    assert_eq!(after["project"]["read_history"], false);
    assert_eq!(
        lead.call("session_messages", json!({"id":"worker"}))["error"]["code"],
        "permission_denied"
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
    assert_eq!(next.ok("task_list", json!({}))["items"], json!([]));

    assert_eq!(
        next.ok("session_permissions", task.clone())["task"]["read"],
        false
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
    assert_eq!(lead.ok("task_list", json!({}))["items"], json!([]));
    assert_eq!(
        lead.ok("session_permissions", project)["project"]["can_launch"],
        false
    );
    assert_eq!(
        lead.call("request_get", json!({"id":"create-standalone"}))["error"]["code"],
        "permission_denied"
    );
    let pull = |recipient: &mut Client, request: &str| {
        recipient.ok(
            "workspace_write",
            json!({"name":"wake_pull","arguments":{},"request_id":request}),
        )["events"]
            .clone()
    };
    let events = pull(&mut next, "pull-handoff");
    assert_eq!(events.as_array().unwrap().len(), 1);
    assert_eq!(events[0]["type"], "mail");
    let notice = next.ok(
        "mailbox_read",
        json!({"message_id":events[0]["message_id"]}),
    );
    assert_eq!(notice["sender_session_id"], "lead");
    assert_eq!(notice["kind"], "normal");
    let body = notice["body"].as_str().unwrap();
    assert!(
        body.contains(id) && body.contains("No profile") && body.contains("finish verification")
    );
    assert_eq!(pull(&mut next, "pull-again"), json!([]));
    assert_eq!(pull(&mut worker, "pull-other"), json!([]));

    let cli_transfer =
        json!({"lead_session_id":"worker","version":current["version"],"text":"back to project"});
    let output = support::command_as(env!("CARGO_BIN_EXE_ne"), "next")
        .env("NOENDING_HOME", &f.home.root)
        .args(["task", "transfer", id, "--input", &cli_transfer.to_string()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let events = pull(&mut worker, "pull-cli-handoff");
    assert_eq!(events.as_array().unwrap().len(), 1);
    let letter = worker.ok(
        "mailbox_read",
        json!({"message_id":events[0]["message_id"]}),
    );
    assert_eq!(letter["sender_session_id"], "next");
    assert!(letter["body"].as_str().unwrap().contains("back to project"));
    assert_eq!(worker.ok("task_get", by_id)["can_manage"], true);
    assert_eq!(next.ok("task_list", json!({}))["items"], json!([]));
    lead.finish();
    next.finish();
    worker.finish();
}

#[test]
fn project_unlink_revokes_shared_task_reads_and_preserves_personal_rights() {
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
    assert_eq!(assignment["required"], json!(["item_id"]));
    for key in [
        "project_id",
        "tool",
        "session_id",
        "revision",
        "exclude_session_ids",
    ] {
        assert!(assignment["properties"][key].is_object(), "{key}");
    }
    // Reach the domain version check without relying on a live pool of idle sessions.
    let automatic = json!({"task_id":task,"version":0,"assignments":[{
        "item_id":item["item_id"],"project_id":path.project_id,"tool":"codex","revision":item["revision"],"exclude_session_ids":["worker"]
    }]});
    assert_eq!(
        manager.call("task_assign", automatic)["error"]["code"],
        "version_conflict"
    );
    let mut issue = json!({"task_id":task,"assignments":[{"item_id":item["item_id"],"session_id":"worker"}],"request_id":"dispatch"});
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

    let cli = |command: &[&str]| {
        let response = support::command_as(env!("CARGO_BIN_EXE_ne"), "worker")
            .env("NOENDING_HOME", &f.home.root)
            .args(command)
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&response.stdout).unwrap()
    };
    let round = queued["dispatch_id"].as_str().unwrap();
    assert_eq!(
        cli(&[
            "task",
            "list",
            "--dispatch-id",
            round,
            "--visibility",
            "normal"
        ])["data"]["items"][0]["id"],
        task
    );
    assert_eq!(
        worker.ok(
            "task_list",
            json!({"dispatch_id":round,"visibility":"archived"})
        )["items"],
        json!([])
    );
    manager.ok(
        "task_update",
        json!({"task_id":task,"version":manager_task["version"],"project_ids":[]}),
    );
    assert!(!visible(&mut worker, "task_get"));
    for failure in [
        worker.call("task_get", query),
        cli(&["task", "show", task]),
        cli(&[
            "task",
            "item",
            "create",
            task,
            "--input",
            r#"{"title":"forged"}"#,
        ]),
    ] {
        assert_eq!(failure["error"]["code"], "permission_denied", "{failure}");
    }
    assert_eq!(cli(&["task", "list"])["data"]["items"], json!([]));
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
fn cli_and_mcp_require_full_letter_ids_for_read_mark_and_reply_even_when_prefixes_match() {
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
    let cli = |action: &str, id: &str, extra: &[&str]| {
        let response = support::command_as(env!("CARGO_BIN_EXE_ne"), "reader")
            .env("NOENDING_HOME", &f.home.root)
            .args([
                "mailbox",
                action,
                if action == "reply" {
                    "--reply-to"
                } else {
                    "--message-id"
                },
                id,
            ])
            .args(extra)
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&response.stdout).unwrap()
    };
    let read = reader.ok("mailbox_read", json!({"message_id":first}));
    assert_eq!(read["body"], "one");
    let other = cli("read", second, &[]);
    assert_eq!(other["data"]["body"], "two");
    let mark = [
        "--revision",
        &other["data"]["revision"].to_string(),
        "--state",
        "read",
    ];
    let reply = ["--message", "checked"];
    for failure in [
        cli("read", short, &[]),
        cli("mark", short, &mark),
        cli("reply", short, &reply),
        reader.call("mailbox_read", json!({"message_id":short})),
        reader.call(
            "mailbox_mark",
            json!({"message_id":short,"revision":read["revision"],"state":"read"}),
        ),
        reader.call(
            "mailbox_reply",
            json!({"reply_to":short,"message":"checked"}),
        ),
    ] {
        assert_eq!(failure["error"]["code"], "invalid_arguments", "{failure}");
    }
    assert_eq!(db.mailbox_unread("reader").unwrap(), 2);
    assert_eq!(
        db.mailbox_unread("one").unwrap() + db.mailbox_unread("two").unwrap(),
        0
    );
    reader.ok(
        "mailbox_mark",
        json!({"message_id":first,"state":"read","revision":read["revision"]}),
    );
    assert!(db.mailbox_read("reader", second).unwrap().read_at.is_none());
    assert_eq!(cli("mark", second, &mark)["ok"], true);
    assert_eq!(db.mailbox_unread("reader").unwrap(), 0);
    let a = reader.ok(
        "mailbox_reply",
        json!({"reply_to":first,"message":"checked"}),
    );
    let b = cli("reply", second, &reply)["data"].clone();
    assert_eq!(a["session"], "one");
    assert_eq!(b["session"], "two");
    assert_ne!(a["message_id"], b["message_id"]);
    for letter in [&a, &b] {
        let id = letter["message_id"].as_str().unwrap();
        assert_eq!(uuid::Uuid::parse_str(id).unwrap().to_string(), id);
    }
    reader.finish();
}
