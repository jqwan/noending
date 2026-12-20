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

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TeamUpdate {
    pub revision: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub guidelines: Option<String>,
    pub user_label: Option<String>,
    pub chief_label: Option<String>,
    pub member_label: Option<String>,
    pub project_lead_label: Option<String>,
    pub task_lead_label: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PositionUpdate {
    pub revision: String,
    pub position_id: String,
    pub description: Option<String>,
    pub prompt: Option<String>,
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
    })
}

/// Use the same live team snapshot as the effective role checks.
pub(crate) fn personal(db: &Db, home: &NoEndingHome, session: &str) -> CliResult<Value> {
    let actor = db.get_session(session)?.ok_or_else(super::access::denied)?;
    let authority = agent::session_authority(db, home, &actor)?;
    let id = authority
        .agent_id
        .filter(|_| authority.active_agent)
        .ok_or_else(super::access::denied)?;
    let member = authority.member_guidelines.is_some();
    let positions = authority
        .positions
        .iter()
        .filter(|_| member)
        .map(|seat| {
            json!({
                "kind": seat.kind, "target_id": seat.target_id, "name": seat.role.content.name,
                "description": seat.role.content.description, "prompt": seat.role.content.prompt,
            })
        })
        .collect::<Vec<_>>();
    Ok(
        json!({"agent_id": id, "member": member, "positions": positions, "guidelines": authority.member_guidelines}),
    )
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
        "labels":team.content.labels,"member_ids": team.member_ids,
        "positions": visible.map(position_view).collect::<Vec<_>>(),
    }))
}

pub(crate) fn position_visible(access: &super::access::Access, seat: &agent::TeamPosition) -> bool {
    match seat.kind {
        agent::TeamPositionKind::ProjectLead => seat
            .target_id
            .as_deref()
            .is_some_and(|id| access.responsibility_projects().contains(id)),
        agent::TeamPositionKind::TaskLead => seat
            .target_id
            .as_deref()
            .is_some_and(|id| access.task_details(id)),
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
    if matches!(
        command,
        Command::TeamUpdate(_) | Command::TeamUpdatePosition(_)
    ) {
        return receipts::execute_for(home, request_id, Some(session), &payload, || {
            let current = team(db, home)?;
            let (edit, revision, action) = match command {
                Command::TeamUpdate(p)
                    if p.name.is_some()
                        || p.description.is_some()
                        || p.guidelines.is_some()
                        || p.user_label.is_some()
                        || p.chief_label.is_some()
                        || p.member_label.is_some()
                        || p.project_lead_label.is_some()
                        || p.task_lead_label.is_some() =>
                {
                    let mut input = current.content;
                    if let Some(text) = p.user_label {
                        input.labels.user = text;
                    }
                    if let Some(text) = p.chief_label {
                        input.labels.chief = text
                    }
                    if let Some(text) = p.member_label {
                        input.labels.member = text
                    }
                    if let Some(text) = p.project_lead_label {
                        input.labels.project_lead = text
                    }
                    if let Some(text) = p.task_lead_label {
                        input.labels.task_lead = text
                    }
                    if let Some(name) = p.name {
                        input.name = name
                    }
                    if let Some(text) = p.description {
                        input.description = text
                    }
                    if let Some(text) = p.guidelines {
                        input.guidelines = text
                    }
                    (TeamEdit::Update { input }, p.revision, "update")
                }
                Command::TeamUpdatePosition(p) if p.description.is_some() || p.prompt.is_some() => {
                    let position_id = parse_id(&p.position_id)?;
                    let mut input = current
                        .positions
                        .into_iter()
                        .find(|p| p.role.version.id == position_id.to_string())
                        .ok_or_else(|| CliError::new("not_found", "该职位不存在"))?
                        .role
                        .content;
                    if let Some(text) = p.description {
                        input.description = text
                    }
                    if let Some(text) = p.prompt {
                        input.prompt = text
                    }
                    (
                        TeamEdit::UpdatePosition { position_id, input },
                        p.revision,
                        "update_position",
                    )
                }
                _ => return Err(CliError::new("invalid_arguments", "请指定要修改的文字字段")),
            };
            if revision != current.version.revision {
                return Err(CliError::new("stale_revision", "团队已修改，请重新读取。"));
            }
            let saved = agent::change_team_inner(db, home, current.version, edit, Some(session))?;
            Ok(json!({"action":action,"revision":saved.version.revision}))
        });
    }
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
