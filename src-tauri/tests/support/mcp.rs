//! Shared stdio client for process-boundary tests.
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
pub struct Client {
    pub child: Child,
    pub input: Option<ChildStdin>,
    output: Receiver<Value>,
    pending: HashMap<Value, Value>,
    serial: u32,
}
impl Client {
    pub fn for_session(
        exe: impl AsRef<std::ffi::OsStr>,
        home: &std::path::Path,
        session: &str,
    ) -> Self {
        let mut command = super::command_as(exe, session);
        command.arg("--home").arg(home).args(["mcp", "serve"]);
        Self::start(command)
    }
    pub fn start(command: Command) -> Self {
        let external = command
            .get_envs()
            .any(|(key, value)| key == "NOENDING_EXTERNAL_HOST" && value.is_some());
        let (client, initialized) = Self::connect(command);
        if let Some(guidance) = initialized["result"]["instructions"].as_str() {
            assert!(guidance.contains("inbox_receive") && guidance.contains("workspace_tools"));
            assert!(guidance.contains("复杂工作") && guidance.contains("持续跟进"));
            assert!(guidance.contains("并行") && guidance.contains("协作"));
            assert!(guidance.contains("📩") && guidance.contains("想法"));
            assert!(guidance.chars().count() <= 90);
            for term in [
                "默认用接口",
                "用户本次明确授权",
                "核心数据库",
                "恢复快照",
                "身份凭证",
            ] {
                assert!(guidance.contains(term), "missing guidance for {term}");
            }
        } else {
            assert!(!external);
        }
        client
    }
    pub fn connect(mut command: Command) -> (Self, Value) {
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
        client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        (client, initialized)
    }
    pub fn send(&mut self, value: Value) {
        writeln!(self.input.as_mut().unwrap(), "{value}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }
    pub fn begin(&mut self, method: &str, params: Value) -> Value {
        self.serial += 1;
        let id = json!(self.serial);
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        id
    }
    pub fn response(&mut self, id: Value) -> Value {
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
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.begin(method, params);
        self.response(id)
    }
    pub fn call(&mut self, name: &str, arguments: Value) -> Value {
        // Exercise the same on-demand envelope as an embedded host. Direct tools
        // remain direct and malformed public calls use request() below.
        let via = match name {
            "idea_list"
            | "idea_get"
            | "object_list"
            | "object_get"
            | "project_resolve"
            | "session_search"
            | "session_messages"
            | "session_start_status"
            | "session_resolve"
            | "session_terminals"
            | "freshness"
            | "schedule_list"
            | "mailbox_peers"
            | "task_get"
            | "task_targets"
            | "task_projects"
            | "task_list" => "workspace_read",
            "idea_create" | "idea_update" | "upgrade_install" | "session_resume"
            | "session_start" | "schedule_create" | "task_create" | "task_update"
            | "task_transfer" | "item_create" | "item_update" | "task_review" | "task_assign"
            | "task_merge" | "task_close" | "task_report" | "task_append" | "task_stop" => {
                "workspace_write"
            }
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
    pub fn call_with_meta(&mut self, name: &str, arguments: Value, meta: Option<Value>) -> Value {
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
    pub fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let value = self.call(name, arguments);
        assert_eq!(value["ok"], true, "{name}: {value}");
        value["data"].clone()
    }
    pub fn finish(&mut self) {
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
