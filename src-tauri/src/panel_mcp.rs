//! A panel owns an independent stdio process. The frame never receives its
//! session handle, command line, or a general MCP/desktop transport.
mod stdio;
#[cfg(test)]
mod tests;

use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Mutex,
    },
};
use stdio::Server;

const LIVE: &str = "ui://excalidraw-live/board.html";
const MIME: &str = "text/html;profile=mcp-app";
type Reply = Result<Value, String>;

#[derive(Deserialize, PartialEq)]
struct App {
    id: String,
    kind: String,
    directory: String,
    start: Vec<String>,
    url: String,
}

// The display name may change without invalidating a running app.
fn trusted(id: &str) -> Result<(App, String), String> {
    let value = crate::workbench::trusted_app(id)?;
    let name = value["name"].as_str().ok_or("应用缺少名称")?.to_owned();
    let app: App = serde_json::from_value(value).map_err(|_| "MCP 应用缺少启动配置")?;
    if app.id != id || app.kind != "mcp" || !app.url.starts_with("ui://") {
        return Err("无效的 MCP 应用配置".into());
    }
    Ok((app, name))
}

struct Session {
    app: App,
    panel: String,
    server: Server,
    tools: HashSet<String>,
}

static STOPPING: AtomicBool = AtomicBool::new(false);
static SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Session>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn app_tools(list: &Value, uri: &str) -> HashSet<String> {
    list["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            let ui = &tool["_meta"]["ui"];
            let name = tool["name"].as_str()?;
            // Do not silently make default/model tools callable from an iframe.
            let app_only = ui["visibility"] == json!(["app"]);
            let scoped = ui.get("resourceUri").is_none_or(|value| value == uri);
            (app_only && scoped && (uri != LIVE || name == "board_sync")).then(|| name.to_string())
        })
        .collect()
}

fn connect(server: &Server, uri: &str, target: &str) -> Result<(HashSet<String>, Value), String> {
    let init = server.rpc(
        "initialize",
        json!({
            "protocolVersion":"2025-11-25",
            "clientInfo":{"name":"NoEnding","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"extensions":{"io.modelcontextprotocol/ui":{"mimeTypes":[MIME]}}}
        }),
    )?;
    if !matches!(
        init["protocolVersion"].as_str(),
        Some("2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05")
    ) {
        return Err("MCP 协议版本不兼容".into());
    }
    server.rpc("notifications/initialized", json!({}))?;
    let tools = if init["capabilities"].get("tools").is_some() {
        app_tools(&server.rpc("tools/list", json!({}))?, uri)
    } else {
        HashSet::new()
    };
    let mut resource = server.rpc("resources/read", json!({"uri":uri}))?;
    let item = &mut resource["contents"][0];
    if item["uri"] != uri || item["mimeType"] != MIME || !item["text"].is_string() {
        return Err("应用未返回已授权的 MCP App HTML 资源".into());
    }
    let mut result = json!({"live":uri == LIVE});
    result["html"] = item["text"].take();
    if uri == LIVE {
        if !tools.contains("board_sync") {
            return Err("Live 缺少画布同步能力".into());
        }
        let mut args = json!({});
        if target.len() == 20
            && target
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        {
            args["board"] = json!(target);
        }
        loop {
            let seed = server.rpc("tools/call", json!({"name":"open_board","arguments":args}))?;
            if seed["isError"] != true && seed["structuredContent"]["liveBoard"].is_string() {
                result["input"] = args;
                result["seed"] = seed;
                break;
            }
            if args.get("board").is_none() {
                return Err("无法打开画布库".into());
            }
            // A saved target can have been removed since the last mount.
            args = json!({});
        }
    }
    Ok((tools, result))
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Open {
        panel_id: String,
        app_id: String,
        #[serde(default)]
        target: String,
    },
    Call {
        panel_id: String,
        session: String,
        name: String,
        arguments: Value,
    },
    Close {
        panel_id: String,
        session: String,
    },
}

fn remove(key: &str) {
    let removed = SESSIONS.lock().unwrap().remove(key);
    if let Some(panel) = removed {
        panel.server.stop();
    }
}

fn authorized(key: &str, panel_id: &str) -> Result<(Arc<Session>, String), String> {
    let s = SESSIONS
        .lock()
        .unwrap()
        .get(key)
        .cloned()
        .ok_or("面板连接已关闭")?;
    if s.panel != panel_id {
        return Err("面板连接不匹配".into());
    }
    match trusted(&s.app.id) {
        Ok((config, name)) if config == s.app => Ok((s, name)),
        _ => {
            remove(key);
            Err("应用授权已失效，请重新打开".into())
        }
    }
}

pub(super) fn citation_source(key: &str, panel_id: &str) -> Reply {
    let (s, name) = authorized(key, panel_id)?;
    Ok(json!({"id": s.app.id, "name": name}))
}

fn dispatch(request: Value) -> Reply {
    let request: Request = serde_json::from_value(request).map_err(|_| "无效的 MCP 面板请求")?;
    match request {
        Request::Open {
            panel_id,
            app_id,
            target,
        } => {
            if STOPPING.load(Ordering::Acquire) {
                return Err("工作台正在退出".into());
            }
            let (app, _) = trusted(&app_id)?;
            let server = Server::start(&mut stdio::command(&app.directory, &app.start)?)?;
            let (tools, mut result) = connect(&server, &app.url, &target)?;
            let key = uuid::Uuid::new_v4().to_string();
            result["session"] = json!(key);
            // Register before the final authorization check so revocation racing
            // with the handshake cannot leave a stale process in the registry.
            let session = Arc::new(Session {
                app,
                panel: panel_id,
                server,
                tools,
            });
            {
                let mut sessions = SESSIONS.lock().unwrap();
                if STOPPING.load(Ordering::Acquire) {
                    return Err("工作台正在退出".into());
                }
                sessions.insert(key.clone(), session.clone());
            }
            if !matches!(trusted(&app_id), Ok((config, _)) if config == session.app) {
                remove(&key);
                return Err("应用配置已变更".into());
            }
            Ok(result)
        }
        Request::Close { session, panel_id } => {
            if SESSIONS
                .lock()
                .unwrap()
                .get(&session)
                .is_some_and(|s| s.panel == panel_id)
            {
                remove(&session);
            }
            Ok(Value::Null)
        }
        Request::Call {
            panel_id,
            session,
            name,
            arguments,
        } => {
            let (s, _) = authorized(&session, &panel_id)?;
            if !s.tools.contains(&name) || !arguments.is_object() {
                return Err("未授权的面板工具".into());
            }
            let reply = s
                .server
                .rpc("tools/call", json!({"name":name,"arguments":arguments}));
            if reply.is_err() {
                remove(&session);
            }
            reply
        }
    }
}

pub async fn panel_mcp(request: Value) -> Reply {
    tauri::async_runtime::spawn_blocking(move || dispatch(request))
        .await
        .map_err(|_| "MCP 面板任务异常".to_string())?
}

pub fn revoke(id: &str) {
    let keys: Vec<_> = SESSIONS
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, panel)| panel.app.id == id)
        .map(|(key, _)| key.clone())
        .collect();
    for key in keys {
        remove(&key);
    }
}

pub fn shutdown() {
    STOPPING.store(true, Ordering::Release);
    let panels = std::mem::take(&mut *SESSIONS.lock().unwrap());
    for panel in panels.into_values() {
        panel.server.stop();
    }
}
