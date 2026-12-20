//! Action checks for the CLI, MCP and trusted desktop callers. The GUI is the
//! user authority. A request from a session cannot assume that authority.
use super::{
    access::Access,
    service::{Command, Kind, Service},
    CliError, CliResult,
};
use crate::{session_control::ControlCommand, storage::Db, workspace::home::NoEndingHome};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};

fn require(allowed: bool) -> CliResult<()> {
    if allowed {
        Ok(())
    } else {
        Err(CliError::new(
            "permission_denied",
            "当前职位对该对象没有此操作权限",
        ))
    }
}

fn manages_projects(db: &Db, access: &Access, projects: &[String]) -> CliResult<bool> {
    if projects.is_empty() {
        return Ok(access.is_chief());
    }
    let conn = db.read();
    for id in projects {
        if !(access.is_chief() || access.leads_project(id))
            || crate::storage::agent_profiles::path_for_project(&conn, id)?.is_some()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn manages_task(db: &Db, access: &Access, task: &str) -> CliResult<bool> {
    if !access.task_details(task) {
        return Ok(false);
    }
    if access.leads_task(task) || access.is_chief() {
        return Ok(true);
    }
    let projects =
        crate::storage::workstream_projects::project_ids_for_workstream(&db.read(), task)?;
    manages_projects(db, access, &projects)
}

/// Recheck the caller under the team guard and the task's IMMEDIATE write
/// transaction. The appointment read cannot race a transfer or project merge.
pub(crate) fn check_task_manager_locked(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    task: &str,
    tx: &rusqlite::Connection,
) -> crate::error::Result<bool> {
    let team = crate::agent::list_teams_locked(db, home)?;
    let Some(team) = team.teams.first() else {
        return Ok(false);
    };
    task_manager_session(tx, team, session, task)
}

pub(crate) fn task_manager_session(
    tx: &rusqlite::Connection,
    team: &crate::agent::Team,
    session: &str,
    task: &str,
) -> crate::error::Result<bool> {
    use crate::agent::{self, TeamPositionKind};
    if !crate::workspace::task_items::can_execute(tx, task, session)? {
        return Ok(false);
    }
    let Some(actor) = agent::session_agent_id_conn(tx, session)? else {
        return Ok(false);
    };
    let mut projects = std::collections::HashSet::new();
    for seat in team.positions.iter().filter(|s| s.members.contains(&actor)) {
        match (&seat.kind, seat.target_id.as_deref()) {
            (TeamPositionKind::Chief, _) => return Ok(true),
            (TeamPositionKind::TaskLead, Some(id)) if id == task => return Ok(true),
            (TeamPositionKind::ProjectLead, Some(id)) => {
                projects.insert(id);
            }
            _ => {}
        }
    }
    let linked = crate::storage::workstream_projects::project_ids_for_workstream(tx, task)?;
    for id in &linked {
        if !projects.contains(id.as_str())
            || crate::storage::agent_profiles::path_for_project(tx, id)?.is_some()
        {
            return Ok(false);
        }
    }
    Ok(!linked.is_empty())
}

pub(crate) fn authorized_launch_directory(
    db: &Db,
    home: &NoEndingHome,
    access: &Access,
    cwd: &str,
) -> CliResult<String> {
    let path = std::path::Path::new(cwd);
    if !path.is_absolute() || !path.is_dir() {
        return Err(CliError::new(
            "invalid_arguments",
            "启动目录必须是已存在的绝对路径",
        ));
    }
    let physical = crate::workspace::resolver::physical_directory(&path.to_string_lossy())
        .ok_or_else(|| CliError::new("invalid_arguments", "启动目录不存在或不可访问"))?;
    let layer = crate::workspace::wiring::WorkspaceLayer::new(home);
    let projection = layer.projection();
    let resolved = crate::workspace::probe::resolve_project(
        db,
        projection.observer(),
        projection.policy(),
        &physical,
    )?;
    if !matches!(resolved.matched_by, Some("physical_path" | "exact_path")) {
        return Err(CliError::new(
            "permission_denied",
            "会话只能启动在已登记的普通项目目录",
        ));
    }
    let project = resolved.project.ok_or_else(super::access::denied)?;
    require(manages_projects(db, access, &[project.id])?)?;
    Ok(physical)
}

pub(crate) fn check_resume(
    db: &Db,
    home: &NoEndingHome,
    access: &Access,
    session: &str,
) -> CliResult<()> {
    let target = db
        .get_session(session)?
        .ok_or_else(|| CliError::new("permission_denied", "无法恢复目标会话"))?;
    require(!target.is_archived() && session != access.session)?;
    let project = target
        .project_id
        .ok_or_else(|| CliError::new("permission_denied", "会话没有归属项目"))?;
    if access.active_agent && access.own_project.as_ref() == Some(&project) {
        let actor = access.agent_id.ok_or_else(super::access::denied)?;
        require(crate::agent::session_agent_id(db, session)? == Some(actor))?;
        // Reuse the launcher's registered archive checks. A stale path ID
        // must not authorize a different working directory on resume.
        let (current, root, _) =
            crate::agent::member_launch_target(db, home, &access.session, actor)?
                .ok_or_else(super::access::denied)?;
        let cwd = target.cwd.as_deref().ok_or_else(super::access::denied)?;
        require(
            current == actor
                && std::path::Path::new(cwd).is_absolute()
                && std::fs::canonicalize(cwd).is_ok_and(|actual| {
                    std::fs::canonicalize(root).is_ok_and(|expected| actual == expected)
                }),
        )?;
        return Ok(());
    }
    require(manages_projects(
        db,
        access,
        std::slice::from_ref(&project),
    )?)?;
    // The launcher uses the recorded directory.
    // A moved directory must still belong to the session's authorized project.
    let cwd = target
        .cwd
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .map(std::path::Path::new)
        .ok_or_else(|| {
            CliError::new(
                "invalid_arguments",
                "该会话没有记录工作目录，无法在终端续接",
            )
        })?;
    let physical = crate::workspace::resolver::physical_directory(&cwd.to_string_lossy())
        .ok_or_else(super::access::denied)?;
    let layer = crate::workspace::wiring::WorkspaceLayer::new(home);
    let projection = layer.projection();
    let resolved = crate::workspace::probe::resolve_project(
        db,
        projection.observer(),
        projection.policy(),
        &physical,
    )?;
    require(resolved.project.is_some_and(|p| p.id == project))
}

impl Service {
    pub(super) fn authorize(&self, command: &Command) -> CliResult<()> {
        use Command::*;
        match command {
            Status
            | RuntimeList
            | AgentSelf
            | TeamSelf
            | SessionControl {
                command: ControlCommand::Identity { .. },
            } => return Ok(()),
            ExecuteOnce { .. } => return Err(CliError::new("invalid_arguments", "不能嵌套写请求")),
            // session_permissions loads the verified scope in the projection.
            SessionPermissions(_) => return Ok(()),
            // read_task checks the caller and selects the appropriate projection.
            Show {
                kind: Kind::Task, ..
            }
            | TaskItems { .. }
            | TaskSpaceRead { .. } => return Ok(()),
            // These operations already bind their own session (including wakes and waits).
            MailboxPeers
            | MailboxList(_)
            | MailboxRead(_)
            | MailboxMark(_)
            | MailboxSend(_)
            | MailboxReply(_)
            | MailboxWait(_)
            | Receipt { .. }
            | RoomJoin { .. }
            | RoomWait { .. }
            | RoomAck { .. }
            | RoomLeave { .. }
            | RoomListen { .. }
            | RoomSend(_) => return Ok(()),
            _ => {}
        }
        let access = self.access()?;
        access.check_read(&self.db, &self.home, command)?;
        match command {
            AgentHealth { .. } => Ok(()),
            TeamUpdate(_)
            | TeamUpdatePosition(_)
            | AgentTemplates
            | AgentCreate(_)
            | TeamAddMember(_)
            | TeamRemoveMember(_) => require(access.is_chief()),
            AgentRename(_) => require(access.active_agent),
            AgentPublish(_) => require(access.agent_id.is_some()),
            CreateTask { projects, .. } => require(manages_projects(&self.db, &access, projects)?),
            Archive {
                kind: Kind::Task,
                id,
                ..
            }
            | UpdateTask { id, .. }
            | CreateTaskItem { task: id, .. }
            | UpdateTaskItem { task: id, .. } => require(manages_task(&self.db, &access, id)?),
            // Recheck before replaying a receipt, not just at the UPDATE.
            TaskSpaceWrite { task, operation } => {
                require(
                    access.active_session
                        && crate::workspace::task_items::can_execute(
                            &self.db.read(),
                            task,
                            &access.session,
                        )?,
                )?;
                super::task_space::check_operation(operation, || {
                    manages_task(&self.db, &access, task)
                })?;
                if operation["kind"] == "decision" {
                    require(access.can_cite_room(&self.db, operation)?)?;
                }
                Ok(())
            }
            AppendTaskItemNote { task, .. } => require(crate::workspace::task_items::can_execute(
                &self.db.read(),
                task,
                &access.session,
            )?),
            SetTaskProjects { id, projects } => {
                let current = crate::storage::workstream_projects::project_ids_for_workstream(
                    &self.db.read(),
                    id,
                )?;
                require(
                    manages_projects(&self.db, &access, &current)?
                        && manages_projects(&self.db, &access, projects)?,
                )
            }
            RenameProject { id, .. } => require(manages_projects(
                &self.db,
                &access,
                std::slice::from_ref(id),
            )?),
            Archive { .. } => require(false),
            SessionControl {
                command: ControlCommand::Schedule { .. },
            } => require(access.active_session),
            SessionControl {
                command: ControlCommand::Resume { session },
            } => check_resume(&self.db, &self.home, &access, session),
            SessionControl {
                command: ControlCommand::AgentSessionStatus { .. },
            } => require(access.active_agent),
            SessionControl {
                command: ControlCommand::StartAgent(start),
            } => {
                require(access.active_agent)?;
                start
                    .prepare(&self.db, &self.home, &access.session)
                    .map(|_| ())
            }
            SessionControl {
                command: ControlCommand::Start(start),
            } => authorized_launch_directory(&self.db, &self.home, &access, &start.cwd).map(|_| ()),
            SessionControl {
                command: ControlCommand::List { session },
            } => require(
                session
                    .as_ref()
                    .is_none_or(|id| access.base_session_access(id)),
            ),
            SessionControl { .. } => require(false),
            // Other operations check scoped reads above, one-seat appointments in
            // the team writer, extraction at submission, and room stops in the room service.
            TeamAppoint(_)
            | TeamDismiss(_)
            | TeamTransfer(_)
            | RoomStop(_)
            | SubmitExtraction { .. } => Ok(()),
            AgentList { .. }
            | AgentGet { .. }
            | TeamShow
            | RoomResolve { .. }
            | RoomShow { .. }
            | RoomMessages { .. }
            | Freshness { .. }
            | ResolveProject { .. }
            | ResolveSession { .. }
            | ExtractionContext { .. }
            | ReadExtraction { .. }
            | List { .. }
            | Count { .. }
            | Search { .. }
            | Show { .. }
            | Messages(_)
            | Summary { .. }
            | SearchSummaries { .. }
            | TaskProjects { .. } => Ok(()),
            _ => Err(super::access::denied()),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Permissions {
    pub task: Option<String>,
    pub project: Option<String>,
}

pub(super) fn permissions(db: &Db, a: &Access, p: Permissions) -> CliResult<serde_json::Value> {
    use serde_json::json;
    let mut info = json!({"session_id":a.session,"agent_id":a.agent_id,
        "own_schedules":a.active_session,"team_update":a.is_chief(),"manage_members":a.is_chief(),"agent_create":a.is_chief(),
        "agent_session_start":a.active_agent,"agent_session_start_others":a.is_chief(),
        "own_session_resume":a.active_agent,"agent_publish":a.agent_id.is_some(),
        "agent_rename":a.active_agent,"agent_rename_all":a.is_chief(),
        "requires_user_authorization":["appointments","team_changes","agent_rename","schedule_changes"],
        "api_revision":crate::external_session::TOOL_REVISION});
    match (p.task, p.project) {
        (Some(_), Some(_)) => {
            return Err(CliError::new(
                "invalid_arguments",
                "一次只查询一个任务或项目",
            ))
        }
        (Some(task), None) => {
            let execute = crate::workspace::task_items::can_execute(&db.read(), &task, &a.session)?;
            let manage = manages_task(db, a, &task)?;
            let read = a.summary_read(Kind::Task, &task) && db.get_workstream(&task)?.is_some();
            info["task"] = json!({"id":task,"read":read,"append_progress":execute,
              "manage":manage,"archive":manage,"restore":manage,"task_lead":a.leads_task(&task)});
        }
        (None, Some(project)) => {
            let read = a.project_read(&project);
            info["project"] = json!({"id":project,"read":read,"project_lead":a.leads_project(&project),
               "read_history":read,
               "manage":read && manages_projects(db,a,std::slice::from_ref(&project))?});
        }
        _ => {}
    }
    Ok(info)
}
