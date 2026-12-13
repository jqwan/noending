//! Shared team views, membership and appointments for verified CLI and desktop sessions.
use super::{receipts, service::Command, CliError, CliResult};
use crate::{agent, storage::Db, workspace::home::NoEndingHome};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Membership {
    pub agent_id: String,
    /// Current team revision from team_show.
    pub revision: String,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Appointment {
    pub position_id: String,
    pub agent_id: String,
    /// Current team revision from team_show.
    pub revision: String,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Transfer {
    pub agent_id: String,
    pub from_position_ids: Vec<String>,
    pub to_position_id: String,
    pub revision: String,
}

fn team(db: &Db, home: &NoEndingHome) -> CliResult<agent::Team> {
    agent::list_teams(db, home)?
        .teams
        .pop()
        .ok_or_else(|| CliError::new("not_found", "工作区团队不存在"))
}

fn position_view(position: &agent::TeamPosition) -> Value {
    json!({
        "id": position.role.version.id,
        "kind": position.kind,
        "target_id": position.target_id,
        "name": position.role.content.name,
        "description": position.role.content.description,
        "prompt": position.role.content.prompt,
        "members": position.members,
        "file_permissions": position.file_permissions,
    })
}

pub(crate) fn show(db: &Db, home: &NoEndingHome, session: &str) -> CliResult<Value> {
    let access = super::access::Access::load(db, home, session)?;
    let team = team(db, home)?;
    let visible = team
        .positions
        .iter()
        .filter(|seat| position_visible(&access, seat));
    Ok(json!({
        "id": team.version.id,
        "revision": team.version.revision,
        "name": team.content.name,
        "description": team.content.description,
        "guidelines": team.content.guidelines,
        "member_ids": team.member_ids,
        "positions": visible.map(position_view).collect::<Vec<_>>(),
    }))
}

pub(crate) fn position_visible(access: &super::access::Access, seat: &agent::TeamPosition) -> bool {
    match seat.kind {
        agent::TeamPositionKind::ProjectLead => seat
            .target_id
            .as_deref()
            .is_some_and(|id| access.project_read(id)),
        agent::TeamPositionKind::TaskLead => seat
            .target_id
            .as_deref()
            .is_some_and(|id| access.task_read(id)),
        _ => true,
    }
}

fn parse_id(s: &str) -> CliResult<Uuid> {
    Uuid::parse_str(s)
        .map_err(|_| CliError::new("invalid_arguments", "职位和智能体 ID 必须是 UUID"))
}

pub(crate) fn change(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    request_id: &str,
    command: Command,
) -> CliResult<Value> {
    use agent::TeamEdit;
    let payload = serde_json::to_vec(&command)?;
    let (edit, revision, outcome) = match command {
        Command::TeamAddMember(input) => {
            let agent_id = parse_id(&input.agent_id)?;
            (
                TeamEdit::AddMember { agent_id },
                input.revision,
                json!({"action":"add_member","agent_id":agent_id}),
            )
        }
        Command::TeamRemoveMember(input) => {
            let agent_id = parse_id(&input.agent_id)?;
            (
                TeamEdit::RemoveMember { agent_id },
                input.revision,
                json!({"action":"remove_member","agent_id":agent_id}),
            )
        }
        Command::TeamAppoint(input) => {
            let agent_id = parse_id(&input.agent_id)?;
            let position_id = parse_id(&input.position_id)?;
            (
                TeamEdit::Appoint {
                    agent_id,
                    position_id,
                },
                input.revision,
                json!({"action":"appoint","agent_id":agent_id,"position_id":position_id}),
            )
        }
        Command::TeamDismiss(input) => {
            let agent_id = parse_id(&input.agent_id)?;
            let position_id = parse_id(&input.position_id)?;
            (
                TeamEdit::Dismiss {
                    agent_id,
                    position_id,
                },
                input.revision,
                json!({"action":"dismiss","agent_id":agent_id,"position_id":position_id}),
            )
        }
        Command::TeamTransfer(input) => {
            let agent_id = parse_id(&input.agent_id)?;
            let to_position_id = parse_id(&input.to_position_id)?;
            let from_position_ids = input
                .from_position_ids
                .iter()
                .map(|id| parse_id(id))
                .collect::<CliResult<Vec<_>>>()?;
            let outcome = json!({"action":"transfer","agent_id":agent_id,
                "from_position_ids":from_position_ids,"to_position_id":to_position_id});
            (
                TeamEdit::Transfer {
                    agent_id,
                    from_position_ids,
                    to_position_id,
                },
                input.revision,
                outcome,
            )
        }
        _ => return Err(CliError::new("invalid_arguments", "未知的职位任免操作")),
    };
    receipts::execute_for(home, request_id, Some(session), &payload, || {
        agent::change_appointment_as_session(db, home, session, &revision, edit)?;
        Ok(outcome)
    })
}
