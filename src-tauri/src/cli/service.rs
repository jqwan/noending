use super::{CliError, CliResult};
use crate::{
    context,
    storage::Db,
    workspace::{home::NoEndingHome, wiring::WorkspaceLayer},
};
use rmcp::schemars;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Session,
    Task,
    Project,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Task => "task",
            Self::Project => "project",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObjectFilters {
    pub kind: Kind,
    pub project: Option<String>,
    pub scope: String,
    pub tool: Option<String>,
    pub title: Option<String>,
    pub path: Option<String>,
}

// Decode only at the authenticated transport boundary. Never reinterpret a
// retired action as a new write or discard a filter that narrows the result.
pub(crate) fn connector_command(mut value: Value) -> CliResult<Command> {
    let inner = if value["action"] == "execute_once" {
        value
            .get_mut("command")
            .ok_or_else(|| CliError::new("invalid_arguments", "缺少写入指令"))?
    } else {
        &mut value
    };
    match inner["action"].as_str() {
        Some("team_self" | "team_show" | "task_items" | "append_task_item_note") => {
            return Err(CliError::new(
                "tool_unavailable",
                "此操作已移除，请用 workspace_tools 查看当前可用操作。",
            ))
        }
        Some("list" | "count") if inner["filters"]["assigned"] == false => {
            if let Some(fields) = inner["filters"].as_object_mut() {
                fields.remove("assigned");
            }
        }
        _ => {}
    }
    serde_json::from_value(value).map_err(|_| {
        CliError::new(
            "invalid_arguments",
            "操作或参数不再适用，请用 workspace_tools 核对当前接口。",
        )
    })
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Command {
    // Only the verified host resolves on-demand MCP requests.
    Mcp {
        request: crate::mcp::BridgeRequest,
    },
    ExecuteOnce {
        request_id: String,
        command: Box<Command>,
    },
    Receipt {
        id: String,
    },
    MailboxPeers,
    MailboxList(crate::mailbox::List),
    MailboxRead(crate::mailbox::Read),
    MailboxSend(crate::mailbox::Send),
    MailboxReply(crate::mailbox::Reply),
    MailboxMark(crate::mailbox::Mark),
    MailboxWait(crate::mailbox::Wait),
    AgentPublish(crate::agent::PublishCard),
    AgentList {
        name: Option<String>,
    },
    AgentGet {
        id: String,
    },
    AgentSelf,
    AgentHealth {
        id: String,
    },
    SessionPermissions(super::authority::Permissions),
    Status,
    SessionControl {
        command: crate::session_control::ControlCommand,
    },
    Freshness {
        kind: Option<Kind>,
        id: Option<String>,
    },
    RuntimeList,
    ResolveProject {
        path: String,
    },
    ResolveSession {
        tool: String,
        native_id: String,
    },
    ExtractionContext {
        kind: Kind,
        id: String,
        mode: context::interactive::Mode,
    },
    ReadExtraction {
        context_id: String,
        input: String,
        cursor: usize,
        limit: usize,
        query: Option<String>,
    },
    SubmitExtraction {
        context_id: String,
        submission: context::summary::Submission,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delegation: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_session: Option<String>,
    },
    List {
        filters: ObjectFilters,
        cursor: Option<String>,
        limit: usize,
    },
    Count {
        filters: ObjectFilters,
    },
    Search {
        query: String,
        project: Option<String>,
        scope: String,
        tool: Option<String>,
        cursor: Option<String>,
        limit: usize,
    },
    Show {
        kind: Kind,
        id: String,
    },
    Messages(super::messages::Request),
    Summary {
        kind: Kind,
        id: String,
        item: Option<usize>,
        item_id: Option<String>,
        revision: Option<i64>,
    },
    SearchSummaries {
        query: String,
        kind: Option<String>,
        project: Option<String>,
        scope: String,
        cursor: Option<String>,
        limit: usize,
    },
    TaskSpaceRead {
        name: String,
        args: Value,
    },
    TaskSpaceWrite {
        name: String,
        args: Value,
    },
}
pub(super) fn require_letter_id(id: &str) -> CliResult<()> {
    crate::storage::mailbox::require_id(id).map_err(|_| {
        CliError::new(
            "invalid_arguments",
            "请提供完整的 36 位信件 UUID，不能使用显示短码",
        )
    })
}
impl Command {
    pub(crate) fn check_letter_id(&self) -> CliResult<()> {
        let id = match self {
            Self::MailboxRead(input) => &input.message_id,
            Self::MailboxReply(input) => &input.message_id,
            Self::MailboxMark(input) => &input.message_id,
            Self::SubmitExtraction {
                delegation: Some(id),
                ..
            } => id,
            _ => return Ok(()),
        };
        require_letter_id(id)
    }

    pub(crate) fn available_to_external_session(&self) -> bool {
        use Command::*;
        matches!(
            self,
            Status
                | RuntimeList
                | AgentList { .. }
                | AgentGet { .. }
                | AgentHealth { .. }
                | SessionPermissions(_)
                | AgentPublish(_)
                | Freshness { .. }
                | ResolveProject { .. }
                | ResolveSession { .. }
                | List { .. }
                | Count { .. }
                | Search { .. }
                | Show { .. }
                | Messages(_)
                | Summary { .. }
                | SearchSummaries { .. }
                | TaskSpaceRead { .. }
                | TaskSpaceWrite { .. }
                | ExtractionContext { .. }
                | ReadExtraction { .. }
                | SubmitExtraction { .. }
        )
    }

    pub(crate) fn is_write(&self) -> bool {
        if let Self::Mcp { request } = self {
            return request.is_write();
        }
        if let Self::SessionControl { command } = self {
            return command.is_write();
        }
        matches!(
            self,
            Self::MailboxSend(_)
                | Self::MailboxReply(_)
                | Self::MailboxMark(_)
                | Self::AgentPublish(_)
                | Self::TaskSpaceWrite { .. }
                | Self::SubmitExtraction { .. }
        )
    }
}
fn existing_directory(path: &str) -> CliResult<&str> {
    let raw = path.trim();
    let path = std::path::Path::new(raw);
    if !path.is_absolute() || !path.is_dir() {
        return Err(CliError::new(
            "invalid_arguments",
            "需要一个已存在的绝对目录路径",
        ));
    }
    Ok(raw)
}

pub(crate) struct Service {
    pub db: Arc<Db>,
    pub home: NoEndingHome,
    pub layer: Arc<WorkspaceLayer>,
    agent_caller: crate::session_control::AgentCaller,
    host_session: Option<String>,
    terminal_identity:
        Option<Arc<dyn Fn() -> CliResult<crate::session_control::TerminalIdentity> + Send + Sync>>,
    _access: crate::workspace::home::HomeAccess,
}
impl Service {
    pub(crate) fn open(home: NoEndingHome) -> CliResult<Arc<Self>> {
        let access = home.acquire_access()?;
        let db = Arc::new(Db::open(&home.db_path)?);
        let layer = Arc::new(WorkspaceLayer::new(&home));
        Ok(Arc::new(Self {
            db,
            home,
            layer,
            agent_caller: crate::session_control::AgentCaller::from_environment(),
            host_session: None,
            terminal_identity: None,
            _access: access,
        }))
    }

    /// Only a desktop connector which already verified this specific call may
    /// construct this per-request service. The session never comes from arguments.
    pub(crate) fn from_verified_host(
        home: &NoEndingHome,
        db: Arc<Db>,
        session: String,
    ) -> CliResult<Arc<Self>> {
        Ok(Arc::new(Self {
            db,
            home: home.clone(),
            layer: Arc::new(WorkspaceLayer::new(home)),
            agent_caller: crate::session_control::AgentCaller::from_environment(),
            host_session: Some(session),
            terminal_identity: None,
            _access: home.acquire_access()?,
        }))
    }

    pub(crate) fn from_terminal_rpc(
        home: &NoEndingHome,
        db: Arc<Db>,
        terminal_identity: Arc<
            dyn Fn() -> CliResult<crate::session_control::TerminalIdentity> + Send + Sync,
        >,
    ) -> CliResult<Arc<Self>> {
        Ok(Arc::new(Self {
            db,
            home: home.clone(),
            layer: Arc::new(WorkspaceLayer::new(home)),
            agent_caller: crate::session_control::AgentCaller::from_environment(),
            host_session: None,
            terminal_identity: Some(terminal_identity),
            _access: home.acquire_access()?,
        }))
    }

    pub(crate) fn access(&self) -> CliResult<super::access::Access> {
        super::access::Access::load(&self.db, &self.home, &self.verified_session(None)?)
    }

    fn verified_profile(&self) -> CliResult<uuid::Uuid> {
        if let Some(verify) = &self.terminal_identity {
            let current = verify()?;
            if current
                .launch_agent_id
                .is_some_and(|expected| current.agent_id != Some(expected))
            {
                return Err(CliError::new(
                    "permission_denied",
                    "当前对话与启动时的智能体档案不一致",
                ));
            }
            return current.agent_id.ok_or_else(|| {
                if current.session_id.is_none() {
                    crate::session_control::sender_unbound()
                } else {
                    CliError::new("permission_denied", "当前会话没有智能体身份")
                }
            });
        }
        if let Some(session) = &self.host_session {
            return crate::agent::session_agent_id(&self.db, session)?
                .ok_or_else(|| CliError::new("permission_denied", "当前会话没有智能体身份"));
        }
        self.agent_caller.verify_profile(&self.home)
    }

    fn verified_session(&self, claimed: Option<&str>) -> CliResult<String> {
        let session = match (&self.terminal_identity, &self.host_session) {
            (Some(verify), _) => verify()?
                .session_id
                .ok_or_else(crate::session_control::sender_unbound)?,
            (_, Some(session)) => session.clone(),
            (None, None) => self.agent_caller.verify(&self.home)?,
        };
        if let Some(claimed) = claimed {
            crate::mailbox::require_session(&session, claimed)?;
        }
        Ok(session)
    }

    fn require(&self, kind: Kind, id: &str) -> CliResult<()> {
        let exists = match kind {
            Kind::Session => self.db.get_session(id)?.is_some(),
            Kind::Task => self.db.get_workstream(id)?.is_some(),
            Kind::Project => self.db.get_project(id)?.is_some(),
        };
        if exists {
            Ok(())
        } else {
            Err(CliError::new(
                "not_found",
                format!("{} {id} 不存在", kind.name()),
            ))
        }
    }
    pub(crate) fn dispatch(self: &Arc<Self>, command: Command) -> CliResult<Value> {
        self.dispatch_with_control(command, |control| {
            crate::session_control::request(&self.home, control, None)
        })
    }

    // Calls already served inside the desktop host use the local registry;
    // asking the same IPC listener for its own snapshot would deadlock.
    pub(crate) fn dispatch_with_control(
        self: &Arc<Self>,
        command: Command,
        control: impl FnOnce(crate::session_control::ControlCommand) -> CliResult<Value>,
    ) -> CliResult<Value> {
        let actual = match &command {
            Command::ExecuteOnce { command, .. } => command.as_ref(),
            other => other,
        };
        self.authorize(actual)?;
        actual.check_letter_id()?;
        let snapshot = if matches!(command, Command::AgentGet { .. }) {
            control(crate::session_control::ControlCommand::List { session: None }).ok()
        } else {
            None
        };
        // A task may have been detached while its summary was being built.
        let check_task = match &command {
            Command::Summary {
                kind: Kind::Task,
                id,
                ..
            }
            | Command::Freshness {
                kind: Some(Kind::Task),
                id: Some(id),
            } => Some(id.clone()),
            _ => None,
        };
        let result = self.execute(command, snapshot.as_ref())?;
        if let Some(id) = check_task {
            let access = self.access()?;
            access.require(access.task_details(&id))?;
        }
        Ok(result)
    }

    fn execute(self: &Arc<Self>, command: Command, terminals: Option<&Value>) -> CliResult<Value> {
        match command {
            Command::Mcp { .. } => Err(super::access::denied()),
            Command::ExecuteOnce {
                request_id,
                command,
            } => self.execute_once(&request_id, *command),
            Command::Receipt { id } => {
                let session = self.verified_session(None)?;
                super::receipts::show_for(&self.db, &self.home, &id, &session)
            }
            Command::SessionControl { command } => {
                if command.is_write() {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "会话控制写操作需要请求编号",
                    ));
                }
                crate::session_control::request(&self.home, command, None)
            }
            Command::MailboxPeers => {
                let session = self.verified_session(None)?;
                crate::remote::peers::routes(&self.db, &self.home, &session)
            }
            Command::MailboxList(p) => {
                let session = self.verified_session(p.session.as_deref())?;
                crate::mailbox::list_headers(&self.db, &session, p)
            }
            Command::MailboxRead(p) => {
                let session = self.verified_session(p.session.as_deref())?;
                crate::mailbox::read_with_context(&self.db, &self.home, &session, &p.message_id)
            }
            Command::MailboxSend(p) => {
                let session = self.verified_session(None)?;
                crate::mailbox::send_as(&self.db, &self.home, &session, p, None, || {})
            }
            Command::MailboxReply(p) => {
                let session = self.verified_session(None)?;
                crate::mailbox::reply_as(&self.db, &self.home, &session, p, None, || {})
            }
            Command::MailboxMark(p) => {
                let session = self.verified_session(None)?;
                crate::mailbox::mark_as(&self.db, &self.home, &session, p, None)
            }
            Command::MailboxWait(p) => {
                let session = self.verified_session(p.session.as_deref())?;
                crate::mailbox::wait(&self.db, &session, p, || {
                    self.verified_session(Some(&session)).map(|_| ())
                })
            }
            Command::AgentPublish(input) => {
                let session = self.verified_session(None)?;
                let id = self.verified_profile()?;
                crate::agent::publish_as_session(&self.db, &self.home, id, &session, input)?;
                let _ = super::transport::publish_private(
                    &self.home.runtime_dir.join("agent-card-changed"),
                    &crate::storage::new_id(),
                );
                Ok(json!({"id":id,"published":true}))
            }
            Command::AgentList { name } => Ok(serde_json::to_value(
                crate::agent::list_public_agents(&self.db, &self.home, name.as_deref())?,
            )?),
            Command::AgentGet { id } => {
                let id = uuid::Uuid::parse_str(&id)
                    .map_err(|_| CliError::new("invalid_arguments", "智能体 ID 无效"))?;
                let caller = self.verified_session(None)?;
                let card = crate::agent::public_card(&self.db, &self.home, id, &caller, terminals)?
                    .ok_or_else(|| CliError::new("not_found", "智能体不存在"))?;
                Ok(serde_json::to_value(card)?)
            }
            Command::AgentHealth { id } => {
                crate::agent::health(&self.db, &self.home, &self.access()?, &id)
            }
            Command::SessionPermissions(p) => {
                super::authority::permissions(&self.db, &self.access()?, p)
            }
            Command::AgentSelf => {
                let agent_id = self.verified_profile()?;
                let identity = crate::agent::agent_identity(&self.db, &self.home, agent_id)?
                    .ok_or_else(|| {
                        CliError::new("permission_denied", "已验证的智能体档案不存在")
                    })?;
                Ok(serde_json::to_value(identity)?)
            }
            Command::Status => Ok(
                json!({"connected":true,"version":env!("CARGO_PKG_VERSION"),"connector_revision":crate::external_session::CONNECTOR_PROTOCOL,"home":self.home.root,"capabilities":["search","session","task","project","summary","freshness","dispatch","runtime","agent","request","session_control","mailbox","schedule"]}),
            ),
            Command::Freshness { kind, id } => {
                if kind.is_some() != id.is_some() {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "kind 与 id 必须同时提供",
                    ));
                }
                if let (Some(kind), Some(id)) = (kind, id.as_deref()) {
                    self.require(kind, id)?;
                }
                let caller = self.verified_session(None)?;
                let view = context::freshness::view(
                    &self.db,
                    Some(kind.unwrap_or(Kind::Session).name()),
                    Some(id.as_deref().unwrap_or(&caller)),
                )?;
                Ok(
                    json!({"kind":view.kind,"id":view.id,"sessions":view.sessions,
                    "session_check":view.session_check,"summary":view.summary}),
                )
            }
            Command::RuntimeList => Ok(super::runtimes::list()),
            Command::ResolveSession { tool, native_id } => {
                let tool = crate::domain::AgentTool::parse(&tool)
                    .ok_or_else(|| CliError::new("invalid_arguments", "运行工具 无效"))?;
                if native_id.trim().is_empty() {
                    return Err(CliError::new("invalid_arguments", "原生会话 ID 不能为空"));
                }
                let session = self
                    .db
                    .find_session_by_root_native_id(tool, &native_id)?
                    .ok_or_else(|| {
                        CliError::new(
                            "not_found",
                            "当前 Home 未找到该 运行工具 的原生会话，可能尚未同步",
                        )
                    })?;
                let access = self.access()?;
                access.require(access.session_read(&session.id))?;
                let mut value = session_value(&session);
                value["native_id"] = json!(session.root_native_session_id);
                Ok(value)
            }
            Command::ExtractionContext { kind, id, mode } => {
                self.require(kind, &id)?;
                context::interactive::session_context(
                    &self.db,
                    &self.home,
                    kind.name(),
                    &id,
                    mode,
                    &self.access()?,
                )
            }
            Command::ReadExtraction {
                context_id,
                input,
                cursor,
                limit,
                query,
            } => context::interactive::read(
                &self.db,
                &self.home,
                &context_id,
                &input,
                cursor,
                limit,
                query.as_deref(),
            ),
            Command::SubmitExtraction {
                context_id,
                submission,
                delegation,
                from_session,
            } => match (delegation, from_session) {
                (None, None) => {
                    context::interactive::submit(&self.db, &self.home, &context_id, submission)
                }
                (Some(mail), Some(claimed)) => {
                    self.verify_delegated_sender(&mail, &claimed)?;
                    context::interactive::submit_with_delegation(
                        &self.db,
                        &self.home,
                        &context_id,
                        submission,
                        Some(&mail),
                    )
                }
                _ => Err(CliError::new(
                    "invalid_arguments",
                    "委托编号和收件会话须一起提供",
                )),
            },
            Command::ResolveProject { path } => {
                existing_directory(&path)?;
                let projection = self.layer.projection();
                let resolution = crate::workspace::probe::resolve_project(
                    &self.db,
                    projection.observer(),
                    projection.policy(),
                    &path,
                )?;
                let access = self.access()?;
                if let Some(p) = &resolution.project {
                    access.require(access.project_read(&p.id))?;
                }
                let mut result = serde_json::to_value(&resolution)?;
                if let (Some("exact_path" | "physical_path"), Some(project), Some(path)) = (
                    resolution.matched_by,
                    resolution.project.as_ref(),
                    resolution.matched_path.as_deref(),
                ) {
                    if let Some(id) =
                        crate::agent::resolve_archive(&self.db, &self.home, &project.id, path)?
                    {
                        result["agent"] = json!({"id": id, "archive_directory":path});
                    }
                }
                Ok(result)
            }
            Command::List {
                filters,
                cursor,
                limit,
            } => self.list(filters, cursor, limit),
            Command::Count { filters } => self.count(filters),
            Command::Search {
                query,
                project,
                scope,
                tool,
                cursor,
                limit,
            } => {
                if !matches!(scope.as_str(), "unarchived" | "archived" | "all") {
                    return Err(CliError::new("invalid_arguments", "归档范围无效"));
                }
                let access = self.access()?;
                if let Some(id) = &project {
                    access.require(access.project_read(id))?;
                    self.require(Kind::Project, id)?;
                }
                super::search::page(
                    &self.db,
                    &access,
                    &query,
                    crate::search::sessions::SessionFilter {
                        project,
                        scope,
                        agent: parse_tool(tool)?,
                    },
                    cursor.as_deref(),
                    limit,
                )
            }
            Command::Show { kind, id } => {
                let missing = || CliError::new("not_found", format!("{} {id} 不存在", kind.name()));
                match kind {
                    Kind::Session => Ok(session_value(
                        &self.db.get_session(&id)?.ok_or_else(missing)?,
                    )),
                    Kind::Task => Err(super::task_space::retired()),
                    Kind::Project => {
                        let project = self.db.get_project(&id)?.ok_or_else(missing)?;
                        let paths = self.db.list_workspace_paths_for_project(&id)?;
                        let kind = crate::workspace::project::project_kind(
                            &project,
                            &paths
                                .iter()
                                .map(|p| p.canonical_path.clone())
                                .collect::<Vec<_>>(),
                            self.layer.projection().policy(),
                        );
                        Ok(
                            json!({"project":project,"kind":kind,"paths":paths,"tasks_command":format!("ne task list --project {id}"),"sessions_command":format!("ne session list --project {id} --scope all")}),
                        )
                    }
                }
            }
            Command::Messages(request) => super::messages::page(&self.db, request),
            Command::Summary {
                kind,
                id,
                item,
                item_id,
                revision,
            } => {
                let selected = item.is_some() || item_id.is_some();
                if selected != revision.is_some() {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "按事项读取时需要 --item-id 或 --item，以及 --revision",
                    ));
                }
                self.require(kind, &id)?;
                if let Some(revision) = revision {
                    let number = context::items::resolve_number(
                        &self.db,
                        kind.name(),
                        &id,
                        revision,
                        item,
                        item_id.as_deref(),
                    )?;
                    let item =
                        context::items::read_item(&self.db, kind.name(), &id, revision, number)?;
                    Ok(
                        json!({"kind":kind,"id":id,"revision":revision,"item_number":number,"item_id":item.id,"item":item}),
                    )
                } else {
                    self.summary(kind, &id)
                }
            }
            Command::SearchSummaries {
                query,
                kind,
                project,
                scope,
                cursor,
                limit,
            } => {
                let access = self.access()?;
                if let Some(id) = &project {
                    access.require(access.project_read(id))?;
                    self.require(Kind::Project, id)?;
                }
                super::summaries::page(
                    &self.db,
                    &self.home,
                    &access.session,
                    &query,
                    context::items::SummaryFilter {
                        kind,
                        project,
                        scope,
                    },
                    cursor.as_deref(),
                    limit,
                )
            }
            Command::TaskSpaceRead { name, args } => {
                let session = self.verified_session(None)?;
                super::task_space::read(&self.db, &session, &name, &args)
            }
            Command::TaskSpaceWrite { .. } => {
                Err(CliError::new("invalid_arguments", "任务写入需要请求编号"))
            }
        }
    }
    fn verify_delegated_sender(&self, mail: &str, claimed: &str) -> CliResult<()> {
        let actor = self.verified_session(Some(claimed))?;
        context::delegation::verify_recipient(&self.db, mail, &actor)
    }
    fn execute_once(self: &Arc<Self>, id: &str, command: Command) -> CliResult<Value> {
        if !command.is_write() {
            return Err(CliError::new("invalid_arguments", "请求编号只支持写操作"));
        }
        let command = match command {
            Command::SessionControl { command } => {
                return crate::session_control::request(&self.home, command, Some(id.to_string()));
            }
            Command::MailboxSend(p) => {
                let session = self.verified_session(None)?;
                return crate::mailbox::send_as(&self.db, &self.home, &session, p, Some(id), || {});
            }
            Command::MailboxReply(p) => {
                let session = self.verified_session(None)?;
                return crate::mailbox::reply_as(
                    &self.db,
                    &self.home,
                    &session,
                    p,
                    Some(id),
                    || {},
                );
            }
            Command::MailboxMark(p) => {
                let session = self.verified_session(None)?;
                return crate::mailbox::mark_as(&self.db, &self.home, &session, p, Some(id));
            }
            other => other,
        };
        let session = self.verified_session(None)?;
        let payload = serde_json::to_vec(&command)?;
        if let Command::TaskSpaceWrite { name, args } = command {
            return super::task_space::write(
                &self.home, &self.db, &session, id, &payload, &name, &args,
            );
        }
        super::receipts::execute_for(&self.home, id, Some(&session), &payload, || {
            self.execute(command, None)
        })
    }
    fn summary(&self, kind: Kind, id: &str) -> CliResult<Value> {
        self.require(kind, id)?;
        Ok(match kind {
            Kind::Session => {
                let view = context::session_context_view(&self.db, id)?;
                json!({"kind":kind,"id":id,"summary":view.fields.map(|f|f.summary),"revision":view.revision,"updated_at":view.updated_at,"pending":view.pending,"freshness":view.freshness,"ingest_generation":view.ingest_generation,"processed_through_seq":view.processed_through_seq,"latest_message_seq":view.latest_message_seq})
            }
            Kind::Task => {
                let view = context::workstream_context_view(&self.db, id)?;
                json!({"kind":kind,"id":id,"summary":view.summary,"revision":view.context_revision,"updated_at":view.updated_at,"pending":view.pending,"freshness":view.freshness,"pending_messages":view.pending_messages,"processed_through_seq":view.processed_through_seq})
            }
            Kind::Project => {
                let view = context::project_context_view(&self.db, id)?;
                json!({"kind":kind,"id":id,"summary":view.summary,"revision":view.context_revision,"updated_at":view.updated_at,"pending":view.pending,"freshness":view.freshness,"pending_sessions":view.pending_sessions,"pending_session_summaries":view.pending_session_summaries})
            }
        })
    }
    fn object_query(
        &self,
        mut filters: ObjectFilters,
        access: &super::access::Access,
    ) -> CliResult<(String, ObjectFilters, String)> {
        if !matches!(filters.scope.as_str(), "unarchived" | "archived" | "all") {
            return Err(CliError::new("invalid_arguments", "无效的归档范围"));
        }
        if filters.kind == Kind::Project && filters.path.is_some() && !access.active_agent {
            return Err(super::access::denied());
        }
        if filters.kind == Kind::Project && (filters.project.is_some() || filters.tool.is_some())
            || filters.kind == Kind::Task && filters.tool.is_some()
        {
            return Err(CliError::new(
                "invalid_arguments",
                "此类对象不支持指定过滤条件",
            ));
        }
        if let Some(id) = &filters.project {
            access.require(access.project_read(id))?;
            self.require(Kind::Project, id)?;
        }
        if filters.title.as_ref().is_some_and(|s| s.trim().is_empty()) {
            return Err(CliError::new("invalid_arguments", "标题筛选不能为空"));
        }
        filters.path = filters
            .path
            .map(|path| {
                crate::workspace::identity::normalize_path(&path)
                    .ok_or_else(|| CliError::new("invalid_arguments", "--path 需要绝对工作路径"))
            })
            .transpose()?;
        filters.tool = parse_tool(filters.tool.take())?;
        let allowed = match filters.kind {
            Kind::Session => serde_json::to_string(access.raw_sessions())?,
            Kind::Project => serde_json::to_string(access.ordinary_projects())?,
            Kind::Task => return Err(super::task_space::retired()),
        };
        let sql = match filters.kind {
            Kind::Session => "SELECT s.id FROM sessions s
                LEFT JOIN workspace_paths wp ON wp.id=s.workspace_path_id
                WHERE (?1 IS NULL OR EXISTS(
                    SELECT 1 FROM project_session_membership m WHERE m.session_id=s.id AND m.project_id=?1))
                AND (?2 IS NULL OR s.agent_tool=?2)
                AND (?3='all' OR (?3='archived' AND s.archived_at IS NOT NULL)
                    OR (?3='unarchived' AND s.archived_at IS NULL))
                AND (?4 IS NULL OR instr(lower(s.title),lower(?4))>0)
                AND (?5 IS NULL OR COALESCE(wp.canonical_path,s.cwd)=?5 COLLATE NOCASE)",
            Kind::Task => return Err(super::task_space::retired()),
            Kind::Project => "SELECT s.id FROM projects s
                WHERE ?1 IS NULL AND ?2 IS NULL
                AND (?3='all' OR (?3='archived' AND s.visibility='archived')
                    OR (?3='unarchived' AND s.visibility='normal'))
                AND (?4 IS NULL OR instr(lower(s.name),lower(?4))>0)
                AND (?5 IS NULL OR EXISTS(
                    SELECT 1 FROM workspace_paths wp WHERE wp.project_id=s.id AND wp.canonical_path=?5 COLLATE NOCASE))",
        };
        let sql = sql.replace(
            "COLLATE NOCASE",
            if cfg!(windows) {
                "COLLATE NOCASE"
            } else {
                "COLLATE BINARY"
            },
        );
        let sql = format!("{sql} AND s.id IN (SELECT value FROM json_each(?6))");
        Ok((sql, filters, allowed))
    }

    fn count(&self, filters: ObjectFilters) -> CliResult<Value> {
        let access = self.access()?;
        let (sql, filters, allowed) = self.object_query(filters, &access)?;
        let params = params![
            filters.project,
            filters.tool,
            filters.scope,
            filters.title,
            filters.path,
            allowed
        ];
        let conn = self.db.read();
        let count: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM ({sql})"), params, |row| {
                row.get(0)
            })?;
        Ok(json!({"kind":filters.kind,"scope":filters.scope,"count":count}))
    }

    fn list(
        &self,
        filters: ObjectFilters,
        cursor: Option<String>,
        limit: usize,
    ) -> CliResult<Value> {
        if !(1..=50).contains(&limit) {
            return Err(CliError::new(
                "invalid_arguments",
                "分页大小必须在 1～50 之间",
            ));
        }
        let access = self.access()?;
        let (sql, filters, allowed) = self.object_query(filters, &access)?;
        let ids = {
            let conn = self.db.read();
            let mut st = conn.prepare(&format!("{sql} AND s.id>?7 ORDER BY s.id LIMIT ?8"))?;
            let params = params![
                filters.project,
                filters.tool,
                filters.scope,
                filters.title,
                filters.path,
                allowed,
                cursor.as_deref().unwrap_or(""),
                (limit + 1) as i64
            ];
            let rows = st.query_map(params, |r| r.get::<_, String>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let more = ids.len() > limit;
        let mut items = Vec::new();
        for id in ids.iter().take(limit) {
            match filters.kind {
                Kind::Session => {
                    if let Some(session) = self.db.get_session(id)? {
                        items.push(session_value(&session));
                    }
                }
                Kind::Task => return Err(super::task_space::retired()),
                Kind::Project => {
                    if let Some(project) = self.db.get_project(id)? {
                        items.push(json!({"id":project.id, "name":project.name, "visibility":project.visibility}));
                    }
                }
            }
        }
        Ok(json!({"items":items,"next_cursor":if more {ids.get(limit-1)} else {None},"end":!more}))
    }
}
fn parse_tool(tool: Option<String>) -> CliResult<Option<String>> {
    tool.map(|name| {
        crate::domain::AgentTool::parse(&name)
            .map(|a| a.as_str().to_string())
            .ok_or_else(|| CliError::new("invalid_arguments", "运行工具 无效"))
    })
    .transpose()
}
fn session_value(s: &crate::domain::Session) -> Value {
    json!({"id":s.id,"title":s.title,"tool":s.agent,"working_directory":s.cwd,"project_id":s.project_id,"archived_at":s.archived_at,"started_at":s.started_at,"last_activity_at":s.last_activity_at,"last_conversation_at":s.last_conversation_at})
}
