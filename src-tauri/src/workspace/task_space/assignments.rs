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
    let approved = a["approved"].as_bool().ok_or_else(invalid)?;
    let text = if a["reply_id"].is_string() && approved {
        if !a["text"].is_null() {
            return Err(other("invalid_arguments: 派工通过无需填写意见"));
        }
        ""
    } else {
        field(a, "text")?
    };
    let (revision, rework) = if let Some(reply) = a["reply_id"].as_str() {
        let lead = actor.ok_or_else(denied)?;
        let (dispatch, session, current): (String, String, i64) = c
            .query_row(
                "SELECT id,target_session_id,revision FROM dispatch_review_candidate
                 WHERE task_id=?1 AND item_id=?2 AND sender_session_id=?3 AND reply_id=?4",
                params![task, item, lead, reply],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or_else(stale)?;
        if !a["revision"].is_null() && a["revision"] != current {
            return Err(stale());
        }
        // A verdict closes exactly the verified round. Manual stops alone need a reason and proof.
        c.execute(
            "UPDATE dispatches SET active=0,closure='ended',approved=?2,updated_at=?3,
             review_reply_id=?4,accepted_revision=CASE WHEN ?2 THEN ?5+1 END WHERE id=?1",
            params![dispatch, approved, now(), reply, current],
        )?;
        (current, (!approved).then_some((lead, session)))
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
    task_flow::touch(c, task)?;
    let mut reviewed = json!({"item_id":item,"revision":revision,"status":status});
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
