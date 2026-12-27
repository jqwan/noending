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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    read_answer: Option<String>,
}
pub(super) fn export(
    c: &Connection,
    link: &str,
    answers: bool,
) -> Result<BTreeMap<String, Progress>> {
    // The scheduler may still change an automatic recipient during preflight.
    // Publishing that provisional ID would pin the lead to the wrong worker
    // when the same attempt switches models before writing anything.
    let mut q=c.prepare("SELECT d.message_id,
 CASE WHEN d.selection IS NOT NULL AND d.delivery='queued' AND d.attempted_at IS NULL AND d.accepted_at IS NULL
      THEN '' ELSE d.target_session_id END,d.attempt,d.accepted_at,d.issue,d.delivery='queued' AND d.attempted_at IS NULL,d.delivery,d.reason,
 CASE WHEN ?2 THEN (SELECT a.id FROM mailbox_messages a WHERE a.recipient_session_id=d.target_session_id
  AND a.peer_id=d.workspace_id AND a.sender_session_id=d.sender_session_id
  AND json_extract(a.headers,'$.supplement_to')=d.message_id
  AND json_extract(a.headers,'$.answer_to') IS NOT NULL AND a.read_at IS NOT NULL ORDER BY a.seq DESC LIMIT 1) END
 FROM dispatches d
 WHERE d.task_id IS NULL AND d.workspace_id=?1 AND d.closure IS NULL")?;
    let entries = q.query_map(params![link, answers], |r| {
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
                read_answer: r.get(8)?,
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
    let Some((id,project,old,auto,prev,accepted,selection))=c.query_row("SELECT d.id,d.project_id,d.target_session_id,d.selection IS NOT NULL,d.attempt,d.accepted_at IS NOT NULL,d.selection
 FROM dispatches d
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
    // Only acknowledge an answer issued to this worker on this exact round.
    let read = if let Some(answer) = p.read_answer.as_deref() {
        if !uuid(answer) || rebind || !accepted {
            return Err(denied());
        }
        c.execute("UPDATE mailbox_messages SET headers=json_set(coalesce(headers,'{}'),'$.answer_read',?1)
          WHERE reply_to=?2 AND sender_session_id=?3 AND peer_id=?4 AND feedback='blocked' AND dispatch_late=0
            AND json_extract(headers,'$.answer_read') IS NULL
            AND id IN (SELECT json_extract(s.value,'$.answer_to') FROM mailbox_messages o,json_each(o.headers,'$.supplements') s
              WHERE o.id=?2 AND json_extract(s.value,'$.id')=?1 AND json_extract(s.value,'$.to')=?5)",
            params![answer,mid,target,link,p.session])?>0
    } else {
        false
    };
    let issue = dispatch::issue::public(&p.issue);
    // Accept and bind against the same row image. Keep the waiting receipt
    // update below separate: it has its own timestamp transition predicate.
    let changed=c.execute("UPDATE dispatches SET target_session_id=?5,attempt=?2,accepted_at=coalesce(accepted_at,?3),issue=?4
 WHERE id=?1 AND (target_session_id!=?5 OR attempt!=?2 OR (accepted_at IS NULL AND ?3 IS NOT NULL) OR issue!=?4)",
 params![id,p.attempt,p.accepted_at,issue,target])?>0;
    let wait = p.waiting && !accepted;
    // A live, deduplicated peer wait is distinct from an unknown terminal write.
    let noted = c.execute(
        "UPDATE dispatches SET delivery=CASE WHEN ?2 THEN 'queued' ELSE delivery END,
 proof=CASE WHEN ?2 THEN 'peer_waiting' ELSE '' END,
 reason=CASE WHEN ?2 THEN '对端已排队，等待空闲会话' ELSE '' END,updated_at=?3
 WHERE id=?1 AND delivery IN ('queued','uncertain') AND (proof='peer_waiting')!=?2",
        params![id, wait, now()],
    )? > 0;
    if changed || noted || read {
        dispatch::record(c, &id, "dispatch_progress")?;
    }
    Ok(changed || noted || read)
}
