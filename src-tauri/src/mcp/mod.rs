//! Connection-scoped stdio MCP server; no desktop runtime or network listener.
mod bridge;
mod tools;
pub(crate) use bridge::{BridgeRequest, Resolution};

use crate::cli::{
    service::{Command, Service},
    CliError, CliResult,
};
use crate::external_session::{Connector, ExternalHost};
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::{RequestContext, RoleServer},
    ErrorData, ServerHandler, ServiceExt,
};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

struct Server {
    backend: Backend,
    tools: Vec<tools::Spec>,
}

struct Local {
    home: crate::workspace::home::NoEndingHome,
    service: std::sync::Mutex<Option<Arc<Service>>>,
}

impl Local {
    // Listing tools or checking the background service must not prepare a Home.
    fn open(&self) -> CliResult<Arc<Service>> {
        let mut value = self.service.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(service) = &*value {
            return Ok(service.clone());
        }
        self.home.ensure_dirs()?;
        let service = Service::open(self.home.clone())?;
        *value = Some(service.clone());
        Ok(service)
    }
}

#[derive(Clone)]
enum Backend {
    Local(Arc<Local>),
    // External stdio is a transport. Only the current desktop opens the database.
    Desktop {
        home: Arc<crate::workspace::home::NoEndingHome>,
        connector: Arc<Connector>,
    },
    Terminal(Arc<crate::session_control::terminal_rpc::Client>),
}

impl Backend {
    fn has_verified_identity(&self) -> bool {
        match self {
            Self::Local(_) => {
                crate::session_control::AgentCaller::from_environment().has_credentials()
            }
            Self::Desktop { .. } => true,
            Self::Terminal(_) => true,
        }
    }

    fn connector(&self) -> Option<&Arc<Connector>> {
        match self {
            Self::Local(_) => None,
            Self::Desktop { connector, .. } => Some(connector),
            Self::Terminal(_) => None,
        }
    }

    fn open(home: Option<&Path>) -> CliResult<Self> {
        if let Some(client) =
            crate::session_control::terminal_rpc::Client::from_environment(home, true)?
        {
            return Ok(Self::Terminal(client));
        }
        let connector = external_connector()?;
        let home = crate::background::service::resolve(home)?;
        if home.root.try_exists()? && !home.root.is_dir() {
            return Err(CliError::new("invalid_home", "NoEnding 数据目录无效"));
        }
        if let Some(connector) = connector {
            return Ok(Self::Desktop {
                home: Arc::new(home),
                connector,
            });
        }
        Ok(Self::Local(Arc::new(Local {
            home,
            service: Default::default(),
        })))
    }
}

fn external_connector() -> CliResult<Option<Arc<Connector>>> {
    if crate::session_control::AgentCaller::from_environment().has_credentials() {
        return Ok(None);
    }
    let Ok(name) = std::env::var("NOENDING_EXTERNAL_HOST") else {
        return Ok(None);
    };
    let host = [
        ExternalHost::Codex,
        ExternalHost::Dsh,
        ExternalHost::ZCode,
        ExternalHost::QoderCn,
        #[cfg(windows)]
        ExternalHost::QoderWindows,
        ExternalHost::Antigravity,
        ExternalHost::WorkBuddy,
    ]
    .into_iter()
    .find(|host| host.connector_name() == name)
    .ok_or_else(|| CliError::new("invalid_arguments", "未支持此 MCP 会话宿主"))?;
    if host.uses_native_launch() && !cfg!(target_os = "macos") {
        return Err(host.access_required());
    }
    Ok(Some(Arc::new(Connector::from_launch(host))))
}

fn native_id(connector: &Connector, context: &RequestContext<RoleServer>) -> CliResult<String> {
    let host = connector.host();
    let meta = &context.meta;
    let id = meta.get(host.metadata_key());
    let matched = match host {
        host if host.tool() == crate::domain::AgentTool::Qoder => id
            .and_then(|value| value.get("sessionId"))
            .and_then(Value::as_str)
            .filter(|id| {
                uuid::Uuid::parse_str(id).is_ok()
                    && meta
                        .get("com.qoder/sessionResourceContext")
                        .and_then(|value| value.get("sessionId"))
                        .and_then(Value::as_str)
                        == Some(*id)
            }),
        ExternalHost::Antigravity => id.and_then(Value::as_str).filter(|id| {
            uuid::Uuid::parse_str(id).is_ok()
                && meta
                    .get("antigravity.google/conversation_id")
                    .and_then(Value::as_str)
                    .is_some_and(|child| uuid::Uuid::parse_str(child).is_ok())
        }),
        ExternalHost::WorkBuddy => id.and_then(Value::as_str).filter(|id| {
            uuid::Uuid::parse_str(id).is_ok()
                && ["workbuddy.ai/requestId", "workbuddy.ai/messageId"]
                    .iter()
                    .all(|key| {
                        meta.get(*key)
                            .and_then(Value::as_str)
                            .is_some_and(|value| !value.is_empty() && value.len() <= 256)
                    })
        }),
        ExternalHost::ZCode => id.and_then(Value::as_str).filter(|id| {
            meta.get("com.zcode/request-context")
                .and_then(|scope| scope.get("session_id"))
                .and_then(Value::as_str)
                == Some(*id)
        }),
        _ => id.and_then(Value::as_str),
    };
    matched
        .filter(|id| !id.is_empty() && id.len() <= 256)
        .map(str::to_owned)
        .ok_or_else(|| CliError::new("session_context_missing", "MCP 宿主未提供当前原生会话身份"))
}

struct CancelOnDrop(Arc<AtomicBool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn result(value: CliResult<Value>, request_id: Option<String>) -> CallToolResult {
    let success = value.is_ok();
    let mut value = crate::cli::envelope(value);
    if let Some(id) = request_id {
        value["request_id"] = json!(id);
    }
    if success {
        CallToolResult::structured(value)
    } else {
        CallToolResult::structured_error(value)
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let config = ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("noending", env!("CARGO_PKG_VERSION")));
        const GUIDE: &str = "NoEnding Skill 协作用 ne-task (guide=tasks)。【唤醒】用 workspace_write 调 wake_pull，arguments={}，外层传 request_id。";
        if self.backend.connector().is_some() {
            // Some hosts append initialize.instructions to every tool. Keep
            // domain-specific guidance in the corresponding tool descriptions.
            return config.with_instructions(format!(
                "Check session_identity, permissions and user authorization. workspace_tools guide=index. Retry same request_id and arguments after request_get. {GUIDE}"
            ));
        }
        let more = if self.backend.has_verified_identity() {
            format!(" Discover more via workspace_tools. {GUIDE}")
        } else {
            String::new()
        };
        config.with_instructions(format!("NoEnding checks session identity and permissions. Only act with user authorization. mailbox_read does not mark read. mailbox_send stores a letter. Retry writes with identical request_id and arguments, check request_get after disconnects.{more}"))
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        if request.is_some_and(|p| p.cursor.is_some()) {
            return Err(ErrorData::invalid_params(
                "This tool catalog has no next page",
                None,
            ));
        }
        Ok(ListToolsResult {
            tools: self.tools.iter().map(|s| s.tool.clone()).collect(),
            ..Default::default()
        })
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools
            .iter()
            .find(|s| s.tool.name == name)
            .map(|s| s.tool.clone())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let spec = self
            .tools
            .iter()
            .find(|s| s.tool.name == request.name)
            .ok_or_else(|| {
                ErrorData::invalid_params(format!("Unknown tool: {}", request.name), None)
            })?;
        let args = Value::Object(request.arguments.unwrap_or_default());
        #[cfg(any(windows, target_os = "macos"))]
        let turn = self.backend.connector().and_then(|c| {
            use crate::external_session::turn::Turn;
            let m = &context.meta;
            if c.host() == ExternalHost::Antigravity
                && m.get("antigravity.google/conversation_id")?
                    == m.get("antigravity.google/root_conversation_id")?
            {
                return Some(Turn::Antigravity {
                    artifacts: m.get("antigravity.google/artifacts_dir")?.as_str()?.into(),
                });
            }
            if c.host() != ExternalHost::Codex {
                return None;
            }
            Turn::capture(
                m.get("threadId")?.as_str()?,
                m.get("sessionId")?,
                m.get("x-codex-turn-metadata")?,
                m.get("callId")?,
                m.get("itemId"),
                &request.name,
                args.clone(),
            )
        });
        let (command, request_id) = match spec.command(args) {
            Ok(value) => value,
            Err(error) => return Ok(result(Err(error), None).into()),
        };
        let backend = self.backend.clone();
        // The local service endpoint has no access to workspace objects. It
        // must be callable even when the identity verifier is itself stopped.
        if let Command::SessionControl {
            command: crate::session_control::ControlCommand::Service { operation, .. },
        } = &command
        {
            let op = *operation;
            let response = tokio::task::spawn_blocking(move || match backend {
                Backend::Terminal(client) => client.call(command),
                Backend::Desktop { home, .. } => {
                    crate::background::service::execute(&home, true, op)
                }
                Backend::Local(local) => crate::background::service::execute(&local.home, true, op),
            })
            .await
            .unwrap_or_else(|error| Err(CliError::new("internal_error", error)));
            return Ok(result(response, None).into());
        }
        let external = if let Some(connector) = backend.connector() {
            match native_id(connector, &context) {
                Ok(id) => Some(id),
                Err(error) => return Ok(result(Err(error), request_id).into()),
            }
        } else {
            None
        };
        let flag = Arc::new(AtomicBool::new(false));
        let _cancel = CancelOnDrop(flag.clone());
        let worker_flag = flag.clone();
        let id = request_id.clone();
        let mut worker = tokio::task::spawn_blocking(move || {
            crate::platform::cancellation::with_request(worker_flag, || {
                crate::platform::cancellation::check()?;
                let local_command = |command| match id.clone() {
                    Some(request_id) => Command::ExecuteOnce {
                        request_id,
                        command: Box::new(command),
                    },
                    None => command,
                };
                let mut notice = false;
                let data = match backend {
                    Backend::Desktop { home, connector } => connector.call(
                        &home,
                        external.ok_or_else(|| connector.host().access_required())?,
                        #[cfg(any(windows, target_os = "macos"))]
                        turn,
                        command,
                        id,
                        &mut notice,
                    ),
                    Backend::Local(local) => {
                        let service = local.open()?;
                        let command = match command {
                            Command::Mcp { request } => {
                                match request.resolve(id.as_deref(), &service.access()?)? {
                                    Resolution::Catalog(data) => return Ok((data, false)),
                                    Resolution::Operation(command) => command,
                                }
                            }
                            command => command,
                        };
                        service.dispatch(local_command(command))
                    }
                    Backend::Terminal(client) => client.call(local_command(command)),
                }?;
                Ok((data, notice))
            })
        });
        let completed = tokio::select! {
            completed = &mut worker => completed,
            _ = context.ct.cancelled() => {
                flag.store(true, Ordering::Relaxed);
                worker.await
            }
        };
        let value = completed.unwrap_or_else(|error| Err(CliError::new("internal_error", error)));
        Ok(result_with_notice(value, request_id, context.ct.is_cancelled()).into())
    }
}

pub(crate) fn run(home: Option<&Path>) -> i32 {
    let outcome = (|| -> CliResult<()> {
        let backend = Backend::open(home)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let outcome = runtime.block_on(async {
            let mut tools = tools::catalog();
            if backend.connector().is_some() {
                tools.retain(|spec| {
                    matches!(spec.tool.name.as_ref(), "status" | "runtime_list")
                        || tools::workspace_tool(spec)
                });
            }
            if !backend.has_verified_identity() {
                tools.retain(|spec| matches!(spec.tool.name.as_ref(), "status" | "runtime_list"));
            }
            tools.extend(tools::service_tools(
                matches!(backend, Backend::Terminal(_))
                    || crate::background::service::in_terminal(),
            ));
            if backend.has_verified_identity() {
                tools.push(tools::verified_identity());
                tools.retain(|spec| !tools::on_demand(spec));
                tools.extend(bridge::entries());
            }
            let server = Server {
                backend: backend.clone(),
                tools,
            };
            let running = tokio::select! {
                running = server.serve(rmcp::transport::stdio()) => running
                    .map_err(|error| CliError::new("mcp_connection_error", error))?,
                _ = console_cancelled() => return Err(CliError::new("cancelled", "MCP 已停止")),
            };
            let cancellation = running.cancellation_token();
            let waiting = running.waiting();
            tokio::pin!(waiting);
            let stopped = tokio::select! {
                stopped = &mut waiting => stopped,
                _ = console_cancelled() => {
                    cancellation.cancel();
                    waiting.await
                }
            };
            stopped.map_err(|error| CliError::new("mcp_connection_error", error))?;
            Ok(())
        });
        // rmcp drains in-flight handlers for up to 5s on stdin EOF (2s after
        // a console cancellation) before this point; nobody cancels a waiting
        // handler there, so signal every blocking worker now — the bounded
        // shutdown below then only waits for the drain, not for a poller that
        // would otherwise run forever.
        crate::platform::cancellation::cancel_all_requests();
        if let Backend::Terminal(client) = &backend {
            client.close();
        }
        // Allow cancelled workers and receipt writes to finish.
        // Tokio's stdin reader may remain blocked after a console signal.
        runtime.shutdown_timeout(Duration::from_secs(5));
        outcome
    })();
    match outcome {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("[noending mcp] {error}");
            1
        }
    }
}

async fn console_cancelled() {
    while !crate::platform::cancellation::requested() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn result_with_notice(
    value: CliResult<(Value, bool)>,
    request_id: Option<String>,
    cancelled: bool,
) -> CallToolResult {
    let (value, notice) = match value {
        Ok((data, hint)) => (Ok(data), hint),
        Err(error) => (Err(error), false),
    };
    let mut reply = result(value, request_id);
    if notice && !cancelled {
        reply.content.push(rmcp::model::ContentBlock::text(
            crate::terminal::notifications::MAIL_CONTEXT,
        ));
    }
    reply
}

#[cfg(test)]
#[test]
fn mailbox_hint_keeps_the_ordinary_result_and_receipt_byte_for_byte() {
    let data = json!({"items":[],"mailbox_hint":true});
    let id = Some("unchanged".to_owned());
    let ordinary = serde_json::to_value(result(Ok(data.clone()), id.clone())).unwrap();
    for (hint, cancelled) in [(true, false), (false, false), (true, true)] {
        let mut actual = serde_json::to_value(result_with_notice(
            Ok((data.clone(), hint)),
            id.clone(),
            cancelled,
        ))
        .unwrap();
        if hint && !cancelled {
            assert_eq!(
                actual["content"].as_array_mut().unwrap().pop().unwrap()["text"],
                crate::terminal::notifications::MAIL_CONTEXT
            );
        }
        assert_eq!(actual, ordinary);
    }
}
