//! Session-only work letters. Remote workers may have no local task row.
use super::*;

pub(super) fn get(c: &Connection, who: &str, id: &str, after: u64) -> Result<Value> {
    let (sender, original): (String, String) = c
        .query_row(
            "SELECT sender_session_id,message_id FROM dispatches
         WHERE id=?1 AND active=1 AND delivery='delivered'
         AND (sender_session_id=?2 OR (target_session_id=?2 AND accepted_at IS NOT NULL))",
            params![id, who],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(denied)?;
    // A verified remote reply can arrive before the separate acceptance frame.
    // Leads rely on the same current candidate as review. Workers must have accepted.
    if sender == who {
        if after != 0 {
            return Err(invalid());
        }
        return feedback(c, who, id);
    }
    if !in_progress(c, who, &original)? {
        return Err(denied());
    }
    // Like inbox_receive, verify the physical checkout. A recorded path may
    // now be missing or on another branch. Keep just enough context to ask for help.
    match crate::workspace::item_worktrees::check(c, &original) {
        Ok(()) => brief(c, who, id, &original, after),
        Err(crate::error::AppError::WorktreeUnavailable(_)) => Ok(json!({
            "role":"worker", "dispatch_id":id,
            "hint":"工作树不可用，停止操作并用 task_report help 联系负责人。"
        })),
        Err(err) => Err(err),
    }
}

fn in_progress(c: &Connection, who: &str, mid: &str) -> Result<bool> {
    Ok(dispatch::current_instruction(c, who, mid, true)? && !dispatch::submitted(c, mid)?)
}

// Filter before counting pages. Superseded orders and local submissions can
// still be active while their peer is catching up.
pub(super) fn assigned(c: &Connection, who: &str, after: usize, limit: usize) -> Result<Value> {
    let mut stmt = c.prepare(
        "SELECT d.id,d.message_id,d.task_id,d.item_id,json_extract(m.headers,'$.subject')
         FROM dispatches d JOIN mailbox_messages m ON m.id=d.message_id
         WHERE d.target_session_id=?1 AND d.active=1 AND d.accepted_at IS NOT NULL
           AND d.delivery='delivered' AND m.read_at IS NOT NULL
         ORDER BY d.updated_at DESC,d.id",
    )?;
    let mut rows = stmt.query([who])?;
    let mut items = Vec::new();
    let mut skip = after;
    let mut cursor = None;
    while let Some(r) = rows.next()? {
        if !in_progress(c, who, &r.get::<_, String>(1)?)? {
            continue;
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if items.len() == limit {
            cursor = Some(after + limit);
            break;
        }
        items.push(json!({
            "dispatch_id":r.get::<_,String>(0)?, "task_id":r.get::<_,Option<String>>(2)?,
            "item_id":r.get::<_,Option<String>>(3)?, "subject":r.get::<_,Option<String>>(4)?
        }));
    }
    Ok(json!({"items":items,"next_cursor":cursor}))
}

// Only the latest on-time answer addressed to the current lead. A newer
// unread answer hides the earlier one until inbox_receive has consumed it.
fn feedback(c: &Connection, who: &str, id: &str) -> Result<Value> {
    let mut message = c
        .query_row(
            "SELECT d.task_id,d.item_id,m.id,m.feedback,m.body,m.read_at
         FROM dispatch_review_candidate d JOIN mailbox_messages m ON m.id=d.reply_id
         WHERE d.id=? AND d.sender_session_id=? AND m.feedback IN ('review','blocked')",
            params![id, who],
            |r| {
                let mut v = json!({"role":"lead","task_id":r.get::<_,String>(0)?,
                "item_id":r.get::<_,String>(1)?,"dispatch_id":id});
                if r.get::<_, Option<String>>(5)?.is_some() {
                    let kind: String = r.get(3)?;
                    v["letter"] = json!({"id":r.get::<_,String>(2)?,"body":r.get::<_,String>(4)?,
                    "type":if kind=="review" {"submission"}else{"help"}});
                }
                Ok(v)
            },
        )
        .optional()?
        .ok_or_else(denied)?;
    if message["letter"].is_null() {
        message["hint"] = "有未读反馈，用 inbox_receive 查收。".into();
    } else if message["letter"]["type"] == "help" {
        let args = json!({"reply_to":message["letter"]["id"]});
        match assignments::resolve_help(c, who, &args) {
            Ok(_) => {}
            Err(crate::error::AppError::Other(reason)) if reason.starts_with("invalid_state:") => {
                message["hint"] = "本轮求助已答复，勿重复发送。".into();
            }
            Err(err) => return Err(err),
        }
    }
    Ok(message)
}

// The execution address may be a remote replica with no local task row.
// Resolve the checkout again and return only read letters on this exact order.
fn brief(c: &Connection, who: &str, id: &str, mid: &str, after: u64) -> Result<Value> {
    const PAGE: usize = 4;
    let mut stmt=c.prepare(
        "SELECT m.seq,m.body,m.read_at,m.id=o.id,json_extract(m.headers,'$.answer_to')
         FROM mailbox_messages o JOIN mailbox_messages m ON m.recipient_session_id=o.recipient_session_id
            AND m.sender_session_id=o.sender_session_id
         WHERE o.id=?1 AND o.recipient_session_id=?2 AND o.read_at IS NOT NULL
           AND (m.id=o.id OR json_extract(m.headers,'$.supplement_to')=o.id)
           AND m.seq>?3 ORDER BY m.seq LIMIT ?4")?;
    let mut rows = stmt.query(params![mid, who, after, PAGE + 1])?;
    let mut letters = vec![];
    let mut result = json!({"role":"worker","dispatch_id":id});
    let mut cursor = after;
    while let Some(r) = rows.next()? {
        if r.get::<_, Option<String>>(2)?.is_none() {
            result["hint"] = "有未读追加，用 inbox_receive 查收后再继续。".into();
            break;
        }
        if letters.len() == PAGE {
            result["next_cursor"] = cursor.into();
            result["hint"] = "将 next_cursor 传给 after，核对剩余要求。".into();
            break;
        }
        cursor = r.get(0)?;
        let kind = if r.get::<_, bool>(3)? {
            "assignment"
        } else if r.get::<_, Option<String>>(4)?.is_some() {
            "answer"
        } else {
            "supplement"
        };
        letters.push(json!({"type":kind,"body":r.get::<_,String>(1)?}));
    }
    if letters.is_empty() && result["hint"].is_null() {
        return Err(denied());
    }
    result["letters"] = letters.into();
    if let Some(tree) = crate::workspace::item_worktrees::info(c, mid)? {
        result["worktree"] = tree;
    }
    Ok(result)
}
