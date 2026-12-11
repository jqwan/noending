//! Shared team views and appointments for verified CLI and desktop sessions.
use super::{receipts, service::Command, CliError, CliResult};
use crate::{agent, storage::Db, workspace::home::NoEndingHome};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Appointment {
    pub position_id: String,
    /// Agent IDs to appoint. An empty list leaves the position vacant.
    pub members: Vec<String>,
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

pub(crate) fn show(db: &Db, home: &NoEndingHome) -> CliResult<Value> {
    let team = team(db, home)?;
    Ok(json!({
        "id": team.version.id,
        "name": team.content.name,
        "description": team.content.description,
        "guidelines": team.content.guidelines,
        "positions": team.positions.iter().map(position_view).collect::<Vec<_>>(),
    }))
}

pub(crate) fn delegations(db: &Db, home: &NoEndingHome, session: &str) -> CliResult<Value> {
    let team = team(db, home)?;
    let positions: Vec<_> = team
        .positions
        .iter()
        .filter(|p| p.delegated_session_id.as_deref() == Some(session))
        .map(position_view)
        .collect();
    let eligible_agents = if positions.is_empty() {
        Vec::new()
    } else {
        agent::list_public_agents(db, None)?
    };
    Ok(json!({ "positions": positions, "eligible_agents": eligible_agents }))
}

pub(crate) fn appoint(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    request_id: &str,
    input: Appointment,
) -> CliResult<Value> {
    let position_id = Uuid::parse_str(&input.position_id)
        .map_err(|_| CliError::new("invalid_arguments", "职位 ID 无效"))?;
    let members = input
        .members
        .iter()
        .map(|s| {
            Uuid::parse_str(s).map_err(|_| CliError::new("invalid_arguments", "智能体 ID 无效"))
        })
        .collect::<CliResult<Vec<_>>>()?;
    let payload = serde_json::to_vec(&Command::TeamAppoint(input.clone()))?;
    receipts::execute_for(home, request_id, Some(session), &payload, || {
        agent::appoint_as_delegate(db, home, session, position_id, members)?;
        Ok(json!({"position_id": position_id, "members": input.members}))
    })
}
