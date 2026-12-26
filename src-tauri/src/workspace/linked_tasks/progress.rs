//! A receiver reports binding and acceptance before ordinary reply processing.
//! Never accept arbitrary error prose or a session from an unrelated project.
use super::*;
use crate::storage::now;
use crate::workspace::dispatch;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Progress {
    session: String,
    attempt: i64,
    accepted_at: Option<String>,
    issue: String,
    waiting: bool,
}
pub(super) fn export(c: &Connection, link: &str) -> Result<BTreeMap<String, Progress>> {
    let mut q=c.prepare("SELECT d.message_id,d.target_session_id,k.attempt,k.accepted_at,k.issue,d.delivery='queued' AND d.attempted_at IS NULL,d.delivery,d.reason
 FROM dispatches d JOIN dispatch_control k ON d.id=k.dispatch_id
 WHERE d.task_id IS NULL AND d.workspace_id=? AND d.closure IS NULL")?;
    let entries = q.query_map([link], |r| {
        Ok((
            r.get(0)?,
            Progress {
                session: r.get(1)?,
                attempt: r.get(2)?,
                accepted_at: r.get(3)?,
                issue: dispatch::issue::cause(
                    &r.get::<_, String>(6)?,
                    &r.get::<_, String>(4)?,
                    &r.get::<_, String>(7)?,
                )
                .to_owned(),
                waiting: r.get(5)?,
            },
        ))
    })?;
    Ok(entries.collect::<rusqlite::Result<_>>()?)
}
pub(super) fn apply(
    c: &Connection,
    link: &str,
    mid: &str,
    p: Progress,
    dir: &Directory,
) -> Result<bool> {
    if !uuid(mid)
        || !matches!(p.attempt, 1 | 2)
        || (!p.session.is_empty() && !uuid(&p.session))
        || p.accepted_at
            .as_ref()
            .is_some_and(|a| chrono::DateTime::parse_from_rfc3339(a).is_err())
    {
        return Err(denied());
    }
    let Some((id,project,old,auto,prev,accepted,selection))=c.query_row("SELECT d.id,d.project_id,d.target_session_id,k.selection IS NOT NULL,k.attempt,k.accepted_at IS NOT NULL,k.selection
 FROM dispatches d JOIN dispatch_control k ON d.id=k.dispatch_id
 WHERE d.task_id IS NOT NULL AND d.message_id=? AND d.project_id LIKE ? AND d.attempted_at IS NOT NULL AND d.active=1 AND d.proof!='peer_conflict'",
 params![mid,format!("peer:{link}:%")],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,bool>(3)?,r.get::<_,i64>(4)?,r.get::<_,bool>(5)?,r.get::<_,Option<dispatch::automatic::Selection>>(6)?.unwrap_or_default()))).optional()? else{return Ok(false)};
    if p.attempt < prev {
        return Ok(false);
    }
    if selection.exclude_session_ids.contains(&p.session) {
        return super::sync::conflict(c, mid, "对端报告了已排除会话，请核实原调度");
    }
    let target = if p.session.is_empty() {
        String::new()
    } else {
        format!("peer:{link}:{}", p.session)
    };
    let rebind = old != target;
    if rebind && (!auto || accepted || (!old.is_empty() && prev == p.attempt)) {
        return Ok(false);
    }
    if rebind
        && !target.is_empty()
        && !dir
            .sessions
            .get(&p.session)
            .is_some_and(|s| project == format!("peer:{link}:{}", s.project))
    {
        return Ok(false);
    }
    if p.accepted_at.is_some() && target.is_empty() {
        return Err(denied());
    }
    let issue = dispatch::issue::public(&p.issue);
    let changed=c.execute("UPDATE dispatch_control SET attempt=?2,accepted_at=coalesce(accepted_at,?3),issue=?4 WHERE dispatch_id=?1 AND (attempt!=?2 OR (accepted_at IS NULL AND ?3 IS NOT NULL) OR issue!=?4)",
 params![id,p.attempt,p.accepted_at,issue])?>0;
    if rebind {
        c.execute(
            "UPDATE dispatches SET target_session_id=?2 WHERE id=?1",
            params![id, target],
        )?;
    }
    let wait = p.waiting && !accepted;
    // A live, deduplicated peer wait is distinct from an unknown terminal write.
    let noted = c.execute(
        "UPDATE dispatches SET delivery=CASE WHEN ?2 THEN 'queued' ELSE delivery END,
 proof=CASE WHEN ?2 THEN 'peer_waiting' ELSE '' END,
 reason=CASE WHEN ?2 THEN '对端已排队，等待空闲会话' ELSE '' END,updated_at=?3
 WHERE id=?1 AND delivery IN ('queued','uncertain') AND (proof='peer_waiting')!=?2",
        params![id, wait, now()],
    )? > 0;
    if rebind || changed || noted {
        dispatch::record(c, &id, "dispatch_progress")?;
    }
    Ok(rebind || changed || noted)
}
