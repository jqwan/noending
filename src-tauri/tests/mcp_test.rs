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
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("noending-mcp-{}", noending_lib::storage::new_id()));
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

#[test]
#[cfg(target_os = "macos")]
fn zcode_connector_without_a_verified_launch_rejects_session_calls() {
    let fixture = Fixture::new();
    let mut command = fixture.command(env!("CARGO_BIN_EXE_ne"));
    command.env("NOENDING_EXTERNAL_HOST", "zcode");
    let mut client = Client::start_with_guidance(command, &["NoEnding"]);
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
        "session_access_required",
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
        #[cfg(target_os = "macos")]
        ("qoder_cn", qoder(other), qoder(root)),
        #[cfg(target_os = "macos")]
        (
            "antigravity",
            json!({"antigravity.google/conversation_id": root}),
            json!({
                "antigravity.google/root_conversation_id": root,
                "antigravity.google/conversation_id": other,
            }),
        ),
        #[cfg(target_os = "macos")]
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
        let mut client = Client::start_with_guidance(command, &["NoEnding"]);
        assert_eq!(
            client.call_with_meta("session_identity", json!({}), Some(invalid))["error"]["code"],
            "session_context_missing",
            "{host}",
        );
        for (tool, parameters) in [
            ("session_identity", json!({})),
            ("mailbox_list", json!({"session": root, "state": "all"})),
            (
                "mailbox_send",
                json!({"session": other, "message": "fixture"}),
            ),
        ] {
            assert_eq!(
                client.call_with_meta(tool, parameters, Some(valid.clone()))["error"]["code"],
                "session_access_required",
                "{host} {tool}",
            );
        }
    }
}

#[test]
#[cfg(not(target_os = "macos"))]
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
    fn start(command: Command) -> Self {
        Self::start_with_guidance(command, &["mailbox_read", "mailbox_send"])
    }

    fn start_with_guidance(mut command: Command, expected: &[&str]) -> Self {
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
        for phrase in expected {
            assert!(guidance.contains(phrase));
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
        self.call_with_meta(name, arguments, None)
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
fn stdio_data_tools_work_without_desktop_and_session_controls_report_the_dependency() {
    let f = Fixture::new();
    for exe in [env!("CARGO_BIN_EXE_ne"), env!("CARGO_BIN_EXE_noending")] {
        let mut client = Client::start(f.command(exe));
        let catalog = client.request("tools/list", json!({}));
        let tools = catalog["result"]["tools"].as_array().unwrap();
        assert!(!tools.iter().any(|tool| tool["name"] == "summary_update"));
        let retired = client.request(
            "tools/call",
            json!({"name":"summary_update","arguments":{"kind":"session","id":"session-id"}}),
        );
        assert_eq!(retired["error"]["code"], -32602);

        for name in [
            "status",
            "freshness",
            "runtime_list",
            "agent_list",
            "object_count",
            "project_resolve",
            "project_rename",
            "session_resolve",
            "session_messages",
            "session_terminals",
            "mailbox_read",
            "session_start",
            "mailbox_send",
            "mailbox_wait",
            "room_resolve",
            "room_show",
            "room_messages",
            "room_send",
            "room_stop",
            "room_join",
            "room_wait",
            "room_ack",
            "room_leave",
            "task_items",
            "task_item_create",
            "task_item_update",
            "task_item_note",
            "task_item_delete",
            "summary_search",
            "summary_context",
            "summary_input",
            "summary_submit",
            "task_create",
            "sync",
            "summary_config_set",
        ] {
            assert!(
                tools.iter().any(|tool| tool["name"] == name),
                "Missing {name}"
            );
        }
        let mut agent_tools: Vec<_> = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .filter(|name| name.starts_with("agent_"))
            .collect();
        agent_tools.sort_unstable();
        assert_eq!(
            agent_tools,
            ["agent_create", "agent_get", "agent_list", "agent_self",]
        );
        let start = tools
            .iter()
            .find(|tool| tool["name"] == "session_start")
            .unwrap();
        assert!(start["inputSchema"]["properties"].get("cwd").is_some());
        assert!(start["inputSchema"]["properties"].get("agent_id").is_none());
        assert_eq!(
            client.call(
                "session_start",
                json!({"tool":"codex","agent_id":"project-id"})
            )["error"]["code"],
            "invalid_arguments"
        );
        assert!(start["inputSchema"]["properties"].get("tasks").is_none());
        assert_eq!(
            client.call("session_start", json!({"tool":"codex","tasks":["task-id"]}))["error"]
                ["code"],
            "invalid_arguments"
        );
        let send = tools
            .iter()
            .find(|tool| tool["name"] == "mailbox_send")
            .unwrap();
        assert_eq!(send["annotations"]["readOnlyHint"], false);
        assert_eq!(send["annotations"]["openWorldHint"], false);
        let mark = tools
            .iter()
            .find(|tool| tool["name"] == "mailbox_mark")
            .unwrap();
        for tool in [send, mark] {
            assert!(tool["inputSchema"]["properties"]
                .get("from_session")
                .is_none());
        }
        assert_eq!(
            client.call("session_terminals", json!({}))["error"]["code"],
            "desktop_unavailable"
        );
        let resolve = tools
            .iter()
            .find(|tool| tool["name"] == "project_resolve")
            .unwrap();
        assert_eq!(resolve["inputSchema"]["required"], json!(["path"]));
        let native = tools
            .iter()
            .find(|tool| tool["name"] == "session_resolve")
            .unwrap();
        assert_eq!(native["annotations"]["readOnlyHint"], true);
        assert_eq!(native["annotations"]["openWorldHint"], false);
        assert_eq!(
            native["inputSchema"]["required"],
            json!(["tool", "native_id"])
        );
        for arguments in [
            json!({"tool":"codex"}),
            json!({"tool":"codex","native_id":" "}),
            json!({"tool":"unknown","native_id":"id"}),
        ] {
            assert_eq!(
                client.call("session_resolve", arguments)["error"]["code"],
                "invalid_arguments"
            );
        }
        let add = tools
            .iter()
            .find(|tool| tool["name"] == "task_create")
            .unwrap();
        assert_eq!(add["annotations"]["readOnlyHint"], false);
        assert_eq!(
            add["inputSchema"]["properties"]["request_id"]["type"],
            "string"
        );
        for name in ["task_create", "object_list", "object_count"] {
            let schema = &tools.iter().find(|tool| tool["name"] == name).unwrap()["inputSchema"];
            assert_eq!(schema["properties"]["follow_up"]["type"], "boolean");
            assert!(!schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("follow_up")));
            let mut args = if name == "task_create" {
                json!({"title":"无效参数"})
            } else {
                json!({"kind":"task"})
            };
            args["follow_up"] = json!("self");
            assert_eq!(
                client.call(name, args)["error"]["code"],
                "invalid_arguments"
            );
        }
        let status = client.ok("status", json!({}));
        assert_eq!(status["home"], f.home.root.to_str().unwrap());
        assert_eq!(status["connected"], true);
        let freshness = client.ok("freshness", json!({}));
        assert_eq!(freshness["sessions"]["total"], 0);
        assert!(freshness["all_sources"]["checked_at"].is_null());
        assert!(freshness["summary"].is_null());
        let invalid = client.call("freshness", json!({"kind":"session"}));
        assert_eq!(invalid["error"]["code"], "invalid_arguments");
        assert_eq!(
            client.call("project_resolve", json!({}))["error"]["code"],
            "invalid_arguments"
        );
        assert_eq!(
            client.call("status", json!({"request_id":"read-id"}))["error"]["code"],
            "invalid_arguments"
        );
        let unknown = client.request("tools/call", json!({"name":"terminal_send","arguments":{}}));
        assert!(unknown.get("error").is_some(), "{unknown}");
        assert_eq!(
            client.ok("object_list", json!({"kind":"session"}))["items"],
            json!([])
        );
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
fn mcp_writes_persist_and_share_receipts_with_cli_while_enforcing_revisions_and_arguments() {
    let f = Fixture::new();
    let legacy_settings = json!({
        "tool": "codex", "runtime": {"model":"summary-model","effort":"high"},
        "agent_id": "00000000-0000-4000-8000-000000000001",
        "session": {"project_id":"desktop-project","session_id":"desktop-session"}
    });
    Db::open(&f.home.db_path)
        .unwrap()
        .set_setting("context.extraction", &legacy_settings.to_string())
        .unwrap();
    let project_dir = f.root.join("project");
    std::fs::create_dir_all(project_dir.join("src")).unwrap();
    let mut client = f.start();
    let project = client.ok(
        "path_register",
        json!({"path":project_dir,"request_id":"register-project"}),
    )["project"]["id"]
        .clone();
    assert_eq!(
        client.ok("project_resolve", json!({"path":project_dir.join("src")}))["project"]["id"],
        project
    );
    let task_args = json!({"title":"MCP task","description":"Persisted through shared service","projects":[project],"request_id":"create-task"});
    let task = client.ok("task_create", task_args.clone())["task"]["id"].clone();
    assert_eq!(
        client.ok("task_create", task_args.clone())["task"]["id"],
        task
    );
    assert_eq!(
        client.call(
            "task_create",
            json!({"title":"Different task","request_id":"create-task"})
        )["error"]["code"],
        "request_conflict"
    );
    assert_eq!(
        client.call("task_update", json!({"id":task}))["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        client.call("object_list", json!({"kind":"task","limit":0}))["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        client.call("object_list", json!({"kind":"task","unexpected":true}))["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        client.call("sync", json!({"source":"source","session":"session"}))["error"]["code"],
        "invalid_arguments"
    );
    let db = Db::open(&f.home.db_path).unwrap();
    let summary = support::summary::seed_summary(
        &db,
        "task",
        task.as_str().unwrap(),
        1,
        noending_lib::domain::Summary::single("Protocol memory"),
    )
    .unwrap();
    let summary = serde_json::to_value(summary).unwrap();
    drop(db);
    assert_eq!(
        client.ok(
            "summary_get",
            json!({"kind":"task","id":task,"item":1,"revision":1})
        )["item"]["title"],
        "Protocol memory"
    );
    assert_eq!(
        client.ok("summary_search", json!({"query":"Protocol","kind":"task"}))["items"][0]["id"],
        task
    );
    let create_args = json!({"task":task,"content":{"title":"Protocol work","description":"Verify protocol"},"request_id":"create-work-item"});
    let item = client.ok("task_item_create", create_args.clone());
    assert_eq!(item["details"], json!([]));
    assert_eq!(item["revision"], 1);
    let update_args = json!({"task":task,"item_id":item["id"],"revision":1,"patch":{"details":["Protocol checks passed"]},"request_id":"update-work-item"});
    let mut updated = client.ok("task_item_update", update_args.clone());
    updated.as_object_mut().unwrap().remove("request_id");
    assert_eq!(updated["details"], json!(["Protocol checks passed"]));
    assert_eq!(updated["description"], "Verify protocol");
    assert_eq!(
        client.call(
            "task_item_update",
            json!({"task":task,"item_id":item["id"],"revision":1,"patch":{"title":"Stale"}})
        )["error"]["code"],
        "stale_result"
    );
    assert_eq!(
        client.call(
            "task_item_create",
            json!({"task":task,"content":{"title":"New","details":["invalid creation"]}})
        )["error"]["code"],
        "invalid_arguments"
    );
    let initial = client.ok("summary_config_get", json!({}));
    assert_eq!(initial["tool"], "codex");
    assert_eq!(initial["runtime"]["model"], "summary-model");
    assert_eq!(initial["runtime"]["effort"], "high");
    assert!(initial.get("session").is_none() && initial.get("agent_id").is_none());
    let configured = client.ok(
        "summary_config_set",
        json!({"tool":"pi","provider":"local","model":"test-model"}),
    );
    assert!(configured.get("session").is_none());
    client.finish();
    let mut next = f.start();
    assert_eq!(next.ok("task_create", task_args)["task"]["id"], task);
    assert_eq!(
        next.ok("summary_get", json!({"kind":"task","id":task}))["summary"],
        summary
    );
    assert_eq!(
        next.ok("task_items", json!({"task":task}))["items"],
        json!([updated])
    );
    let configured = next.ok("summary_config_get", json!({}));
    assert_eq!(configured["runtime"]["model"], "test-model");
    assert!(configured.get("session").is_none());
    let db = Db::open(&f.home.db_path).unwrap();
    let stored: Value =
        serde_json::from_str(&db.get_setting("context.extraction").unwrap().unwrap()).unwrap();
    assert_eq!(stored, configured);
    assert_eq!(next.ok("task_item_create", create_args)["id"], item["id"]);
    assert_eq!(next.ok("task_item_update", update_args)["revision"], 2);
    let note = "保留旧结论并补充验证";
    let args =
        json!({"task":task,"item_id":item["id"],"text":note,"request_id":"append-work-progress"});
    let noted = next.ok("task_item_note", args.clone());
    assert_eq!(noted["revision"], 3);
    assert_eq!(noted["details"], json!(["Protocol checks passed", note]));
    assert_eq!(next.ok("task_item_note", args)["revision"], 3);
    let output = Command::new(env!("CARGO_BIN_EXE_ne"))
        .args([
            "--home",
            f.home.root.to_str().unwrap(),
            "task",
            "item",
            "note",
            task.as_str().unwrap(),
            "--item-id",
            item["id"].as_str().unwrap(),
            "--text",
            note,
            "--request-id",
            "append-work-progress",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let replay: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(replay["data"]["revision"], 3);
    assert_eq!(
        next.call(
            "task_item_note",
            json!({"task":task,"item_id":item["id"],"text":"  "})
        )["ok"],
        false
    );
    assert_eq!(
        next.ok("task_items", json!({"task":task}))["items"][0]["details"],
        json!(["Protocol checks passed", note])
    );
    let delete =
        json!({"task":task,"item_id":item["id"],"revision":3,"request_id":"delete-work-item"});
    next.ok("task_item_delete", delete.clone());
    next.ok("task_item_delete", delete);
    assert_eq!(
        next.ok("task_items", json!({"task":task}))["items"],
        json!([])
    );
    let after = next.ok("summary_get", json!({"kind":"task","id":task}));
    assert_eq!(after["revision"], 1);
    assert_eq!(after["summary"], summary);
    next.ok(
        "object_archive",
        json!({"kind":"task","id":task,"archived":true}),
    );
    assert_eq!(
        next.ok("object_list", json!({"kind":"task"}))["items"],
        json!([])
    );
    assert_eq!(
        next.ok("object_list", json!({"kind":"task","scope":"archived"}))["items"][0]["id"],
        task
    );
    next.finish();
    let receipt = Command::new(env!("CARGO_BIN_EXE_ne"))
        .args(["request", "show", "create-task"])
        .env("NOENDING_HOME", &f.home.root)
        .output()
        .unwrap();
    assert!(receipt.status.success());
    let receipt: Value = serde_json::from_slice(&receipt.stdout).unwrap();
    assert_eq!(receipt["data"]["response"]["data"]["task"]["id"], task);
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
    drop(db);
    let mut client = f.start();
    assert!(client.ok("source_list", json!({}))["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["id"] == source.id));
    assert_eq!(
        client.call(
            "session_resolve",
            json!({"tool":"codex","native_id":"mcp-native-session"})
        )["error"]["code"],
        "not_found"
    );
    assert_eq!(
        client.ok("object_list", json!({"kind":"session"}))["items"],
        json!([])
    );
    client.ok("sync", json!({"source":source.id}));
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
    let _host=DesktopHost::start(&f.home,move|command,sender_terminal|match command {
        ControlCommand::List{session}=>Ok(json!({"items":[],"session":session})),
        ControlCommand::VerifyAgentSession{..}|ControlCommand::VerifyAgentProfile{..}
        |ControlCommand::RegisterCodexLaunch{..}|ControlCommand::CallExternalSession{..}=>unreachable!(),
        ControlCommand::Start(p)=>Ok(json!({"terminal_id":noending_lib::storage::new_id(),"options":p,"caller_terminal":sender_terminal})),
        ControlCommand::Identity{claimed}=>if claimed.as_deref().is_none_or(|id|id=="sender") {
            Ok(json!({"session_id":"sender"}))
        } else {
            Err(noending_lib::cli::CliError{code:"sender_identity_changed".into(),message:"fixture binding mismatch".into(),details:None})
        },
    }).unwrap();
    let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
    command.env("NOENDING_TERMINAL_ID", "caller-terminal");
    let mut client = Client::start(command);
    assert_eq!(
        client.ok("session_terminals", json!({"session":"a"}))["session"],
        "a"
    );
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
    assert_eq!(start["options"]["cwd"], cwd);
    let output = Command::new(env!("CARGO_BIN_EXE_ne"))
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
    client.finish();
}

fn delegate_chief(db: &Db, home: &NoEndingHome, delegate: &str) -> String {
    use noending_lib::agent::{change_team, list_teams, TeamEdit};
    let catalog = serde_json::to_value(list_teams(db, home).unwrap()).unwrap();
    let team = &catalog["teams"][0];
    let chief = team["positions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "chief")
        .unwrap();
    let position_id: uuid::Uuid = serde_json::from_value(chief["id"].clone()).unwrap();
    change_team(
        db,
        home,
        serde_json::from_value(team.clone()).unwrap(),
        TeamEdit::DelegateAppointment {
            position_id,
            session_id: Some(delegate.to_owned()),
        },
    )
    .unwrap();
    position_id.to_string()
}

#[test]
fn delegated_appointments_bind_the_verified_session_and_replay_across_cli_and_mcp() {
    use noending_lib::{agent, skills::Roots, workspace::wiring::WorkspaceLayer};
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    let native = f.root.join("native");
    std::fs::create_dir(&native).unwrap();
    agent::prepare_preset_profiles(
        &db,
        &f.home,
        &WorkspaceLayer::new(&f.home),
        &Roots {
            codex: native.join(".codex"),
            claude: native.join(".claude"),
            pi: native.join(".pi/agent"),
            dsh: native.join(".dsh"),
            home: native,
        },
    )
    .unwrap();
    let session = |name: &str| {
        db.upsert_logical_session_unchecked(
            AgentTool::Codex,
            name,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .0
    };
    let delegate = session("delegate");
    let peer = session("peer");
    let position = delegate_chief(&db, &f.home, &delegate);
    let _host = support::session_desktop(&f.home, &[&delegate, &peer]);
    let mut authorized = f.start_as(&delegate);
    let mut other = f.start_as(&peer);
    let mut public = f.start();
    let team = public.ok("team_show", json!({}));
    assert!(!team.to_string().contains(&delegate));
    assert_eq!(
        public.call("team_delegations", json!({}))["error"]["code"],
        "session_access_required"
    );
    assert_eq!(
        other.ok("team_delegations", json!({}))["positions"],
        json!([])
    );
    let available = authorized.ok("team_delegations", json!({}));
    assert_eq!(available["positions"][0]["id"], position);
    let mora = available["eligible_agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["name"] == "Mora")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let args = json!({"position_id":position,"members":[mora],"request_id":"seat"});
    assert_eq!(
        other.call("team_appoint", args.clone())["error"]["code"],
        "operation_rejected"
    );
    assert_eq!(
        public.call("team_appoint", args.clone())["error"]["code"],
        "session_access_required"
    );
    let cli = |options: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ne"));
        command
            .args([
                "--home",
                f.home.root.to_str().unwrap(),
                "team",
                "appoint",
                &position,
            ])
            .args(options);
        support::session_credentials(&mut command, &delegate);
        let response = command.output().unwrap();
        serde_json::from_slice::<Value>(&response.stdout).unwrap()
    };
    assert_eq!(cli(&[])["error"]["code"], "invalid_arguments");
    assert_eq!(
        cli(&["--member", mora, "--clear"])["error"]["code"],
        "invalid_arguments"
    );
    let appointed = cli(&["--member", mora, "--request-id", "seat"]);
    assert_eq!(appointed["ok"], true, "{appointed}");
    assert_eq!(appointed["data"]["members"], json!([mora]));
    assert_eq!(
        authorized.ok("team_appoint", args),
        json!({"position_id":position,"members":[mora]})
    );
    assert_eq!(
        authorized.ok("team_delegations", json!({}))["positions"],
        json!([])
    );
    assert_eq!(
        authorized.call("team_appoint", json!({"position_id":position,"members":[]}))["error"]
            ["code"],
        "operation_rejected"
    );
    delegate_chief(&db, &f.home, &delegate);
    let cleared = cli(&["--clear"]);
    assert_eq!(cleared["ok"], true, "{cleared}");
    let view = public.ok("team_show", json!({}));
    let chief = view["positions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == position)
        .unwrap();
    assert_eq!(chief["members"], json!([]));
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
            json!({"session":"target","message":"omitted sender"}),
        ),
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
            public.call(tool, args)["error"]["code"],
            "session_access_required"
        );
    }
    let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
    command.env("NOENDING_TERMINAL_ID", "sender");
    let mut terminal_id_only = Client::start(command);
    assert_eq!(
        terminal_id_only.call(
            "mailbox_send",
            json!({"session":"target","message":"no terminal credential"})
        )["error"]["code"],
        "session_access_required"
    );
    terminal_id_only.finish();

    let mut sender = f.start_as("sender");
    let mut recipient = f.start_as("target");
    let args = json!({"session":"target","message":"persisted text","request_id":"mailbox-once"});
    let mut old_send = args.clone();
    old_send["from_session"] = json!("sender");
    assert_eq!(
        sender.call("mailbox_send", old_send)["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(db.mailbox_list("target", "all", None, 50).unwrap().total, 0);
    let sent = sender.ok("mailbox_send", args.clone());
    let mid = sent["message_id"].as_str().unwrap();
    assert_eq!(sender.ok("mailbox_send", args.clone()), sent);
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
        public.call("request_get", json!({"id":"mailbox-once"}))["error"]["code"],
        "not_found"
    );
    let read = json!({"session":"target","message_id":mid});
    assert_eq!(
        sender.call("mailbox_read", read.clone())["error"]["code"],
        "identity_mismatch"
    );
    let mail = recipient.ok("mailbox_read", read.clone());
    assert_eq!(mail["sender_session_id"], "sender");
    assert_eq!(mail["sender_authority"]["kind"], "session");
    assert_eq!(mail["sender_authority"]["session_id"], "sender");
    assert_eq!(mail["body"], "persisted text");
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
    recipient.ok("mailbox_mark", mark);
    assert_eq!(
        recipient.ok("mailbox_list", json!({"session":"target"}))["unread"],
        0
    );
    assert!(recipient.ok("mailbox_read", read)["read_at"].is_string());
    assert_eq!(db.mailbox_list("target", "all", None, 50).unwrap().total, 1);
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
        json!({"session":"target","message":"等待后返回"}),
    );
    let waited = c.ok(
        "mailbox_wait",
        json!({"session":"target","timeout_seconds":30}),
    );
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
        json!({"session":"target","message":"取消后照常"}),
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
    let mut client = f.start();
    let created = client.call(
        "task_create",
        json!({"title":"MCP extraction","description":"Goal"}),
    );
    let id = created["data"]["task"]["id"].as_str().unwrap();
    let db = Db::open(&f.home.db_path).unwrap();
    let timestamp = noending_lib::storage::now();
    db.write().execute("INSERT INTO collaboration_rooms(id,task_id,selected_members,created_at,updated_at) VALUES(?1,?1,'[]',?2,?2)",rusqlite::params![id,timestamp]).unwrap();
    db.write().execute("INSERT INTO collaboration_runs(id,room_id,status,started_at) VALUES(?1,?1,'stopped',?2)",rusqlite::params![id,timestamp]).unwrap();
    db.write().execute("INSERT INTO collaboration_messages(id,room_id,run_id,seq,kind,body,created_at) VALUES('message',?1,?1,1,'text','MCP collaboration decision',?2)",rusqlite::params![id,timestamp]).unwrap();
    let disabled = client.call("summary_config_set", json!({"tool":"none"}));
    assert_eq!(disabled["ok"], true);
    let c = client.call(
        "summary_context",
        json!({"kind":"task","id":id,"mode":"regenerate"}),
    );
    assert_eq!(c["ok"], true, "{c}");
    let cid = c["data"]["context_id"].as_str().unwrap();
    let page = client.call(
        "summary_input",
        json!({"context_id":cid,"input":format!("task-{id}.jsonl")}),
    );
    assert_eq!(page["ok"], true, "{page}");
    assert_eq!(page["data"]["end"], true);
    assert_eq!(
        page["data"]["records"][1]["record"]["content"],
        "MCP collaboration decision"
    );
    let out=client.call("summary_submit",json!({"context_id":cid,"reply":{"status":"completed"},"results":{format!("task-{id}"):{"summary":{"items":[{"title":"MCP goal","description":"Goal","details":[]}]}}}}));
    assert_eq!(out["ok"], true, "{out}");
    let summary = client.call("summary_get", json!({"kind":"task","id":id}));
    assert_eq!(summary["data"]["pending_messages"], 0);
    assert_eq!(summary["data"]["processed_through_seq"], 1);
    assert_eq!(summary["data"]["summary"]["items"][0]["title"], "MCP goal");
}

#[test]
fn project_extraction_over_mcp_reuses_session_submissions_after_disconnect() {
    use noending_lib::domain::{Project, SessionMessageRole};
    use sha2::{Digest, Sha256};
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    let project = Project {
        id: "project-extraction".into(),
        name: "Project extraction".into(),
        git_id: None,
        name_customized: false,
        visibility: "normal".into(),
        created_at: noending_lib::storage::now(),
        updated_at: noending_lib::storage::now(),
    };
    db.upsert_project(&project).unwrap();
    let (session, _) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "project-extraction-native",
        &[support::parsed_message(
            "m1",
            SessionMessageRole::User,
            "Decision",
        )],
    );
    let mail = format!(
        "summary-mail-{:x}-update-{}",
        Sha256::digest(format!("project/{}", project.id)),
        noending_lib::storage::new_id()
    );
    db.write().execute(
        "INSERT INTO mailbox_messages(id,recipient_session_id,body,created_at) VALUES(?1,?2,'请更新项目摘要',?3)",
        rusqlite::params![mail, session.id, project.created_at],
    ).unwrap();
    db.tx(|tx| {
        let path = noending_lib::storage::workspace::insert_workspace_path_conn(
            tx,
            f.root.to_str().unwrap(),
            &project.id,
        )?;
        noending_lib::storage::session_paths::attach_session_workspace_path_conn(
            tx,
            &session.id,
            Some(&path),
        )
    })
    .unwrap();
    drop(db);
    let mut client = f.start();
    let plan = client.ok("summary_context", json!({"kind":"project","id":project.id}));
    let pending = &plan["pending_sessions"][0];
    assert_eq!(pending["session_id"], session.id);
    let page = client.ok(
        "summary_input",
        json!({"context_id":plan["context_id"],"input":pending["input"]}),
    );
    assert_eq!(page["records"][1]["record"]["content"], "Decision");
    let receipt = client.ok("summary_submit", json!({
        "context_id":plan["context_id"], "session_id":session.id,
        "reply":{"status":"completed"},
        "results":{format!("session-{}",session.id):{"summary":{"items":[{"title":"Saved decision","description":"","details":[]}]}}}
    }));
    assert_eq!(receipt["revision"], 1);
    client.finish();

    let _host = support::session_desktop(&f.home, &[&session.id]);
    let mut client = f.start_as(&session.id);
    let prior = client.ok("summary_get", json!({"kind":"project","id":project.id}));
    assert!(prior["summary"].is_null());
    let next = client.ok("summary_context", json!({"kind":"project","id":project.id}));
    assert_eq!(next["pending_sessions"], json!([]));
    let input = client.ok(
        "summary_input",
        json!({"context_id":next["context_id"],"input":format!("project-{}.jsonl",project.id)}),
    );
    assert_eq!(
        input["records"][1]["record"]["current_summary"]["items"][0]["title"],
        "Saved decision"
    );
    let receipt = client.ok("summary_submit", json!({
        "context_id":next["context_id"], "delegation":mail, "from_session":session.id, "reply":{"status":"completed"},
        "results":{format!("project-{}",project.id):{"summary":{"items":[{"title":"Project decision","description":"","details":[]}]}}}
    }));
    assert_eq!(receipt["context_revision"], 1);
    assert_eq!(receipt["remaining_pending"], 0);
    client.finish();
}

#[test]
fn collaboration_room_tools_query_send_and_enforce_coordinator_stop() {
    let f = Fixture::new();
    f.home.ensure_dirs().unwrap();
    let db = Db::open(&f.home.db_path).unwrap();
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
    let mut c = f.start();
    let empty = c.ok("room_resolve", json!({"task":"task1"}));
    assert!(empty["room"].is_null());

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
            None,
            "start-1",
        )
        .unwrap();
    let room = started.room.id.clone();
    let run = started.run.id.clone();

    let view = c.ok("room_show", json!({"room":room}));
    assert_eq!(view["run"]["status"], "starting");
    assert_eq!(view["members"].as_array().unwrap().len(), 2);
    let _host = support::session_desktop(&f.home, &["peer", "coord", "outsider"]);
    let mut peer = f.start_as("peer");
    let inbox = peer.ok("mailbox_list", json!({"session":"peer","state":"unread"}));

    let invitation = inbox["items"][0]["body"].as_str().unwrap();
    assert_eq!(inbox["items"][0]["recipient_session_id"], "peer");
    assert!(invitation.contains(&run));

    let page = c.ok("room_messages", json!({"room":room,"run":run}));
    assert_eq!(page["items"].as_array().unwrap().len(), 1);

    let own = json!({"room":room,"run":run});
    for (tool, args) in [
        ("room_join", own.clone()),
        ("room_wait", own.clone()),
        ("room_leave", own.clone()),
        ("room_stop", own.clone()),
        ("room_ack", json!({"room":room,"run":run,"through_seq":1})),
        (
            "room_send",
            json!({"room":room,"run":run,"message":"unauthorized"}),
        ),
    ] {
        assert_eq!(
            c.call(tool, args)["error"]["code"],
            "session_access_required",
            "{tool}"
        );
    }
    let old = json!({"room":room,"run":run,"from_session":"coord"});
    assert_eq!(
        peer.call("room_stop", old)["error"]["code"],
        "invalid_arguments"
    );

    // Speaking requires a live participation, so the member joins first.
    let joined = peer.ok("room_join", json!({"room":room,"run":run}));
    assert!(
        joined["notice"]
            .as_str()
            .is_some_and(|n| n.contains("wait")),
        "join names the next action: {joined}"
    );

    let sent = peer.ok(
        "room_send",
        json!({"room":room,"run":run,"message":"成员汇报"}),
    );
    assert!(sent["seq"].is_i64());
    assert_eq!(sent["sender_session_id"], "peer");

    let mut outsider = f.start_as("outsider");
    let rejected = outsider.call(
        "room_send",
        json!({"room":room,"run":run,"message":"外人发言"}),
    );
    assert_eq!(rejected["error"]["code"], "operation_rejected");

    let denied = peer.call("room_stop", json!({"room":room,"run":run}));
    assert_eq!(denied["error"]["code"], "operation_rejected");

    let mut coordinator = f.start_as("coord");
    let stop = json!({"room":room,"run":run,"request_id":"coordinator-stop"});
    let view = coordinator.ok("room_stop", stop.clone());
    assert_eq!(view["run"]["status"], "stopped");
    assert_eq!(coordinator.ok("room_stop", stop.clone()), view);
    assert_eq!(
        c.call("room_stop", stop)["error"]["code"],
        "session_access_required"
    );
    assert_eq!(
        peer.call("request_get", json!({"id":"coordinator-stop"}))["error"]["code"],
        "not_found"
    );
    let page = c.ok("room_messages", json!({"room":room}));
    let last = page["items"].as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "stop");
    assert_eq!(last["sender_session_id"], "coord");

    let closed = peer.call(
        "room_send",
        json!({"room":room,"run":run,"message":"停后发言"}),
    );
    assert_eq!(closed["error"]["code"], "run_inactive");
    let view = c.ok("room_resolve", json!({"task":"task1"}));
    assert_eq!(view["run"]["status"], "stopped");
    outsider.finish();
    coordinator.finish();
    peer.finish();
    c.finish();
}

#[test]
fn collaboration_room_wait_ack_leave_flow_across_mcp_requests() {
    let f = Fixture::new();
    f.home.ensure_dirs().unwrap();
    let db = Db::open(&f.home.db_path).unwrap();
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
    let _host = support::session_desktop(&f.home, &["peer"]);
    let mut c = f.start_as("peer");

    // Waiting before joining is rejected instead of silently leaking a lease.
    let premature = c.call(
        "room_wait",
        json!({"room":room,"run":run,"timeout_seconds":1}),
    );
    assert_eq!(premature["error"]["code"], "join_required");

    let joined = c.ok("room_join", json!({"room":room,"run":run}));
    assert!(joined["connection_id"].as_str().is_some());
    assert!(
        joined["notice"]
            .as_str()
            .is_some_and(|n| n.contains("room wait")),
        "a join answer names the next action: {joined}"
    );

    // The start notice is the first batch; the wait returns immediately.
    let waited = c.ok("room_wait", json!({"room":room,"run":run}));
    assert_eq!(waited["status"], "messages");
    assert_eq!(waited["items"].as_array().unwrap().len(), 1);
    assert_eq!(waited["items"][0]["kind"], "start");
    assert!(
        waited["notice"].as_str().is_some_and(|n| n.contains("ack")),
        "a delivered batch tells the member to read then acknowledge: {waited}"
    );

    // Acknowledge, then an empty mailbox honours the server bound.
    c.ok(
        "room_ack",
        json!({"room":room,"run":run,"through_seq":waited["items"][0]["seq"]}),
    );
    let waited = c.ok(
        "room_wait",
        json!({"room":room,"run":run,"timeout_seconds":1}),
    );
    assert_eq!(waited["status"], "timeout");
    assert!(
        waited["notice"]
            .as_str()
            .is_some_and(|n| n.contains("协作未结束")),
        "a timeout must not read as the end of the collaboration: {waited}"
    );

    // A message written by the coordinator arrives in the next wait.
    db.collaboration_join(
        &room,
        &run,
        "coord",
        "cli",
        "cli-coord",
        &noending_lib::storage::now(),
    )
    .unwrap();
    db.collaboration_send(&room, &run, Some("coord"), "来自负责人", "m1")
        .unwrap();
    let waited = c.ok(
        "room_wait",
        json!({"room":room,"run":run,"timeout_seconds":10}),
    );
    assert_eq!(waited["status"], "messages");
    assert_eq!(waited["items"][0]["body"], "来自负责人");

    // The view shows the processing phase after a delivered batch.
    let view = c.ok("room_resolve", json!({"task":"task1"}));
    let member = view["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["session_id"] == "peer")
        .unwrap();
    assert_eq!(member["phase"], "processing");
    assert_eq!(member["connection_state"], "connected");

    // No wait request is active: the MCP participation still renews during
    // model work, and the heartbeat must leave its processing phase intact.
    let first_heartbeat = member["last_heartbeat_at"].clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let current = c.ok("room_resolve", json!({"task":"task1"}));
        let peer = current["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["session_id"] == "peer")
            .unwrap();
        if peer["last_heartbeat_at"] != first_heartbeat {
            assert_eq!(peer["phase"], "processing");
            assert_eq!(peer["connection_state"], "connected");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "MCP participation never renewed after join: {current}"
        );
    }

    // Repeating join on this connection reuses its resource. After this MCP
    // process closes, a replacement connection must establish its own lease
    // even though the previous heartbeat is still fresh.
    let repeated = c.ok("room_join", json!({"room":room,"run":run}));
    assert_eq!(repeated["connection_id"], joined["connection_id"]);
    c.finish();
    let mut c = f.start_as("peer");
    let reconnected = c.ok("room_join", json!({"room":room,"run":run}));
    assert_ne!(
        reconnected["connection_id"], joined["connection_id"],
        "a new MCP connection cannot reuse a resource owned by the closed connection"
    );

    // A lower ack reports the position that actually took effect.
    let read_seq = waited["items"][0]["seq"].as_i64().unwrap();
    let acked = c.ok(
        "room_ack",
        json!({"room":room,"run":run,"through_seq":read_seq}),
    );
    assert_eq!(acked["through_seq"], read_seq);
    let lower = c.ok("room_ack", json!({"room":room,"run":run,"through_seq":0}));
    assert_eq!(lower["through_seq"], read_seq);

    let accepted_args = json!({"room":room,"run":run,
        "message":"已查阅负责人消息","request_id":"mcp-accepted-before-leave"});
    let accepted = c.ok("room_send", accepted_args.clone());

    // Leaving ends a pending wait and rejects new sends, but an accepted
    // request can still recover its original receipt.

    let pending_wait = c.begin(
        "tools/call",
        json!({"name":"room_wait","arguments":
        {"room":room,"run":run,"timeout_seconds":2}}),
    );
    let listening_deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let view = c.ok("room_resolve", json!({"task":"task1"}));
        let peer = view["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["session_id"] == "peer")
            .unwrap();
        if peer["phase"] == "listening" {
            break;
        }
        assert!(
            Instant::now() < listening_deadline,
            "wait did not enter listening"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // A later wait needs a fresh join as well.
    c.ok("room_leave", json!({"room":room,"run":run}));
    let ended = c.response(pending_wait);
    assert_eq!(
        ended["result"]["structuredContent"]["error"]["code"], "join_required",
        "{ended}"
    );
    let view = c.ok("room_resolve", json!({"task":"task1"}));
    let member = view["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["session_id"] == "peer")
        .unwrap();
    assert_eq!(member["connection_state"], "left");
    let premature = c.call(
        "room_wait",
        json!({"room":room,"run":run,"timeout_seconds":1}),
    );
    assert_eq!(premature["error"]["code"], "join_required");
    let rejected = c.call(
        "room_send",
        json!({"room":room,"run":run,"message":"退场后新发言"}),
    );
    assert_eq!(rejected["error"]["code"], "operation_rejected");
    let replayed = c.ok("room_send", accepted_args);
    assert_eq!(replayed["id"], accepted["id"]);
    c.finish();
}

#[test]
fn object_count_uses_the_list_filters_without_a_page_limit() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    db.write().execute_batch(
        "INSERT INTO projects(id,name,created_at,updated_at) VALUES ('work','Work','now','now');
         WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<55)
         INSERT INTO workstreams(id,title,visibility,created_at,updated_at)
         SELECT 'task-' || n,'Delivery',CASE WHEN n>52 THEN 'archived' ELSE 'normal' END,'now','now' FROM seq;
         INSERT INTO workstream_projects(workstream_id,project_id) SELECT id,'work' FROM workstreams WHERE id<>'task-1';",
    ).unwrap();
    let mut client = f.start();
    let filter = json!({"kind":"task","project":"work","title":"delivery"});
    let page = client.ok("object_list", filter.clone());
    assert_eq!(page["items"].as_array().unwrap().len(), 20);
    assert_eq!(page["end"], false);
    assert_eq!(
        client.ok("object_count", filter),
        json!({"kind":"task","scope":"unarchived","count":51})
    );
    assert_eq!(
        client.ok(
            "object_count",
            json!({"kind":"task","project":"work","scope":"all"})
        )["count"],
        54
    );
    assert_eq!(
        client.ok(
            "object_count",
            json!({"kind":"task","project":"work","scope":"archived"})
        )["count"],
        3
    );
    assert_eq!(
        client.call("object_count", json!({"kind":"task","limit":1}))["error"]["code"],
        "invalid_arguments"
    );
    client.finish();
}

#[test]
fn agent_creation_shares_cli_and_mcp_receipts_and_keeps_private_content_local() {
    let f = Fixture::new();
    let mut client = f.start();
    let introduction = "字".repeat(200);
    let profile = json!({"name":"档案设计师", "soul_md":"私有性格", "intro":introduction});
    let mut args = profile.clone();
    args["request_id"] = json!("create-designer");
    let created = client.ok("agent_create", args);
    let id = created["id"].as_str().unwrap();
    assert_eq!(created, json!({"id":id,"name":"档案设计师"}));
    let root = f.home.root.join("agents").join(id);
    assert_eq!(
        std::fs::read_to_string(root.join("SOUL.md")).unwrap(),
        "私有性格"
    );
    assert!(!root.join("ROLE.toml").exists());

    let cli = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_ne"))
            .args(["--home", f.home.root.to_str().unwrap(), "agent"])
            .args(args)
            .output()
            .unwrap();
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["ok"], output.status.success(), "{value}");
        value
    };
    let file = f.root.join("档案.json");
    let path = file.to_str().unwrap();
    std::fs::write(&file, profile.to_string()).unwrap();
    assert_eq!(
        cli(&["create", "--file", path, "--request-id", "create-designer"])["data"],
        json!({"id":id,"name":"档案设计师","request_id":"create-designer"})
    );
    assert_eq!(
        cli(&[
            "create",
            "--name",
            "另一个",
            "--request-id",
            "create-designer"
        ])["error"]["code"],
        "request_conflict"
    );
    let old = json!({"name":"无效","role":{"name":"有效职位"}});
    std::fs::write(&file, old.to_string()).unwrap();
    assert_eq!(cli(&["create", "--file", path])["ok"], false);
    assert_eq!(client.call("agent_create", old)["ok"], false);
    let too_long = json!({"name":"超长介绍", "intro":"字".repeat(201)});
    std::fs::write(&file, too_long.to_string()).unwrap();
    for error in [
        cli(&["create", "--file", path]),
        client.call("agent_create", too_long),
    ] {
        assert_eq!(error["ok"], false);
        assert_eq!(error["error"]["message"], "自我展示不能超过 200 字");
    }
    assert_eq!(client.ok("agent_list", json!({})), json!([created]));
    assert_eq!(
        cli(&["create", "--name", "新同事"])["data"]["name"],
        "新同事"
    );

    assert_eq!(cli(&["role", "add", id, "--file", path])["ok"], false);
    assert_eq!(
        client.ok("agent_get", json!({"id":id})),
        json!({"id":id,"name":"档案设计师","intro":introduction})
    );
    let external_edit = "字".repeat(201);
    std::fs::write(root.join("INTRO.md"), &external_edit).unwrap();
    assert_eq!(
        client.ok("agent_get", json!({"id":id}))["intro"],
        format!("{}…", "字".repeat(199))
    );
    assert_eq!(
        std::fs::read_to_string(root.join("INTRO.md")).unwrap(),
        external_edit
    );
}

#[test]
fn agent_directory_finds_active_recipients_without_session_credentials() {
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
    let mut client = f.start();
    assert_eq!(
        client.ok("object_count", json!({"kind":"project"})),
        json!({"kind":"project","scope":"unarchived","count":4,"agent_count":3})
    );
    assert_eq!(
        client.ok("object_count", json!({"kind":"project","scope":"archived"})),
        json!({"kind":"project","scope":"archived","count":1,"agent_count":1})
    );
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
    assert_eq!(
        client.ok("agent_get", json!({"id":matches[0]["id"]})),
        json!({"id":first,"name":duplicate_name,"intro":""})
    );
    client.finish();

    let output = Command::new(env!("CARGO_BIN_EXE_ne"))
        .args([
            "--home",
            f.home.root.to_str().unwrap(),
            "agent",
            "list",
            "--name",
            "交付",
        ])
        .env_remove("NOENDING_TERMINAL_ID")
        .env_remove("NOENDING_SESSION_ACCESS")
        .output()
        .unwrap();
    let listing: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{listing}");
    assert_eq!(listing["data"], matches);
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
    assert_eq!(
        names,
        [
            "agent_self",
            "mailbox_list",
            "mailbox_mark",
            "mailbox_read",
            "mailbox_send",
            "request_get",
            "session_identity",
            "team_show",
            "team_delegations",
            "team_appoint"
        ]
        .into_iter()
        .collect()
    );
    for (tool, arguments) in [
        ("session_identity", json!({})),
        ("mailbox_list", json!({"session":session})),
        ("team_show", json!({})),
        ("team_delegations", json!({})),
        (
            "team_appoint",
            json!({"position_id":"position","members":[]}),
        ),
        (
            "mailbox_send",
            json!({"session":session,"message":"untrusted"}),
        ),
    ] {
        assert_eq!(
            client.call_with_meta(
                tool,
                arguments,
                Some(json!({"threadId":"untrusted-thread"}))
            )["error"]["code"],
            "session_access_required"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn desktop_hosts_verify_separate_launch_credentials_and_resolve_identity_in_their_own_namespace() {
    use noending_lib::session_control::DesktopHost;
    use std::sync::Arc;

    let f = Fixture::new();
    let db = Arc::new(Db::open(&f.home.db_path).unwrap());
    let native_id = "same-native-id";
    let session = |tool| {
        db.upsert_logical_session_unchecked(tool, native_id, None, None, None, None, None, None)
            .unwrap()
            .0
    };
    let codex_session = session(AgentTool::Codex);
    let dsh_session = session(AgentTool::Dsh);
    let chief = delegate_chief(&db, &f.home, &dsh_session);
    let host = DesktopHost::start_with_external_sessions(&f.home, db, |_, _| unreachable!(), || {})
        .unwrap();
    for agent in [AgentTool::Codex, AgentTool::Dsh] {
        let status = host.desktop_launch_status(agent).unwrap();
        assert!(status.enabled);
        assert!(!status.connected);
    }
    let codex_key = host.issue_codex_launch_key().unwrap().unwrap();
    let dsh_key = host
        .issue_desktop_launch_key(AgentTool::Dsh)
        .unwrap()
        .unwrap();

    let connector = |tool: AgentTool, key: &str| {
        let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
        command
            .env("NOENDING_EXTERNAL_HOST", tool.as_str())
            .env_remove("NOENDING_DSH_LAUNCH_KEY")
            .env(
                match tool {
                    AgentTool::Codex => "NOENDING_CODEX_LAUNCH_KEY",
                    AgentTool::Dsh => "NOENDING_DSH_LAUNCH_KEY",
                    _ => unreachable!(),
                },
                key,
            );
        Client::start_with_guidance(command, &["NoEnding"])
    };
    let identity = |client: &mut Client, key: &str| {
        let mut meta = serde_json::Map::new();
        meta.insert(key.into(), json!(native_id));
        client.call_with_meta("session_identity", json!({}), Some(Value::Object(meta)))
    };
    let mut cross_codex = connector(AgentTool::Codex, &dsh_key);
    let mut cross_dsh = connector(AgentTool::Dsh, &codex_key);
    assert_eq!(
        identity(&mut cross_codex, "threadId")["error"]["code"],
        "session_access_required"
    );
    assert_eq!(
        identity(&mut cross_dsh, "sessionId")["error"]["code"],
        "session_access_required"
    );

    let mut codex = connector(AgentTool::Codex, &codex_key);
    let mut dsh = connector(AgentTool::Dsh, &dsh_key);
    assert_eq!(
        dsh.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    assert_eq!(
        identity(&mut dsh, "threadId")["error"]["code"],
        "session_context_missing"
    );
    assert_eq!(
        identity(&mut dsh, "sessionId")["data"]["session_id"],
        dsh_session
    );
    assert_eq!(
        identity(&mut codex, "threadId")["data"]["session_id"],
        codex_session
    );
    let dsh_call = |client: &mut Client, tool, args| {
        client.call_with_meta(tool, args, Some(json!({"sessionId":native_id})))
    };
    assert_eq!(
        dsh_call(&mut dsh, "team_delegations", json!({}))["data"]["positions"][0]["id"],
        chief
    );
    let appointment = json!({"position_id":chief,"members":[],"request_id":"external-appointment"});
    let denied = codex.call_with_meta(
        "team_appoint",
        appointment.clone(),
        Some(json!({"threadId":native_id})),
    );
    assert_eq!(denied["error"]["code"], "operation_rejected", "{denied}");
    let appointed = dsh_call(&mut dsh, "team_appoint", appointment.clone());
    assert_eq!(appointed["ok"], true, "{appointed}");
    assert_eq!(dsh_call(&mut dsh, "team_appoint", appointment), appointed);
    assert_eq!(
        dsh_call(&mut dsh, "team_delegations", json!({}))["data"]["positions"],
        json!([])
    );
    let inbound = codex.call_with_meta(
        "mailbox_send",
        json!({"session":dsh_session,"message":"From Codex"}),
        Some(json!({"threadId":native_id})),
    );
    assert_eq!(inbound["ok"], true, "{inbound}");
    assert_eq!(
        dsh_call(&mut dsh, "mailbox_list", json!({"session":dsh_session}))["data"]["unread"],
        1
    );
    assert_eq!(
        dsh_call(&mut dsh, "mailbox_list", json!({"session":codex_session}))["error"]["code"],
        "identity_mismatch"
    );
    let message_id = &inbound["data"]["message_id"];
    let letter = dsh_call(
        &mut dsh,
        "mailbox_read",
        json!({"session":dsh_session,"message_id":message_id}),
    );
    assert_eq!(letter["data"]["body"], "From Codex");
    assert_eq!(
        dsh_call(
            &mut dsh,
            "mailbox_mark",
            json!({"session":dsh_session,"message_id":message_id,"revision":letter["data"]["revision"],"state":"read"}),
        )["ok"],
        true
    );
    let reply = dsh_call(
        &mut dsh,
        "mailbox_send",
        json!({"session":codex_session,"message":"From DeepSeek Harness","request_id":"dsh-reply"}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let received = codex.call_with_meta(
        "mailbox_read",
        json!({"session":codex_session,"message_id":reply["data"]["message_id"]}),
        Some(json!({"threadId":native_id})),
    );
    assert_eq!(received["data"]["sender_session_id"], dsh_session);
    assert_eq!(received["data"]["body"], "From DeepSeek Harness");
    dsh.finish();
    assert!(
        host.desktop_launch_status(AgentTool::Dsh)
            .unwrap()
            .connected
    );
    let mut dsh = connector(AgentTool::Dsh, &dsh_key);

    host.set_desktop_launch_enabled(AgentTool::Dsh, false)
        .unwrap();
    assert!(!host.desktop_launch_status(AgentTool::Dsh).unwrap().enabled);
    assert!(host
        .issue_desktop_launch_key(AgentTool::Dsh)
        .unwrap()
        .is_none());
    assert_eq!(
        identity(&mut dsh, "sessionId")["error"]["code"],
        "session_access_required"
    );
    assert_eq!(
        identity(&mut codex, "threadId")["data"]["session_id"],
        codex_session
    );
}

#[cfg(target_os = "macos")]
#[test]
fn trusted_codex_backend_verifies_each_threads_mailbox_access_across_connectors() {
    use noending_lib::session_control::DesktopHost;
    use std::sync::Arc;

    let f = Fixture::new();
    let db = Arc::new(Db::open(&f.home.db_path).unwrap());
    let session = |native| {
        db.upsert_logical_session_unchecked(
            AgentTool::Codex,
            native,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .0
    };
    let owner = session("native-one");
    let other = session("native-two");
    let (wake_tx, wake_rx) = mpsc::channel();
    let start_host = || {
        let notify = wake_tx.clone();
        let db_at_notification = db.clone();
        let recipient = other.clone();
        DesktopHost::start_with_external_sessions(
            &f.home,
            db.clone(),
            |_, _| unreachable!(),
            move || {
                notify
                    .send(db_at_notification.mailbox_unread(&recipient).unwrap())
                    .unwrap();
            },
        )
        .unwrap()
    };
    let host = start_host();
    let connector = |key: Option<&str>, another_backend: bool| {
        let exe = env!("CARGO_BIN_EXE_ne");
        let mut command = if another_backend {
            let mut shell = Command::new("/bin/sh");
            shell
                .args([
                    "-c",
                    "exec 3<&0; \"$@\" <&3 3<&- & wait \"$!\"",
                    "fixture",
                    exe,
                ])
                .arg("--home")
                .arg(&f.home.root)
                .args(["mcp", "serve"])
                .env_remove("NOENDING_TERMINAL_ID")
                .env_remove("NOENDING_SESSION_ACCESS");
            shell
        } else {
            f.command(exe)
        };
        command
            .env("NOENDING_EXTERNAL_HOST", "codex")
            .env_remove("NOENDING_CODEX_LAUNCH_KEY");
        if let Some(key) = key {
            command.env("NOENDING_CODEX_LAUNCH_KEY", key);
        }
        Client::start(command)
    };
    let send = |client: &mut Client, thread: &str, recipient: &str, message: &str| {
        client.call_with_meta(
            "mailbox_send",
            json!({"session":recipient,"message":message}),
            Some(json!({"threadId":thread})),
        )
    };
    host.set_codex_launch_enabled(false).unwrap();
    let mut existing = connector(None, false);
    assert!(!host.codex_launch_status().unwrap().enabled);
    host.set_codex_launch_enabled(true).unwrap();
    let key = host.issue_codex_launch_key().unwrap().unwrap();
    assert_eq!(
        send(&mut existing, "native-one", &other, "untrusted reused host")["error"]["code"],
        "session_access_required"
    );
    // Catalog discovery may use a short-lived connector, which should leave
    // the launch credential available for the first actual tool call.
    let mut discovery = connector(Some(&key), false);
    let catalog = discovery.request("tools/list", json!({}));
    assert!(catalog["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "mailbox_send"));
    assert!(!host.codex_launch_status().unwrap().connected);
    discovery.finish();
    let mut trusted = connector(Some(&key), false);
    let call = |client: &mut Client, thread: &str, tool, args| {
        client.call_with_meta(tool, args, Some(json!({"threadId":thread})))
    };
    assert_eq!(
        call(&mut trusted, "native-one", "session_identity", json!({}))["data"]["session_id"],
        owner
    );
    assert!(host.codex_launch_status().unwrap().connected);
    let first_request =
        json!({"session":other,"message":"first trusted letter","request_id":"trusted-wake"});
    let first = trusted.call_with_meta(
        "mailbox_send",
        first_request.clone(),
        Some(json!({"threadId":"native-one"})),
    );
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(wake_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
    assert_eq!(
        trusted.call_with_meta(
            "mailbox_send",
            first_request,
            Some(json!({"threadId":"native-one"})),
        ),
        first
    );
    assert!(wake_rx.try_recv().is_err());
    assert!(host.codex_launch_status().unwrap().connected);

    let message_id = first["data"]["message_id"].as_str().unwrap();
    let read = json!({"session":other,"message_id":message_id});
    let letter = call(&mut trusted, "native-two", "mailbox_read", read.clone());
    assert_eq!(letter["data"]["body"], "first trusted letter");
    assert!(letter["data"]["read_at"].is_null());
    let mark = json!({"session":other,"message_id":message_id,"revision":letter["data"]["revision"],"state":"read"});
    for (tool, args) in [
        ("mailbox_list", json!({"session":other})),
        ("mailbox_read", read),
        ("mailbox_mark", mark.clone()),
    ] {
        assert_eq!(
            call(&mut trusted, "native-one", tool, args)["error"]["code"],
            "identity_mismatch"
        );
    }
    assert_eq!(
        call(
            &mut trusted,
            "native-two",
            "mailbox_list",
            json!({"session":other})
        )["data"]["unread"],
        1
    );
    let marked = call(&mut trusted, "native-two", "mailbox_mark", mark);
    assert_eq!(marked["ok"], true, "{marked}");
    assert_eq!(db.mailbox_unread(&other).unwrap(), 0);
    assert_eq!(
        call(
            &mut trusted,
            "native-one",
            "request_get",
            json!({"id":"trusted-wake"})
        )["data"]["response"]["data"]["message_id"],
        message_id
    );
    assert_eq!(
        call(
            &mut trusted,
            "native-two",
            "request_get",
            json!({"id":"trusted-wake"})
        )["error"]["code"],
        "not_found"
    );
    noending_lib::lifecycle::archive_session(&db, &other).unwrap();
    assert_eq!(
        call(
            &mut trusted,
            "native-two",
            "mailbox_list",
            json!({"session":other})
        )["error"]["code"],
        "permission_denied"
    );
    noending_lib::lifecycle::restore_session(&db, &other).unwrap();
    assert_eq!(
        call(&mut trusted, "native-two", "session_identity", json!({}))["data"]["session_id"],
        other
    );

    let mut unrelated = connector(Some(&key), true);
    assert_eq!(
        send(
            &mut unrelated,
            "native-one",
            &other,
            "different backend cannot use the bound launch key"
        )["error"]["code"],
        "session_access_required"
    );
    unrelated.finish();
    assert_eq!(
        send(
            &mut trusted,
            "unregistered-native",
            &other,
            "unknown origin"
        )["error"]["code"],
        "not_found"
    );
    assert_eq!(
        trusted.call(
            "mailbox_send",
            json!({"session":other,"message":"missing origin"})
        )["error"]["code"],
        "session_context_missing"
    );

    let mut sibling = connector(Some(&key), false);
    let second = send(&mut sibling, "native-two", &owner, "concurrent connector");
    assert_eq!(second["ok"], true, "{second}");
    drop(host);
    let host = start_host();
    assert!(host.codex_launch_status().unwrap().connected);
    let recovered = send(
        &mut trusted,
        "native-two",
        &owner,
        "reused authenticated host",
    );
    assert_eq!(recovered["ok"], true, "{recovered}");
    trusted.finish();
    sibling.finish();
    assert!(!host.codex_launch_status().unwrap().connected);
    let mut replacement = connector(Some(&key), false);
    assert_eq!(
        call(
            &mut replacement,
            "native-two",
            "mailbox_list",
            json!({"session":other,"state":"all"})
        )["data"]["total"],
        1
    );
    let third = send(
        &mut replacement,
        "native-two",
        &owner,
        "replacement connector",
    );
    assert_eq!(third["ok"], true, "{third}");
    for (source, recipient, message) in [
        (&owner, &other, first),
        (&other, &owner, second),
        (&other, &owner, recovered),
        (&other, &owner, third),
    ] {
        let saved = db
            .mailbox_read(recipient, message["data"]["message_id"].as_str().unwrap())
            .unwrap();
        assert_eq!(saved.sender_session_id.as_deref(), Some(source.as_str()));
    }

    let retired_key = host.issue_codex_launch_key().unwrap().unwrap();
    let mut short_lived_backend = connector(Some(&retired_key), true);
    let sent = send(
        &mut short_lived_backend,
        "native-two",
        &owner,
        "separately authorized backend",
    );
    assert_eq!(sent["ok"], true, "{sent}");
    short_lived_backend.finish();
    let mut reused_retired_key = connector(Some(&retired_key), false);
    assert_eq!(
        send(
            &mut reused_retired_key,
            "native-two",
            &owner,
            "retired backend cannot be replaced with a different one",
        )["error"]["code"],
        "session_access_required"
    );
    host.set_codex_launch_enabled(false).unwrap();
    assert_eq!(
        send(&mut replacement, "native-one", &other, "revoked launch")["error"]["code"],
        "session_access_required"
    );
    assert!(!host.codex_launch_status().unwrap().connected);
    assert_eq!(db.mailbox_list(&other, "all", None, 10).unwrap().total, 1);
}

#[test]
fn agent_self_returns_only_public_identity_and_receipts_follow_the_bound_session() {
    use noending_lib::{
        agent,
        cli::CliError,
        session_control::{ControlCommand, DesktopHost},
        skills::Roots,
        workspace::wiring::WorkspaceLayer,
    };
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    let native_home = f.root.join("native");
    std::fs::create_dir(&native_home).unwrap();
    let roots = Roots {
        codex: native_home.join(".codex"),
        claude: native_home.join(".claude"),
        pi: native_home.join(".pi/agent"),
        dsh: native_home.join(".dsh"),
        home: native_home,
    };
    let create = |name: &str| {
        let project = agent::create_profile_with_roots(
            &db,
            &f.home,
            &WorkspaceLayer::new(&f.home),
            agent::AgentCreate {
                name: name.into(),
                soul_md: None,
                template: None,
            },
            &roots,
        )
        .unwrap();
        let path = db
            .list_workspace_paths_for_project(&project.id)
            .unwrap()
            .remove(0);
        let id = std::path::Path::new(&path.canonical_path)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        (project.id, path, id)
    };
    let (project_id, archive, recipient) = create("交付协调员");
    let (_, sender_archive, sender_agent) = create("发布顾问");
    let team =
        serde_json::to_value(agent::list_teams(&db, &f.home).unwrap()).unwrap()["teams"][0].clone();
    let version = |team: &Value| noending_lib::agent::RoleVersion {
        id: team["id"].as_str().unwrap().into(),
        revision: team["revision"].as_str().unwrap().into(),
    };
    let team = noending_lib::agent::change_team(
        &db,
        &f.home,
        version(&team),
        noending_lib::agent::TeamEdit::CreatePosition {
            kind: noending_lib::agent::TeamPositionKind::Specialist,
            input: noending_lib::agent::RoleContent {
                name: "核对交付".into(),
                description: String::new(),
                prompt: "检查测试记录。".into(),
            },
            template: None,
        },
    )
    .unwrap();
    let team = serde_json::to_value(team).unwrap();
    noending_lib::agent::change_team(
        &db,
        &f.home,
        version(&team),
        noending_lib::agent::TeamEdit::SetMembers {
            position_id: serde_json::from_value(
                team["positions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|role| role["name"] == "核对交付")
                    .unwrap()["id"]
                    .clone(),
            )
            .unwrap(),
            members: vec![recipient.parse().unwrap()],
        },
    )
    .unwrap();
    std::fs::write(
        std::path::Path::new(&archive.canonical_path).join("INTRO.md"),
        "我可以核对交付。",
    )
    .unwrap();
    std::fs::write(
        std::path::Path::new(&archive.canonical_path).join("USER.md"),
        "私有印象",
    )
    .unwrap();
    let session = |path: &noending_lib::domain::WorkspacePath, native: &str| {
        db.upsert_logical_session_unchecked(
            AgentTool::Codex,
            native,
            None,
            Some(&path.canonical_path),
            Some(&path.id),
            None,
            None,
            None,
        )
        .unwrap()
        .0
    };
    let manager = session(&archive, "manager-inbox");
    let peer = session(&archive, "peer-inbox");
    let sender = session(&sender_archive, "sender-inbox");

    let switched = Arc::new(AtomicBool::new(false));
    let switch = switched.clone();
    let startup_bound = Arc::new(AtomicBool::new(false));
    let startup = startup_bound.clone();
    let receiver_agent_id = recipient.clone();
    let sender_agent_id = sender_agent.clone();
    let (manager_bound, peer_bound, sender_bound) = (manager.clone(), peer.clone(), sender.clone());
    let _host = DesktopHost::start(&f.home, move |command, terminal| {
        let (access, profile) = match command {
            ControlCommand::VerifyAgentSession { access } => (access, false),
            ControlCommand::VerifyAgentProfile { access } => (access, true),
            _ => unreachable!(),
        };
        let (session_id, revision, agent_id) = match (terminal.as_deref(), access.as_str()) {
            (Some("manager"), "manager-test-access") if switch.load(Ordering::Acquire) => {
                (Some(&peer_bound), 1, &receiver_agent_id)
            }
            (Some("manager"), "manager-test-access") => {
                (Some(&manager_bound), 0, &receiver_agent_id)
            }
            (Some("peer"), "peer-test-access") => (Some(&peer_bound), 0, &receiver_agent_id),
            (Some("sender"), "sender-test-access") => (Some(&sender_bound), 0, &sender_agent_id),
            (Some("startup"), "startup-test-access") if startup.load(Ordering::Acquire) => {
                (Some(&manager_bound), 1, &receiver_agent_id)
            }
            (Some("startup"), "startup-test-access") if profile => (None, 0, &receiver_agent_id),
            (Some("startup"), "startup-test-access") => {
                return Err(CliError {
                    code: "sender_unbound".into(),
                    message: "fixture not yet bound".into(),
                    details: None,
                });
            }
            _ => {
                return Err(CliError {
                    code: "session_access_denied".into(),
                    message: "fixture credential refused".into(),
                    details: None,
                })
            }
        };
        Ok(json!({"session_id":session_id,"identity_revision":revision,"agent_id":agent_id}))
    })
    .unwrap();
    let bound = |terminal: &str, credential: &str| {
        let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
        command
            .env("NOENDING_TERMINAL_ID", terminal)
            .env("NOENDING_SESSION_ACCESS", credential);
        Client::start(command)
    };
    let mut public = f.start();
    assert_eq!(
        public.ok("agent_get", json!({"id":recipient})),
        json!({"id":recipient,"name":"交付协调员","intro":"我可以核对交付。"})
    );
    assert_eq!(
        public.call("agent_self", json!({}))["error"]["code"],
        "session_access_required"
    );
    assert_eq!(
        public.call("mailbox_list", json!({"session":manager}))["error"]["code"],
        "session_access_required"
    );
    assert_eq!(
        public.call(
            "mailbox_send",
            json!({"session":manager,"message":"未授权投递"})
        )["error"]["code"],
        "session_access_required"
    );
    assert_eq!(
        public.call("project_rename", json!({"id":project_id,"name":"不应改名"}))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        public.call(
            "object_archive",
            json!({"kind":"project","id":project_id,"archived":true})
        )["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        public.call(
            "session_start",
            json!({"tool":"codex","cwd":archive.canonical_path})
        )["error"]["code"],
        "permission_denied"
    );
    let mut wrong = bound("manager", "not-the-access");
    assert_eq!(
        wrong.call("agent_self", json!({}))["error"]["code"],
        "session_access_denied"
    );
    wrong.finish();

    let output = Command::new(env!("CARGO_BIN_EXE_ne"))
        .args(["--home", f.home.root.to_str().unwrap(), "agent", "self"])
        .env("NOENDING_TERMINAL_ID", "startup")
        .env("NOENDING_SESSION_ACCESS", "startup-test-access")
        .output()
        .unwrap();
    let initial: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{initial}");
    let identity = json!({"id":recipient,"name":"交付协调员"});
    assert_eq!(initial["data"], identity);

    let mut startup_client = bound("startup", "startup-test-access");
    assert_eq!(startup_client.ok("agent_self", json!({})), identity);
    assert_eq!(
        startup_client.call("mailbox_list", json!({"session":manager}))["error"]["code"],
        "sender_unbound"
    );
    startup_bound.store(true, Ordering::Release);
    assert_eq!(startup_client.ok("agent_self", json!({})), identity);
    assert!(startup_client.ok("mailbox_list", json!({"session":manager}))["items"].is_array());
    startup_client.finish();

    let output = Command::new(env!("CARGO_BIN_EXE_ne"))
        .args([
            "--home",
            f.home.root.to_str().unwrap(),
            "mailbox",
            "send",
            "--session",
            &manager,
            "--message",
            "交付已就绪",
            "--request-id",
            "delivery",
        ])
        .env("NOENDING_TERMINAL_ID", "sender")
        .env("NOENDING_SESSION_ACCESS", "sender-test-access")
        .output()
        .unwrap();
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{receipt}");
    let letter = receipt["data"]["message_id"].as_str().unwrap();
    assert_eq!(receipt["data"]["session"], manager);

    let mut sender_client = bound("sender", "sender-test-access");
    assert_eq!(
        sender_client.ok("agent_self", json!({})),
        json!({"id":sender_agent,"name":"发布顾问"})
    );
    assert_eq!(
        sender_client.call("mailbox_list", json!({"session":manager}))["error"]["code"],
        "identity_mismatch"
    );
    let replay = sender_client.ok(
        "mailbox_send",
        json!({"session":manager,"message":"交付已就绪","request_id":"delivery"}),
    );
    assert_eq!(replay["message_id"], letter);
    let shown = sender_client.ok("request_get", json!({"id":"delivery"}));
    assert_eq!(shown["response"]["data"]["message_id"], letter);

    let mut manager_client = bound("manager", "manager-test-access");
    assert_eq!(manager_client.ok("agent_self", json!({})), identity);
    assert_eq!(
        manager_client.call("request_get", json!({"id":"delivery"}))["error"]["code"],
        "not_found"
    );
    let page = manager_client.ok("mailbox_list", json!({"session":manager,"state":"unread"}));
    assert_eq!(page["unread"], 1);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let envelope = manager_client.ok(
        "mailbox_read",
        json!({"session":manager,"message_id":letter}),
    );
    assert_eq!(envelope["sender_session_id"], sender);
    assert!(envelope["read_at"].is_null());
    assert_eq!(envelope["sender_authority"]["agent_id"], sender_agent);
    assert_eq!(envelope["sender_authority"]["current_positions"], json!([]));

    // Read the same persisted letter after an appointment changes.
    let team =
        serde_json::to_value(agent::list_teams(&db, &f.home).unwrap()).unwrap()["teams"][0].clone();
    let position = team["positions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|position| position["name"] == "核对交付")
        .unwrap();
    agent::change_team(
        &db,
        &f.home,
        version(&team),
        agent::TeamEdit::SetMembers {
            position_id: serde_json::from_value(position["id"].clone()).unwrap(),
            members: vec![sender_agent.parse().unwrap()],
        },
    )
    .unwrap();
    let current = manager_client.ok(
        "mailbox_read",
        json!({"session":manager,"message_id":letter}),
    );
    let seats = current["sender_authority"]["current_positions"]
        .as_array()
        .unwrap();
    assert_eq!(seats.len(), 1);
    assert_eq!(seats[0]["position_id"], position["id"]);
    assert_eq!(seats[0]["kind"], "specialist");
    assert_eq!(seats[0]["prompt"], "检查测试记录。");
    assert_eq!(current["revision"], envelope["revision"]);
    let local = db.mailbox_send(&manager, None, "用户从工作区写信").unwrap();
    let local = manager_client.ok(
        "mailbox_read",
        json!({"session":manager,"message_id":local.id}),
    );
    assert_eq!(local["sender_authority"], json!({"kind":"workspace"}));
    let mut peer_client = bound("peer", "peer-test-access");
    assert_eq!(
        peer_client.call(
            "mailbox_read",
            json!({"session":manager,"message_id":letter})
        )["error"]["code"],
        "identity_mismatch"
    );
    let followup = json!({"title":"复核试用反馈","follow_up":true,"request_id":"review-feedback"});
    let mine = json!({"kind":"task","follow_up":true});
    assert_eq!(
        public.call("task_create", followup.clone())["error"]["code"],
        "session_access_required"
    );
    assert!(manager_client
        .call(
            "task_create",
            json!({"title":"无效项目关联","projects":[project_id]})
        )
        .get("error")
        .is_some());
    let ordinary = public.ok(
        "task_create",
        json!({"title":"发布但不跟进","follow_up":false,"request_id":"ordinary"}),
    );
    assert_eq!(
        public.ok(
            "task_create",
            json!({"title":"发布但不跟进","request_id":"ordinary"})
        ),
        ordinary
    );
    for tool in ["object_list", "object_count"] {
        assert_eq!(
            public.ok(tool, json!({"kind":"task","follow_up":false})),
            public.ok(tool, json!({"kind":"task"}))
        );
    }
    let ordinary_id = &ordinary["task"]["id"];
    assert_eq!(sender_client.ok("object_count", mine.clone())["count"], 0);
    assert_eq!(
        peer_client.ok("task_follow", json!({"id":ordinary_id}))["agent_id"],
        recipient
    );
    manager_client.ok("task_unfollow", json!({"id":ordinary_id}));

    let tracked = manager_client.ok("task_create", followup.clone());
    let task_id = tracked["task"]["id"].as_str().unwrap();
    assert_eq!(peer_client.ok("task_create", followup.clone()), tracked);
    assert_eq!(
        sender_client.call("task_create", followup)["error"]["code"],
        "request_conflict"
    );
    assert_eq!(
        peer_client.ok("object_list", mine.clone())["items"],
        json!([tracked["task"]])
    );
    assert_eq!(sender_client.ok("object_count", mine.clone())["count"], 0);
    let info = peer_client.ok("object_get", json!({"kind":"task","id":task_id}));
    assert_eq!(info["agents"][0]["id"], recipient);
    assert_eq!(info["projects"], json!([]));
    assert_eq!(
        public.call("task_follow", json!({"id":task_id}))["error"]["code"],
        "session_access_required"
    );
    for _ in 0..2 {
        sender_client.ok("task_follow", json!({"id":task_id}));
    }
    assert_eq!(sender_client.ok("object_count", mine.clone())["count"], 1);
    let together = peer_client.ok("object_get", json!({"kind":"task","id":task_id}));
    assert_eq!(together["agents"].as_array().unwrap().len(), 2);
    assert!(together["agents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["id"] == sender_agent));
    sender_client.ok("task_unfollow", json!({"id":task_id}));
    assert_eq!(sender_client.ok("object_count", mine.clone())["count"], 0);

    peer_client.ok("task_projects_set", json!({"id":task_id,"projects":[]}));
    let cli_task = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_ne"))
            .arg("--home")
            .arg(&f.home.root)
            .arg("task")
            .args(args)
            .env("NOENDING_TERMINAL_ID", "peer")
            .env("NOENDING_SESSION_ACCESS", "peer-test-access")
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success(), "{args:?}: {result}");
        result["data"].clone()
    };
    assert_eq!(cli_task(&["count", "--follow-up"])["count"], 1);
    // Existing user schedules can still contain the previous CLI spelling.
    assert_eq!(cli_task(&["count", "--follow-up", "self"])["count"], 1);
    let created = cli_task(&["create", "--follow-up", "--title", "CLI 自建并跟进"]);
    let list = cli_task(&["list", "--title", "CLI 自建并跟进", "--follow-up"]);
    assert_eq!(list["items"], json!([created["task"]]));
    peer_client.ok("task_unfollow", json!({"id":created["task"]["id"]}));
    peer_client.ok(
        "object_archive",
        json!({"kind":"task","id":task_id,"archived":true}),
    );
    assert_eq!(peer_client.ok("object_list", mine)["items"], json!([]));
    assert_eq!(
        peer_client.ok(
            "object_count",
            json!({"kind":"task","follow_up":true,"scope":"archived"})
        )["count"],
        1
    );

    switched.store(true, Ordering::Release);
    assert_eq!(
        manager_client.call("agent_self", json!({}))["error"]["code"],
        "sender_identity_changed"
    );
    peer_client.finish();
    manager_client.finish();
    sender_client.finish();
    public.finish();
}
