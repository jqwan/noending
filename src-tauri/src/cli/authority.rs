//! Action checks for the CLI, MCP and trusted desktop callers. The GUI is the
//! user authority. A request from a session cannot assume that authority.
use super::{
    access::Access,
    service::{Command, Service},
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
            "当前会话对该对象没有此操作权限",
        ))
    }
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
    require(access.can_launch_in(&project.id))?;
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
        let (current, root) = crate::agent::own_launch_target(db, home, &access.session, actor)?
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
    require(access.can_launch_in(&project))?;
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
            | SessionControl {
                command: ControlCommand::Identity { .. },
            } => return Ok(()),
            ExecuteOnce { .. } => return Err(CliError::new("invalid_arguments", "不能嵌套写请求")),
            // session_permissions loads the verified scope in the projection.
            SessionPermissions(_) => return Ok(()),
            // These operations already bind their own session (including wakes and waits).
            MailboxPeers
            | MailboxList(_)
            | MailboxRead(_)
            | MailboxSend(_)
            | MailboxReply(_)
            | MailboxWait(_)
            | Receipt { .. } => return Ok(()),
            _ => {}
        }
        let access = self.access()?;
        access.check_read(&self.home, command)?;
        match command {
            AgentHealth { id } => {
                require(access.active_agent && uuid::Uuid::parse_str(id).ok() == access.agent_id)
            }
            TaskSpaceRead { .. } | TaskSpaceWrite { .. } => require(access.can_lead()),
            MailboxReceive {}
            | SessionControl {
                command: ControlCommand::Schedule { .. } | ControlCommand::UpgradeInstall { .. },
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
            SubmitExtraction { .. }
            | AgentList { .. }
            | AgentGet { .. }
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
            | SearchSummaries { .. } => require(access.active_session),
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

/// Shared by the GUI and the authenticated caller. Route support is not a
/// reservation: actual delivery rechecks trust, installation, locks and activity.
pub(crate) fn collaboration_capabilities(
    db: &Db,
    a: &Access,
) -> crate::error::Result<serde_json::Value> {
    use crate::{adapters, packages::official, workspace::dispatch};
    let conn = db.read();
    let row = Db::get_session_conn(&conn, &a.session)?
        .ok_or_else(|| crate::error::other("会话不存在"))?;
    let plugin_enabled = official::enabled_conn(&conn, row.agent)?;
    let enabled = a.active_session && plugin_enabled;
    let tool = adapters::adapter_for(row.agent);
    let terminal = enabled && tool.has_terminal_cli();
    let supports_instruction = enabled && dispatch::supports_instruction(&conn, &a.session)?;
    let managed = supports_instruction && !dispatch::unmanaged(&conn, &a.session)?;
    drop(conn);
    let auto_resume = managed
        && uuid::Uuid::parse_str(&row.root_native_session_id).is_ok()
        && (row.agent != crate::domain::AgentTool::Codex
            || crate::terminal::codex_work_source(
                std::path::Path::new(&row.source_path),
                &row.root_native_session_id,
            ))
        && crate::schedules::require_terminal(db, &row.id).is_ok();
    Ok(serde_json::json!({
        "can_lead": enabled && a.can_lead(),
        "can_dispatch": enabled && a.can_dispatch,
        "plugin_enabled": plugin_enabled,
        "supports_instruction": supports_instruction,
        "supports_auto_assign": supports_instruction && a.own_project.as_ref().is_some_and(|p|a.ordinary_projects().contains(p)),
        "supports_mail_wake": terminal && !row.root_native_session_id.trim().is_empty()
            && matches!(tool.continue_route(&row),adapters::ResumeRoute::Terminal),
        "supports_auto_start": terminal && official::hook(row.agent).is_some(),
        "supports_auto_resume": auto_resume,
    }))
}

pub(super) fn permissions(db: &Db, a: &Access, p: Permissions) -> CliResult<serde_json::Value> {
    use serde_json::json;
    let mut info = collaboration_capabilities(db, a)?;
    info["session_id"] = json!(a.session);
    info["agent_id"] = json!(a.agent_id);
    info["own_schedules"] = json!(a.active_session);
    info["agent_session_start"] = json!(a.active_agent);
    info["own_session_resume"] = json!(a.active_agent);
    info["mailbox_scope"] = json!("self");
    info["requires_user_authorization"] = json!(["schedule_changes"]);
    match (p.task, p.project) {
        (Some(_), Some(_)) => {
            return Err(CliError::new(
                "invalid_arguments",
                "一次只查询一个任务或项目",
            ))
        }
        (Some(task), None) => {
            info["task"] = json!({"id":task,"read":a.task_details(&task),
              "manage":a.manages_task(&task)});
        }
        (None, Some(project)) => {
            info["project"] = json!({"id":project,"read":a.ordinary_projects().contains(&project)||a.project_read(&project),
               "read_history":a.project_read(&project),"can_launch":a.can_launch_in(&project),"manage":false});
        }
        _ => {}
    }
    Ok(info)
}
