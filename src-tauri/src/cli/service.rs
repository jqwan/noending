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
    pub(crate) fn name(self) -> &'static str {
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
    pub is_agent: Option<bool>,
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
    Workbench {
        operation: crate::workbench::Operation,
    },
    IdeaList(crate::workspace::ideas::List),
    IdeaGet {
        id: String,
    },
    IdeaCreate(crate::workspace::ideas::Create),
    IdeaUpdate(crate::workspace::ideas::Update),
    // Keep the serialized host action stable for live connectors and receipt digests.
    #[serde(rename = "mailbox_receive", alias = "inbox_receive")]
    InboxReceive {},
    MailboxPeers,
    MailboxList(crate::mailbox::List),
    MailboxRead(crate::mailbox::Read),
    MailboxSend(crate::mailbox::Send),
    MailboxReply(crate::mailbox::Reply),
    MailboxWait(crate::mailbox::Wait),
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
        #[serde(default)]
        all_projects: bool,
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
            Self::MailboxReply(input) => &input.reply_to,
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
                | InboxReceive {}
                | SessionPermissions(_)
                | Freshness { .. }
                | ResolveProject { .. }
                | ResolveSession { .. }
                | List { .. }
                | Count { .. }
                | Search { .. }
                | Show { .. }
                | Messages(_)
                | Workbench { .. }
                | IdeaList(_)
                | IdeaGet { .. }
                | IdeaCreate(_)
                | IdeaUpdate(_)
                | TaskSpaceRead { .. }
                | TaskSpaceWrite { .. }
        )
    }

    pub(crate) fn is_write(&self) -> bool {
        if let Self::Mcp { request } = self {
            return request.is_write();
        }
        if let Self::Workbench { operation } = self {
            return operation.is_write();
        }
        if let Self::SessionControl { command } = self {
            return command.is_write();
        }
        matches!(
            self,
            Self::InboxReceive {}
                | Self::MailboxSend(_)
                | Self::MailboxReply(_)
                | Self::IdeaCreate(_)
                | Self::IdeaUpdate(_)
                | Self::TaskSpaceWrite { .. }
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

    fn verified_session(&self, claimed: Option<&str>) -> CliResult<String> {
        let session = match (&self.terminal_identity, &self.host_session) {
            (Some(verify), _) => verify()?
                .session_id
                .ok_or_else(crate::session_control::sender_unbound)?,
            (_, Some(session)) => session.clone(),
            (None, None) => self.agent_caller.verify(&self.home)?,
        };
        crate::packages::official::require_session(&self.db, &session)?;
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
        let snapshot = if matches!(
            &command,
            Command::Show {
                kind: Kind::Session,
                ..
            } | Command::List {
                filters: ObjectFilters {
                    kind: Kind::Session,
                    ..
                },
                ..
            }
        ) {
            control(crate::session_control::ControlCommand::List { session: None }).ok()
        } else {
            None
        };
        self.execute(command, snapshot.as_ref())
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
            Command::InboxReceive {} => {
                Err(CliError::new("invalid_arguments", "查收信件需要请求编号"))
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
            Command::MailboxWait(p) => {
                let session = self.verified_session(p.session.as_deref())?;
                crate::mailbox::wait(&self.db, &session, p, || {
                    self.verified_session(Some(&session)).map(|_| ())
                })
            }
            Command::SessionPermissions(p) => {
                super::authority::permissions(&self.db, &self.access()?, p)
            }
            Command::Status => Ok(
                json!({"connected":true,"version":env!("CARGO_PKG_VERSION"),"connector_revision":crate::external_session::CONNECTOR_PROTOCOL,"home":self.home.root,"capabilities":["search","session","task","project","freshness","dispatch","runtime","request","session_control","mailbox","schedule"]}),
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
                    "session_check":view.session_check}),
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
                access.require(access.history_read(&self.db, &session.id)?)?;
                let mut value = session_value(&session, access.base_session_access(&session.id));
                value["native_id"] = json!(session.root_native_session_id);
                Ok(value)
            }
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
                    access.require(access.listed_projects().contains(&p.id))?;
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
                        result["agent"] = json!({"id": id, "archive_directory":crate::agent::directory(&self.home).join(id.to_string())});
                    }
                }
                Ok(result)
            }
            Command::List {
                filters,
                cursor,
                limit,
            } => self.list(filters, cursor, limit, terminals),
            Command::Count { filters } => self.count(filters),
            Command::Search {
                query,
                project,
                all_projects,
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
                    if all_projects {
                        return Err(CliError::new(
                            "invalid_arguments",
                            "project 和 all_projects 不能同时指定",
                        ));
                    }
                    access.require(access.listed_projects().contains(id))?;
                    self.require(Kind::Project, id)?;
                }
                super::search::page(
                    &self.db,
                    &access,
                    all_projects,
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
                    Kind::Session => Ok(self.session_info(
                        &self.db.get_session(&id)?.ok_or_else(missing)?,
                        terminals,
                        &self.access()?,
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
                        let profile = crate::agent::project_profile(&self.db, &self.home, &id)?;
                        let mut result =
                            json!({"project":project,"kind":kind,"is_agent":profile.is_some()});
                        if let Some(profile) = profile {
                            result["agent"] = json!(profile);
                        }
                        if self.access()?.can_launch_in(&id) {
                            result["paths"] = json!(paths);
                        }
                        Ok(result)
                    }
                }
            }
            Command::Messages(request) => super::messages::page(&self.db, request),
            Command::Workbench { operation } => {
                let session = self.verified_session(None)?;
                crate::workbench::agent(&self.db, &self.home, &session, operation, None)
            }
            Command::IdeaList(q) => crate::workspace::ideas::list(&self.db, q),
            Command::IdeaGet { id } => crate::workspace::ideas::detail(&self.db, &id),
            Command::IdeaCreate(_) | Command::IdeaUpdate(_) => {
                Err(CliError::new("invalid_arguments", "想法写入需要请求编号"))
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
            other => other,
        };
        let session = self.verified_session(None)?;
        if let Command::TaskSpaceWrite { name, args } = command {
            return super::task_space::write(&self.home, &self.db, &session, id, &name, &args);
        }
        let payload = serde_json::to_vec(&command)?;
        use crate::workspace::ideas::Change;
        let request = super::receipts::Request {
            db: &self.db,
            home: &self.home,
            session: &session,
            id,
        };
        match command {
            Command::Workbench { operation } => {
                super::receipts::execute_workbench(request, &payload, operation)
            }
            Command::IdeaCreate(v) => {
                super::receipts::execute_idea(request, &payload, Change::Create(v))
            }
            Command::IdeaUpdate(v) => {
                super::receipts::execute_idea(request, &payload, Change::Update(v))
            }
            Command::InboxReceive {} => super::receipts::execute_receive(request, &payload),
            _ => Err(super::access::denied()),
        }
    }
    fn session_info(
        &self,
        session: &crate::domain::Session,
        terminals: Option<&Value>,
        access: &super::access::Access,
    ) -> Value {
        use crate::workspace::dispatch::automatic::models;
        let mut entry = session_value(session, access.base_session_access(&session.id));
        let rows = terminals
            .and_then(|v| v["items"].as_array())
            .map(Vec::as_slice);
        entry["state"] = json!(crate::agent::contact_state(session, rows));
        let live = rows
            .unwrap_or_default()
            .iter()
            .find(|t| t["live"] == true && t["session_id"] == session.id);
        entry["model"] = json!(live
            .and_then(|t| t["model"].as_str().map(str::to_owned))
            .or_else(|| models::last_known(&self.db, session)));
        entry
    }

    fn object_query(
        &self,
        mut filters: ObjectFilters,
        access: &super::access::Access,
    ) -> CliResult<(String, ObjectFilters, Option<String>)> {
        if !matches!(filters.scope.as_str(), "unarchived" | "archived" | "all") {
            return Err(CliError::new("invalid_arguments", "无效的归档范围"));
        }
        if filters.kind != Kind::Project && filters.is_agent.is_some() {
            return Err(CliError::new(
                "invalid_arguments",
                "is_agent 仅用于筛选项目",
            ));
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
            access.require(access.listed_projects().contains(id))?;
            access.require(filters.path.is_none() || access.own_project.as_ref() == Some(id))?;
        }
        if filters.title.as_ref().is_some_and(|s| s.trim().is_empty()) {
            return Err(CliError::new("invalid_arguments", "标题筛选不能为空"));
        }
        filters.path = filters
            .path
            .map(|path| {
                crate::workspace::identity::normalize_path(&path)
                    .ok_or_else(|| CliError::new("invalid_arguments", "path 需要绝对工作路径"))
            })
            .transpose()?;
        filters.tool = parse_tool(filters.tool.take())?;
        let allowed = match filters.kind {
            // An explicit project was checked above and is filtered in SQL.
            Kind::Session if filters.project.is_some() => None,
            Kind::Session => Some(serde_json::to_string(access.base_sessions())?),
            Kind::Project => Some(serde_json::to_string(access.listed_projects())?),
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
        let agent_filter = match filters.is_agent {
            Some(true) => " AND EXISTS (SELECT 1 FROM project_agents a WHERE a.project_id=s.id)",
            Some(false) => {
                " AND NOT EXISTS (SELECT 1 FROM project_agents a WHERE a.project_id=s.id)"
            }
            None => "",
        };
        let sql = format!(
            "{sql}{agent_filter} AND (?6 IS NULL OR s.id IN (SELECT value FROM json_each(?6)))"
        );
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
        terminals: Option<&Value>,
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
                        items.push(self.session_info(&session, terminals, &access));
                    }
                }
                Kind::Task => return Err(super::task_space::retired()),
                Kind::Project => {
                    if let Some(project) = self.db.get_project(id)? {
                        items.push(json!({
                            "id":project.id, "name":project.name, "visibility":project.visibility,
                            "is_agent": crate::storage::agent_profiles::registration_for_project(&self.db.read(),id)?.is_some(),
                        }));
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
fn session_value(s: &crate::domain::Session, include_directory: bool) -> Value {
    let mut result = json!({"id":s.id,"title":s.title,"tool":s.agent,"project_id":s.project_id,"archived_at":s.archived_at,"started_at":s.started_at,"last_activity_at":s.last_activity_at,"last_conversation_at":s.last_conversation_at});
    if include_directory {
        result["working_directory"] = json!(s.cwd);
    }
    result
}
