//! One transaction per task operation, including the activity, delivery and receipt.
use super::{home::NoEndingHome, task_flow, task_items};
use crate::{
    agent,
    error::{other, Result},
    storage::{mailbox::insert_message, new_id, Db},
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub(crate) mod documents;
mod lead;
pub(crate) use lead::{lead_sessions, reminder_targets};
#[cfg(test)]
mod tests;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS task_documents (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
    creator TEXT,
    version INTEGER NOT NULL CHECK(version>0),
    UNIQUE(task_id,id)
);
CREATE TABLE IF NOT EXISTS task_document_versions (
    task_id TEXT NOT NULL,
    document_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version>0),
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    item_ids TEXT NOT NULL CHECK(json_valid(item_ids) AND json_type(item_ids)='array'),
    author TEXT,
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY(task_id,document_id,version),
    FOREIGN KEY(task_id,document_id) REFERENCES task_documents(task_id,id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS task_space_requests (
    request_id TEXT NOT NULL,
    actor TEXT NOT NULL,
    task_id TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
    digest TEXT NOT NULL,
    result TEXT NOT NULL CHECK(json_valid(result)),
    PRIMARY KEY(actor,request_id)
);
";

#[derive(serde::Serialize)]
pub struct Card {
    status: String,
    priority: String,
    due_at: Option<String>,
    counts: Value,
}

pub(crate) fn card(c: &Connection, task: &str) -> Result<(Card, Option<String>)> {
    Ok(c.query_row(
        "SELECT coalesce(t.status,'pending'),coalesce(t.priority,'normal'),t.due_at,
        count(i.id),total(f.status='completed'),total(f.status='blocked'),total(f.status='review'),
        (SELECT created_at FROM task_activities WHERE task_id=w.id AND kind<>'task_create' ORDER BY id DESC LIMIT 1)
        FROM workstreams w LEFT JOIN task_flow t ON t.task_id=w.id
        LEFT JOIN task_items i ON i.task_id=w.id LEFT JOIN task_item_flow f ON f.item_id=i.id
        WHERE w.id=?1 GROUP BY w.id",
        [task],
        |r| {
            Ok((
                Card {
                    status: r.get(0)?,
                    priority: r.get(1)?,
                    due_at: r.get(2)?,
                    counts: json!({"total":r.get::<_,i64>(3)?,"completed":r.get::<_,f64>(4)? as i64,
                "blocked":r.get::<_,f64>(5)? as i64,"review":r.get::<_,f64>(6)? as i64}),
                },
                r.get(7)?,
            ))
        },
    )?)
}

pub(crate) fn read(
    db: &Db,
    home: &NoEndingHome,
    task: &str,
    query: &Value,
    session: Option<&str>,
    manager: bool,
) -> Result<Value> {
    let overview = query.get("kind").is_none() || query["kind"] == "overview";
    let candidates = query["kind"] == "lead_candidates" && session.is_none() && manager;
    let _guard = (overview || candidates)
        .then(|| agent::lock(home))
        .transpose()?;
    // The team snapshot also uses the single reader. Load it before opening
    // the task transaction, with the same team guard as configure/notify.
    let binding = if overview {
        lead::binding(&db.read(), task)?
    } else {
        None
    };
    let team = if candidates || binding.is_some() {
        agent::list_teams_locked(db, home)?.teams.pop()
    } else {
        None
    };
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    if !query.is_object() {
        return Err(other("请指定任务查询类型"));
    }
    let mut result = match query["kind"].as_str() {
        _ if candidates => lead::candidates(home, team.as_ref(), &tx, task)?,
        Some("document" | "documents") => {
            if crate::storage::get_workstream_conn(&tx, task)?.is_none() {
                return Err(other("任务不存在"));
            }
            documents::read(&tx, task, query, session, manager)?
        }
        _ => task_flow::read(&tx, task, query, session)?,
    };
    if overview {
        lead::project(
            home,
            team.as_ref(),
            binding,
            &tx,
            task,
            &mut result,
            session.is_none(),
        )?;
    }
    tx.commit()?;
    Ok(result)
}

pub(crate) fn write(
    db: &Db,
    task: &str,
    action: &Value,
    session: Option<&str>,
    manager: bool,
    request_id: &str,
    home: &NoEndingHome,
) -> Result<Value> {
    if request_id.trim().is_empty() || request_id.len() > 160 || !action.is_object() {
        return Err(other("任务请求无效"));
    }
    let kind = action["kind"]
        .as_str()
        .ok_or_else(|| other("缺少操作类型"))?;
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&(task, action))?));
    let actor = session.unwrap_or("");
    let _guard = agent::lock(home)?;
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current =
        crate::storage::get_workstream_conn(&tx, task)?.ok_or_else(|| other("任务不存在"))?;
    if current.visibility != "normal" {
        return Err(other("已归档任务只读"));
    }
    if let Some(who) = session {
        if !task_items::can_execute(&tx, task, who)? {
            return Err(other("当前会话不可执行任务"));
        }
        if manager && !crate::cli::check_task_manager_locked(db, home, who, task, &tx)? {
            return Err(other("管理权限已变化，请刷新任务"));
        }
    }
    let previous = tx
        .query_row(
            "SELECT digest,result FROM task_space_requests WHERE actor=? AND request_id=?",
            params![actor, request_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((old, body)) = previous {
        if old != digest {
            return Err(other("同一请求号不能用于不同的操作"));
        }
        return Ok(serde_json::from_str(&body)?);
    }
    if kind == "configure" && !action["lead_session_id"].is_null() {
        let lead = action["lead_session_id"]
            .as_str()
            .ok_or_else(|| other("负责会话 ID 无效"))?;
        if !crate::cli::check_task_manager_locked(db, home, lead, task, &tx)?
            || !agent::valid_contact_directory(&tx, home, lead)?
        {
            return Err(other("请选择具有本任务管理权限的有效档案会话"));
        }
    }
    let mut result = match kind {
        "save_document" | "restore_document" => {
            documents::write(&tx, task, action, session, manager)?
        }
        _ => task_flow::write(&tx, task, action, session, manager)?,
    };
    if let Some(outcome) = notify(db, home, &tx, task, action, session, &result)? {
        result["notification"] = outcome.into();
    }
    tx.execute("INSERT INTO task_space_requests(request_id,actor,task_id,digest,result) VALUES (?,?,?,?,?)",params![request_id,actor,task,digest,serde_json::to_string(&result)?])?;
    tx.commit()?;
    Ok(result)
}

fn notify(
    db: &Db,
    home: &NoEndingHome,
    c: &Connection,
    task: &str,
    a: &Value,
    sender: Option<&str>,
    result: &Value,
) -> Result<Option<&'static str>> {
    let Some(item) = a["item_id"].as_str() else {
        return Ok(None);
    };
    let (target, event) = match a["kind"].as_str() {
        Some("assign" | "invite" | "handoff") => (
            a["target_id"].as_str().map(str::to_owned),
            "工作分配有变，请核对分工并按需确认接手",
        ),
        Some("block" | "submit" | "resume" | "claim") => {
            let paused:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM task_flow WHERE task_id=? AND status IN ('paused','completed','cancelled'))",[task],|r|r.get(0))?;
            if paused {
                return Ok(None);
            }
            let label = match a["kind"].as_str() {
                Some("block") => "事项受阻",
                Some("resume") => "事项已解除受阻",
                Some("submit") => "成果待验收",
                _ => "事项已接手",
            };
            let Some(binding) = lead::binding(c, task)? else {
                return Ok(Some("no_contact"));
            };
            let team = agent::list_teams_locked(db, home)?;
            if !lead::valid(home, team.teams.first(), &binding, c, task)? {
                return Ok(Some("unavailable"));
            }
            (Some(binding.0), label)
        }
        Some("review") => (
            c.query_row(
                "SELECT executor_id FROM task_item_flow WHERE item_id=?",
                [item],
                |r| r.get::<_, Option<String>>(0),
            )?,
            if a["approved"] == true {
                "验收通过"
            } else {
                "验收退回，请核对修改要求"
            },
        ),
        _ => return Ok(None),
    };
    let Some(recipient) = target else {
        return Ok(Some("no_contact"));
    };
    if sender == Some(&recipient) {
        return Ok(None);
    }
    if !task_items::can_execute(c, task, &recipient)? {
        return Ok(Some("unavailable"));
    }
    // Only generated notifications are tied to a particular activity. Direct
    // mail referring to the task remains separate from these state changes.
    let activity = result["activity_id"]
        .as_i64()
        .ok_or_else(|| other("任务通知缺少活动编号"))?;
    let id = format!("assignment:flow-{activity}:{task}:{item}");
    let message = format!(
        "【任务动态】{event}。任务 {task}，事项 {item}。请读取该事项的当前状态和最新活动。"
    );
    insert_message(c, &id, &recipient, sender, &message)?;
    Ok(Some("sent"))
}
