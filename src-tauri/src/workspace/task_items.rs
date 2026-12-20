//! Explicit work tracking, independent of generated summaries and their frontiers.
use super::task_flow;
use crate::{
    error::{other, AppError, Result},
    storage::{new_id, now, Db},
};
use rmcp::schemars;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskItem {
    pub id: String,
    pub task_id: String,
    pub title: String,
    pub description: String,
    /// Confirmed progress, results and blockers, not subtasks.
    pub details: Vec<String>,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateItem {
    pub title: String,
    pub description: Option<String>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ItemPatch {
    pub title: Option<String>,
    pub description: Option<String>,
    pub details: Option<Vec<String>>,
}
fn require_task(conn: &Connection, task: &str) -> Result<()> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM workstreams WHERE id=?1)",
        [task],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(other("任务不存在"));
    }
    Ok(())
}
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TaskItem> {
    let details: String = r.get(4)?;
    Ok(TaskItem {
        id: r.get(0)?,
        task_id: r.get(1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        details: serde_json::from_str(&details).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?,
        revision: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}
// Handwritten checklist lines belong to the item. Signed notes are stored
// only in the activity stream. The full item API projects both, while the
// desktop loads history on demand and never edits someone else's signed note.
const SELECT: &str =
    "SELECT id,task_id,title,description,details,revision,created_at,updated_at FROM task_items";

fn include_notes(conn: &Connection, item: &mut TaskItem) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "SELECT session_id,json_extract(data,'$.text') FROM task_activities
         WHERE task_id=? AND item_id=? AND kind='note' AND session_id IS NOT NULL ORDER BY id",
    )?;
    let notes = stmt.query_map(params![item.task_id, item.id], |r| {
        let actor: String = r.get(0)?;
        let text: String = r.get(1)?;
        Ok(format!("{NOTE_PREFIX}{actor}】 {text}"))
    })?;
    for note in notes {
        item.details.push(note?);
    }
    Ok(())
}

pub fn list(db: &Db, task: &str) -> Result<Vec<TaskItem>> {
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    list_conn(&tx, task)
}
pub(crate) fn list_conn(conn: &Connection, task: &str) -> Result<Vec<TaskItem>> {
    let mut items = editable(conn, task)?;
    for item in &mut items {
        include_notes(conn, item)?;
    }
    Ok(items)
}
pub(crate) fn editable(conn: &Connection, task: &str) -> Result<Vec<TaskItem>> {
    require_task(conn, task)?;
    let mut stmt = conn.prepare(&format!("{SELECT} WHERE task_id=?1 ORDER BY created_at,id"))?;
    let items = stmt
        .query_map([task], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(items)
}
fn validate(item: &mut TaskItem) -> Result<()> {
    item.title = item.title.trim().into();
    item.description = item.description.trim().into();
    if item.title.is_empty() || item.title.contains(['\r', '\n']) {
        return Err(other("任务事项标题必须为非空单行文字"));
    }
    for detail in &mut item.details {
        *detail = detail.trim().into();
        if detail.is_empty() {
            return Err(other("进展细则不能为空"));
        }
    }
    Ok(())
}
pub fn create(db: &Db, task: &str, content: CreateItem) -> Result<TaskItem> {
    create_item(db, task, content, None)
}
pub(crate) fn create_from_session(
    db: &Db,
    task: &str,
    content: CreateItem,
    session: &str,
) -> Result<TaskItem> {
    create_item(db, task, content, Some(session))
}

fn create_item(
    db: &Db,
    task: &str,
    content: CreateItem,
    session: Option<&str>,
) -> Result<TaskItem> {
    let timestamp = now();
    let mut item = TaskItem {
        id: new_id(),
        task_id: task.into(),
        title: content.title,
        description: content.description.unwrap_or_default(),
        details: vec![],
        revision: 1,
        created_at: timestamp.clone(),
        updated_at: timestamp,
    };
    validate(&mut item)?;
    db.tx(|tx| {
        task_flow::writable(tx, task)?;
        let closed = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_flow WHERE task_id=?1 AND status IN ('completed','cancelled'))",
            [task], |r|r.get::<_,bool>(0),
        )?;
        if closed {
            return Err(other("任务已结束，请先恢复进行中"));
        }
        tx.execute(
            "INSERT INTO task_items(id,task_id,title,description,details,revision,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,1,?6,?6)",
            params![item.id,task,item.title,item.description,serde_json::to_string(&item.details)?,item.created_at],
        )?;
        tx.execute("UPDATE workstreams SET updated_at=?2 WHERE id=?1",params![task,item.updated_at])?;
        task_flow::record_at(
            tx, task, Some(&item.id), session, "create",
            &json!({"title":item.title,"description":item.description}), &item.updated_at,
        )?;
        Ok(item)
    })
}
fn current(conn: &Connection, task: &str, id: &str, revision: i64) -> Result<TaskItem> {
    let item = conn
        .query_row(
            &format!("{SELECT} WHERE task_id=?1 AND id=?2"),
            params![task, id],
            row,
        )
        .optional()?
        .ok_or_else(|| other("该任务中不存在此任务事项"))?;
    if revision != item.revision {
        return Err(AppError::context(
            crate::domain::ContextUpdateError::ConcurrencyConflict(
                "任务事项已变化，请重新读取后编辑".into(),
            ),
        ));
    }
    Ok(item)
}
pub fn update(db: &Db, task: &str, id: &str, revision: i64, patch: ItemPatch) -> Result<TaskItem> {
    update_item(db, task, id, revision, patch, None)
}

pub(crate) fn update_from_session(
    db: &Db,
    task: &str,
    id: &str,
    revision: i64,
    patch: ItemPatch,
    session: &str,
) -> Result<TaskItem> {
    update_item(db, task, id, revision, patch, Some(session))
}

fn update_item(
    db: &Db,
    task: &str,
    id: &str,
    revision: i64,
    patch: ItemPatch,
    session: Option<&str>,
) -> Result<TaskItem> {
    if patch.title.is_none() && patch.description.is_none() && patch.details.is_none() {
        return Err(other("至少提供一个需要更新的字段"));
    }
    db.tx(|tx| {
        task_flow::writable(tx, task)?;
        let mut item = current(tx, task, id, revision)?;
        let mut changes = json!({});
        if let Some(ref title) = patch.title {
            changes["title"] = json!(title.trim());
        }
        if let Some(ref description) = patch.description {
            changes["description"] = json!(description.trim());
        }
        if let Some(title) = patch.title {
            item.title = title;
        }
        if let Some(description) = patch.description {
            item.description = description;
        }
        if let Some(details) = patch.details {
            let mut details = details;
            if session.is_some() {
                include_notes(tx, &mut item)?;
            }
            let signed = |line: &&String| line.contains(NOTE_PREFIX);
            if !details
                .iter()
                .filter(signed)
                .eq(item.details.iter().filter(signed))
            {
                return Err(other("署名进展不可修改，请追加补充"));
            }
            details.retain(|d| !d.contains(NOTE_PREFIX));
            changes["text"] = json!(details.join("\n"));
            item.details = details;
        }
        validate(&mut item)?;
        item.revision += 1;
        item.updated_at = now();
        tx.execute(
            "UPDATE task_items SET title=?3,description=?4,details=?5,revision=?6,updated_at=?7
             WHERE task_id=?1 AND id=?2",
            params![
                task,
                id,
                item.title,
                item.description,
                serde_json::to_string(&item.details)?,
                item.revision,
                item.updated_at
            ],
        )?;
        task_flow::record(tx, task, Some(id), session, "update", &changes)?;
        if session.is_some() {
            include_notes(tx, &mut item)?;
        }
        Ok(item)
    })
}

// Recheck the task and caller at write time. Only agent profiles carry
// an additional lifecycle restriction; sessions need no project or appointment.
const EXECUTABLE: &str = "EXISTS (
    SELECT 1 FROM workstreams w JOIN sessions s ON s.id=?2
    LEFT JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id
    LEFT JOIN projects p ON p.id=a.project_id
    WHERE w.id=?1 AND w.visibility='normal' AND s.archived_at IS NULL
      AND (a.agent_id IS NULL OR p.visibility='normal')
)";

pub(crate) fn can_execute(conn: &Connection, task: &str, session: &str) -> Result<bool> {
    Ok(conn.query_row(
        &format!("SELECT {EXECUTABLE}"),
        params![task, session],
        |r| r.get(0),
    )?)
}

const NOTE_PREFIX: &str = "【会话 ";

pub fn append_note(db: &Db, task: &str, id: &str, text: &str) -> Result<TaskItem> {
    append(db, task, id, text, None)
}

pub(crate) fn append_from_session(
    db: &Db,
    task: &str,
    id: &str,
    text: &str,
    session: &str,
) -> Result<TaskItem> {
    append(db, task, id, text, Some(session))
}

/// Check both lifecycles in the UPDATE, the first statement of the write
/// transaction. Concurrent appends cannot replace each other's progress.
fn append(db: &Db, task: &str, id: &str, text: &str, session: Option<&str>) -> Result<TaskItem> {
    let text = text.trim();
    if text.is_empty() {
        return Err(other("进展内容不能为空"));
    }
    if text.contains(NOTE_PREFIX) {
        return Err(other("进展署名由服务端填写"));
    }
    db.tx(|tx| {
        let stamp=now();
        let changed = tx.execute(
            &format!("UPDATE task_items SET details=CASE WHEN ?2 IS NULL THEN json_insert(details,'$[#]',?4) ELSE details END,revision=revision+1,updated_at=?5
                      WHERE task_id=?1 AND id=?3 AND EXISTS(SELECT 1 FROM workstreams WHERE id=?1 AND visibility='normal')
                      AND (?2 IS NULL OR {EXECUTABLE})"),
            params![task, session, id, text, stamp],
        )?;
        if changed == 0 {
            return Err(other("该任务中不存在此任务事项"));
        }
        task_flow::record_at(tx,task,Some(id),session,"note",&json!({"text":text}),&stamp)?;
        let mut item=tx.query_row(&format!("{SELECT} WHERE task_id=?1 AND id=?2"),params![task,id],row)?;
        include_notes(tx,&mut item)?;
        Ok(item)
    })
}

pub fn delete(db: &Db, task: &str, id: &str, revision: i64) -> Result<()> {
    db.tx(|tx| {
        task_flow::writable(tx, task)?;
        let item = current(tx, task, id, revision)?;
        task_flow::record(
            tx,
            task,
            Some(id),
            None,
            "delete",
            &json!({"title":item.title}),
        )?;
        tx.execute(
            "DELETE FROM task_items WHERE task_id=?1 AND id=?2",
            params![task, id],
        )?;
        Ok(())
    })
}
