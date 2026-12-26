//! Shared task state and append-only activity. All mutations are called in the
//! caller's write transaction together with request receipts and notifications.
use crate::{
    error::{other, Result},
    storage::now,
};
use rusqlite::{params, Connection, OptionalExtension};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS task_events (
 task_id TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
 id INTEGER NOT NULL, actor TEXT, kind TEXT NOT NULL, lead_session_id TEXT, created_at TEXT NOT NULL,
 PRIMARY KEY(task_id,id)
) WITHOUT ROWID;
";

// Only the latest linked, on-time reply of the current round can affect
// shared state. Expose its markers, never its text or mailbox identifiers.
pub(crate) const ITEMS: &str = "(
    SELECT i.id,i.task_id,i.title,i.revision,i.created_at,i.updated_at,
           i.status='completed' AND NOT EXISTS(
               SELECT 1 FROM dispatches accepted
               WHERE accepted.item_id=i.id AND accepted.accepted_revision=i.revision
           ) AS self_completed,
           CASE WHEN m.feedback='review' THEN 'review' ELSE i.status END AS status,
           m.feedback IS 'blocked' AS has_help,
           CASE WHEN m.feedback='blocked' THEN NOT (
              json_extract(m.headers,'$.answer_read') IS NOT NULL
              OR EXISTS(SELECT 1 FROM mailbox_messages a WHERE (a.reply_to=m.id OR
                (json_extract(a.headers,'$.answer_to')=m.id AND json_extract(a.headers,'$.supplement_to')=m.reply_to))
                AND a.recipient_session_id=m.sender_session_id AND a.sender_session_id=m.recipient_session_id
                AND a.read_at IS NOT NULL)
              OR EXISTS(SELECT 1 FROM remote_mail_sent a WHERE a.namespace='personal-mail'
                AND a.peer_id=m.peer_id AND a.actor=m.recipient_session_id
                AND json_extract(a.payload,'$.reply_to')=m.remote_id
                AND json_extract(a.payload,'$.target_epoch')=m.remote_epoch
                AND json_extract(a.payload,'$.status')='read')
           ) ELSE 0 END AS blocked
    FROM task_items i
    LEFT JOIN mailbox_messages m ON m.id=(
        SELECT reply.id FROM dispatches d
        JOIN mailbox_messages reply ON reply.reply_to=d.message_id AND reply.dispatch_late=0 AND reply.feedback IS NOT NULL
        WHERE i.status='active' AND d.item_id=i.id AND d.task_id=i.task_id
          AND d.active=1 AND d.delivery='delivered'
        ORDER BY reply.seq DESC LIMIT 1
    )
)";

pub(super) fn touch(c: &Connection, task: &str) -> Result<()> {
    touch_at(c, task, &now())
}

fn touch_at(c: &Connection, task: &str, stamp: &str) -> Result<()> {
    c.execute(
        "UPDATE workstreams SET updated_at=?2,change_seq=change_seq+1 WHERE id=?1",
        params![task, stamp],
    )?;
    Ok(())
}

pub(super) fn record(c: &Connection, task: &str, actor: Option<&str>, kind: &str) -> Result<()> {
    record_at(c, task, actor, kind, &now())
}

// Rounds, replies and items have their own records. Keep only task lifecycle events here.
pub(super) fn record_at(
    c: &Connection,
    task: &str,
    actor: Option<&str>,
    kind: &str,
    stamp: &str,
) -> Result<()> {
    touch_at(c, task, stamp)?;
    if matches!(
        kind,
        "task_create"
            | "task_start"
            | "task_pause"
            | "task_cancel"
            | "task_close"
            | "task_transfer"
            | "task_archive"
            | "task_restore"
    ) {
        c.execute(
            "INSERT INTO task_events(task_id,id,actor,kind,lead_session_id,created_at)
          SELECT id,change_seq,?2,?3,CASE WHEN ?3='task_transfer' THEN lead_session_id END,?4 FROM workstreams WHERE id=?1",
            params![task, actor, kind, stamp],
        )?;
    }
    Ok(())
}

// A queued native submission may already have crossed the process boundary.
pub(super) fn revoke(c: &Connection, id: &str, reason: &str) -> Result<()> {
    c.execute("UPDATE dispatches SET active=0,reason=?2,updated_at=?3,
 delivery=CASE WHEN delivery='delivered' THEN delivery WHEN delivery='sending' OR attempted_at IS NOT NULL THEN 'uncertain' ELSE 'revoked' END,
 closure='superseded' WHERE task_id=?1 AND active=1",params![id,reason,now()])?;
    Ok(())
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
