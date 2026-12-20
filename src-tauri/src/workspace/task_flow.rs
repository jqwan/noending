//! Shared task state and append-only activity. All mutations are called in the
//! caller's write transaction together with request receipts and notifications.
use crate::{
    error::{other, Result},
    storage::now,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

pub(crate) const SCHEMA: &str = "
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
    let id = conn.last_insert_rowid();
    crate::storage::bump_input_revision_conn(conn, task)?;
    Ok(id)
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
