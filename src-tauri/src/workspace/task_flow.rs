//! Shared task state and append-only activity. All mutations are called in the
//! caller's write transaction together with request receipts and notifications.
use crate::{
    domain::ContextUpdateError,
    error::{other, AppError, Result},
    storage::now,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

mod mutations;
pub(crate) use mutations::write;
#[cfg(test)]
mod tests;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS task_flow (
    task_id TEXT PRIMARY KEY REFERENCES workstreams(id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','active','paused','completed','cancelled')),
    priority TEXT NOT NULL DEFAULT 'normal' CHECK(priority IN ('low','normal','high','urgent')),
    criteria TEXT NOT NULL DEFAULT '',
    due_at TEXT
);
CREATE TABLE IF NOT EXISTS task_activities (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
    item_id TEXT,
    session_id TEXT,
    kind TEXT NOT NULL,
    data TEXT NOT NULL CHECK(json_valid(data)),
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS task_activities_by_task ON task_activities(task_id,id);
CREATE INDEX IF NOT EXISTS task_activities_by_item ON task_activities(task_id,item_id,id);
CREATE TABLE IF NOT EXISTS task_item_flow (
    item_id TEXT PRIMARY KEY REFERENCES task_items(id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','active','blocked','review','completed','cancelled')),
    executor_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    invitee_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    assignment_version INTEGER NOT NULL DEFAULT 0,
    claimed_at TEXT,
    progress TEXT NOT NULL DEFAULT '',
    next_step TEXT NOT NULL DEFAULT '',
    criteria TEXT NOT NULL DEFAULT '',
    blocker TEXT NOT NULL DEFAULT '',
    submission_id INTEGER REFERENCES task_activities(id) ON DELETE SET NULL,
    review_id INTEGER REFERENCES task_activities(id) ON DELETE SET NULL,
    pin_rank INTEGER
);
CREATE INDEX IF NOT EXISTS task_item_by_executor ON task_item_flow(executor_id,status);
CREATE INDEX IF NOT EXISTS task_item_by_invitee ON task_item_flow(invitee_id);
";

pub(crate) fn record(
    conn: &Connection,
    task: &str,
    item: Option<&str>,
    session: Option<&str>,
    kind: &str,
    data: &Value,
) -> Result<i64> {
    let stamp = now();
    record_at(conn, task, item, session, kind, data, &stamp)
}

// Lifecycle writes already have a timestamp returned by existing commands.
// Keep the activity, object and list in sync down to the exact timestamp.
pub(super) fn record_at(
    conn: &Connection,
    task: &str,
    item: Option<&str>,
    session: Option<&str>,
    kind: &str,
    data: &Value,
    stamp: &str,
) -> Result<i64> {
    conn.execute(
        "UPDATE workstreams SET updated_at=?2 WHERE id=?1",
        params![task, stamp],
    )?;
    conn.execute(
        "INSERT INTO task_activities(task_id,item_id,session_id,kind,data,created_at)
        VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            task,
            item,
            session,
            kind,
            serde_json::to_string(data)?,
            stamp
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub(super) fn writable(conn: &Connection, task: &str) -> Result<()> {
    match conn
        .query_row(
            "SELECT visibility FROM workstreams WHERE id=?1",
            [task],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .as_deref()
    {
        None => Err(other("任务不存在")),
        Some("normal") => Ok(()),
        _ => Err(other("已归档任务只读")),
    }
}

fn stale(message: &str) -> AppError {
    AppError::context(ContextUpdateError::ConcurrencyConflict(message.into()))
}

fn keys(value: &Value, allowed: &[&str]) -> Result<()> {
    let object = value.as_object().ok_or_else(|| other("需要 JSON 对象"))?;
    for key in object.keys() {
        if key != "kind" && !allowed.contains(&key.as_str()) {
            return Err(other(format!("不支持的任务参数 {key}")));
        }
    }
    Ok(())
}

fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    let s = v[key]
        .as_str()
        .ok_or_else(|| other(format!("请提供 {key} 文本")))?
        .trim();
    // Notification lookup and receipt validation use exact ID and action spellings.
    if (key == "kind" || key.ends_with("_id")) && v[key] != s {
        return Err(other(format!("{key} 前后不能包含空白")));
    }
    if s.len() > 32768 || s.contains('\0') {
        return Err(other(format!("{key} 无效或过长")));
    }
    Ok(s)
}

fn required<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    let s = string(v, key)?;
    if s.is_empty() {
        return Err(other(format!("{key} 不能为空")));
    }
    Ok(s)
}

fn optional<'a>(v: &'a Value, key: &str) -> Result<Option<&'a str>> {
    v.get(key)
        .filter(|s| !s.is_null())
        .map(|_| required(v, key))
        .transpose()
}

fn integer(v: &Value, key: &str) -> Result<i64> {
    v[key]
        .as_i64()
        .filter(|n| *n >= 0)
        .ok_or_else(|| other(format!("{key} 需要非负整数")))
}

pub(crate) fn read(
    conn: &Connection,
    task: &str,
    query: &Value,
    session: Option<&str>,
) -> Result<Value> {
    let w = crate::storage::get_workstream_conn(conn, task)?.ok_or_else(|| other("任务不存在"))?;
    let item = optional(query, "item_id")?;
    let kind = if query.get("kind").is_some() {
        required(query, "kind")?
    } else {
        "overview"
    };
    match kind {
        "history" => history(conn, task, item, query),
        "overview" => overview(conn, w, item, query, session),
        _ => Err(other("未知任务查询")),
    }
}

// Only project the label used in the workspace, never session history or paths.
fn session_name(conn: &Connection, id: Option<&str>) -> Result<Option<String>> {
    let Some(id) = id else { return Ok(None) };
    Ok(conn
        .prepare_cached(
            "SELECT CASE WHEN p.id IS NULL THEN s.title
        WHEN COALESCE(s.title,'')='' THEN p.name ELSE p.name||' · '||s.title END
        FROM sessions s LEFT JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id
        LEFT JOIN projects p ON p.id=a.project_id WHERE s.id=?1",
        )?
        .query_row([id], |r| r.get(0))
        .optional()?
        .flatten())
}

fn activity(conn: &Connection, r: &rusqlite::Row) -> Result<Value> {
    let session = r.get::<_, Option<String>>(3)?;
    let data: Value = serde_json::from_str(&r.get::<_, String>(5)?)?;
    Ok(
        json!({"id":r.get::<_,i64>(0)?,"task_id":r.get::<_,String>(1)?,"item_id":r.get::<_,Option<String>>(2)?,
        "session_id":session,"session_name":session_name(conn,session.as_deref())?,
        "kind":r.get::<_,String>(4)?,"data":data,"created_at":r.get::<_,String>(6)?}),
    )
}

const ACTIVITY: &str =
    "SELECT id,task_id,item_id,session_id,kind,data,created_at FROM task_activities";

fn event(conn: &Connection, task: &str, id: Option<i64>) -> Result<Value> {
    let Some(id) = id else { return Ok(Value::Null) };
    let mut stmt = conn.prepare_cached(&format!("{ACTIVITY} WHERE id=?1 AND task_id=?2"))?;
    let mut rows = stmt.query(params![id, task])?;
    activity(
        conn,
        rows.next()?
            .ok_or_else(|| other("找不到该事项的验收或提交记录"))?,
    )
}

fn history(conn: &Connection, task: &str, item: Option<&str>, q: &Value) -> Result<Value> {
    keys(q, &["item_id", "before", "after", "limit"])?;
    let num = |k: &str| {
        q.get(k)
            .filter(|s| !s.is_null())
            .map(|_| integer(q, k))
            .transpose()
    };
    let limit = num("limit")?.unwrap_or(20).clamp(1, 100);
    let after = num("after")?;
    let order = if after.is_some() { "ASC" } else { "DESC" };
    let mut stmt = conn.prepare(&format!(
        "{ACTIVITY} WHERE task_id=?1
        AND (?2 IS NULL OR item_id=?2) AND id<?3 AND id>?4 ORDER BY id {order} LIMIT ?5"
    ))?;
    let mut rows = stmt.query(params![
        task,
        item,
        num("before")?.unwrap_or(i64::MAX),
        after.unwrap_or(0),
        limit + 1
    ])?;
    let mut activities = Vec::new();
    while let Some(row) = rows.next()? {
        if activities.len() == limit as usize {
            return Ok(json!({"activities":activities,"has_more":true}));
        }
        activities.push(activity(conn, row)?);
    }
    Ok(json!({"activities":activities,"has_more":false}))
}

fn settings(conn: &Connection, task: &str) -> Result<Value> {
    Ok(conn
        .query_row(
            "SELECT status,priority,criteria,due_at FROM task_flow WHERE task_id=?1",
            [task],
            |r| {
                Ok(
                    json!({"status":r.get::<_,String>(0)?,"priority":r.get::<_,String>(1)?,
        "criteria":r.get::<_,String>(2)?,"due_at":r.get::<_,Option<String>>(3)?}),
                )
            },
        )
        .optional()?
        .unwrap_or_else(
            || json!({"status":"pending","priority":"normal","criteria":"","due_at":null}),
        ))
}

fn overview(
    conn: &Connection,
    w: crate::domain::Workstream,
    item: Option<&str>,
    q: &Value,
    session: Option<&str>,
) -> Result<Value> {
    keys(q, &["item_id", "mine", "status"])?;
    let status = optional(q, "status")?;
    let mine = match q.get("mine") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) if session.is_some() => true,
        _ => return Err(other("mine 需要已验证的会话及布尔值")),
    };
    let mut result = settings(conn, &w.id)?;
    let mut counts = json!({"total":0,"pending":0,"active":0,"blocked":0,"review":0,"completed":0,"cancelled":0});
    if status.is_some_and(|s| s == "total" || counts.get(s).is_none()) {
        return Err(other("未知事项状态"));
    }
    let mut items = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT i.id,i.title,i.description,i.revision,
        COALESCE(f.status,'pending'),f.executor_id,f.invitee_id,COALESCE(f.assignment_version,0),
        f.claimed_at,COALESCE(f.progress,''),COALESCE(f.next_step,''),COALESCE(f.criteria,''),
        COALESCE(f.blocker,''),f.submission_id,f.review_id,f.pin_rank IS NOT NULL,i.updated_at
        FROM task_items i LEFT JOIN task_item_flow f ON i.id=f.item_id WHERE i.task_id=?1
        ORDER BY f.pin_rank DESC,CASE f.status WHEN 'blocked' THEN 0 WHEN 'review' THEN 1
        WHEN 'active' THEN 2 WHEN 'completed' THEN 4 WHEN 'cancelled' THEN 5 ELSE 3 END,
        i.created_at,i.id",
    )?;
    let mut rows = stmt.query([&w.id])?;
    while let Some(r) = rows.next()? {
        let id = r.get::<_, String>(0)?;
        let state = r.get::<_, String>(4)?;
        let executor = r.get::<_, Option<String>>(5)?;
        let invitee = r.get::<_, Option<String>>(6)?;
        for key in ["total", &state] {
            counts[key] = json!(counts[key].as_i64().unwrap_or_default() + 1);
        }
        if item.is_some_and(|x| x != id)
            || status.is_some_and(|x| x != state)
            || (mine && executor.as_deref() != session)
        {
            continue;
        }
        items.push(json!({"id":id,"title":r.get::<_,String>(1)?,"description":r.get::<_,String>(2)?,
            "revision":r.get::<_,i64>(3)?,"status":state,"executor_id":executor,
            "executor_name":session_name(conn,executor.as_deref())?,
            "invitee_id":invitee,"invitee_name":session_name(conn,invitee.as_deref())?,
            "assignment_version":r.get::<_,i64>(7)?,"claimed_at":r.get::<_,Option<String>>(8)?,
            "progress":r.get::<_,String>(9)?,"next_step":r.get::<_,String>(10)?,"criteria":r.get::<_,String>(11)?,
            "blocker":r.get::<_,String>(12)?,"submission":event(conn,&w.id,r.get(13)?)?,
            "review":event(conn,&w.id,r.get(14)?)?,"pinned":r.get::<_,bool>(15)?,"updated_at":r.get::<_,String>(16)?}));
    }
    let cursor: Option<i64> = conn.query_row(
        "SELECT MAX(id) FROM task_activities WHERE task_id=?1",
        [&w.id],
        |r| r.get(0),
    )?;
    result["task_id"] = json!(w.id);
    result["title"] = json!(w.title);
    result["description"] = json!(w.description);
    result["visibility"] = json!(w.visibility);
    result["updated_at"] = json!(w.updated_at);
    result["cursor"] = json!(cursor.unwrap_or(0));
    result["counts"] = counts;
    result["items"] = Value::Array(items);
    Ok(result)
}
