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
    #[serde(default)]
    pub assigned: bool,
    pub project: Option<String>,
    pub scope: String,
    pub tool: Option<String>,
    pub title: Option<String>,
    pub path: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Command {
    // Only the host may resolve a connection's forward-compatible MCP request.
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
    MailboxMark(crate::mailbox::Mark),
    MailboxWait(crate::mailbox::Wait),
    AgentCreate(crate::agent::AgentProfileInput),
    AgentPublish(crate::agent::PublishCard),
    AgentRename(crate::agent::RenameAgent),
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
    AgentTemplates,
    SessionPermissions(super::authority::Permissions),
    TeamUpdate(super::team::TeamUpdate),
    TeamUpdatePosition(super::team::PositionUpdate),
    TeamSelf,
    TeamShow,
    TeamAddMember(super::team::Membership),
    TeamRemoveMember(super::team::Membership),
    TeamAppoint(super::team::Appointment),
    TeamDismiss(super::team::Appointment),
    TeamTransfer(super::team::Transfer),
    RoomResolve {
        task: String,
    },
    RoomShow {
        room: String,
    },
    RoomMessages {
        room: String,
        run: Option<String>,
        cursor: Option<String>,
        limit: usize,
    },
    RoomSend(crate::collaboration::RoomSend),
    RoomStop(crate::collaboration::RoomStop),
    RoomJoin {
        room: String,
        run: String,
        holder: String,
    },
    RoomWait {
        room: String,
        run: String,
        timeout_seconds: Option<u64>,
        limit: usize,
    },
    RoomAck {
        room: String,
        run: String,
        through_seq: i64,
    },
    RoomLeave {
        room: String,
        run: String,
    },
    /// Internal: the resident participation listener spawned by `room join`.
    RoomListen {
        room: String,
        run: String,
        connection: String,
    },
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
    ExtractionSettings,
    ConfigureExtraction {
        patch: super::extraction_settings::Patch,
    },
    Sources,
    Sync {
        source: Option<String>,
        session: Option<String>,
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
    TaskItems {
        task: String,
    },
    CreateTaskItem {
        task: String,
        content: crate::workspace::task_items::CreateItem,
    },
    UpdateTaskItem {
        task: String,
        item_id: String,
        revision: i64,
        patch: crate::workspace::task_items::ItemPatch,
    },
    AppendTaskItemNote {
        task: String,
        item_id: String,
        text: String,
    },
    DeleteTaskItem {
        task: String,
        item_id: String,
        revision: i64,
    },
    CreateTask {
        title: String,
        description: String,
        projects: Vec<String>,
    },
    UpdateTask {
        id: String,
        title: Option<String>,
        description: Option<String>,
    },
    Archive {
        kind: Kind,
        id: String,
        archived: bool,
    },
    RenameProject {
        id: String,
        name: String,
    },
    RegisterPath {
        path: String,
    },
    TaskProjects {
        id: String,
    },
    SetTaskProjects {
        id: String,
        projects: Vec<String>,
    },
}
impl Command {
    pub(crate) fn available_to_external_session(&self) -> bool {
        use Command::*;
        matches!(
            self,
            Status
                | RuntimeList
                | AgentList { .. }
                | AgentGet { .. }
                | AgentHealth { .. }
                | AgentTemplates
                | SessionPermissions(_)
                | TeamUpdate(_)
                | TeamUpdatePosition(_)
                | AgentCreate(_)
                | AgentPublish(_)
                | AgentRename(_)
                | TeamAddMember(_)
                | TeamRemoveMember(_)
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
                | TaskItems { .. }
                | TaskProjects { .. }
                | CreateTask { .. }
                | UpdateTask { .. }
                | Archive {
                    kind: Kind::Task,
                    ..
                }
                | CreateTaskItem { .. }
                | UpdateTaskItem { .. }
                | AppendTaskItemNote { .. }
                | SetTaskProjects { .. }
                | RenameProject { .. }
                | ExtractionContext { .. }
                | ReadExtraction { .. }
                | SubmitExtraction { .. }
                | RoomResolve { .. }
                | RoomShow { .. }
                | RoomMessages { .. }
                | RoomSend(_)
                | RoomStop(_)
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
                | Self::MailboxMark(_)
                | Self::AgentCreate(_)
                | Self::AgentPublish(_)
                | Self::AgentRename(_)
                | Self::TeamUpdate(_)
                | Self::TeamUpdatePosition(_)
                | Self::TeamAddMember(_)
                | Self::TeamRemoveMember(_)
                | Self::TeamAppoint(_)
                | Self::TeamDismiss(_)
                | Self::TeamTransfer(_)
                | Self::RoomSend(_)
                | Self::RoomStop(_)
                | Self::RoomJoin { .. }
                | Self::RoomAck { .. }
                | Self::RoomLeave { .. }
                | Self::ConfigureExtraction { .. }
                | Self::Sync { .. }
                | Self::CreateTaskItem { .. }
                | Self::UpdateTaskItem { .. }
                | Self::AppendTaskItemNote { .. }
                | Self::DeleteTaskItem { .. }
                | Self::SubmitExtraction { .. }
                | Self::CreateTask { .. }
                | Self::UpdateTask { .. }
                | Self::Archive { .. }
                | Self::RenameProject { .. }
                | Self::RegisterPath { .. }
                | Self::SetTaskProjects { .. }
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
    /// The concrete holder of participation leases started through this
    /// service: one id per MCP server connection; CLI joins share the
    /// resident-listener kind.
    pub instance_id: String,
    agent_caller: crate::session_control::AgentCaller,
    host_session: Option<String>,
    terminal_identity:
        Option<Arc<dyn Fn() -> CliResult<crate::session_control::TerminalIdentity> + Send + Sync>>,
    _access: crate::workspace::home::HomeAccess,
}
impl Service {
    pub(crate) fn open(home: NoEndingHome) -> CliResult<Arc<Self>> {
        Self::open_with_instance(home, "cli-resident".to_string())
    }
    pub(crate) fn open_with_instance(
        home: NoEndingHome,
        instance_id: String,
    ) -> CliResult<Arc<Self>> {
        let access = home.acquire_access()?;
        let db = Arc::new(Db::open(&home.db_path)?);
        let layer = Arc::new(WorkspaceLayer::new(&home));
        Ok(Arc::new(Self {
            db,
            home,
            layer,
            instance_id,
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
            instance_id: crate::storage::new_id(),
            agent_caller: crate::session_control::AgentCaller::from_environment(),
            host_session: Some(session),
            terminal_identity: None,
            _access: home.acquire_access()?,
        }))
    }

    pub(crate) fn from_terminal_rpc(
        home: &NoEndingHome,
        db: Arc<Db>,
        instance_id: String,
        terminal_identity: Arc<
            dyn Fn() -> CliResult<crate::session_control::TerminalIdentity> + Send + Sync,
        >,
    ) -> CliResult<Arc<Self>> {
        Ok(Arc::new(Self {
            db,
            home: home.clone(),
            layer: Arc::new(WorkspaceLayer::new(home)),
            instance_id,
            agent_caller: crate::session_control::AgentCaller::from_environment(),
            host_session: None,
            terminal_identity: Some(terminal_identity),
            _access: home.acquire_access()?,
        }))
    }

    pub(super) fn access(&self) -> CliResult<super::access::Access> {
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

    fn update_ordinary_project(
        &self,
        id: &str,
        update: impl FnOnce(&rusqlite::Connection) -> crate::error::Result<crate::domain::Project>,
    ) -> CliResult<Value> {
        let project = self
            .db
            .tx(|tx| {
                if crate::storage::agent_profiles::path_for_project(tx, id)?.is_some() {
                    return Ok(None);
                }
                update(tx).map(Some)
            })?
            .ok_or_else(|| {
                CliError::new("permission_denied", "智能体项目的管理操作由桌面用户执行")
            })?;
        Ok(json!({"project":project}))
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
        let actual = match &command {
            Command::ExecuteOnce { command, .. } => command.as_ref(),
            other => other,
        };
        self.authorize(actual)?;
        self.execute(command)
    }

    fn execute(self: &Arc<Self>, command: Command) -> CliResult<Value> {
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
                Ok(serde_json::to_value(
                    self.db
                        .mailbox_list(&session, &p.state, p.cursor, p.limit)?,
                )?)
            }
            Command::MailboxRead(p) => {
                let session = self.verified_session(p.session.as_deref())?;
                crate::mailbox::read_with_context(&self.db, &self.home, &session, &p.message_id)
            }
            Command::MailboxSend(p) => {
                let session = self.verified_session(None)?;
                crate::mailbox::send_as(&self.db, &self.home, &session, p, None, || {})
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
            Command::AgentCreate(input) => {
                let (id, project) = crate::agent::create_user_profile(
                    &self.db,
                    &self.home,
                    &self.layer,
                    &crate::skills::Roots::current()?,
                    input,
                )?;
                Ok(serde_json::to_value(crate::agent::Agent {
                    id,
                    name: project.name,
                })?)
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
                crate::agent::list_public_agents(&self.db, name.as_deref())?,
            )?),
            Command::AgentGet { id } => {
                let id = uuid::Uuid::parse_str(&id)
                    .map_err(|_| CliError::new("invalid_arguments", "智能体 ID 无效"))?;
                let card = crate::agent::public_card(&self.db, &self.home, id, &self.access()?)?
                    .ok_or_else(|| CliError::new("not_found", "智能体不存在"))?;
                Ok(serde_json::to_value(card)?)
            }
            Command::AgentTemplates => {
                let items=crate::agent::list_agent_templates(&self.home)?.templates.into_iter()
                  .filter(|t|t.input.allow_team_create)
                  .map(|t| json!({"id":t.version.id,"revision":t.version.revision,"name":t.input.name})).collect::<Vec<_>>();
                Ok(json!({"items":items}))
            }
            Command::AgentHealth { id } => {
                crate::agent::health(&self.db, &self.home, &self.access()?, &id)
            }
            Command::SessionPermissions(p) => {
                super::authority::permissions(&self.db, &self.access()?, p)
            }
            Command::TeamSelf => {
                super::team::personal(&self.db, &self.home, &self.verified_session(None)?)
            }
            Command::TeamShow => {
                super::team::show(&self.db, &self.home, &self.verified_session(None)?)
            }
            Command::AgentRename(_)
            | Command::TeamUpdate(_)
            | Command::TeamUpdatePosition(_)
            | Command::TeamAddMember(_)
            | Command::TeamRemoveMember(_)
            | Command::TeamAppoint(_)
            | Command::TeamDismiss(_)
            | Command::TeamTransfer(_) => Err(CliError::new(
                "invalid_arguments",
                "成员管理和任免操作需要请求编号",
            )),
            Command::AgentSelf => {
                let agent_id = self.verified_profile()?;
                let identity = crate::agent::agent_identity(&self.db, &self.home, agent_id)?
                    .ok_or_else(|| {
                        CliError::new("permission_denied", "已验证的智能体档案不存在")
                    })?;
                Ok(serde_json::to_value(identity)?)
            }
            Command::RoomResolve { task } => crate::collaboration::room_view(&self.db, &task),
            Command::RoomShow { room } => crate::collaboration::room_view_by_room(&self.db, &room),
            Command::RoomMessages {
                room,
                run,
                cursor,
                limit,
            } => crate::collaboration::messages(&self.db, &room, run.as_deref(), cursor, limit),
            Command::RoomSend(p) => crate::collaboration::send(
                &self.db,
                &p.room,
                &p.run,
                &p.message,
                &self.verified_session(None)?,
                // CLI retries with the same --request-id replay the receipt
                // before reaching this point; the column dedupes desktop calls.
                &crate::storage::new_id(),
            ),
            Command::RoomStop(p) => {
                let initiator = self.verified_session(None)?;
                crate::collaboration::stop(
                    &self.db,
                    crate::collaboration::StopParams {
                        room_id: p.room,
                        run_id: p.run,
                        expected_revision: None,
                        initiator_session_id: Some(initiator),
                        request_id: crate::storage::new_id(),
                    },
                )
            }
            Command::RoomJoin {
                room,
                run,
                holder: p_holder,
            } => {
                let session = self.verified_session(None)?;
                let joined = crate::collaboration::join(
                    &self.db,
                    &session,
                    crate::collaboration::RoomJoin {
                        room: room.clone(),
                        run: run.clone(),
                        holder: p_holder.clone(),
                        holder_instance: self.instance_id.clone(),
                    },
                )?;
                let connection = joined["connection_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                // Only a NEW owner starts the resident resource; a reuser of a
                // fresh lease never spawns a second one. A failed spawn rolls
                // the participation back so no fake "connected" remains.
                let spawned = if joined["reused"] == json!(true) {
                    true
                } else if p_holder == "cli" && self.terminal_identity.is_some() {
                    let service = self.clone();
                    let connection = connection.clone();
                    std::thread::Builder::new()
                        .name("terminal-room-listener".into())
                        .spawn(move || {
                            crate::collaboration::listen(
                                &service.db,
                                &room,
                                &run,
                                &connection,
                                || service.verified_session(Some(&session)).is_ok(),
                            );
                        })
                        .is_ok()
                } else if p_holder == "cli" {
                    spawn_room_listener(&self.db, &self.home.root, &room, &run, &connection)
                } else {
                    let service = self.clone();
                    crate::collaboration::spawn_mcp_heartbeat(
                        self.db.clone(),
                        room.clone(),
                        run.clone(),
                        connection.clone(),
                        move || service.verified_session(Some(&session)).is_ok(),
                    )
                };
                if !spawned {
                    let _ = self.db.collaboration_abandon_connection(&connection);
                    return Err(CliError::new(
                        "listener_spawn_failed",
                        "驻留监听启动失败，请重试加入",
                    ));
                }
                Ok(joined)
            }
            Command::RoomWait {
                room,
                run,
                timeout_seconds,
                limit,
            } => {
                let session = self.verified_session(None)?;
                crate::collaboration::room_wait(
                    &self.db,
                    &session,
                    crate::collaboration::RoomWait {
                        room,
                        run,
                        timeout_seconds,
                        limit,
                    },
                    || self.verified_session(Some(&session)).map(|_| ()),
                )
            }
            Command::RoomAck {
                room,
                run,
                through_seq,
            } => crate::collaboration::ack(
                &self.db,
                &self.verified_session(None)?,
                crate::collaboration::RoomAck {
                    room,
                    run,
                    through_seq,
                },
            ),
            Command::RoomLeave { room, run } => crate::collaboration::leave(
                &self.db,
                &self.verified_session(None)?,
                crate::collaboration::RoomLeave { room, run },
            ),
            Command::RoomListen {
                room,
                run,
                connection,
            } => {
                let session = self.verified_session(None)?;
                let owns_lease = self
                    .db
                    .collaboration_participations_for_run(&run)?
                    .iter()
                    .any(|part| {
                        part.id == connection
                            && part.room_id == room
                            && part.session_id == session
                            && part.holder == "cli"
                            && part.left_at.is_none()
                    });
                if !owns_lease {
                    return Err(CliError::new(
                        "identity_mismatch",
                        "参与连接不属于当前已验证会话",
                    ));
                }
                // The resident listener is internal; its exit code never
                // reaches a caller, so keep the JSON contract trivial.
                let code = crate::collaboration::listen(&self.db, &room, &run, &connection, || {
                    self.verified_session(Some(&session)).is_ok()
                });
                Ok(json!({"listening":false,"exit":code}))
            }
            Command::Status => Ok(
                json!({"connected":true,"version":env!("CARGO_PKG_VERSION"),"api_revision":crate::external_session::TOOL_REVISION,"home":self.home.root,"capabilities":["search","session","task","project","summary","freshness","sync","source","runtime","agent","request","session_control","mailbox","room","schedule"]}),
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
            Command::ExtractionSettings => Ok(serde_json::to_value(
                crate::sync::extractor::ExtractionSettings::from_settings(&self.db)?,
            )?),
            Command::ConfigureExtraction { patch } => Ok(serde_json::to_value(
                super::extraction_settings::update(&self.db, patch)?,
            )?),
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
            Command::Sources => Ok(json!({"items":self.db.list_ingest_sources()?})),
            Command::Sync { source, session } => {
                if source.is_some() && session.is_some() {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "source 与 session 不能同时指定",
                    ));
                }
                self.sync(source.as_deref(), session.as_deref())
                    .map_err(|error| {
                        if crate::platform::cancellation::requested() {
                            CliError {
                                code: "cancelled".into(),
                                message: "同步已取消，已提交的会话数据保留".into(),
                                details: error.details,
                            }
                        } else {
                            error
                        }
                    })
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
                use crate::agent::{target_lead, TeamPositionKind};
                let missing = || CliError::new("not_found", format!("{} {id} 不存在", kind.name()));
                match kind {
                    Kind::Session => Ok(session_value(
                        &self.db.get_session(&id)?.ok_or_else(missing)?,
                    )),
                    Kind::Task => self.read_task(&id, false),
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
                            json!({"project":project,"kind":kind,"paths":paths,"responsible_agent":target_lead(&self.db,&self.home,TeamPositionKind::ProjectLead,&id)?,"tasks_command":format!("ne task list --project {id} --scope all"),"sessions_command":format!("ne session list --project {id} --scope all")}),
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
                    &access,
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
            Command::TaskItems { task } => self.read_task(&task, true),
            Command::CreateTaskItem { task, content } => Ok(serde_json::to_value(
                crate::workspace::task_items::create(&self.db, &task, content)?,
            )?),
            Command::UpdateTaskItem {
                task,
                item_id,
                revision,
                patch,
            } => Ok(serde_json::to_value(
                crate::workspace::task_items::update_from_session(
                    &self.db, &task, &item_id, revision, patch,
                )?,
            )?),
            Command::AppendTaskItemNote {
                task,
                item_id,
                text,
            } => Ok(serde_json::to_value(
                crate::workspace::task_items::append_from_session(
                    &self.db,
                    &task,
                    &item_id,
                    &text,
                    &self.verified_session(None)?,
                )?,
            )?),
            Command::DeleteTaskItem {
                task,
                item_id,
                revision,
            } => {
                crate::workspace::task_items::delete(&self.db, &task, &item_id, revision)?;
                Ok(json!({"task_id":task,"item_id":item_id,"deleted":true}))
            }
            Command::CreateTask {
                title,
                description,
                projects,
            } => {
                let task = crate::workspace::workstream::create_workstream(
                    &self.db,
                    &title,
                    &description,
                    &projects,
                )?;
                Ok(json!({"task":task}))
            }
            Command::UpdateTask {
                id,
                title,
                description,
            } => {
                if title.is_none() && description.is_none() {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "需要提供 title 或 description",
                    ));
                }
                self.require(Kind::Task, &id)?;
                let task = crate::workspace::workstream::update_workstream_fields(
                    &self.db,
                    &id,
                    title.as_deref(),
                    description.as_deref(),
                )?;
                Ok(json!({"task":task}))
            }
            Command::Archive { kind, id, archived } => {
                self.require(kind, &id)?;
                let value = match kind {
                    Kind::Task => {
                        let task = if archived {
                            crate::workspace::workstream::archive_workstream(&self.db, &id)?
                        } else {
                            crate::workspace::workstream::restore_workstream(&self.db, &id)?
                        };
                        json!({"task":task})
                    }
                    Kind::Session => {
                        let session = if archived {
                            crate::lifecycle::archive_session(&self.db, &id)?
                        } else {
                            crate::lifecycle::restore_session(&self.db, &id)?
                        };
                        session_value(&session)
                    }
                    Kind::Project => self.update_ordinary_project(&id, |tx| {
                        crate::workspace::project::set_project_archived_conn(tx, &id, archived)
                    })?,
                };
                Ok(value)
            }
            Command::RenameProject { id, name } => {
                self.require(Kind::Project, &id)?;
                self.update_ordinary_project(&id, |tx| {
                    crate::storage::workspace::rename_project_conn(tx, &id, &name)
                })
            }
            Command::RegisterPath { path } => {
                let path = self.register_path(&path)?;
                let project = self.db.get_project(&path.project_id)?;
                Ok(json!({"path":path,"project":project}))
            }
            Command::TaskProjects { id } => {
                self.require(Kind::Task, &id)?;
                Ok(json!({"items":self.visible_task_projects(&id)?}))
            }
            Command::SetTaskProjects { id, projects } => {
                crate::workspace::workstream::set_workstream_projects(&self.db, &id, &projects)?;
                Ok(json!({"items":self.visible_task_projects(&id)?}))
            }
        }
    }
    fn read_task(&self, id: &str, items: bool) -> CliResult<Value> {
        use crate::{
            agent::{target_lead, TeamPositionKind},
            workspace::task_items,
        };
        let access = self.access()?;
        let scoped = access.task_details(id);
        access.require(scoped || access.active_session)?;
        let task = {
            let conn = self.db.read();
            let tx = conn.unchecked_transaction()?;
            if items {
                return Ok(json!({"items":task_items::list_conn(&tx, id)?}));
            }
            crate::storage::get_workstream_conn(&tx, id)?
                .ok_or_else(|| CliError::new("not_found", format!("task {id} 不存在")))?
        };
        if !scoped {
            // Listing and summary access do not expose project links or appointments.
            return Ok(
                json!({"task":{"id":task.id,"title":task.title,"description":task.description}}),
            );
        }
        Ok(
            json!({"task":task,"responsible_agent":target_lead(&self.db,&self.home,TeamPositionKind::TaskLead,id)?,"projects":self.visible_task_projects(id)?}),
        )
    }

    fn visible_task_projects(
        &self,
        id: &str,
    ) -> CliResult<Vec<crate::workspace::workstream::WorkstreamProject>> {
        let own_agent = self.access()?.agent_id.map(|id| id.to_string());
        let conn = self.db.read();
        let mut query = conn.prepare(
            "SELECT p.id, p.name FROM workstream_projects t
            JOIN projects p ON p.id=t.project_id LEFT JOIN project_agents a ON a.project_id=p.id
            WHERE t.workstream_id=?1 AND (a.project_id IS NULL OR a.agent_id=?2)
            ORDER BY p.updated_at DESC, p.id",
        )?;
        let projects = query.query_map(params![id, own_agent], |row| {
            Ok(crate::workspace::workstream::WorkstreamProject {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })?;
        Ok(projects.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn register_path(&self, path: &str) -> CliResult<crate::domain::WorkspacePath> {
        let projection = self.layer.projection();
        let observation = projection.observer().observe(existing_directory(path)?);
        Ok(crate::workspace::project::ensure_workspace_path_outcome(
            &self.db,
            &observation,
            projection.policy(),
        )?
        .path)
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
            Command::AgentRename(ref input) => {
                let session = self.verified_session(None)?;
                return crate::agent::rename_as_session(
                    &self.db,
                    &self.home,
                    &session,
                    id,
                    input,
                    &serde_json::to_vec(&command)?,
                );
            }
            Command::SessionControl { command } => {
                return crate::session_control::request(&self.home, command, Some(id.to_string()));
            }
            Command::MailboxSend(p) => {
                let session = self.verified_session(None)?;
                return crate::mailbox::send_as(&self.db, &self.home, &session, p, Some(id), || {});
            }
            Command::MailboxMark(p) => {
                let session = self.verified_session(None)?;
                return crate::mailbox::mark_as(&self.db, &self.home, &session, p, Some(id));
            }
            command @ (Command::TeamUpdate(_)
            | Command::TeamUpdatePosition(_)
            | Command::TeamAddMember(_)
            | Command::TeamRemoveMember(_)
            | Command::TeamAppoint(_)
            | Command::TeamDismiss(_)
            | Command::TeamTransfer(_)) => {
                let session = self.verified_session(None)?;
                return super::team::change(&self.db, &self.home, &session, id, command);
            }
            other => other,
        };
        let session = self.verified_session(None)?;
        let payload = serde_json::to_vec(&command)?;
        super::receipts::execute_for(&self.home, id, Some(&session), &payload, || {
            self.execute(command)
        })
    }
    fn sync(&self, source: Option<&str>, session: Option<&str>) -> CliResult<Value> {
        // Production CLI owns one Home per process, like the desktop startup.
        let _ = crate::workspace::session::register_workspace_attacher(self.layer.clone());
        if let Some(id) = session {
            self.require(Kind::Session, id)?;
            let messages = crate::ingestion::refresh_session(&self.db, id)?;
            return Ok(json!({"discovered":0,"messages":messages,"failures":[]}));
        }
        if let Some(id) = source {
            let source = self
                .db
                .get_ingest_source(id)?
                .ok_or_else(|| CliError::new("not_found", "同步来源不存在"))?;
            let (discovered, messages) =
                crate::ingestion::reconcile_source(&self.db, &source, &|_| {})?;
            return Ok(json!({"discovered":discovered,"messages":messages,"failures":[]}));
        }
        let report = crate::ingestion::reconcile_all_report(&self.db, &|_| {})?;
        let value = json!({"discovered":report.discovered,"messages":report.messages,"failures":report.failures});
        if !report.failures.is_empty() {
            let mut error = CliError::new("sync_partial_failure", "部分会话来源同步失败");
            error.details = Some(value);
            return Err(error);
        }
        Ok(value)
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
        if filters.assigned && filters.kind != Kind::Task {
            return Err(CliError::new("invalid_arguments", "职责筛选仅适用于任务"));
        }
        if !matches!(filters.scope.as_str(), "unarchived" | "archived" | "all") {
            return Err(CliError::new("invalid_arguments", "无效的归档范围"));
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
        let visible = access.scoped_ids(filters.kind);
        let all_tasks = filters.kind == Kind::Task && access.active_session && !filters.assigned;
        let objects = if filters.assigned {
            let mut assigned = match access.responsible_agent_id() {
                Some(id) => crate::agent::responsibility_task_ids(&self.db, &self.home, id)?,
                None => Vec::new(),
            };
            assigned.retain(|id| visible.contains(id));
            json!(assigned)
        } else if all_tasks {
            Value::Null
        } else {
            json!(visible)
        };
        let allowed =
            json!({"objects":objects,"project":access.responsibility_projects()}).to_string();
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
            Kind::Task => "SELECT s.id, s.title, s.updated_at FROM workstreams s
                WHERE (?1 IS NULL OR EXISTS(
                    SELECT 1 FROM workstream_projects p WHERE p.workstream_id=s.id AND p.project_id=?1))
                AND (?3='all' OR (?3='archived' AND s.visibility='archived')
                    OR (?3='unarchived' AND s.visibility='normal'))
                AND (?4 IS NULL OR instr(lower(s.title),lower(?4))>0)
                AND (?5 IS NULL OR EXISTS(
                    SELECT 1 FROM workstream_projects p JOIN workspace_paths wp ON wp.project_id=p.project_id
                    WHERE p.workstream_id=s.id AND wp.project_id IN (SELECT value FROM json_each(?6,'$.project'))
                    AND wp.canonical_path=?5 COLLATE NOCASE))",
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
        let sql = if all_tasks {
            sql
        } else {
            format!("{sql} AND s.id IN (SELECT value FROM json_each(?6,'$.objects'))")
        };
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
        if filters.kind == Kind::Project {
            let (count, agent_count): (i64, i64) = conn.query_row(
                &format!(
                    "SELECT COUNT(*), COUNT(a.project_id) FROM ({sql}) p
                          LEFT JOIN project_agents a ON a.project_id=p.id"
                ),
                params,
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            Ok(
                json!({"kind":filters.kind,"scope":filters.scope,"count":count,"agent_count":agent_count}),
            )
        } else {
            let count: i64 =
                conn.query_row(&format!("SELECT COUNT(*) FROM ({sql})"), params, |row| {
                    row.get(0)
                })?;
            Ok(json!({"kind":filters.kind,"scope":filters.scope,"count":count}))
        }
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
            if filters.kind == Kind::Task {
                let mut tasks = st
                    .query_map(params, |row| {
                        Ok(json!({
                            "id": row.get::<_, String>(0)?,
                            "title": row.get::<_, String>(1)?,
                            "updated_at": row.get::<_, String>(2)?,
                        }))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let more = tasks.len() > limit;
                tasks.truncate(limit);
                let next = more.then(|| &tasks[limit - 1]["id"]);
                return Ok(json!({"items":tasks, "next_cursor":next, "end":!more}));
            }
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
                Kind::Task => unreachable!("task rows are already projected"),
                Kind::Project => {
                    if let Some(project) = self.db.get_project(id)? {
                        items.push(json!(project));
                    }
                }
            }
        }
        Ok(json!({"items":items,"next_cursor":if more {ids.get(limit-1)} else {None},"end":!more}))
    }
}
/// Spawn the detached resident listener for a fresh participation. The child
/// re-claims its connection id at startup, so a lost race (another join won)
/// exits on its first beat without touching the winner's lease. No shell is
/// involved; on Windows the child hides its own console window.
fn spawn_room_listener(
    db: &Db,
    home: &std::path::Path,
    room: &str,
    run: &str,
    connection: &str,
) -> bool {
    if connection.is_empty() {
        return false;
    }
    let Ok(exe) = crate::cli::executable() else {
        return false;
    };
    let initial = match db.collaboration_participations_for_run(run) {
        Ok(parts) => match parts
            .into_iter()
            .find(|p| p.id == connection && p.left_at.is_none())
        {
            Some(part) => part.last_heartbeat_at,
            None => return false,
        },
        Err(_) => return false,
    };
    let mut command = std::process::Command::new(exe);
    command
        .args([
            "room",
            "listen",
            room,
            "--run",
            run,
            "--lease-id",
            connection,
        ])
        .env("NOENDING_HOME", home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if apply_detached_flags(&mut command).is_err() {
        return false;
    }
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let ready = loop {
        if !matches!(child.try_wait(), Ok(None)) || crate::platform::cancellation::requested() {
            break false;
        }
        let part = db
            .collaboration_participations_for_run(run)
            .ok()
            .and_then(|parts| {
                parts
                    .into_iter()
                    .find(|p| p.id == connection && p.left_at.is_none())
            });
        match part {
            Some(part) if part.last_heartbeat_at != initial => break true,
            None => break false,
            _ => {}
        }
        if std::time::Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    if !ready {
        let _ = child.kill();
        let _ = child.wait();
    }
    ready
}

fn apply_detached_flags(command: &mut std::process::Command) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        crate::platform::exec_runner::prevent_stdio_pipe_inheritance()?;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(any(windows, unix)))]
    let _ = command;
    Ok(())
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
