//! Public task operations. Delivery, receipts and immutable rounds stay internal.
use super::mutations::apply;
use super::*;

pub(super) fn assign(
    c: &Connection,
    task: &str,
    lead: &str,
    version: i64,
    a: &Value,
) -> Result<Value> {
    let list = a["assignments"]
        .as_array()
        .filter(|v| (1..=100).contains(&v.len()))
        .ok_or_else(|| other("invalid_arguments: 每次指派 1 至 100 个事项"))?;
    if a.get("version")
        .is_some_and(|v| !v.is_null() && v != version)
    {
        return Err(stale());
    }
    let mut ids = std::collections::HashSet::new();
    for entry in list {
        if !ids.insert(field(entry, "item_id")?) {
            return Err(other("invalid_arguments: 同一批不能重复指派同一事项"));
        }
    }
    let mut results = Vec::new();
    for entry in list {
        c.execute_batch("SAVEPOINT assign_one")?;
        match queue(c, task, lead, version, entry, None) {
            Ok(order) => results.push(order),
            Err(crate::error::AppError::Other(reason)) => {
                c.execute_batch("ROLLBACK TO assign_one")?;
                results.push(json!({"item_id":entry["item_id"],"target_session_id":entry["session_id"],"error":reason}));
            }
            Err(error) => return Err(error),
        }
        c.execute_batch("RELEASE assign_one")?;
    }
    Ok(json!({"assignments":results}))
}

fn queue(
    c: &Connection,
    task: &str,
    lead: &str,
    version: i64,
    entry: &Value,
    note: Option<&str>,
) -> Result<Value> {
    let item = field(entry, "item_id")?;
    let session = entry.get("session_id").is_some_and(|v| !v.is_null());
    let project = entry.get("project_id").is_some_and(|v| !v.is_null());
    if session == project
        || (session && (!entry["tool"].is_null() || !entry["exclude_session_ids"].is_null()))
        || (!entry["tool"].is_null() && !entry["tool"].is_string())
    {
        return Err(other(
            "invalid_arguments: session_id 和 project_id 二选一，tool 和 exclude_session_ids 仅用于项目自动派工",
        ));
    }
    field(entry, if session { "session_id" } else { "project_id" })?;
    let revision = c
        .query_row(
            "SELECT revision FROM task_items WHERE task_id=? AND id=?",
            params![task, item],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .ok_or_else(denied)?;
    if entry
        .get("revision")
        .is_some_and(|v| !v.is_null() && v != revision)
    {
        return Err(stale());
    }
    let workspace: String = c.query_row(
        "SELECT value FROM settings WHERE key='dispatch.workspace_id'",
        [],
        |r| r.get(0),
    )?;
    apply(
        c,
        task,
        Some(lead),
        "dispatch_create",
        &json!({"task_id":task,"version":version,"workspace_id":workspace,
        "item_id":item,"revision":revision,"target_session_id":entry["session_id"],"project_id":entry["project_id"],"tool":entry["tool"],
        "exclude_session_ids":entry["exclude_session_ids"],"instruction":note}),
    )
}

// A self-completion is bound to the item revision. A delegated verdict
// belongs to the exact round and must be made by its current lead.
pub(super) fn review(
    c: &Connection,
    task: &str,
    actor: Option<&str>,
    version: i64,
    a: &Value,
) -> Result<Value> {
    let item = field(a, "item_id")?;
    let text = field(a, "text")?;
    let approved = a["approved"].as_bool().ok_or_else(invalid)?;
    let mut data = json!({"approved":approved,"text":text});
    let (revision, rework) = if let Some(reply) = a["reply_id"].as_str() {
        let lead = actor.ok_or_else(denied)?;
        let (dispatch,session,current):(String,String,i64)=c.query_row(
            "SELECT d.id,d.target_session_id,i.revision FROM dispatches d
             JOIN task_items i ON i.id=d.item_id AND i.task_id=d.task_id
             WHERE d.task_id=?1 AND d.item_id=?2 AND d.sender_session_id=?3 AND d.active=1
             AND d.feedback='replied' AND d.delivery='delivered' AND i.status='active'
             AND NOT EXISTS(SELECT 1 FROM dispatch_reconcile WHERE original_id=d.message_id)
             AND ?4=(SELECT r.message_id FROM dispatch_replies r JOIN mailbox_messages m ON m.id=r.message_id
                      WHERE r.dispatch_id=d.id AND r.late=0 ORDER BY m.seq DESC LIMIT 1)",
            params![task,item,lead,reply],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or_else(stale)?;
        if !a["revision"].is_null() && a["revision"] != current {
            return Err(stale());
        }
        let ended = apply(
            c,
            task,
            actor,
            "dispatch_cancel",
            &json!({"task_id":task,"dispatch_id":dispatch,
            "reason":"负责人核对回信并结束本轮","verified_stop":format!("负责人核验回信 {reply} 后确认收尾")}),
        )?;
        c.execute(
            "UPDATE dispatches SET conclusion=?2,approved=?3 WHERE id=?1",
            params![dispatch, text, approved],
        )?;
        data["dispatch_id"] = dispatch.into();
        (
            ended["revision"].as_i64().ok_or_else(invalid)?,
            (!approved).then_some((lead, session)),
        )
    } else {
        if !approved {
            return Err(other("invalid_arguments: 打回必须指定当前回信"));
        }
        (a["revision"].as_i64().ok_or_else(invalid)?, None)
    };
    mutations::ensure_resolved(c, task, item)?;
    let status = if approved { "completed" } else { "active" };
    let conclusion = if a["reply_id"].is_null() { text } else { "" };
    let revision = c.query_row(
        "UPDATE task_items SET status=?4,conclusion=?5,revision=revision+1,updated_at=?6
         WHERE id=?1 AND task_id=?2 AND revision=?3 AND status IN ('pending','active') RETURNING revision",
        params![item,task,revision,status,conclusion,now()], |r| r.get::<_,i64>(0)
    ).optional()?.ok_or_else(stale)?;
    let activity = task_flow::record(c, task, Some(item), actor, "task_review", &data)?;
    let mut reviewed =
        json!({"item_id":item,"revision":revision,"status":status,"activity_id":activity});
    if let Some((lead, session)) = rework {
        let next = queue(
            c,
            task,
            lead,
            version,
            &json!({"item_id":item,"session_id":session}),
            Some(text),
        )?;
        reviewed["revision"] = next["revision"].clone();
        reviewed["assignment"] = next;
    }
    Ok(reviewed)
}
