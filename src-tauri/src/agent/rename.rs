//! Display-name writes use live team authority and the existing project/card writer.
use super::{files, profiles, teams::active_agent, RenameAgent, Team, TeamPositionKind};
use crate::{
    cli::{access::denied, receipts, CliError, CliResult},
    storage::Db,
    workspace::{home::NoEndingHome, project},
};
use rusqlite::Connection;
use serde_json::{json, Value};
use uuid::Uuid;

fn target_id(raw: &str) -> CliResult<Uuid> {
    Uuid::parse_str(raw).map_err(|_| CliError::new("invalid_arguments", "智能体 ID 无效"))
}

// The transport supplies session; none of these authority facts comes from input.
fn check(conn: &Connection, team: &Team, session: &str, target: Uuid) -> CliResult<()> {
    let actor = profiles::session_agent_id_conn(conn, session)?.ok_or_else(denied)?;
    let active: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND archived_at IS NULL)",
        [session],
        |row| row.get(0),
    )?;
    if !active || !active_agent(conn, actor)? {
        return Err(denied());
    }
    // The right to change one's own name follows the profile, not membership.
    if actor == target {
        return Ok(());
    }
    if !team.member_ids.contains(&actor)
        || !active_agent(conn, target)?
        || !team
            .positions
            .iter()
            .any(|seat| seat.kind == TeamPositionKind::Chief && seat.members.contains(&actor))
    {
        return Err(denied());
    }
    Ok(())
}

pub(crate) fn rename_as_session(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    request_id: &str,
    input: &RenameAgent,
    payload: &[u8],
) -> CliResult<Value> {
    let _guard = profiles::lock(home)?;
    let id = target_id(&input.id)?;
    let team = super::list_teams_locked(db, home)?
        .teams
        .pop()
        .ok_or_else(denied)?;
    // Recheck even on receipt replay. Hold the shared profile/team lock until
    // replay or writing completes, so a revoked chief cannot reuse a receipt.
    check(&db.read(), &team, session, id)?;
    receipts::execute_for(home, request_id, Some(session), payload, || {
        crate::storage::ensure_not_empty("智能体名称", &input.name)?;
        let (profile, path) = profiles::project_archive_by_id(db, home, id)?.ok_or_else(denied)?;
        let root = profiles::validate_directory(home, &path)?;
        let revision = files::read_document(&root, "IDENTITY.md")?.map(|(_, rev)| rev);
        if revision.as_deref() != Some(input.revision.as_str()) {
            return Err(CliError::new("stale_revision", "名片已变化，请重新读取"));
        }
        let saved = project::rename_project_checked_locked(
            db,
            home,
            &profile.id,
            &input.name,
            Some((id, &input.revision)),
            |conn| check(conn, &team, session, id).map_err(crate::error::other),
        )?;
        let _ = crate::cli::transport::publish_private(
            &home.runtime_dir.join("agent-card-changed"),
            &crate::storage::new_id(),
        );
        Ok(json!({"id":id,"name":saved.name,"renamed":true}))
    })
}
