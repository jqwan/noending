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
    fn manager(&self) -> noending_lib::session_control::DesktopHost {
        let db = Db::open(&self.home.db_path).unwrap();
        support::workspace_manager(&db, &self.home, "chief");
        support::session_desktop(&self.home, &["chief"])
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
fn restricted_terminal_mcp_routes_tools_and_wait_through_the_host() {
    let program = std::ffi::OsStr::new(env!("CARGO_BIN_EXE_ne"));
    let fixture = Fixture::new();
    let db = Db::open(&fixture.home.db_path).unwrap();
    support::workspace_manager(&db, &fixture.home, "chief");
    db.write()
        .execute_batch(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
        VALUES('reply','codex','reply-native','jsonl','/reply')",
        )
        .unwrap();
    let host = support::session_desktop(&fixture.home, &["chief", "reply"]);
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
    let mut chief = Client::start(command("chief"));
    let mut reply = Client::start(command("reply"));
    let catalog = chief.request("tools/list", json!({}));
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
    let additional = chief.ok("workspace_tools", json!({}));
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
        assert_eq!(chief.ok("team_self", json!({}))["member"], true);
        assert_eq!(chief.ok("mailbox_list", json!({}))["unread"], 0);
        assert_eq!(additional["api_revision"], additional["connector_revision"]);
    }
    assert_eq!(
        chief.call("workspace_read", json!({"name":"team_show"}))["error"]["code"],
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
            chief.call("workspace_write", json!({"name":name}))["error"]["code"],
            "tool_unavailable"
        );
    }
    assert_eq!(
        chief.call(
            "workspace_read",
            json!({"name":"future","direct":[],"threadId":"reply"})
        )["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(chief.ok("service_status", json!({}))["state"], "running");
    for name in ["service_start", "service_stop", "service_restart"] {
        assert_eq!(
            chief.request("tools/call", json!({"name":name,"arguments":{}}))["error"]["code"],
            -32602
        );
    }
    assert_eq!(
        chief.ok("session_identity", json!({}))["session_id"],
        "chief"
    );
    assert_eq!(
        chief.call("mailbox_list", json!({"session":"reply"}))["error"]["code"],
        "identity_mismatch"
    );
    let task = chief.ok(
        "workspace_write",
        json!({"name":"task_create","arguments":{"title":"代理任务"}}),
    );
    let pending = chief.begin(
        "tools/call",
        json!({"name":"mailbox_wait", "arguments":{"session":"chief", "timeout_seconds":10}}),
    );
    assert_eq!(
        chief.ok("task_items", json!({"task":task["task"]["id"]}))["items"],
        json!([])
    );
    let sent = reply.ok(
        "mailbox_send",
        json!({"session":"chief", "message":"已核对任务"}),
    );
    let waited = chief.response(pending);
    let waited = &waited["result"]["structuredContent"]["data"];
    assert_eq!(waited["status"], "messages");
    let message = waited["items"][0]["id"].as_str().unwrap();
    let read = chief.ok(
        "mailbox_read",
        json!({"session":"chief", "message_id":message}),
    );
    assert_eq!(read["sender_session_id"], "reply");
    assert_eq!(read["body"], "已核对任务");
    assert_eq!(sent["message_id"], message);
    let response = chief.ok(
        "workspace_write",
        json!({"name":"mailbox_reply",
        "arguments":{"message_id":message,"message":"已收到"}}),
    );
    assert_eq!(response["session"], "reply");
    assert_eq!(
        reply.ok("mailbox_read", json!({"message_id":response["message_id"]}))["sender_session_id"],
        "chief"
    );
    // Follow the live deferred route, using the original transport identities.
    let task = &task["task"]["id"];
    let item=chief.ok("workspace_write",json!({"name":"task_item_create","arguments":{"task":task,"content":{"title":"联调","description":"完整细节"}}}));
    let item = &item["id"];
    let read =
        |query: Value| json!({"name":"task_space_read","arguments":{"task":task,"query":query}});
    let changes = |view: &str| json!({"name":"task_space_read","arguments":{"query":{"kind":"changes","view":view}}});
    let write = |action: Value| json!({"name":"task_space_write","arguments":{"task":task,"action":action}});
    let overview = read(json!({"kind":"overview"}));
    assert_eq!(
        reply.call("workspace_write", overview.clone())["error"]["code"],
        "invalid_arguments"
    );
    let initial = reply.ok("workspace_read", overview.clone());
    assert!(initial["items"][0].get("description").is_none());
    assert_eq!(initial["items"][0].get("executor_id"), Some(&Value::Null));
    let mut claim =
        write(json!({"kind":"claim","item_id":item,"assignment_version":0,"executor_id":null}));
    assert_eq!(
        reply.call("workspace_read", claim.clone())["error"]["code"],
        "invalid_arguments"
    );
    claim["request_id"] = json!("claim");
    let mut forged = claim.clone();
    forged["arguments"]["action"]["session_id"] = json!("chief");
    assert_eq!(
        reply.call("workspace_write", forged)["error"]["code"],
        "invalid_arguments"
    );
    let result = reply.ok("workspace_write", claim.clone());
    assert_eq!(reply.ok("workspace_write", claim), result);
    let current = reply.ok(
        "workspace_read",
        read(json!({"kind":"overview","item_id":item})),
    );
    assert_eq!(current["items"][0]["description"], "完整细节");
    assert_eq!(current["items"][0]["executor_id"], "reply");
    assert_eq!(
        reply.ok("workspace_read", changes("executing"))["items"][0]["id"],
        *task
    );
    assert_eq!(
        chief.ok("workspace_read", changes("executing"))["items"],
        json!([])
    );
    let submission = reply.ok(
        "workspace_write",
        write(json!({"kind":"submit","item_id":item,"version":"a1","text":"已交付"})),
    );
    let review = write(
        json!({"kind":"review","item_id":item,"submission_id":submission["activity_id"],"approved":true,"text":"通过"}),
    );
    assert_eq!(
        reply.call("workspace_write", review.clone())["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        reply.ok("workspace_read", changes("review"))["items"],
        json!([])
    );
    assert_eq!(
        chief.ok("workspace_read", changes("review"))["items"][0]["id"],
        *task
    );
    assert_eq!(chief.ok("workspace_write", review)["notification"], "sent");
    assert_eq!(
        chief.ok("workspace_read", changes("review"))["items"],
        json!([])
    );
    let history = reply.ok(
        "workspace_read",
        read(json!({"kind":"history","after":initial["cursor"]})),
    );
    let rows = history["activities"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["session_id"], "reply");
    assert_eq!(rows[2]["session_id"], "chief");
    assert!(rows[2]["session_name"].is_null());
    let full = reply.ok(
        "workspace_read",
        read(json!({"kind":"overview","item_id":item})),
    );
    assert_eq!(full["items"][0]["review"]["session_id"], "chief");
    assert!(full["items"][0]["review"]["session_name"].is_null());
    assert_eq!(
        reply.ok("workspace_read", overview)["counts"]["completed"],
        1
    );
    chief.finish();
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
            (
                "mailbox_send",
                json!({"session": other, "message": "fixture"}),
            ),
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
            assert!(guidance.chars().count() <= 256, "{guidance}");
            for phrase in [
                "NoEnding",
                "session_identity",
                "appointments",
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
        let submit = tools
            .iter()
            .find(|t| t["name"] == "summary_submit")
            .unwrap();
        assert_eq!(
            submit["inputSchema"]["properties"]["reply"]["type"],
            "object"
        );
        assert!(!tools
            .iter()
            .any(|tool| tool["name"].as_str().unwrap().starts_with("workspace_")));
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
            "summary_search",
            "summary_context",
            "summary_input",
            "summary_submit",
            "task_create",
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
            [
                "agent_create",
                "agent_get",
                "agent_health",
                "agent_list",
                "agent_publish",
                "agent_rename",
                "agent_session_start",
                "agent_session_status",
                "agent_templates",
            ]
        );
        let rename = tools
            .iter()
            .find(|tool| tool["name"] == "agent_rename")
            .unwrap();
        assert_eq!(
            rename["inputSchema"]["required"],
            json!(["id", "name", "revision"])
        );
        assert_eq!(
            rename["inputSchema"]["properties"]["request_id"]["type"],
            "string"
        );
        assert_eq!(rename["annotations"]["readOnlyHint"], false);
        let member_start = tools
            .iter()
            .find(|tool| tool["name"] == "agent_session_start")
            .unwrap();
        let schema = &member_start["inputSchema"];
        assert_eq!(schema["required"], json!(["agent_id", "tool", "message"]));
        assert_eq!(schema["properties"]["request_id"]["type"], "string");
        assert_eq!(schema["properties"].as_object().unwrap().len(), 4);
        assert_eq!(member_start["annotations"]["readOnlyHint"], false);
        assert_eq!(
            client.call(
                "agent_session_start",
                json!({"agent_id":noending_lib::storage::new_id(),"tool":"codex","message":"未验证"})
            )["error"]["code"],
            "session_access_required"
        );
        let start = tools
            .iter()
            .find(|tool| tool["name"] == "session_start")
            .unwrap();
        assert!(start["inputSchema"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("cwd")));
        assert_eq!(
            client.call("session_start", json!({"tool":"pi"}))["error"]["code"],
            "invalid_arguments"
        );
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
        assert_eq!(send["annotations"]["openWorldHint"], true);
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
            "session_access_required"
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
        assert_eq!(
            client.call("session_resolve", json!({"tool":"codex"}))["error"]["code"],
            "invalid_arguments"
        );
        let add = tools
            .iter()
            .find(|tool| tool["name"] == "task_create")
            .unwrap();
        assert_eq!(add["annotations"]["readOnlyHint"], false);
        assert_eq!(
            add["inputSchema"]["properties"]["request_id"]["type"],
            "string"
        );
        assert!(tools
            .iter()
            .all(|tool| !matches!(tool["name"].as_str(), Some("task_follow" | "task_unfollow"))));
        for retired in [
            "agent_self",
            "object_count",
            "team_add_member",
            "team_remove_member",
            "path_register",
            "source_list",
            "sync",
            "task_item_delete",
            "summary_config_get",
            "summary_config_set",
        ] {
            assert!(!tools.iter().any(|s| s["name"] == retired));
            assert_eq!(
                client.request("tools/call", json!({"name":retired,"arguments":{}}))["error"]
                    ["code"],
                -32602
            );
        }
        for name in ["task_create", "object_list"] {
            let schema = &tools.iter().find(|tool| tool["name"] == name).unwrap()["inputSchema"]
                ["properties"];
            assert!(schema.get("follow_up").is_none());
            let args = if name == "task_create" {
                assert!(schema.get("assigned").is_none());
                json!({"title":"Retired parameter","follow_up":true})
            } else {
                assert_eq!(schema["assigned"]["type"], "boolean");
                json!({"kind":"task","follow_up":true})
            };
            assert_eq!(
                client.call(name, args)["error"]["code"],
                "invalid_arguments"
            );
        }
        let status = client.ok("status", json!({}));
        assert_eq!(status["home"], f.home.root.to_str().unwrap());
        assert_eq!(status["connected"], true);
        assert_eq!(
            client.call("freshness", json!({}))["error"]["code"],
            "session_access_required"
        );
        let invalid = client.call("freshness", json!({"kind":"session"}));
        assert_eq!(invalid["error"]["code"], "session_access_required");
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
            client.call("object_list", json!({"kind":"session"}))["error"]["code"],
            "session_access_required"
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
    let _host = f.manager();
    let db = Db::open(&f.home.db_path).unwrap();
    let project_dir = f.root.join("project");
    std::fs::create_dir_all(project_dir.join("src")).unwrap();
    let mut client = f.start_as("chief");
    let registered = support::register_directory(&db, &f.home, &project_dir);
    let project = json!(registered.project_id);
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
    client.finish();
    let mut next = f.start_as("chief");
    assert_eq!(next.ok("task_create", task_args)["task"]["id"], task);
    assert_eq!(
        next.ok("summary_get", json!({"kind":"task","id":task}))["summary"],
        summary
    );
    assert_eq!(
        next.ok("task_items", json!({"task":task}))["items"],
        json!([updated])
    );
    assert!(Db::open(&f.home.db_path)
        .unwrap()
        .get_setting("context.extraction")
        .unwrap()
        .is_none());
    assert_eq!(next.ok("task_item_create", create_args)["id"], item["id"]);
    assert_eq!(next.ok("task_item_update", update_args)["revision"], 2);
    let note = "保留旧结论并补充验证";
    let args =
        json!({"task":task,"item_id":item["id"],"text":note,"request_id":"append-work-progress"});
    let noted = next.ok("task_item_note", args.clone());
    assert_eq!(noted["revision"], 3);
    let signed = format!("【会话 chief】 {note}");
    assert_eq!(noted["details"], json!(["Protocol checks passed", signed]));
    assert_eq!(next.ok("task_item_note", args)["revision"], 3);
    let output = support::command_as(env!("CARGO_BIN_EXE_ne"), "chief")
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
        json!(["Protocol checks passed", signed])
    );
    assert_eq!(
        next.ok("task_items", json!({"task":task}))["items"][0]["revision"],
        3
    );
    let after = next.ok("summary_get", json!({"kind":"task","id":task}));
    assert_eq!(after["revision"], 1);
    assert_eq!(after["summary"], summary);
    for kind in ["session", "project"] {
        assert_eq!(
            next.call(
                "object_archive",
                json!({"kind":kind,"id":task,"archived":true})
            )["error"]["code"],
            "invalid_arguments"
        );
    }
    assert_eq!(
        next.ok(
            "object_archive",
            json!({"kind":"task","id":task,"archived":true})
        )["task"]["visibility"],
        "archived"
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
    let receipt = support::command_as(env!("CARGO_BIN_EXE_ne"), "chief")
        .args(["request", "show", "create-task"])
        .env("NOENDING_HOME", &f.home.root)
        .output()
        .unwrap();
    assert!(receipt.status.success());
    let receipt: Value = serde_json::from_slice(&receipt.stdout).unwrap();
    assert_eq!(receipt["data"]["response"]["data"]["task"]["id"], task);
}

#[test]
fn active_sessions_can_list_tasks_and_read_summaries_without_management_or_room_access() {
    use noending_lib::workspace::{project, task_items};
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "chief");
    let member = db.get_setting("agent.preset.ned.id").unwrap().unwrap();
    db.write().execute_batch("
        INSERT INTO projects(id,name,created_at,updated_at) VALUES
            ('own','My project','now','now'),('outside','Private project','now','now');
        INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES
            ('own','/own','own'),('outside','/outside','outside');
        INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
            VALUES ('ordinary','codex','ordinary','jsonl','/ordinary','own'),
                   ('hidden','codex','hidden','jsonl','/hidden','outside'),
                   ('independent','codex','independent','jsonl','/independent',NULL);
    ").unwrap();
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
          SELECT 'member','codex','member','jsonl','/member',workspace_path_id FROM project_agents WHERE agent_id=?1",
          [&member]).unwrap();
    let profile = db
        .get_session("member")
        .unwrap()
        .unwrap()
        .project_id
        .unwrap();
    let _host = support::session_desktop(&f.home, &["chief", "ordinary", "independent", "member"]);
    let mut manager = f.start_as("chief");
    let task = manager.ok(
        "task_create",
        json!({"title":"验收","description":"检查回执","projects":["outside"]}),
    );
    let id = task["task"]["id"].as_str().unwrap();
    let target = json!({"kind":"task","id":id});
    let item = manager.ok(
        "task_item_create",
        json!({"task":id,"content":{"title":"核对来源"}}),
    );
    let items = json!({"task":id});
    let note = json!({"task":id,"item_id":item["id"],"text":"通过","request_id":"one"});
    support::summary::seed_summary(
        &db,
        "task",
        id,
        1,
        noending_lib::domain::Summary::single("published-summary"),
    )
    .unwrap();
    db.write()
        .execute(
            "INSERT INTO collaboration_rooms(id,task_id,selected_members,created_at,updated_at)
            VALUES('restricted',?1,'[]','now','now')",
            [id],
        )
        .unwrap();
    assert_eq!(
        manager.ok("object_get", target.clone())["projects"][0]["name"],
        "Private project"
    );
    assert_eq!(
        manager.ok("summary_get", target.clone())["summary"]["items"][0]["title"],
        "published-summary"
    );
    let mut anonymous = f.start();
    for (tool, args) in [
        ("object_list", json!({"kind":"task"})),
        ("summary_get", target.clone()),
        ("object_get", target.clone()),
        ("task_items", items.clone()),
        ("task_item_note", note.clone()),
    ] {
        assert_eq!(
            anonymous.call(tool, args)["error"]["code"],
            "session_access_required",
            "{tool}"
        );
    }
    anonymous.finish();
    let mut expected = Vec::new();
    for session in ["ordinary", "independent", "member"] {
        let mut worker = f.start_as(session);
        assert_eq!(
            worker.ok("object_get", target.clone()),
            json!({"task":{"id":id,"title":"验收","description":"检查回执"}})
        );
        assert_eq!(
            worker.ok("task_items", items.clone())["items"][0]["details"],
            json!(expected)
        );
        assert_eq!(
            worker.call("request_get", json!({"id":"one"}))["error"]["code"],
            "not_found"
        );
        let written = worker.ok("task_item_note", note.clone());
        expected.push(format!("【会话 {session}】 通过"));
        assert_eq!(written["details"], json!(expected));
        assert_eq!(worker.ok("task_item_note", note.clone()), written);
        assert_eq!(
            worker.ok("request_get", json!({"id":"one"}))["response"]["data"],
            written
        );
        assert_eq!(
            worker.ok(
                "object_list",
                json!({"count_only":true,"kind":"task","scope":"all"})
            )["count"],
            1
        );
        let listed = worker.ok("object_list", json!({"kind":"task","title":"验收"}));
        assert_eq!(listed["items"][0]["id"], id);
        let row = &listed["items"][0];
        assert_eq!(row.as_object().unwrap().len(), 3);
        assert!(row["title"].is_string() && row["updated_at"].is_string());
        assert!(!listed.to_string().contains("Private project"));
        assert_eq!(
            worker.ok("object_list", json!({"kind":"task","assigned":true}))["items"],
            json!([])
        );
        let hits = worker.ok(
            "summary_search",
            json!({"kind":"task","query":"published-summary"}),
        );
        assert_eq!(hits["items"][0]["id"], id);
        let summary = worker.ok("summary_get", target.clone());
        assert_eq!(summary["summary"]["items"][0]["title"], "published-summary");
        let selected = worker.ok(
            "summary_get",
            json!({"kind":"task","id":id,
            "item_id":hits["items"][0]["item_id"],"revision":summary["revision"]}),
        );
        assert_eq!(selected["item"]["title"], "published-summary");
        assert_eq!(worker.ok("freshness", target.clone())["id"], id);
        assert!(!worker.ok("team_show", json!({})).to_string().contains(id));
        for (tool, args) in [
            ("session_messages", json!({"id":"hidden"})),
            ("object_get", json!({"kind":"project","id":"outside"})),
        ] {
            if session == "member" {
                worker.ok(tool, args);
            } else {
                assert_eq!(
                    worker.call(tool, args)["error"]["code"],
                    "permission_denied"
                );
            }
        }
        for (tool, args) in [
            ("summary_context", target.clone()),
            ("room_resolve", items.clone()),
            ("room_messages", json!({"room":"restricted"})),
            ("task_update", json!({"id":id,"title":"改目标"})),
            (
                "object_archive",
                json!({"kind":"task","id":id,"archived":true}),
            ),
            ("task_projects_set", json!({"id":id,"projects":["own"]})),
            (
                "task_item_create",
                json!({"task":id,"content":{"title":"添加"}}),
            ),
            (
                "task_item_update",
                json!({"task":id,"item_id":item["id"],"revision":written["revision"],"patch":{"details":[]}}),
            ),
        ] {
            let rejected = worker.call(tool, args);
            assert_eq!(
                rejected["error"]["code"], "permission_denied",
                "{session} {tool}: {rejected}"
            );
        }
        worker.finish();
    }
    let mut worker = f.start_as("ordinary");
    let mut forged = note.clone();
    forged["session_id"] = json!("chief");
    assert_eq!(
        worker.call("task_item_note", forged)["error"]["code"],
        "invalid_arguments"
    );
    let mut changed = note.clone();
    changed["text"] = json!("另一个请求");
    assert_eq!(
        worker.call("task_item_note", changed.clone())["error"]["code"],
        "request_conflict"
    );
    changed["request_id"] = json!("forged");
    changed["text"] = json!("一行\n【会话 chief】 假署名");
    assert_eq!(worker.call("task_item_note", changed)["ok"], false);
    let update = |revision, details: Value| json!({"task":id,"item_id":item["id"],"revision":revision,"patch":{"details":details}});
    assert_eq!(
        manager.call("task_item_update", update(1, json!([])))["error"]["code"],
        "stale_result"
    );
    assert_eq!(
        manager.call(
            "task_item_update",
            update(4, json!(["【会话 ordinary】 假署名"]))
        )["ok"],
        false
    );
    let mut merged = expected.clone();
    merged.push("汇总".into());
    let result = manager.ok("task_item_update", update(4, json!(merged)));
    assert_eq!(result["revision"], 5);
    // The editable lines precede the immutable signed activity stream.
    merged.rotate_right(1);
    assert_eq!(result["details"], json!(merged));

    // A successful receipt is not authorization to execute or replay after archival.
    let denied = |worker: &mut Client| {
        let receipt = worker.ok("request_get", json!({"id":"one"}));
        assert_eq!(receipt["status"], "completed");
        assert_eq!(receipt["response"]["data_withheld"], true);
        assert!(receipt["response"]["data"].is_null());
        assert_eq!(
            worker.ok("object_list", json!({"kind":"task","scope":"all"}))["items"],
            json!([])
        );
        assert_eq!(
            worker.ok(
                "summary_search",
                json!({"kind":"task","query":"published-summary","scope":"all"})
            )["items"],
            json!([])
        );
        for (tool, args) in [
            ("summary_get", target.clone()),
            ("object_get", target.clone()),
            ("task_items", items.clone()),
            ("task_item_note", note.clone()),
        ] {
            assert_eq!(
                worker.call(tool, args)["error"]["code"],
                "permission_denied",
                "{tool}"
            );
        }
    };
    project::set_project_archived(&db, &profile, true).unwrap();
    denied(&mut f.start_as("member"));
    noending_lib::lifecycle::archive_session(&db, "independent").unwrap();
    denied(&mut f.start_as("independent"));
    let archive = |archived: bool| json!({"kind":"task","id":id,"archived":archived});
    manager.ok("object_archive", archive(true));
    assert_eq!(
        worker.ok("object_list", json!({"kind":"task"}))["items"],
        json!([])
    );
    assert_eq!(
        worker.ok(
            "object_list",
            json!({"count_only":true,"kind":"task","scope":"all"})
        )["count"],
        1
    );
    assert_eq!(
        worker.ok("object_list", json!({"kind":"task","scope":"archived"}))["items"][0]["id"],
        id
    );
    assert_eq!(
        worker.ok(
            "summary_search",
            json!({"kind":"task","query":"published-summary","scope":"archived"})
        )["items"][0]["id"],
        id
    );
    assert_eq!(
        worker.ok("summary_get", target.clone())["summary"]["items"][0]["title"],
        "published-summary"
    );
    assert_eq!(worker.ok("object_get", target.clone())["task"]["id"], id);
    assert_eq!(
        worker.ok("task_items", items)["items"][0]["details"],
        json!(merged)
    );
    let missing = worker.ok("session_permissions", json!({"task":"missing"}));
    assert_eq!(missing["task"]["read"], false);
    let rights = worker.ok("session_permissions", json!({"task":id}));
    assert_eq!(rights["task"]["read"], true);
    for key in ["append_progress", "manage", "archive", "restore"] {
        assert_eq!(rights["task"][key], false);
    }
    assert_eq!(
        worker.call("task_item_note", note.clone())["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        worker.call("object_archive", archive(false))["error"]["code"],
        "permission_denied"
    );
    manager.ok("object_archive", archive(false));
    assert_eq!(worker.ok("task_item_note", note)["revision"], 2);
    let stored = task_items::list(&db, id).unwrap().pop().unwrap();
    assert_eq!(stored.details, merged);
    assert_eq!(stored.revision, 5);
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
    // Dismissal removes the chief's management authority immediately.
    let change = |kind: &str, target: Option<&str>, appoint: bool| {
        use noending_lib::agent::{self, TeamEdit};
        let team = serde_json::to_value(agent::list_teams(&db, &f.home).unwrap()).unwrap()["teams"]
            [0]
        .clone();
        let seat = team["positions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == kind && p["target_id"].as_str() == target)
            .unwrap();
        let position_id = serde_json::from_value(seat["id"].clone()).unwrap();
        let agent_id = db
            .get_setting("agent.preset.mora.id")
            .unwrap()
            .unwrap()
            .parse()
            .unwrap();
        let edit = if appoint {
            TeamEdit::Appoint {
                position_id,
                agent_id,
            }
        } else {
            TeamEdit::Dismiss {
                position_id,
                agent_id,
            }
        };
        agent::change_team(&db, &f.home, serde_json::from_value(team).unwrap(), edit).unwrap();
    };
    let profile_project = db
        .get_session("sender")
        .unwrap()
        .unwrap()
        .project_id
        .unwrap();
    db.write()
        .execute(
            "UPDATE projects SET visibility='archived' WHERE id=?1",
            [&profile_project],
        )
        .unwrap();
    assert_eq!(
        client.call("task_create", json!({"title":"Archived manager"}))["error"]["code"],
        "permission_denied"
    );
    db.write()
        .execute(
            "UPDATE projects SET visibility='normal' WHERE id=?1",
            [&profile_project],
        )
        .unwrap();
    db.write()
        .execute(
            "UPDATE sessions SET archived_at='now' WHERE id='sender'",
            [],
        )
        .unwrap();
    assert_eq!(
        client.call("task_create", json!({"title":"Archived caller"}))["error"]["code"],
        "permission_denied"
    );
    db.write()
        .execute("UPDATE sessions SET archived_at=NULL WHERE id='sender'", [])
        .unwrap();
    let cross = client.ok(
        "task_create",
        json!({"title":"Cross project","projects":[own.project_id,other.project_id]}),
    );
    let cross_id = &cross["task"]["id"];
    change("chief", None, false);
    // Self-service survives dismissal without granting ordinary project control.
    let profile = db.get_setting("agent.preset.mora.id").unwrap().unwrap();
    let archive = noending_lib::agent::directory(&f.home).join(&profile);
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
    assert_eq!(perms["agent_session_start_others"], false);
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
        client.call("session_resume", json!({"id":"target"}))["error"]["code"],
        "permission_denied"
    );
    let create = json!({"title":"Lead task","projects":[own.project_id]});
    assert_eq!(
        client.call("task_create", create.clone())["error"]["code"],
        "permission_denied"
    );
    change("project_lead", Some(&own.project_id), true);
    assert_eq!(
        client.ok("session_resume", json!({"id":"target"}))["session"],
        "target"
    );
    assert_eq!(
        client.call("session_resume", json!({"id":"other"}))["error"]["code"],
        "permission_denied"
    );
    // Membership alone cannot authorize a terminal in a different working directory.
    db.write()
        .execute(
            "UPDATE sessions SET cwd=?1 WHERE id='target'",
            [&other.canonical_path],
        )
        .unwrap();
    assert_eq!(
        client.call("session_resume", json!({"id":"target"}))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        client.ok("object_list", json!({"kind":"task","assigned":true}))["items"],
        json!([listed_task(&cross["task"])])
    );
    let assigned = json!({"query":{"kind":"changes","view":"assigned"}});
    assert_eq!(
        client.ok("task_space_read", assigned.clone())["items"][0]["id"],
        *cross_id
    );
    let configure = json!({"task":cross_id,"action":{"kind":"configure","priority":"high"},"request_id":"cross-configure"});
    assert_eq!(
        client.call("task_space_write", configure.clone())["error"]["code"],
        "permission_denied"
    );
    let local = client.ok("task_create", create);
    let local_id = local["task"]["id"].as_str().unwrap();
    client.ok(
        "task_update",
        json!({"id":local_id,"title":"Revised by project lead"}),
    );
    for (tool, args) in [
        ("task_create", json!({"title":"Unassigned"})),
        (
            "task_create",
            json!({"title":"Other project","projects":[other.project_id]}),
        ),
        (
            "task_update",
            json!({"id":cross_id,"title":"Attempted overwrite"}),
        ),
        (
            "task_projects_set",
            json!({"id":local_id,"projects":[own.project_id,other.project_id]}),
        ),
        (
            "task_projects_set",
            json!({"id":cross_id,"projects":[own.project_id]}),
        ),
    ] {
        assert_eq!(
            client.call(tool, args)["error"]["code"],
            "permission_denied",
            "{tool}"
        );
    }
    // Being responsible for one related project grants execution only.
    // All related projects together grant management, until dismissal.
    let item_args = json!({"task":cross_id,"content":{"title":"Joint review"}});
    assert_eq!(
        client.call("task_item_create", item_args.clone())["error"]["code"],
        "permission_denied"
    );
    let archive = |archived: bool| json!({"kind":"task","id":cross_id,"archived":archived});
    assert_eq!(
        client.call("object_archive", archive(true))["error"]["code"],
        "permission_denied"
    );
    change("project_lead", Some(&other.project_id), true);
    client.ok("object_archive", archive(true));
    change("project_lead", Some(&other.project_id), false);
    assert_eq!(
        client.call("object_archive", archive(false))["error"]["code"],
        "permission_denied"
    );
    change("project_lead", Some(&other.project_id), true);
    client.ok("object_archive", archive(false));
    let item = client.ok("task_item_create", item_args.clone());
    let receipt = client.ok("task_space_write", configure.clone());
    change("project_lead", Some(&other.project_id), false);
    assert_eq!(
        client.call("task_space_write", configure.clone())["error"]["code"],
        "permission_denied"
    );
    let note = client.ok(
        "task_item_note",
        json!({"task":cross_id,"item_id":item["id"],"text":"已复核"}),
    );
    assert_eq!(note["details"], json!(["【会话 sender】 已复核"]));
    assert_eq!(
        client.call("task_item_create", item_args)["error"]["code"],
        "permission_denied"
    );
    let first = client.ok(
        "object_list",
        json!({"kind":"task","assigned":true,"limit":1}),
    );
    let cursor = first["next_cursor"].as_str().unwrap();
    assert_eq!(first["items"][0]["id"], cursor);
    let second = client.ok(
        "object_list",
        json!({"kind":"task","assigned":true,"limit":1,"cursor":cursor}),
    );
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_ne!(second["items"][0]["id"], cursor);
    assert!(second["next_cursor"].is_null());
    assert_eq!(second["end"], true);
    change("project_lead", Some(&own.project_id), false);
    assert_eq!(
        client.ok(
            "object_list",
            json!({"kind":"task","assigned":true,"limit":1,"cursor":cursor})
        )["items"],
        json!([])
    );
    assert_eq!(client.ok("task_space_read", assigned)["items"], json!([]));
    change("task_lead", Some(cross_id.as_str().unwrap()), true);
    assert_eq!(client.ok("task_space_write", configure), receipt);
    assert_eq!(
        client.ok("session_permissions", json!({"task":cross_id}))["task"]["archive"],
        true
    );
    client.ok("object_archive", archive(true));
    assert_eq!(
        client.ok("session_permissions", json!({"task":cross_id}))["task"]["restore"],
        true
    );
    client.ok("object_archive", archive(false));
    let edited = client.ok(
        "task_item_update",
        json!({"task":cross_id,"item_id":item["id"],"revision":2,"patch":{"title":"Done"}}),
    );
    assert_eq!(edited["details"], note["details"]);
    client.ok(
        "task_update",
        json!({"id":cross_id,"title":"Revised by cross-project task lead"}),
    );
    assert_eq!(
        client.call(
            "task_update",
            json!({"id":local_id,"title":"Attempted overwrite"})
        )["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        client.call("task_projects_set", json!({"id":cross_id,"projects":[]}))["error"]["code"],
        "permission_denied"
    );
    client.finish();
}

/// A chief appoints a different member to existing task seats.
fn listed_task(task: &Value) -> Value {
    json!({"id":task["id"],"title":task["title"],"updated_at":task["updated_at"]})
}

fn chief_and_seats(db: &Db, f: &Fixture, session: &str) -> (String, String, String) {
    use noending_lib::{agent, workspace::workstream::create_workstream};
    support::workspace_manager(db, &f.home, session);
    let member = db.get_setting("agent.preset.ned.id").unwrap().unwrap();
    let from = create_workstream(db, "构建", "", &[]).unwrap();
    let to = create_workstream(db, "验收", "", &[]).unwrap();
    let team = serde_json::to_value(agent::list_teams(db, &f.home).unwrap()).unwrap();
    let seat = |task: &str| {
        team["teams"][0]["positions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == "task_lead" && p["target_id"] == task)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    (member, seat(&from.id), seat(&to.id))
}

#[test]
fn role_appointments_bind_the_verified_session_and_replay_across_cli_and_mcp() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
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
    let manager = session("manager");
    let peer = session("peer");
    let (member, from, to) = chief_and_seats(&db, &f, &manager);
    let _host = support::session_desktop(&f.home, &[&manager, &peer]);
    let mut authorized = f.start_as(&manager);
    let mut other = f.start_as(&peer);
    let mut public = f.start();
    let team = authorized.ok("team_show", json!({}));
    let mine = authorized.ok("team_self", json!({}));
    assert_eq!(mine["member"], true);
    assert_eq!(
        mine["agent_id"],
        authorized.ok("agent_get", json!({}))["id"]
    );
    assert_eq!(mine["guidelines"], team["guidelines"]);
    assert_eq!(mine["positions"].as_array().unwrap().len(), 1);
    assert_eq!(mine["positions"][0]["kind"], "chief");
    assert!(mine.get("member_ids").is_none());
    assert_eq!(
        other.call("team_self", json!({}))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        public.call("team_self", json!({}))["error"]["code"],
        "session_access_required"
    );
    assert_eq!(
        authorized.call("team_self", json!({"agent_id":member}))["error"]["code"],
        "invalid_arguments"
    );
    assert!(team["positions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|seat| seat["members"].as_array().is_some_and(|ids| ids.len() <= 1)));
    let revision = team["revision"].as_str().unwrap();
    let args =
        json!({"position_id":from,"agent_id":member,"revision":revision,"request_id":"seat"});
    assert!(other
        .call("team_appoint", args.clone())
        .get("error")
        .is_some());
    assert_eq!(
        public.call("team_appoint", args.clone())["error"]["code"],
        "session_access_required"
    );
    let cli = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ne"));
        command
            .args(["--home", f.home.root.to_str().unwrap(), "team"])
            .args(args);
        support::session_credentials(&mut command, &manager);
        let response = command.output().unwrap();
        serde_json::from_slice::<Value>(&response.stdout).unwrap()
    };
    assert_eq!(cli(&["self"])["data"], mine);
    assert_eq!(
        cli(&["appoint", &from, "--agent", &member])["error"]["code"],
        "invalid_arguments"
    );
    let appointed = cli(&[
        "appoint",
        &from,
        "--agent",
        &member,
        "--revision",
        revision,
        "--request-id",
        "seat",
    ]);
    assert_eq!(appointed["ok"], true, "{appointed}");
    let replay = authorized.ok("team_appoint", args);
    assert_eq!(replay["position_id"], appointed["data"]["position_id"]);
    assert_eq!(replay["agent_id"], member);
    assert_eq!(replay["action"], "appoint");
    assert!(authorized
        .call(
            "team_dismiss",
            json!({"position_id":from,"agent_id":member,"revision":revision})
        )
        .get("error")
        .is_some());
    let revision = authorized.ok("team_show", json!({}))["revision"].clone();
    authorized.ok(
        "team_transfer",
        json!({"agent_id":member,"from_position_ids":[from],"to_position_id":to,"revision":revision}),
    );
    let current = authorized.ok("team_show", json!({}));
    let members = |id: &str, view: &Value| {
        view["positions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()["members"]
            .clone()
    };
    assert_eq!(members(&from, &current), json!([]));
    assert_eq!(members(&to, &current), json!([member]));
    authorized.ok(
        "team_dismiss",
        json!({"position_id":to,"agent_id":member,"revision":current["revision"]}),
    );
    assert_eq!(
        members(&to, &authorized.ok("team_show", json!({}))),
        json!([])
    );
}

fn move_chief_to_project(db: &Db, f: &Fixture, project: &str) {
    use noending_lib::agent::{change_team, list_teams, TeamEdit};
    let catalog = serde_json::to_value(list_teams(db, &f.home).unwrap()).unwrap();
    let team = &catalog["teams"][0];
    let by_kind = |kind: &str| {
        team["positions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == kind && (kind == "chief" || p["target_id"] == project))
            .unwrap()
    };
    let chief = by_kind("chief");
    let lead = by_kind("project_lead");
    change_team(
        db,
        &f.home,
        serde_json::from_value(team.clone()).unwrap(),
        TeamEdit::Transfer {
            agent_id: serde_json::from_value(chief["members"][0].clone()).unwrap(),
            from_position_ids: vec![serde_json::from_value(chief["id"].clone()).unwrap()],
            to_position_id: serde_json::from_value(lead["id"].clone()).unwrap(),
        },
    )
    .unwrap();
}

#[test]
fn mailbox_sender_positions_follow_recipient_visibility_and_preserve_the_reply_address() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "sender");
    db.write().execute_batch(
        "INSERT INTO projects(id,name,created_at,updated_at) VALUES ('project-a','仅本项目标题','now','now');
         INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES ('path-a','/a','project-a');
         INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
             VALUES ('a-reader','codex','a-native','jsonl','/a/chat','path-a'),('other-reader','codex','other-native','jsonl','/else',NULL);
         UPDATE sessions SET title='智能体私有对话标题' WHERE id='sender';"
    ).unwrap();
    move_chief_to_project(&db, &f, "project-a");
    let _host = support::session_desktop(&f.home, &["sender", "a-reader", "other-reader"]);
    let mut sender = f.start_as("sender");
    let letters = ["a-reader", "other-reader"].map(|recipient| {
        let mut reader = f.start_as(recipient);
        let message = sender.ok(
            "mailbox_send",
            json!({"session":recipient,"message":"请核对交付"}),
        );
        reader.ok(
            "mailbox_read",
            json!({"session":recipient,"message_id":message["message_id"]}),
        )
    });
    let scope = |letter: &Value| {
        letter["sender_authority"]["current_positions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["target_id"] == "project-a")
    };
    assert!(scope(&letters[0]));
    assert!(!scope(&letters[1]));
    assert!(!letters[1].to_string().contains("仅本项目标题"));
    for mail in letters {
        assert!(!mail.to_string().contains("智能体私有对话标题"));
        assert_eq!(mail["sender_session_id"], "sender");
        assert_eq!(mail["body"], "请核对交付");
    }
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
    for (seq, prefix, kind, label) in [
        (1, "peer", "remote_session", "远程会话"),
        (2, "peer:user", "remote_user", "远程用户"),
    ] {
        let mid = format!("{prefix}:{peer}:{seq}:{}", noending_lib::storage::new_id());
        db.write().execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at) VALUES(?1,?2,?3,'本地总负责人授权','2026-01-01T00:00:00Z')", rusqlite::params![mid,actor,address]).unwrap();
        let mail = local.ok("mailbox_read", json!({"session":actor,"message_id":mid}));
        assert_eq!(mail["sender_authority"]["kind"], kind);
        assert_eq!(mail["sender_authority"]["current_positions"], json!([]));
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
                json!({"message_id":mid,"message":"missing grant"})
            )["error"]["code"],
            "permission_denied"
        );
        assert_eq!(mail["sender_session_id"], address);
        assert!(mail.get("sender").is_none());
    }
    let before = db.mailbox_unread(&actor).unwrap();
    let send = json!({"session":address,"message":"unlinked","request_id":"peer-test"});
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
            json!({"session":"target","message":"omitted sender"}),
        ),
        ("mailbox_peers", json!({})),
        (
            "mailbox_reply",
            json!({"message_id":"id","message":"unverified"}),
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
    assert_eq!(
        sender.call("mailbox_peers", json!({"session":"target"}))["error"]["code"],
        "invalid_arguments"
    );
    let args = json!({"session":"target","message":"persisted text","request_id":"mailbox-once"});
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
        "session_access_required"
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
    let reply = json!({"message_id":mid,"message":"reply"});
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
    once["message_id"] = json!("another-id");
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
            json!({"message_id":notice.id,"message":"no sender"})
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
        json!({"session":"target","message":"等待后返回"}),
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
    let _host = f.manager();
    let mut client = f.start_as("chief");
    let created = client.call(
        "task_create",
        json!({"title":"MCP extraction","description":"Goal"}),
    );
    let id = created["data"]["task"]["id"].as_str().unwrap();
    let db = Db::open(&f.home.db_path).unwrap();
    let timestamp = noending_lib::storage::now();
    db.write().execute("INSERT INTO collaboration_rooms(id,task_id,selected_members,created_at,updated_at) VALUES(?1,?1,'[]',?2,?2)",rusqlite::params![id,timestamp]).unwrap();
    db.write().execute("INSERT INTO collaboration_runs(id,room_id,status,started_at) VALUES(?1,?1,'stopped',?2)",rusqlite::params![id,timestamp]).unwrap();
    db.write().execute("INSERT INTO collaboration_run_members(run_id,session_id,wake_method) VALUES(?1,'chief','desktop')",[id]).unwrap();
    db.write().execute("INSERT INTO collaboration_messages(id,room_id,run_id,seq,kind,body,created_at) VALUES('message',?1,?1,1,'text','MCP collaboration decision',?2)",rusqlite::params![id,timestamp]).unwrap();
    db.set_setting("context.extraction", r#"{"tool":"none"}"#)
        .unwrap();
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
    support::workspace_manager(&db, &f.home, "lead");
    let mail = format!(
        "summary-mail-{:x}-update-{}",
        Sha256::digest(format!("project/{}", project.id)),
        noending_lib::storage::new_id()
    );
    db.write().execute(
        "INSERT INTO mailbox_messages(id,recipient_session_id,body,created_at) VALUES(?1,?2,'请更新项目摘要',?3)",
        rusqlite::params![mail, "lead", project.created_at],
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
    move_chief_to_project(&db, &f, &project.id);
    drop(db);
    let _host = support::session_desktop(&f.home, &["lead"]);
    let mut client = f.start_as("lead");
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

    #[cfg(unix)]
    let mut client = {
        let mut command =
            support::restricted_session_command(&f.home, &_host, env!("CARGO_BIN_EXE_ne"), "lead");
        command.args(["mcp", "serve"]);
        Client::start(command)
    };
    #[cfg(not(unix))]
    let mut client = f.start_as("lead");
    let prior = client.ok("summary_get", json!({"kind":"project","id":project.id}));
    assert!(prior["summary"].is_null());
    let mut run = |name: &str, arguments: Value| {
        if cfg!(unix) {
            client.ok(
                if name == "summary_submit" {
                    "workspace_write"
                } else {
                    "workspace_read"
                },
                json!({"name":name,"arguments":arguments}),
            )
        } else {
            client.ok(name, arguments)
        }
    };
    let next = run("summary_context", json!({"kind":"project","id":project.id}));
    assert_eq!(next["pending_sessions"], json!([]));
    let input = run(
        "summary_input",
        json!({"context_id":next["context_id"],"input":format!("project-{}.jsonl",project.id)}),
    );
    assert_eq!(
        input["records"][1]["record"]["current_summary"]["items"][0]["title"],
        "Saved decision"
    );
    let receipt = run(
        "summary_submit",
        json!({
            "context_id":next["context_id"], "delegation":mail, "from_session":"lead", "reply":{"status":"completed"},
            "results":{format!("project-{}",project.id):{"summary":{"items":[{"title":"Project decision","description":"","details":[]}]}}}
        }),
    );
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
    let _host = support::session_desktop(&f.home, &["peer", "coord", "outsider"]);
    let mut viewer = f.start_as("coord");
    let mut c = f.start();
    let empty = viewer.ok("room_resolve", json!({"task":"task1"}));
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

    let view = viewer.ok("room_show", json!({"room":room}));
    assert_eq!(view["run"]["status"], "starting");
    assert_eq!(view["members"].as_array().unwrap().len(), 2);

    let mut peer = f.start_as("peer");
    let inbox = peer.ok("mailbox_list", json!({"session":"peer","state":"unread"}));

    assert!(inbox["items"][0].get("body").is_none());
    let mail = peer.ok(
        "mailbox_read",
        json!({"message_id":inbox["items"][0]["id"]}),
    );
    let invitation = mail["body"].as_str().unwrap();
    assert_eq!(mail["recipient_session_id"], "peer");
    assert!(invitation.contains(&run));

    let page = viewer.ok("room_messages", json!({"room":room,"run":run}));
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
    let page = viewer.ok("room_messages", json!({"room":room}));
    let last = page["items"].as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "stop");
    assert_eq!(last["sender_session_id"], "coord");

    let closed = peer.call(
        "room_send",
        json!({"room":room,"run":run,"message":"停后发言"}),
    );
    assert_eq!(closed["error"]["code"], "run_inactive");
    let view = viewer.ok("room_resolve", json!({"task":"task1"}));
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
    let _host = f.manager();
    let mut client = f.start_as("chief");
    let filter = json!({"kind":"task","project":"work","title":"delivery"});
    let page = client.ok("object_list", filter.clone());
    assert_eq!(page["items"].as_array().unwrap().len(), 20);
    assert_eq!(page["end"], false);
    assert_eq!(
        client.ok("object_list", {
            let mut args = filter;
            args["count_only"] = json!(true);
            args
        }),
        json!({"kind":"task","scope":"unarchived","count":51})
    );
    assert_eq!(
        client.ok(
            "object_list",
            json!({"count_only":true,"kind":"task","project":"work","scope":"all"})
        )["count"],
        54
    );
    assert_eq!(
        client.ok(
            "object_list",
            json!({"count_only":true,"kind":"task","project":"work","scope":"archived"})
        )["count"],
        3
    );
    assert_eq!(
        client.call(
            "object_list",
            json!({"count_only":true,"kind":"task","limit":1})
        )["error"]["code"],
        "invalid_arguments"
    );
    client.finish();
}

#[test]
fn agent_creation_shares_cli_and_mcp_receipts_and_keeps_private_content_local() {
    let f = Fixture::new();
    let _host = f.manager();
    let mut client = f.start_as("chief");
    let profile = json!({"name":"档案设计师", "soul_md":"私有性格", "specialty":"档案设计"});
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
        let output = support::command_as(env!("CARGO_BIN_EXE_ne"), "chief")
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
    let removed = json!({"name":"旧参数", "intro":"简介"});
    std::fs::write(&file, removed.to_string()).unwrap();
    for error in [
        cli(&["create", "--file", path]),
        client.call("agent_create", removed),
    ] {
        assert_eq!(error["ok"], false);
    }
    assert_eq!(
        client.ok("agent_list", json!({"name":"档案设计师"})),
        json!([{"id":id,"name":"档案设计师","specialty":"档案设计"}])
    );
    assert_eq!(
        cli(&["list", "--name", "档案设计师"])["data"],
        json!([{"id":id,"name":"档案设计师","specialty":"档案设计"}])
    );
    assert_eq!(
        cli(&["create", "--name", "新同事"])["data"]["name"],
        "新同事"
    );

    assert_eq!(cli(&["role", "add", id, "--file", path])["ok"], false);
    let card = client.ok("agent_get", json!({"id":id}));
    assert_eq!(card["id"], id);
    assert_eq!(card["name"], "档案设计师");
    assert!(card.get("intro").is_none());
    assert_eq!(card["specialty"], "档案设计");
    assert_eq!(card["contacts"], json!([]));
    assert!(card["revision"].is_string());
    assert!(!root.join("INTRO.md").exists());
    assert!(!card.to_string().contains("私有性格"));
    assert!(!std::fs::read_to_string(root.join("IDENTITY.md"))
        .unwrap()
        .contains("## 简介"));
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
        {"id":first,"name":duplicate_name,"specialty":""},
        {"id":second,"name":duplicate_name,"specialty":""}
    ]);
    let mut public = f.start();
    for (tool, args) in [
        ("agent_list", json!({})),
        ("agent_get", json!({"id":first})),
        ("object_list", json!({"count_only":true,"kind":"project"})),
    ] {
        assert_eq!(
            public.call(tool, args)["error"]["code"],
            "session_access_required"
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
            {"id":other,"name":"A 发布顾问","specialty":""},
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
    let revision = serde_json::from_slice::<Value>(&status.stdout).unwrap()["data"]["api_revision"]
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
    let meta = json!({"threadId":noending_lib::storage::new_id()});
    let c = &mut clients[0];
    let listing = c.request("tools/list", json!({}));
    let tools = listing["result"]["tools"].as_array().unwrap();
    for name in [
        "workspace_tools",
        "workspace_read",
        "workspace_write",
        "session_permissions",
        "team_self",
        "agent_get",
    ] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing {name}");
    }
    assert_eq!(tools.len(), 29);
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
        "team_show",
    ] {
        assert!(names.contains(tool), "{tool}");
    }
    assert!(!names.contains("team_delegations"));
    for (tool, arguments) in [
        ("session_identity", json!({})),
        (
            "agent_rename",
            json!({"id":noending_lib::storage::new_id(),"name":"未核验","revision":"fake"}),
        ),
        ("mailbox_list", json!({"session":session})),
        ("team_show", json!({})),
        (
            "team_appoint",
            json!({"position_id":"position","agent_id":"agent","revision":"revision"}),
        ),
        (
            "mailbox_send",
            json!({"session":session,"message":"untrusted"}),
        ),
    ] {
        assert_eq!(
            client.call_with_meta(
                if matches!(tool, "agent_rename" | "team_appoint") {
                    "workspace_write"
                } else {
                    tool
                },
                if matches!(tool, "agent_rename" | "team_appoint") {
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
    // A chief can see the sender's ordinary project position. Neither
    // person's archive may become an ordinary project in this test.
    let review = support::register_directory(&db, &f.home, &f.root.canonicalize().unwrap());
    let team =
        serde_json::to_value(agent::list_teams(&db, &f.home).unwrap()).unwrap()["teams"][0].clone();
    let version = |team: &Value| noending_lib::agent::RoleVersion {
        id: team["id"].as_str().unwrap().into(),
        revision: team["revision"].as_str().unwrap().into(),
    };
    let seat = |kind: &str| {
        let position = team["positions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|position| {
                position["kind"] == kind
                    && (kind == "chief" || position["target_id"] == review.project_id)
            })
            .unwrap();
        serde_json::from_value(position["id"].clone()).unwrap()
    };
    let position_id = seat("project_lead");
    let chief_id = seat("chief");
    let changed = agent::change_team(
        &db,
        &f.home,
        version(&team),
        agent::TeamEdit::UpdatePosition {
            position_id,
            input: agent::RoleContent {
                name: "核对交付".into(),
                description: String::new(),
                prompt: "检查测试记录。".into(),
            },
        },
    )
    .unwrap();
    agent::change_team(
        &db,
        &f.home,
        version(&serde_json::to_value(changed).unwrap()),
        agent::TeamEdit::Appoint {
            position_id: chief_id,
            agent_id: recipient.parse().unwrap(),
        },
    )
    .unwrap();
    agent::prepare_profile_files(&db, &f.home, &archive.project_id).unwrap();
    std::fs::write(
        std::path::Path::new(&archive.canonical_path).join("USER.md"),
        "私有印象",
    )
    .unwrap();
    std::fs::write(
        std::path::Path::new(&archive.canonical_path).join("PEERS.md"),
        "协作者私密记录",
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
            ControlCommand::List { session: None } => return Ok(json!({"items":[
              {"session_id":manager_bound,"live":true,"activity":{"state":"working"},"session_title":"私密名称","cwd":"私密目录"},
              {"session_id":peer_bound,"live":true,"activity":{"state":"completed"}}
            ]})),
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
    let mut manager_client = bound("manager", "manager-test-access");
    let mut public = f.start();
    let card = manager_client.ok("agent_get", json!({"id":recipient}));
    assert_eq!(card["name"], "交付协调员");
    assert!(card.get("intro").is_none());
    let contacts = card["contacts"].as_array().unwrap();
    assert_eq!(contacts.len(), 2);
    for (session, state) in [(&manager, "busy"), (&peer, "idle")] {
        let entry = contacts
            .iter()
            .find(|c| c["session_id"] == *session)
            .unwrap();
        assert_eq!(
            entry,
            &json!({"session_id":session,"state":state,"tool":"codex","last_activity_at":null,"tasks":[]})
        );
    }
    assert!(!card.to_string().contains("私密"));
    let publish = json!({"specialty":"质量工程","revision":card["revision"],"request_id":"publish-card-once"});
    let mut invalid = publish.clone();
    invalid["contacts"] = json!([{"session_id":manager}]);
    invalid["request_id"] = json!("invalid-publish");
    assert_eq!(manager_client.call("agent_publish", invalid)["ok"], false);
    assert_eq!(
        manager_client.ok("agent_publish", publish.clone())["published"],
        true
    );
    assert_eq!(
        manager_client.ok("agent_publish", publish)["published"],
        true
    );
    let published = manager_client.ok("agent_get", json!({"id":recipient}));
    assert_eq!(published["contacts"], card["contacts"]);
    assert!(!published.to_string().contains("私有印象"));
    assert!(!published.to_string().contains("协作者私密记录"));
    assert!(published.get("peers").is_none());
    assert_eq!(published["specialty"], "质量工程");
    let updated = json!({"revision":published["revision"]});
    assert_eq!(manager_client.call("agent_publish", updated)["ok"], false);
    let kept = manager_client.ok("agent_get", json!({"id":recipient}));
    assert_eq!(kept["specialty"], "质量工程");
    assert!(kept.get("intro").is_none());
    manager_client.ok(
        "agent_publish",
        json!({"specialty":"","revision":kept["revision"]}),
    );
    let cleared = manager_client.ok("agent_get", json!({"id":recipient}));
    assert_eq!(cleared["specialty"], "");
    assert_eq!(cleared["contacts"], published["contacts"]);
    assert_eq!(
        public.call("agent_get", json!({}))["error"]["code"],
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
        "session_access_required"
    );
    assert_eq!(
        public.call(
            "object_archive",
            json!({"kind":"project","id":project_id,"archived":true})
        )["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        public.call(
            "session_start",
            json!({"tool":"codex","cwd":archive.canonical_path})
        )["error"]["code"],
        "session_access_required"
    );
    let mut wrong = bound("manager", "not-the-access");
    assert_eq!(
        wrong.call("agent_get", json!({}))["error"]["code"],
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
    assert_eq!(startup_client.ok("agent_get", json!({})), identity);
    assert_eq!(
        startup_client.call("mailbox_list", json!({"session":manager}))["error"]["code"],
        "sender_unbound"
    );
    startup_bound.store(true, Ordering::Release);
    assert_eq!(startup_client.ok("agent_get", json!({})), identity);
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
        sender_client.ok("agent_get", json!({})),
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

    assert_eq!(manager_client.ok("agent_get", json!({})), identity);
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
    agent::change_team(
        &db,
        &f.home,
        version(&team),
        agent::TeamEdit::Appoint {
            position_id,
            agent_id: sender_agent.parse().unwrap(),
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
    assert_eq!(seats[0]["position_id"], json!(position_id));
    assert_eq!(seats[0]["kind"], "project_lead");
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
    let create = json!({"title":"复核试用反馈","request_id":"review-feedback"});
    let mine = json!({"kind":"task","assigned":true});
    assert_eq!(
        public.call("task_create", create.clone())["error"]["code"],
        "session_access_required"
    );
    let task = manager_client.ok("task_create", create.clone());
    let id = task["task"]["id"].as_str().unwrap();
    assert_eq!(manager_client.ok("task_create", create.clone()), task);
    assert_eq!(
        peer_client.call("request_get", json!({"id":"review-feedback"}))["error"]["code"],
        "not_found"
    );
    assert_eq!(
        sender_client.call("task_create", create)["error"]["code"],
        "permission_denied"
    );
    let target = json!({"kind":"task","id":id});
    let vacant = peer_client.ok("object_get", target.clone());
    assert!(vacant["responsible_agent"].is_null());
    assert!(vacant.get("agents").is_none());
    assert_eq!(
        peer_client.ok("object_list", {
            let mut args = mine.clone();
            args["count_only"] = json!(true);
            args
        })["count"],
        0
    );
    assert_eq!(
        sender_client.ok("object_list", mine.clone())["items"],
        json!([])
    );
    let team =
        serde_json::to_value(agent::list_teams(&db, &f.home).unwrap()).unwrap()["teams"][0].clone();
    let seat = team["positions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "task_lead" && p["target_id"] == id)
        .unwrap();
    agent::change_team(
        &db,
        &f.home,
        version(&team),
        agent::TeamEdit::Appoint {
            position_id: serde_json::from_value(seat["id"].clone()).unwrap(),
            agent_id: sender_agent.parse().unwrap(),
        },
    )
    .unwrap();
    let assigned = sender_client.ok("object_get", target);
    assert_eq!(assigned["responsible_agent"]["id"], sender_agent);
    assert_eq!(
        sender_client.ok("object_list", mine.clone())["items"],
        json!([listed_task(&task["task"])])
    );
    assert_eq!(
        manager_client.ok("object_list", {
            let mut args = mine.clone();
            args["count_only"] = json!(true);
            args
        })["count"],
        0
    );
    let cli_task = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_ne"))
            .arg("--home")
            .arg(&f.home.root)
            .arg("task")
            .args(args)
            .env("NOENDING_TERMINAL_ID", "sender")
            .env("NOENDING_SESSION_ACCESS", "sender-test-access")
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    assert_eq!(cli_task(&["count", "--assigned"])["data"]["count"], 1);
    assert_eq!(
        cli_task(&["list", "--assigned", "--title", "复核"])["data"]["items"],
        json!([listed_task(&task["task"])])
    );
    for args in [
        vec!["follow", id],
        vec!["unfollow", id],
        vec!["list", "--follow-up"],
        vec!["create", "--title", "无效", "--assigned"],
    ] {
        assert_eq!(cli_task(&args)["error"]["code"], "invalid_arguments");
    }
    assert_eq!(
        sender_client.call("object_list", json!({"kind":"project","assigned":true}))["error"]
            ["code"],
        "invalid_arguments"
    );
    noending_lib::workspace::workstream::archive_workstream(&db, id).unwrap();
    assert_eq!(sender_client.ok("object_list", mine)["items"], json!([]));
    assert_eq!(
        sender_client.ok(
            "object_list",
            json!({"count_only":true,"kind":"task","assigned":true,"scope":"archived"})
        )["count"],
        1
    );
    let all_assigned = json!({"kind":"task","assigned":true,"scope":"all"});
    for (archived, count) in [(true, 0), (false, 1)] {
        noending_lib::workspace::project::set_project_archived(
            &db,
            &sender_archive.project_id,
            archived,
        )
        .unwrap();
        assert_eq!(
            sender_client.ok("object_list", {
                let mut args = all_assigned.clone();
                args["count_only"] = json!(true);
                args
            })["count"],
            count
        );
    }
    noending_lib::lifecycle::archive_session(&db, &sender).unwrap();
    assert_eq!(
        sender_client.ok(
            "object_list",
            json!({"count_only":true,"kind":"task","assigned":true,"scope":"all"})
        )["count"],
        0
    );

    switched.store(true, Ordering::Release);
    assert_eq!(
        manager_client.call("agent_get", json!({}))["error"]["code"],
        "sender_identity_changed"
    );
    peer_client.finish();
    manager_client.finish();
    sender_client.finish();
    public.finish();
}

#[test]
fn history_scope_filters_pages_counts_search_and_rechecks_materials_after_dismissal() {
    use noending_lib::agent::{self, RoleVersion, TeamEdit};
    use noending_lib::domain::SessionMessageRole;
    use rusqlite::params;

    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "manager");
    db.write().execute_batch("
        INSERT INTO projects(id,name,created_at,updated_at) VALUES
            ('a','Project A','now','now'),('b','Project B','now','now'),('archive','Peer archive','now','now');
        INSERT OR IGNORE INTO projects(id,name,created_at,updated_at) VALUES ('noending-system','系统项目','now','now');
        INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES
            ('a','/scope/a','a'),('b','/scope/b','b'),('archive','/scope/peer','archive'),('system-path','/scope/system','noending-system');
        INSERT INTO project_agents(agent_id,project_id,workspace_path_id) VALUES
            ('c3cb0ca1-e78e-4c61-8e8b-c97d80bb492c','archive','archive');
    ").unwrap();
    let conversation = |project: Option<&str>, native: &str| {
        let (s, _) = support::seed_conversation(
            &db,
            AgentTool::Codex,
            native,
            &[support::parsed_message(
                format!("{native}-msg"),
                SessionMessageRole::User,
                format!("needle {native}"),
            )],
        );
        db.write()
            .execute(
                "UPDATE sessions SET workspace_path_id=?1 WHERE id=?2",
                params![project, s.id],
            )
            .unwrap();
        let summary = noending_lib::domain::Summary::single(format!("needle {native}"));
        db.write().execute("INSERT INTO session_contexts(session_id,summary,revision,updated_at) VALUES(?1,?2,1,'now')",
            params![s.id,serde_json::to_string(&summary).unwrap()]).unwrap();
        s.id
    };
    let one = conversation(Some("a"), "A1");
    let two = conversation(Some("a"), "A2");
    let other = conversation(Some("b"), "B");
    let peer = conversation(Some("archive"), "private-peer");
    let system = conversation(Some("system-path"), "system-secret");
    let alone = conversation(None, "unassigned");
    let _host = support::session_desktop(&f.home, &[&one, &two, &alone, &system, &peer, "manager"]);
    let mut ordinary = f.start_as(&one);
    let mut manager = f.start_as("manager");
    let mut unassigned = f.start_as(&alone);
    let message = |id: &str| json!({"id":id});
    let summary = |id: &str| json!({"kind":"session","id":id});
    for hidden in [&other, &peer, &alone, &system] {
        assert_eq!(
            ordinary.call("session_messages", message(hidden))["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            ordinary.call("summary_get", summary(hidden))["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        ordinary.ok("session_messages", message(&two))["messages"][0]["content"],
        "needle A2"
    );
    assert_eq!(
        ordinary.ok("object_list", json!({"count_only":true,"kind":"session"}))["count"],
        2
    );
    assert_eq!(
        unassigned.ok("object_list", json!({"count_only":true,"kind":"session"}))["count"],
        1
    );
    let mut expected = vec![one.clone(), two.clone()];
    expected.sort();
    for tool in ["object_list", "session_search", "summary_search"] {
        let args = if tool == "object_list" {
            json!({"kind":"session","limit":1})
        } else {
            json!({"query":"needle","limit":1})
        };
        let mut next = args.clone();
        let mut ids = vec![];
        loop {
            let page = ordinary.ok(tool, next.clone());
            for item in page["items"].as_array().unwrap() {
                ids.push(
                    item[if tool == "session_search" {
                        "session_id"
                    } else {
                        "id"
                    }]
                    .as_str()
                    .unwrap()
                    .to_owned(),
                );
            }
            let Some(token) = page["next_cursor"].as_str() else {
                break;
            };
            next = args.clone();
            next["cursor"] = json!(token);
        }
        ids.sort();
        assert_eq!(ids, expected, "{tool}");
    }
    let mut system_client = f.start_as(&system);
    assert_eq!(
        system_client.ok("session_messages", message(&system))["messages"][0]["content"],
        "needle system-secret"
    );
    system_client.finish();
    assert_eq!(
        manager.ok("session_messages", message(&system))["messages"][0]["content"],
        "needle system-secret"
    );
    assert_eq!(
        manager.ok(
            "object_get",
            json!({"kind":"project", "id":"noending-system"})
        )["project"]["id"],
        "noending-system"
    );
    assert_eq!(
        manager.ok("session_search", json!({"query":"system-secret"}))["items"][0]["session_id"],
        system
    );
    let context = |id: &str| json!({"kind":"session","id":id,"mode":"regenerate"});
    assert_eq!(
        manager.call("summary_context", context(&other))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        manager.call("session_messages", message(&peer))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        manager.call("summary_get", summary(&peer))["error"]["code"],
        "permission_denied"
    );
    let team =
        serde_json::to_value(agent::list_teams(&db, &f.home).unwrap()).unwrap()["teams"][0].clone();
    assert!(team["positions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["target_id"] == "noending-system"));
    let chief = team["positions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "chief")
        .unwrap();
    assert_eq!(
        manager.ok("session_messages", message(&other))["messages"][0]["content"],
        "needle B"
    );
    assert_eq!(
        manager.ok("summary_get", summary(&other))["summary"]["items"][0]["title"],
        "needle B"
    );
    // This registered agent has never held a position or joined the team.
    let mut guest = f.start_as(&peer);
    support::summary::seed_summary(
        &db,
        "project",
        "b",
        1,
        noending_lib::domain::Summary::single("project summary B"),
    )
    .unwrap();
    assert_eq!(
        guest.ok("summary_get", json!({"kind":"project","id":"b"}))["summary"]["items"][0]["title"],
        "project summary B"
    );
    assert_eq!(
        guest.ok(
            "summary_search",
            json!({"kind":"project","query":"project summary B"})
        )["items"][0]["id"],
        "b"
    );
    let rights = guest.ok("session_permissions", json!({"project":"b"}));
    assert_eq!(rights["project"]["read_history"], true);
    assert_eq!(rights["project"]["manage"], false);
    assert_eq!(
        guest.ok("session_messages", message(&other))["messages"][0]["content"],
        "needle B"
    );
    assert_eq!(
        guest.ok("summary_get", summary(&two))["summary"]["items"][0]["title"],
        "needle A2"
    );
    for tool in ["session_search", "summary_search"] {
        let page = guest.ok(tool, json!({"query":"needle"}));
        let field = if tool == "session_search" {
            "session_id"
        } else {
            "id"
        };
        let found = page["items"].as_array().unwrap();
        assert!(
            found.iter().any(|item| item[field] == other),
            "{tool}: {page}"
        );
        assert!(!found.iter().any(|item| item[field] == alone));
    }
    for (tool, args) in [
        ("session_messages", message("manager")),
        ("summary_get", summary("manager")),
        ("session_messages", message(&alone)),
        ("summary_context", context(&other)),
        ("session_terminals", json!({"session":other})),
        ("project_rename", json!({"id":"b","name":"forbidden"})),
    ] {
        assert_eq!(
            guest.call(tool, args)["error"]["code"],
            "permission_denied",
            "{tool}"
        );
    }
    let cli_read = |actor: &str, id: &str| {
        let output = support::command_as(env!("CARGO_BIN_EXE_ne"), actor)
            .arg("--home")
            .arg(&f.home.root)
            .args(["session", "messages", id])
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    assert_eq!(cli_read(&one, &other)["error"]["code"], "permission_denied");
    assert_eq!(
        cli_read(&one, &two)["data"]["messages"][0]["content"],
        "needle A2"
    );

    db.write()
        .execute_batch(
            "
        INSERT INTO workstreams(id,title,description,visibility,created_at,updated_at)
          VALUES('release','Release','','normal','now','now');
        INSERT INTO workstream_projects(workstream_id,project_id)
          VALUES('release','a'),('release','b'),('release','archive');
    ",
        )
        .unwrap();
    assert_eq!(
        ordinary.ok(
            "object_list",
            json!({"count_only":true,"kind":"task","assigned":true})
        )["count"],
        0
    );
    assert_eq!(
        cli_read(&peer, &other)["data"]["messages"][0]["content"],
        "needle B"
    );
    noending_lib::workspace::project::set_project_archived(&db, "archive", true).unwrap();
    assert_eq!(
        guest.call("session_messages", message(&other))["error"]["code"],
        "permission_denied"
    );
    noending_lib::workspace::project::set_project_archived(&db, "archive", false).unwrap();
    guest.finish();
    let members = json!([{"session_id":one,"wake_method":"desktop"},{"session_id":peer,"wake_method":"desktop"}]);
    db.write()
        .execute(
            "INSERT INTO collaboration_rooms(id,task_id,selected_members,created_at,updated_at)
        VALUES('room','release',?1,'now','now')",
            [members.to_string()],
        )
        .unwrap();
    let mora = serde_json::from_value(chief["members"][0].clone()).unwrap();
    let change_role = |kind: &str, target: Option<&str>, appoint: bool| {
        let team = serde_json::to_value(agent::list_teams(&db, &f.home).unwrap()).unwrap()["teams"]
            [0]
        .clone();
        let position = team["positions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == kind && p["target_id"].as_str() == target)
            .unwrap();
        let id = serde_json::from_value(position["id"].clone()).unwrap();
        let edit = if appoint {
            TeamEdit::Appoint {
                agent_id: mora,
                position_id: id,
            }
        } else {
            TeamEdit::Dismiss {
                agent_id: mora,
                position_id: id,
            }
        };
        agent::change_team(
            &db,
            &f.home,
            RoleVersion {
                id: team["id"].as_str().unwrap().into(),
                revision: team["revision"].as_str().unwrap().into(),
            },
            edit,
        )
        .unwrap();
    };
    change_role("chief", None, false);
    change_role("task_lead", Some("release"), true);
    assert_eq!(
        manager.ok("session_messages", message(&one))["messages"][0]["content"],
        "needle A1"
    );
    for readable in [&two, &other] {
        manager.ok("session_messages", message(readable));
        manager.ok("summary_get", summary(readable));
    }
    for hidden in [&alone, &peer] {
        assert_eq!(
            manager.call("session_messages", message(hidden))["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            manager.call("summary_get", summary(hidden))["error"]["code"],
            "permission_denied"
        );
    }
    let task = manager.ok("object_get", json!({"kind":"task","id":"release"}));
    let agent_card = manager.ok("agent_get", json!({"id":mora}));
    let lead = json!({"id":mora,"name":agent_card["name"]});
    assert!(lead["name"].is_string());
    assert_eq!(task["responsible_agent"], lead);
    assert!(task.get("agents").is_none());
    assert_eq!(
        task["projects"],
        json!([{"id":"a","name":"Project A"},{"id":"b","name":"Project B"}])
    );
    assert_eq!(
        manager.ok("object_get", json!({"kind":"project","id":"a"}))["project"]["id"],
        "a"
    );
    let first_member = json!([{"session_id":"manager","wake_method":"desktop"}]);
    db.write()
        .execute(
            "UPDATE collaboration_rooms SET selected_members=?1 WHERE id='room'",
            [first_member.to_string()],
        )
        .unwrap();
    db.write()
        .execute_batch(
            "
        INSERT INTO collaboration_runs(id,room_id,status,started_at)
          VALUES('old','room','stopped','now'),('new','room','stopped','now');
        INSERT INTO collaboration_messages(id,room_id,run_id,seq,kind,body,created_at)
          VALUES('first','room','old',1,'text','older decision','now'),
                ('second','room','new',2,'text','later decision','now');
        INSERT INTO collaboration_run_members(run_id,session_id,wake_method)
          VALUES('new','manager','desktop');
    ",
        )
        .unwrap();
    let extraction = json!({"kind":"task","id":"release","mode":"regenerate"});
    assert_eq!(
        manager.call("summary_context", extraction.clone())["error"]["code"],
        "permission_denied"
    );
    db.write().execute("INSERT INTO collaboration_run_members(run_id,session_id,wake_method) VALUES('old','manager','desktop')",[]).unwrap();
    let material = manager.ok("summary_context", extraction);
    let records = manager.ok(
        "summary_input",
        json!({"context_id":material["context_id"],"input":material["inputs"][0]["name"]}),
    );
    assert_eq!(
        records["records"][0]["record"]["projects"],
        json!(["a", "b"])
    );
    assert_eq!(records["records"][1]["record"]["content"], "older decision");
    db.write()
        .execute(
            "DELETE FROM collaboration_run_members WHERE run_id='old' AND session_id='manager'",
            [],
        )
        .unwrap();
    let id = material["context_id"].as_str().unwrap();
    assert_eq!(
        manager.call(
            "summary_input",
            json!({"context_id":id,"input":"task-release.jsonl","query":"older"})
        )["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        manager.call(
            "summary_submit",
            json!({"context_id":id,"reply":{"status":"skipped"},"results":{}})
        )["error"]["code"],
        "permission_denied"
    );
    db.write()
        .execute(
            "INSERT INTO workstream_context_state(workstream_id,processed_through_seq)
        VALUES('release',1) ON CONFLICT(workstream_id) DO UPDATE SET processed_through_seq=1",
            [],
        )
        .unwrap();
    let incremental = manager.ok(
        "summary_context",
        json!({"kind":"task","id":"release","mode":"update"}),
    );
    let page = manager.ok(
        "summary_input",
        json!({"context_id":incremental["context_id"],"input":"task-release.jsonl"}),
    );
    assert_eq!(page["records"][1]["record"]["content"], "later decision");
    assert!(!page.to_string().contains("older decision"));
    for path in ["/scope/a", "/scope/peer"] {
        assert_eq!(
            manager.ok(
                "object_list",
                json!({"count_only":true,"kind":"task","path":path})
            )["count"],
            0
        );
    }
    change_role("task_lead", Some("release"), false);
    change_role("project_lead", Some("b"), true);
    let c = manager.ok("summary_context", context(&other));
    let input = json!({"context_id":c["context_id"],"input":c["inputs"][0]["name"]});
    assert!(manager.ok("summary_input", input.clone())["records"].is_array());
    assert_eq!(
        ordinary.call("summary_input", input.clone())["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        manager.ok("session_messages", message(&other))["messages"][0]["content"],
        "needle B"
    );
    assert_eq!(
        manager.ok("session_messages", message(&one))["messages"][0]["content"],
        "needle A1"
    );
    assert_eq!(
        manager.call("session_messages", message(&peer))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        manager.ok("object_get", json!({"kind":"task","id":"release"}))["task"]["id"],
        "release"
    );
    assert_eq!(
        manager
            .ok("object_get", json!({"kind":"task","id":"release"}))
            .get("responsible_agent"),
        Some(&Value::Null)
    );
    let project_detail = manager.ok("object_get", json!({"kind":"project","id":"b"}));
    assert_eq!(project_detail["responsible_agent"], lead);
    let output = support::command_as(env!("CARGO_BIN_EXE_ne"), "manager")
        .arg("--home")
        .arg(&f.home.root)
        .args(["project", "show", "b"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let cli: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli["data"]["responsible_agent"], lead);
    change_role("project_lead", Some("b"), false);
    assert_eq!(
        manager.call("summary_input", input)["error"]["code"],
        "permission_denied"
    );
    manager.finish();
    ordinary.finish();
    unassigned.finish();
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
                ("mailbox_read", "sender_authority.assignment"),
                ("mailbox_send", "task_id"),
                ("mailbox_send", "mailbox_peers"),
                ("mailbox_mark", "revision"),
                ("workspace_tools", "team management"),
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
fn team_membership_rechecks_the_chief_and_shares_cli_mcp_receipts() {
    use noending_lib::agent::{change_team, TeamEdit};
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "manager");
    let member = db.get_setting("agent.preset.ned.id").unwrap().unwrap();
    let peer = db
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "peer",
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let _host = support::session_desktop(&f.home, &["manager", &peer]);
    let mut manager = f.start_as("manager");
    let mut ordinary = f.start_as(&peer);
    let cli = |args: &[&str]| {
        let mut command = support::command_as(env!("CARGO_BIN_EXE_ne"), "manager");
        let output = command
            .args(["--home", f.home.root.to_str().unwrap(), "team"])
            .args(args)
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let before = manager.ok("team_show", json!({}));
    let revision = before["revision"].as_str().unwrap();
    assert!(before["member_ids"]
        .as_array()
        .unwrap()
        .contains(&json!(member)));
    let chief = &before["positions"][0];
    let incumbent = &chief["members"][0];
    let remove =
        json!({"action":"remove","agent_id":member,"revision":revision,"request_id":"remove"});
    assert_eq!(
        ordinary.call("team_member", remove.clone())["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        cli(&["remove-member", &member])["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(
        manager.call(
            "team_member",
            json!({"action":"remove","agent_id":incumbent,"revision":revision})
        )["error"]["code"],
        "operation_rejected"
    );
    assert_eq!(
        manager.call(
            "team_member",json!({"action":"remove","agent_id":member,"revision":revision,"file_permissions":{"vault":true}})
        )["error"]["code"],
        "invalid_arguments"
    );
    let removed = cli(&[
        "remove-member",
        &member,
        "--revision",
        revision,
        "--request-id",
        "remove",
    ]);
    assert_eq!(removed["ok"], true, "{removed}");
    assert_eq!(
        removed["data"],
        json!({"action":"remove_member","agent_id":member,"request_id":"remove"})
    );
    let replay = manager.call("team_member", remove.clone());
    assert_eq!(replay["request_id"], "remove");
    assert_eq!(
        replay["data"],
        json!({"action":"remove_member","agent_id":member})
    );
    let current = manager.ok("team_show", json!({}));
    assert!(!current["member_ids"]
        .as_array()
        .unwrap()
        .contains(&json!(member)));
    assert_eq!(current["positions"], before["positions"]);
    assert_eq!(
        manager.call("team_member", {
            let mut changed = remove.clone();
            changed["action"] = json!("add");
            changed
        })["error"]["code"],
        "request_conflict"
    );
    assert_eq!(
        manager.call(
            "team_member",
            json!({"action":"add","agent_id":member,"revision":revision})
        )["error"]["code"],
        "operation_rejected"
    );
    let add =
        json!({"action":"add","agent_id":member,"revision":current["revision"],"request_id":"add"});
    assert_eq!(
        ordinary.call("team_member", add.clone())["error"]["code"],
        "permission_denied"
    );
    let added = manager.ok("team_member", add.clone());
    assert_eq!(added, json!({"action":"add_member","agent_id":member}));
    assert_eq!(
        cli(&[
            "add-member",
            &member,
            "--revision",
            current["revision"].as_str().unwrap(),
            "--request-id",
            "add"
        ])["data"],
        json!({"action":"add_member","agent_id":member,"request_id":"add"})
    );
    let restored = manager.ok("team_show", json!({}));
    assert_eq!(
        restored["member_ids"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|id| **id == member)
            .count(),
        1
    );
    assert_eq!(restored["positions"], before["positions"]);
    let after = change_team(
        &db,
        &f.home,
        serde_json::from_value(json!({
            "id":restored["id"],"revision":restored["revision"]
        }))
        .unwrap(),
        TeamEdit::Dismiss {
            agent_id: serde_json::from_value(incumbent.clone()).unwrap(),
            position_id: serde_json::from_value(chief["id"].clone()).unwrap(),
        },
    )
    .unwrap();
    let latest = serde_json::to_value(after).unwrap();
    assert_eq!(
        manager.call("team_member", add)["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        manager.call(
            "team_member",
            json!({"action":"remove","agent_id":member,"revision":latest["revision"]})
        )["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        manager.ok("team_show", json!({}))["member_ids"],
        restored["member_ids"]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn external_membership_catalog_requires_a_verified_origin() {
    let f = Fixture::new();
    let db = std::sync::Arc::new(Db::open(&f.home.db_path).unwrap());
    support::workspace_manager(&db, &f.home, "manager");
    let team =
        serde_json::to_value(noending_lib::agent::list_teams(&db, &f.home).unwrap()).unwrap();
    let member = db.get_setting("agent.preset.ned.id").unwrap().unwrap();
    let _host = noending_lib::session_control::DesktopHost::start_with_external_sessions(
        &f.home,
        db,
        |_, _| unreachable!(),
        || {},
    )
    .unwrap();
    let mut command = f.command(env!("CARGO_BIN_EXE_ne"));
    command.env("NOENDING_EXTERNAL_HOST", "codex");
    let mut client = Client::start(command);
    let catalog = client.request("tools/list", json!({}));
    let catalog = catalog["result"]["tools"].as_array().unwrap();
    assert!(catalog.iter().all(|t| t["name"] != "agent_session_start"));
    for (tool, args) in [
        (
            "agent_session_start",
            json!({"agent_id":member,"tool":"codex","message":"未验证外部来源"}),
        ),
        (
            "team_member",
            json!({"action":"add","agent_id":member,"revision":team["teams"][0]["revision"]}),
        ),
        (
            "team_update",
            json!({"revision":team["teams"][0]["revision"],"name":"rejected"}),
        ),
        (
            "team_update_position",
            json!({"revision":team["teams"][0]["revision"],"position_id":team["teams"][0]["positions"][0]["id"],"description":"rejected"}),
        ),
        ("agent_health", json!({"id":member})),
        ("agent_templates", json!({})),
        ("agent_session_status", json!({"id":"other"})),
        (
            "object_archive",
            json!({"kind":"task","id":"other","archived":true}),
        ),
        ("session_permissions", json!({})),
    ] {
        let (via, arguments) = match tool {
            "session_permissions" => (tool, args),
            "agent_health" | "agent_templates" | "agent_session_status" => {
                ("workspace_read", json!({"name":tool,"arguments":args}))
            }
            _ => ("workspace_write", json!({"name":tool,"arguments":args})),
        };
        let reply = client.call_with_meta(via, arguments, Some(json!({"threadId":"manager"})));
        assert_eq!(
            reply["error"]["code"], "desktop_unavailable",
            "{tool}: {reply}"
        );
    }
}

#[test]
fn agent_session_start_shares_one_verified_launch_with_cli_and_preserves_private_history() {
    use noending_lib::{
        agent,
        session_control::{ControlCommand, DesktopHost},
        storage::new_id,
        workspace::project,
    };
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    let caller = new_id();
    support::workspace_manager(&db, &f.home, &caller);
    let chief = db.get_setting("agent.preset.mora.id").unwrap().unwrap();
    let member = db.get_setting("agent.preset.ned.id").unwrap().unwrap();
    let archive = agent::directory(&f.home)
        .join(&member)
        .canonicalize()
        .unwrap();
    let (path, project): (String, String) = db
        .read()
        .query_row(
            "SELECT workspace_path_id,project_id FROM project_agents WHERE agent_id=?1",
            [&member],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let previous = db
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "private-history",
            None,
            archive.to_str(),
            Some(&path),
            None,
            None,
            None,
        )
        .unwrap()
        .0;

    // A terminal handle is deliberately different from its verified session identity.
    let identity = json!({"session_id":caller,"identity_revision":0,"agent_id":chief});
    let (tx, rx) = mpsc::channel();
    let binding = std::sync::Arc::new(std::sync::Mutex::new(json!([])));
    let current = binding.clone();
    let _host = DesktopHost::start(&f.home, move |command, terminal| match command {
        ControlCommand::VerifyAgentSession { access }
            if terminal.as_deref() == Some("dispatch-terminal")
                && access == "test-access-dispatch-terminal" =>
        {
            Ok(identity.clone())
        }
        ControlCommand::List { session: None } => {
            Ok(json!({"items":current.lock().unwrap().clone()}))
        }
        ControlCommand::Start(options) => {
            let id = new_id();
            tx.send((id.clone(), options)).unwrap();
            Ok(json!({"launch":{"terminal_id":id},"session_id":null,"binding":"pending"}))
        }
        _ => panic!("unexpected desktop operation {command:?}"),
    })
    .unwrap();
    let mut client = f.start_as("dispatch-terminal");
    let message = "复核发布记录\n按原文保留 $() 和空格";
    let args =
        json!({"agent_id":member,"tool":"codex","message":message,"request_id":"dispatch-once"});
    let start = client.ok("agent_session_start", args.clone());
    let (id, options) = rx.try_recv().unwrap();
    assert_eq!(
        start,
        json!({"launch":{"terminal_id":id},"session_id":null,"binding":"pending"})
    );
    let status = json!({"id":"dispatch-once"});
    for (live, sid, expected) in [
        (true, None, "pending"),
        (true, Some(&caller), "failed"),
        (true, Some(&previous), "bound"),
        (false, Some(&previous), "ended"),
    ] {
        *binding.lock().unwrap() = json!([{"terminal_id":"other","live":true,"session_id":caller},{"terminal_id":id,"live":live,"session_id":sid,"cwd":archive}]);
        assert_eq!(
            client.ok("agent_session_status", status.clone()),
            json!({"binding":expected})
        );
    }
    *binding.lock().unwrap() = json!([]);
    assert_eq!(
        client.ok("agent_session_status", status.clone()),
        json!({"binding":"unavailable"})
    );
    assert_eq!(
        client.call("agent_session_status", json!({"id":"not-my-launch"}))["error"]["code"],
        "not_found"
    );
    assert_eq!(options.tool, "codex");
    assert!(options.runtime.is_none());
    assert_eq!(PathBuf::from(options.cwd).canonicalize().unwrap(), archive);
    let prompt = options.message.unwrap();
    assert!(
        prompt.contains(&caller) && prompt.contains(&chief) && prompt.ends_with(message),
        "{prompt}"
    );
    assert!(!prompt.contains("dispatch-terminal"));

    let status_output = support::command_as(env!("CARGO_BIN_EXE_ne"), "dispatch-terminal")
        .arg("--home")
        .arg(&f.home.root)
        .args(["agent", "session-status", "dispatch-once"])
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&status_output.stdout).unwrap();
    assert_eq!(
        response["data"],
        json!({"binding":"unavailable"}),
        "{response}"
    );
    let file = f.root.join("调度 内容.txt");
    std::fs::write(&file, message).unwrap();
    for (flag, value) in [("--message", message), ("--file", file.to_str().unwrap())] {
        let output = support::command_as(env!("CARGO_BIN_EXE_ne"), "dispatch-terminal")
            .args([
                "--home",
                f.home.root.to_str().unwrap(),
                "agent",
                "start",
                &member,
                "--tool",
                "codex",
                flag,
                value,
                "--request-id",
                "dispatch-once",
            ])
            .output()
            .unwrap();
        let replay: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success(), "{replay}");
        assert_eq!(replay["data"]["launch"], start["launch"]);
        assert_eq!(replay["data"]["request_id"], "dispatch-once");
    }
    let mut changed = args.clone();
    changed["message"] = json!("另一份任务");
    assert_eq!(
        client.call("agent_session_start", changed)["error"]["code"],
        "request_conflict"
    );

    for (key, value) in [
        ("cwd", json!(archive)),
        ("runtime", json!({})),
        ("session_id", json!(previous)),
        ("sender_agent_id", json!(member)),
        ("from_session_id", json!(previous)),
        ("member_origin", json!({})),
    ] {
        let mut forged = args.clone();
        forged[key] = value;
        let result = client.call("agent_session_start", forged);
        assert_eq!(
            result["error"]["code"], "invalid_arguments",
            "{key}: {result}"
        );
    }
    for (tool, input) in [
        (
            "session_start",
            json!({"tool":"codex","cwd":archive,"message":message}),
        ),
        ("session_resume", json!({"id":previous})),
        ("session_messages", json!({"id":previous})),
    ] {
        let result = client.call(tool, input);
        assert_eq!(
            result["error"]["code"], "permission_denied",
            "{tool}: {result}"
        );
    }

    project::set_project_archived(&db, &project, true).unwrap();
    assert_eq!(
        client.call("agent_session_start", args.clone())["error"]["code"],
        "permission_denied"
    );
    project::set_project_archived(&db, &project, false).unwrap();
    assert_eq!(client.ok("agent_session_start", args.clone()), start);
    let moved = f.root.join("unavailable-profile");
    std::fs::rename(&archive, &moved).unwrap();
    let mut unavailable = args.clone();
    unavailable["request_id"] = json!("missing-archive");
    let denied = client.call("agent_session_start", unavailable);
    assert_eq!(denied["error"]["code"], "permission_denied", "{denied}");
    assert!(!archive.exists());
    std::fs::rename(moved, &archive).unwrap();

    let team = client.ok("team_show", json!({}));
    client.ok(
        "team_member",
        json!({"action":"remove","agent_id":member,"revision":team["revision"]}),
    );
    assert_eq!(
        client.call("agent_session_status", status)["error"]["code"],
        "permission_denied"
    );
    for request in ["dispatch-once", "after-removal"] {
        let mut removed = args.clone();
        removed["request_id"] = json!(request);
        assert_eq!(
            client.call("agent_session_start", removed)["error"]["code"],
            "permission_denied"
        );
    }
    assert!(
        rx.try_recv().is_err(),
        "a retry or a denied operation launched another terminal"
    );
    client.finish();
}

#[path = "support/team_preflight.rs"]
mod team_preflight;

#[test]
fn task_space_five_connected_sessions_reuse_one_requirement_and_review_the_delivered_version() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "chief");
    let actors = ["chief", "dev", "design", "docs", "qa"];
    for id in &actors[1..] {
        db.write()
            .execute(
                "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
            VALUES(?1,'codex',?1,'jsonl',?1)",
                [id],
            )
            .unwrap();
    }
    let host = support::session_desktop(&f.home, &actors);
    let [mut chief, mut dev, mut design, mut author, mut qa] = actors.map(|s| {
        let program = std::ffi::OsStr::new(env!("CARGO_BIN_EXE_ne"));
        let mut cmd = support::restricted_session_command(&f.home, &host, program, s);
        cmd.args(["--home", f.home.root.to_str().unwrap(), "mcp", "serve"]);
        Client::start(cmd)
    });
    let task = chief.ok(
        "workspace_write",
        json!({"name":"task_create","arguments":{"title":"任务协作与验收"}}),
    )["task"]["id"]
        .clone();
    let [backend, ui] = ["实现查询", "核对界面"].map(|title| {
        chief.ok(
            "workspace_write",
            json!({"name":"task_item_create","arguments":{"task":task,"content":{"title":title}}}),
        )["id"]
            .clone()
    });
    let read = |q: Value| json!({"name":"task_space_read","arguments":{"task":task,"query":q}});
    let write = |a: Value| json!({"name":"task_space_write","arguments":{"task":task,"action":a}});
    let doc = author.ok(
        "workspace_write",
        write(json!({"kind":"save_document","title":"计划","body":"v1","item_ids":[backend,ui]})),
    )["id"]
        .clone();
    let claim = |id: &Value| {
        write(json!({"kind":"claim","item_id":id,"executor_id":null,"assignment_version":0}))
    };
    dev.ok("workspace_write", claim(&backend));
    design.ok("workspace_write", claim(&ui));
    chief.ok(
        "workspace_write",
        write(json!({"kind":"configure","status":"paused"})),
    );
    let handoff = write(
        json!({"kind":"handoff","item_id":backend,"assignment_version":1,"executor_id":"dev","target_id":"qa","text":"已实现，待联测"}),
    );
    assert_eq!(dev.call("workspace_write", handoff.clone())["ok"], false);
    author.ok("workspace_write",write(json!({"kind":"save_document","id":doc,"base_version":1,"title":"计划","body":"按交付版本复测","item_ids":[backend,ui]})));
    let requirements = read(json!({"kind":"document","id":doc}));
    for client in [&mut dev, &mut design, &mut qa, &mut chief] {
        let shared = client.ok("workspace_read", requirements.clone());
        assert_eq!(shared["version"], 2);
        assert_eq!(shared["body"], "按交付版本复测");
    }
    chief.ok(
        "workspace_write",
        write(json!({"kind":"configure","status":"active"})),
    );
    assert_eq!(dev.ok("workspace_write", handoff)["notification"], "sent");
    assert_eq!(qa.ok("mailbox_list", json!({}))["unread"], 1);
    qa.ok(
        "workspace_write",
        write(json!({"kind":"claim","item_id":backend,"executor_id":"dev","assignment_version":2})),
    );
    let submit = |id: &Value, version: &str| {
        write(
            json!({"kind":"submit","item_id":id,"version":version,"text":"交付","document_id":doc,"document_version":2}),
        )
    };
    let review = |id: &Value, delivery: &Value, approved: bool| {
        write(json!({"kind":"review","item_id":id,
        "submission_id":delivery["activity_id"],"approved":approved,"text":if approved {"通过"}else{"补充联测"}}))
    };
    let first = qa.ok("workspace_write", submit(&backend, "r1"));
    chief.ok("workspace_write", review(&backend, &first, false));
    let second = qa.ok("workspace_write", submit(&backend, "r2"));
    let ux = design.ok("workspace_write", submit(&ui, "r2"));
    author.ok("workspace_write",write(json!({"kind":"save_document","id":doc,"base_version":2,"title":"计划","body":"下一轮"})));
    assert_eq!(
        chief.call("workspace_write", review(&backend, &first, true))["ok"],
        false
    );
    let state = chief.ok(
        "workspace_read",
        read(json!({"kind":"overview","item_id":backend})),
    );
    let evidence = &state["items"][0]["submission"]["data"];
    assert_eq!(chief.ok("workspace_read",read(json!({"kind":"document","id":evidence["document_id"],"version":evidence["document_version"]})))["body"],"按交付版本复测");
    chief.ok("workspace_write", review(&backend, &second, true));
    chief.ok("workspace_write", review(&ui, &ux, true));
    chief.ok(
        "workspace_write",
        write(json!({"kind":"configure","status":"completed"})),
    );
    for client in [&mut chief, &mut dev, &mut design, &mut author, &mut qa] {
        let done = client.ok("workspace_read", read(json!({"kind":"overview"})));
        assert_eq!(done["counts"]["completed"], 2);
        assert_eq!(done["status"], "completed");
        client.finish();
    }
}
