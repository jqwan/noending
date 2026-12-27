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
        match queue(c, task, lead, version, entry) {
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

fn queue(c: &Connection, task: &str, lead: &str, version: i64, entry: &Value) -> Result<Value> {
    let item = field(entry, "item_id")?;
    let instruction = field(entry, "instruction")?;
    let session = entry.get("session_id").is_some_and(|v| !v.is_null());
    let project = entry.get("project_id").is_some_and(|v| !v.is_null());
    if entry.get("exclude_session_ids").is_some() {
        return Err(other("invalid_arguments: 派工不接受自定义排除名单"));
    }
    if entry
        .get("isolated")
        .is_some_and(|v| !v.is_boolean() && !v.is_null())
    {
        return Err(other("invalid_arguments: isolated 必须为布尔值"));
    }
    if session == project
        || (session && (!entry["tool"].is_null() || !entry["independent_review"].is_null()))
        || (!entry["tool"].is_null() && !entry["tool"].is_string())
        || (!entry["independent_review"].is_null() && !entry["independent_review"].is_boolean())
    {
        return Err(other(
            "invalid_arguments: session_id 和 project_id 二选一，tool 和布尔值 independent_review 仅用于项目自动派工",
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
        "independent_review":entry["independent_review"],"isolated":entry["isolated"],"instruction":instruction}),
    )
}

pub(super) fn resolve_help(c: &Connection, lead: &str, args: &Value) -> Result<Value> {
    if !args["task_id"].is_null() || !args["dispatch_id"].is_null() {
        return Err(other(
            "invalid_arguments: 答复传 reply_to，主动追加传 task_id 和 dispatch_id",
        ));
    }
    let question = field(args, "reply_to")?;
    crate::storage::mailbox::require_id(question)?;
    let (task,round):(String,String)=c.query_row(
        "SELECT d.task_id,d.id FROM mailbox_messages q
         JOIN dispatches d ON d.message_id=q.reply_to
         JOIN mailbox_messages o ON o.id=d.message_id
         WHERE q.id=?1 AND q.recipient_session_id=?2 AND q.feedback='blocked'
           AND d.task_id IS NOT NULL AND d.active=1 AND d.sender_session_id=?2
           AND d.target_session_id=q.sender_session_id AND q.dispatch_late=0
           AND NOT EXISTS(SELECT 1 FROM mailbox_messages newer WHERE newer.reply_to=d.message_id
                AND newer.dispatch_late=0 AND newer.feedback IS NOT NULL AND newer.seq>q.seq)
           AND NOT EXISTS(SELECT 1 FROM mailbox_messages a WHERE a.sender_session_id=?2
                AND a.recipient_session_id=q.sender_session_id AND (a.reply_to=q.id OR
                (json_extract(a.headers,'$.supplement_to')=d.message_id AND json_extract(a.headers,'$.answer_to')=q.id)))
           AND q.remote_reply_id IS NULL
           AND NOT EXISTS(SELECT 1 FROM json_each(o.headers,'$.supplements') s
                WHERE json_extract(s.value,'$.answer_to')=q.id)",
        params![question,lead], |r|Ok((r.get(0)?,r.get(1)?))
    ).optional()?.ok_or_else(||other("invalid_state: 请核对本轮最新待答复的求助信"))?;
    let mut result = args.clone();
    result["task_id"] = task.into();
    result["dispatch_id"] = round.into();
    Ok(result)
}

pub(super) fn append(c: &Connection, task: &str, lead: &str, a: &Value) -> Result<Value> {
    let id = field(a, "dispatch_id")?;
    let body = field(a, "instruction")?;
    if !dispatch::valid_body(body) {
        return Err(other(
            "invalid_arguments: 追加工作信限 64 KiB，不能含控制字符",
        ));
    }
    let (original, to): (String, String) = c
        .query_row(
            "SELECT d.message_id,d.target_session_id FROM dispatches d
         JOIN task_items i ON i.id=d.item_id AND i.task_id=d.task_id
         WHERE d.id=?1 AND d.task_id=?2 AND d.sender_session_id=?3 AND d.active=1
           AND d.delivery='delivered' AND d.accepted_at IS NOT NULL AND i.status='active'
           AND NOT EXISTS(SELECT 1 FROM mailbox_messages WHERE reply_to=d.message_id
                          AND dispatch_late=0 AND feedback='review')",
            params![id, task, lead],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| other("invalid_state: 仅可向已接单且尚未送验的当前轮次追加工作信"))?;
    let mid = new_id();
    let remote = to.starts_with("peer:");
    let answer = a["reply_to"].as_str();
    if remote {
        crate::workspace::linked_tasks::append(c, &original, &to, &mid, body, answer)?;
    } else {
        if !dispatch::can_report(c, &to, &original)? {
            return Err(stale());
        }
        crate::storage::mailbox::insert_supplement(
            c, &mid, &to, lead, body, None, &original, answer,
        )?;
    }
    task_flow::touch(c, task)?;
    Ok(
        json!({"dispatch_id":id,"message_id":mid,"supplement_to":original,"reply_required":false,
              "delivery":if remote {"queued"} else {"delivered"}}),
    )
}

// A verdict belongs to the exact round and its latest verified reply.
pub(super) fn review(
    c: &Connection,
    task: &str,
    lead: &str,
    version: i64,
    a: &Value,
) -> Result<Value> {
    let item = field(a, "item_id")?;
    let reply = field(a, "reply_id")?;
    let approved = a["approved"].as_bool().ok_or_else(invalid)?;
    if matches!(a.get("merge"),Some(v) if !v.is_boolean()) || (!approved && a["merge"] == true) {
        return Err(invalid());
    }
    if approved && !a["text"].is_null() {
        return Err(other("invalid_arguments: 派工通过无需填写意见"));
    }
    let (dispatch, session, current): (String, String, i64) = c
        .query_row(
            "SELECT id,target_session_id,revision FROM dispatch_review_candidate
             WHERE task_id=?1 AND item_id=?2 AND sender_session_id=?3 AND reply_id=?4
               AND EXISTS(SELECT 1 FROM mailbox_messages m WHERE m.id=?4 AND m.feedback='review')",
            params![task, item, lead, reply],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(stale)?;
    c.execute(
        "UPDATE dispatches SET active=0,closure='ended',updated_at=?2,
         review_reply_id=?3,accepted_revision=CASE WHEN ?4 THEN ?5+1 END WHERE id=?1",
        params![dispatch, now(), reply, approved, current],
    )?;
    mutations::ensure_resolved(c, task, item)?;
    let status = if approved { "completed" } else { "active" };
    let revision = c
        .query_row(
            "UPDATE task_items SET status=?4,revision=revision+1,updated_at=?5
         WHERE id=?1 AND task_id=?2 AND revision=?3 AND status='active' RETURNING revision",
            params![item, task, current, status, now()],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .ok_or_else(stale)?;
    task_flow::touch(c, task)?;
    let mut reviewed = json!({"item_id":item,"revision":revision,"status":status});
    if !approved {
        let next = queue(
            c,
            task,
            lead,
            version,
            &json!({"item_id":item,"session_id":session,"instruction":field(a,"text")?}),
        )?;
        reviewed["revision"] = next["revision"].clone();
        reviewed["assignment"] = next;
    }
    if a["merge"] == true {
        let result = super::super::task_development::merge_item(c, task, &dispatch, a)?;
        reviewed["merged_commit"] = json!(result.merged_commit);
        if let Some(warning) = result.cleanup_warning {
            reviewed["cleanup_warning"] = json!(warning);
        }
    }
    Ok(reviewed)
}
