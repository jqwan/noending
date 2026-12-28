//! Private, read-only re-entry point. Never attach correspondence to shared
//! task projections or infer today's authority from an old receipt.
use super::*;

pub(super) fn read(c: &Connection, who: &str, args: &Value) -> Result<Value> {
    let after = args["after"].as_u64().unwrap_or(0);
    if after > i64::MAX as u64 {
        return Err(invalid());
    }
    if args["dispatch_id"].is_null() {
        return index(c, who, after);
    }
    let id = field(args, "dispatch_id")?;
    let (sender, target, original): (String, String, String) = c
        .query_row(
            "SELECT sender_session_id,target_session_id,message_id FROM dispatches
         WHERE id=?1 AND active=1 AND delivery='delivered'
         AND (sender_session_id=?2 OR (target_session_id=?2 AND accepted_at IS NOT NULL))",
            params![id, who],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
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
    if target != who
        || !dispatch::current_instruction(c, who, &original, true)?
        || dispatch::submitted(c, &original)?
    {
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

// No mailbox text, Git processes, or large descriptions on discovery.
fn index(c: &Connection, who: &str, after: u64) -> Result<Value> {
    const PAGE: usize = 20;
    let mut stmt = c.prepare(&format!(
        "SELECT w.id,w.title,w.updated_at,NULL,w.status FROM workstreams w
         WHERE w.lead_session_id=?1 AND {}
         UNION ALL
         SELECT d.id,NULL,d.updated_at,d.message_id,NULL FROM dispatches d
         WHERE d.target_session_id=?1 AND d.active=1 AND d.accepted_at IS NOT NULL
           AND d.delivery='delivered'
         ORDER BY 3 DESC,1 LIMIT ?2 OFFSET ?3",
        projection::IN_FLIGHT
    ))?;
    let mut rows = stmt.query(params![who, PAGE + 1, after])?;
    let mut items = vec![];
    let mut cursor = None;
    let mut scanned = 0;
    while let Some(r) = rows.next()? {
        if scanned == PAGE {
            cursor = Some(after + PAGE as u64);
            break;
        }
        scanned += 1;
        let id: String = r.get(0)?;
        if let Some(title) = r.get::<_, Option<String>>(1)? {
            let projection::Summary {
                counts, pending, ..
            } = projection::summary(c, &id)?;
            items.push(json!({
                "role": "lead", "task_id": id, "title": title, "status": r.get::<_,String>(4)?,
                "counts": counts, "pending_count": pending
            }));
        } else {
            let mid: String = r.get(3)?;
            if dispatch::current_instruction(c, who, &mid, true)? && !dispatch::submitted(c, &mid)?
            {
                items.push(json!({"role":"worker","dispatch_id":id}));
            }
        }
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
