//! One serialized JSON-RPC stream per panel. A stalled pipe must not block
//! another panel or prevent shutdown from terminating the process.
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        mpsc::{self, SyncSender},
        Mutex,
    },
    time::Duration,
};

const MAX_LINE: u64 = 32 * 1024 * 1024;
const IO_ERROR: &str = "MCP 服务已断开或响应格式错误";
type Reply = Result<Value, String>;
type Job = (Value, SyncSender<Reply>);

pub(super) struct Server {
    child: Mutex<Child>,
    queue: SyncSender<Job>,
}

impl Server {
    pub fn start(command: &mut Command) -> Result<Self, String> {
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(command, 0x08000000);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(command, 0);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "无法启动已授权的 MCP 程序，请检查路径和运行环境")?;
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (queue, jobs) = mpsc::sync_channel::<Job>(16);
        let server = Self {
            child: Mutex::new(child),
            queue,
        };
        std::thread::Builder::new()
            .name("panel-mcp".into())
            .spawn(move || {
                let mut pipe = Pipe { input, output };
                for (request, reply) in jobs {
                    let result = pipe.exchange(request);
                    let failed = result.is_err();
                    let _ = reply.send(result);
                    if failed {
                        break;
                    }
                }
            })
            .map_err(|_| "无法建立 MCP 通信线程")?;
        Ok(server)
    }

    pub fn rpc(&self, method: &str, params: Value) -> Reply {
        let mut request = json!({"jsonrpc":"2.0","method":method,"params":params});
        if !method.starts_with("notifications/") {
            request["id"] = json!(uuid::Uuid::new_v4());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.queue
            .try_send((request, tx))
            .map_err(|_| "MCP 服务已断开或请求过多")?;
        rx.recv_timeout(Duration::from_secs(15))
            .map_err(|_| "MCP 服务无响应，请重新连接")?
    }

    pub fn stop(&self) {
        if let Ok(mut child) = self.child.lock() {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn command(directory: &str, start: &[String]) -> Result<Command, String> {
    let name = start
        .first()
        .filter(|n| !n.is_empty())
        .ok_or("缺少 MCP 启动程序")?;
    let path = Path::new(name);
    let program = if path.is_absolute() {
        path.to_owned()
    } else if path.components().count() == 1 {
        crate::platform::exec_resolver::resolve_executable(name)
            .ok_or("请配置可执行程序的绝对路径")?
    } else {
        return Err("请使用可执行程序的绝对路径".into());
    };
    if !program.is_absolute() || !Path::new(directory).is_absolute() {
        return Err("无效的 MCP 启动路径".into());
    }
    #[cfg(windows)]
    if !program
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
    {
        return Err("请直接配置 .exe 程序".into());
    }
    let mut cmd = Command::new(program);
    cmd.args(&start[1..]).current_dir(directory).env_clear();
    for key in [
        "PATH",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "SystemRoot",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "EXCALIDRAW_LIVE_HOME",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    Ok(cmd)
}

struct Pipe {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Pipe {
    fn send(&mut self, message: &Value) -> Result<(), String> {
        let mut line = serde_json::to_vec(message).map_err(|_| IO_ERROR)?;
        if line.len() as u64 >= MAX_LINE {
            return Err("MCP 请求过大".into());
        }
        line.push(b'\n');
        self.input.write_all(&line).map_err(|_| IO_ERROR.into())
    }

    fn exchange(&mut self, request: Value) -> Reply {
        self.send(&request)?;
        let Some(id) = request.get("id") else {
            return Ok(Value::Null);
        };
        loop {
            let mut line = Vec::new();
            (&mut self.output)
                .take(MAX_LINE)
                .read_until(b'\n', &mut line)
                .map_err(|_| IO_ERROR)?;
            if line.last() != Some(&b'\n') {
                return Err(IO_ERROR.into());
            }
            let mut message: Value = serde_json::from_slice(&line).map_err(|_| IO_ERROR)?;
            if message["jsonrpc"] != "2.0" {
                return Err(IO_ERROR.into());
            }
            if let Some(method) = message["method"].as_str() {
                if let Some(peer_id) = message.get("id") {
                    let mut response = json!({"jsonrpc":"2.0","id":peer_id});
                    if method == "ping" {
                        response["result"] = json!({});
                    } else {
                        response["error"] = json!({"code":-32601,"message":"Unsupported"});
                    }
                    self.send(&response)?;
                }
                continue;
            }
            if message.get("id") != Some(id) || message.get("result").is_none() {
                return Err("MCP 请求失败，请检查应用版本和授权配置".into());
            }
            return Ok(message["result"].take());
        }
    }
}
