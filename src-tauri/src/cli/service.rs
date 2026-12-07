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

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) enum FollowUp {
    #[serde(rename = "self")]
    Myself,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObjectFilters {
    pub kind: Kind,
    pub follow_up: Option<FollowUp>,
    pub project: Option<String>,
    pub scope: String,
    pub tool: Option<String>,
    pub title: Option<String>,
    pub path: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Command {
    ExecuteOnce {
        request_id: String,
        command: Box<Command>,
    },
    Receipt {
        id: String,
    },
    MailboxList(crate::mailbox::List),
    MailboxRead(crate::mailbox::Read),
    MailboxSend(crate::mailbox::Send),
    MailboxMark(crate::mailbox::Mark),
    MailboxWait(crate::mailbox::Wait),
    AgentMailboxList(crate::mailbox::AgentList),
    AgentMailboxRead(crate::mailbox::AgentRead),
    AgentMailboxSend(crate::mailbox::AgentSend),
    AgentMailboxChange(crate::mailbox::AgentChange),
    AgentCreate(crate::agent::AgentProfileInput),
    AgentList {
        name: Option<String>,
    },
    AgentGet {
        id: String,
    },
    AgentSelf,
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
        from_session: String,
        holder: String,
    },
    RoomWait {
        room: String,
        run: String,
        from_session: String,
        timeout_seconds: Option<u64>,
        limit: usize,
    },
    RoomAck {
        room: String,
        run: String,
        from_session: String,
        through_seq: i64,
    },
    RoomLeave {
        room: String,
        run: String,
        from_session: String,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        follow_up: Option<FollowUp>,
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
    SetTaskFollow {
        id: String,
        following: bool,
    },
    SetTaskProjects {
        id: String,
        projects: Vec<String>,
    },
}
impl Command {
    pub(crate) fn is_write(&self) -> bool {
        if let Self::SessionControl { command } = self {
            return command.is_write();
        }
        matches!(
            self,
            Self::MailboxSend(_)
                | Self::MailboxMark(_)
                | Self::AgentCreate(_)
                | Self::AgentMailboxSend(_)
                | Self::AgentMailboxChange(_)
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
                | Self::SetTaskFollow { .. }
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
            _access: access,
        }))
    }

    fn agent_session(&self, claimed: Option<&str>) -> CliResult<String> {
        let session = self.agent_caller.verify(&self.home)?;
        if claimed.is_some_and(|claimed| claimed != session) {
            return Err(CliError::new(
                "identity_mismatch",
                "来源会话与已验证身份不一致",
            ));
        }
        Ok(session)
    }

    fn authorize_session_mailbox(&self, recipient: &str) -> CliResult<()> {
        if crate::agent::session_agent_id(&self.db, recipient)?.is_some() {
            self.agent_session(Some(recipient))?;
        }
        Ok(())
    }

    fn session_mail_sender(&self, claimed: &str, recipient: &str) -> CliResult<(String, bool)> {
        let sender = if self.agent_caller.has_credentials() {
            self.agent_session(None)?
        } else {
            crate::mailbox::actor(&self.db, &self.home, Some(claimed))?
        };
        let protected = crate::agent::session_agent_id(&self.db, &sender)?.is_some()
            || crate::agent::session_agent_id(&self.db, recipient)?.is_some();
        if protected && !self.agent_caller.has_credentials() {
            return Err(CliError::new(
                "session_access_required",
                "智能体对话的收发信需要会话凭证",
            ));
        }
        Ok((sender, protected))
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
        match command {
            Command::ExecuteOnce {
                request_id,
                command,
            } => self.execute_once(&request_id, *command),
            Command::Receipt { id } => {
                if self.agent_caller.has_credentials() {
                    let session = self.agent_session(None)?;
                    match super::receipts::show_for(&self.home, &id, Some(&session)) {
                        Err(error) if error.code == "not_found" => {}
                        result => return result,
                    }
                }
                super::receipts::show(&self.home, &id)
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
            Command::MailboxList(p) => {
                self.authorize_session_mailbox(&p.session)?;
                Ok(serde_json::to_value(
                    self.db
                        .mailbox_list(&p.session, &p.state, p.cursor, p.limit)?,
                )?)
            }
            Command::MailboxRead(p) => {
                self.authorize_session_mailbox(&p.session)?;
                Ok(serde_json::to_value(
                    self.db.mailbox_read(&p.session, &p.message_id)?,
                )?)
            }
            Command::MailboxSend(p) => {
                let (sender, _) = self.session_mail_sender(&p.from_session, &p.session)?;
                crate::mailbox::send(&self.db, &sender, p)
            }
            Command::MailboxMark(p) => {
                self.authorize_session_mailbox(&p.session)?;
                crate::mailbox::mark(&self.db, &self.home, p)
            }
            Command::MailboxWait(p) => {
                self.authorize_session_mailbox(&p.session)?;
                crate::mailbox::wait(&self.db, p)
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
            Command::AgentList { name } => Ok(serde_json::to_value(
                crate::agent::list_public_agents(&self.db, name.as_deref())?,
            )?),
            Command::AgentGet { id } => {
                let id = uuid::Uuid::parse_str(&id)
                    .map_err(|_| CliError::new("invalid_arguments", "智能体 ID 无效"))?;
                let card = crate::agent::public_card(&self.db, &self.home, id)?
                    .ok_or_else(|| CliError::new("not_found", "智能体不存在"))?;
                Ok(serde_json::to_value(card)?)
            }
            Command::AgentSelf => {
                let agent_id = self.agent_caller.verify_profile(&self.home)?;
                let identity = crate::agent::agent_identity(&self.db, &self.home, agent_id)?
                    .ok_or_else(|| {
                        CliError::new("permission_denied", "已验证的智能体档案不存在")
                    })?;
                Ok(serde_json::to_value(identity)?)
            }
            Command::AgentMailboxList(p) => {
                let caller = self.agent_session(p.from_session.as_deref())?;
                crate::mailbox::agent_list(&self.db, &self.home, &caller, p)
            }
            Command::AgentMailboxRead(p) => {
                let caller = self.agent_session(p.from_session.as_deref())?;
                crate::mailbox::agent_read(&self.db, &self.home, &caller, p)
            }
            Command::AgentMailboxSend(p) => {
                let caller = self.agent_session(p.from_session.as_deref())?;
                crate::mailbox::agent_send(&self.db, &self.home, &caller, p)
            }
            Command::AgentMailboxChange(p) => {
                let caller = self.agent_session(p.from_session.as_deref())?;
                crate::mailbox::agent_change(&self.db, &self.home, &caller, p)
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
                &self.home,
                &p.room,
                &p.run,
                &p.message,
                Some(&p.from_session),
                // CLI retries with the same --request-id replay the receipt
                // before reaching this point; the column dedupes desktop calls.
                &crate::storage::new_id(),
            ),
            Command::RoomStop(p) => {
                let initiator = crate::mailbox::actor(&self.db, &self.home, Some(&p.from_session))?;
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
                from_session,
                holder: p_holder,
            } => {
                let joined = crate::collaboration::join(
                    &self.db,
                    &self.home,
                    crate::collaboration::RoomJoin {
                        room: room.clone(),
                        run: run.clone(),
                        from_session,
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
                } else if p_holder == "cli" {
                    spawn_room_listener(&self.db, &self.home.root, &room, &run, &connection)
                } else {
                    crate::collaboration::spawn_mcp_heartbeat(
                        self.db.clone(),
                        room.clone(),
                        run.clone(),
                        connection.clone(),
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
                from_session,
                timeout_seconds,
                limit,
            } => crate::collaboration::room_wait(
                &self.db,
                &self.home,
                crate::collaboration::RoomWait {
                    room,
                    run,
                    from_session,
                    timeout_seconds,
                    limit,
                },
            ),
            Command::RoomAck {
                room,
                run,
                from_session,
                through_seq,
            } => crate::collaboration::ack(
                &self.db,
                &self.home,
                crate::collaboration::RoomAck {
                    room,
                    run,
                    from_session,
                    through_seq,
                },
            ),
            Command::RoomLeave {
                room,
                run,
                from_session,
            } => crate::collaboration::leave(
                &self.db,
                &self.home,
                crate::collaboration::RoomLeave {
                    room,
                    run,
                    from_session,
                },
            ),
            Command::RoomListen {
                room,
                run,
                connection,
            } => {
                // The resident listener is internal; its exit code never
                // reaches a caller, so keep the JSON contract trivial.
                let code = crate::collaboration::listen(&self.db, &room, &run, &connection);
                Ok(json!({"listening":false,"exit":code}))
            }
            Command::Status => Ok(
                json!({"connected":true,"version":env!("CARGO_PKG_VERSION"),"home":self.home.root,"capabilities":["search","session","task","project","summary","freshness","sync","source","runtime","agent","request","session_control","mailbox","agent_mailbox","room"]}),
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
                Ok(serde_json::to_value(context::freshness::view(
                    &self.db,
                    kind.map(Kind::name),
                    id.as_deref(),
                )?)?)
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
                let mut value = session_value(&session);
                value["native_id"] = json!(session.root_native_session_id);
                Ok(value)
            }
            Command::ExtractionContext { kind, id, mode } => {
                self.require(kind, &id)?;
                context::interactive::context(&self.db, &self.home, kind.name(), &id, mode)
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
                if let Some(id) = &project {
                    self.require(Kind::Project, id)?;
                }
                super::search::page(
                    &self.db,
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
                self.require(kind, &id)?;
                match kind {
                    Kind::Session => Ok(session_value(&self.db.get_session(&id)?.unwrap())),
                    Kind::Task => Ok(
                        json!({"task":self.db.get_workstream(&id)?,"agents":crate::workspace::workstream::agents_for_workstream(&self.db,&id)?,"projects":crate::workspace::workstream::projects_for_workstream(&self.db,&id)?}),
                    ),
                    Kind::Project => {
                        let project = self.db.get_project(&id)?.unwrap();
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
                            json!({"project":project,"kind":kind,"paths":paths,"tasks_command":format!("ne task list --project {id} --scope all"),"sessions_command":format!("ne session list --project {id} --scope all")}),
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
                if let Some(id) = &project {
                    self.require(Kind::Project, id)?;
                }
                super::summaries::page(
                    &self.db,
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
            Command::TaskItems { task } => {
                Ok(json!({"items": crate::workspace::task_items::list(&self.db, &task)?}))
            }
            Command::CreateTaskItem { task, content } => Ok(serde_json::to_value(
                crate::workspace::task_items::create(&self.db, &task, content)?,
            )?),
            Command::UpdateTaskItem {
                task,
                item_id,
                revision,
                patch,
            } => Ok(serde_json::to_value(crate::workspace::task_items::update(
                &self.db, &task, &item_id, revision, patch,
            )?)?),
            Command::AppendTaskItemNote {
                task,
                item_id,
                text,
            } => Ok(serde_json::to_value(
                crate::workspace::task_items::append_note(&self.db, &task, &item_id, &text)?,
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
                follow_up,
                title,
                description,
                projects,
            } => {
                let agent = self.followup_agent(follow_up)?;
                let task = crate::workspace::workstream::create_with_agents(
                    &self.db,
                    &title,
                    &description,
                    &projects,
                    agent.as_slice(),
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
            Command::SetTaskFollow { id, following } => {
                let agent = self.agent_caller.verify_profile(&self.home)?;
                let agents = [agent];
                let (add, remove): (&[uuid::Uuid], &[uuid::Uuid]) = if following {
                    (&agents, &[])
                } else {
                    (&[], &agents)
                };
                crate::workspace::workstream::change_agents(&self.db, &id, add, remove)?;
                Ok(json!({"task_id":id,"agent_id":agent,"following":following}))
            }
            Command::TaskProjects { id } => {
                self.require(Kind::Task, &id)?;
                Ok(
                    json!({"items":crate::workspace::workstream::projects_for_workstream(&self.db,&id)?}),
                )
            }
            Command::SetTaskProjects { id, projects } => {
                crate::workspace::workstream::set_workstream_projects(&self.db, &id, &projects)?;
                Ok(
                    json!({"items":crate::workspace::workstream::projects_for_workstream(&self.db,&id)?}),
                )
            }
        }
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
        let (actor, _) = self.session_mail_sender(claimed, claimed)?;
        if actor != claimed {
            return Err(CliError::new("identity_mismatch", "当前会话与收件会话不符"));
        }
        context::delegation::verify_recipient(&self.db, mail, &actor)
    }
    fn execute_once(self: &Arc<Self>, id: &str, command: Command) -> CliResult<Value> {
        if !command.is_write() {
            return Err(CliError::new("invalid_arguments", "请求编号只支持写操作"));
        }
        if let Command::SessionControl { command } = command {
            return crate::session_control::request(&self.home, command, Some(id.to_string()));
        }
        // A request for "self" identifies a durable agent, even across its sessions.
        let payload = match &command {
            Command::CreateTask {
                follow_up: Some(_), ..
            }
            | Command::SetTaskFollow { .. } => {
                let agent = self.agent_caller.verify_profile(&self.home)?;
                serde_json::to_vec(&(&command, agent))?
            }
            _ => serde_json::to_vec(&command)?,
        };
        if let Command::MailboxSend(p) = command {
            let (sender, protected) = self.session_mail_sender(&p.from_session, &p.session)?;
            return super::receipts::execute_for(
                &self.home,
                id,
                protected.then_some(sender.as_str()),
                &payload,
                || crate::mailbox::send(&self.db, &sender, p),
            );
        }
        let session = match &command {
            Command::SubmitExtraction {
                delegation: Some(mail),
                from_session: Some(sender),
                ..
            } => {
                self.verify_delegated_sender(mail, sender)?;
                self.agent_caller.has_credentials().then(|| sender.clone())
            }
            Command::AgentMailboxSend(p) => Some(self.agent_session(p.from_session.as_deref())?),
            Command::AgentMailboxChange(p) => {
                let caller = self.agent_session(p.from_session.as_deref())?;
                crate::mailbox::own_agent(&self.db, &caller, &p.agent)?;
                Some(caller)
            }
            Command::MailboxMark(p)
                if crate::agent::session_agent_id(&self.db, &p.session)?.is_some() =>
            {
                Some(self.agent_session(Some(&p.session))?)
            }
            _ => None,
        };
        super::receipts::execute_for(&self.home, id, session.as_deref(), &payload, || {
            self.dispatch(command)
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
    fn followup_agent(&self, follow_up: Option<FollowUp>) -> CliResult<Option<uuid::Uuid>> {
        follow_up
            .map(|_| self.agent_caller.verify_profile(&self.home))
            .transpose()
    }

    fn object_query(
        &self,
        mut filters: ObjectFilters,
    ) -> CliResult<(String, ObjectFilters, Option<String>)> {
        if filters.follow_up.is_some() && filters.kind != Kind::Task {
            return Err(CliError::new("invalid_arguments", "跟进筛选仅适用于任务"));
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
        let tool_or_agent_id = match filters.kind {
            Kind::Task => self
                .followup_agent(filters.follow_up)?
                .map(|id| id.to_string()),
            _ => parse_tool(filters.tool.take())?,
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
            Kind::Task => "SELECT s.id FROM workstreams s
                WHERE (?1 IS NULL OR EXISTS(
                    SELECT 1 FROM workstream_projects p WHERE p.workstream_id=s.id AND p.project_id=?1))
                AND (?2 IS NULL OR EXISTS(SELECT 1 FROM workstream_agents a WHERE a.workstream_id=s.id AND a.agent_id=?2))
                AND (?3='all' OR (?3='archived' AND s.visibility='archived')
                    OR (?3='unarchived' AND s.visibility='normal'))
                AND (?4 IS NULL OR instr(lower(s.title),lower(?4))>0)
                AND (?5 IS NULL OR EXISTS(
                    SELECT 1 FROM workstream_projects p JOIN workspace_paths wp ON wp.project_id=p.project_id
                    WHERE p.workstream_id=s.id AND wp.canonical_path=?5 COLLATE NOCASE))",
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
        Ok((sql, filters, tool_or_agent_id))
    }

    fn count(&self, filters: ObjectFilters) -> CliResult<Value> {
        let (sql, filters, tool_or_agent_id) = self.object_query(filters)?;
        let params = params![
            filters.project,
            tool_or_agent_id,
            filters.scope,
            filters.title,
            filters.path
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
        let (sql, filters, tool_or_agent_id) = self.object_query(filters)?;
        let ids = {
            let conn = self.db.read();
            let mut st = conn.prepare(&format!("{sql} AND s.id>?6 ORDER BY s.id LIMIT ?7"))?;
            let rows = st.query_map(
                params![
                    filters.project,
                    tool_or_agent_id,
                    filters.scope,
                    filters.title,
                    filters.path,
                    cursor.as_deref().unwrap_or(""),
                    (limit + 1) as i64
                ],
                |r| r.get::<_, String>(0),
            )?;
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
                Kind::Task => {
                    if let Some(task) = self.db.get_workstream(id)? {
                        items.push(json!(task));
                    }
                }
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
        use std::os::windows::{io::AsRawHandle, process::CommandExt};
        use windows_sys::Win32::{
            Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE},
            Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE},
        };
        // CREATE_NO_WINDOW: a detached listener must not own a console.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);

        // Redirecting the listener's stdio to NUL does not stop Windows from
        // inheriting other inheritable handles. Keep the caller's pipes from
        // staying open after this one-shot CLI process exits.
        for handle in [
            std::io::stdin().as_raw_handle(),
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ] {
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                continue;
            }
            // SAFETY: each handle is borrowed from this process's stdio.
            if unsafe { GetFileType(handle) == FILE_TYPE_PIPE }
                && unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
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
