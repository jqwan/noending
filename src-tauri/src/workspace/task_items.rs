//! Explicit work tracking, independent of generated summaries and their frontiers.
use super::task_flow;
use crate::{
    error::{other, Result},
    storage::{new_id, now, Db},
};
use rmcp::schemars;
use rusqlite::{params, Connection};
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

pub fn list(db: &Db, task: &str) -> Result<Vec<TaskItem>> {
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    list_conn(&tx, task)
}
pub(crate) fn list_conn(conn: &Connection, task: &str) -> Result<Vec<TaskItem>> {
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
            "SELECT EXISTS(SELECT 1 FROM workstreams WHERE id=?1 AND status IN ('completed','cancelled'))",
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
