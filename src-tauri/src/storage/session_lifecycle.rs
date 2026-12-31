//! Session lifecycle storage: the SQL behind Archive / Restore, permanent local
//! purge, and the search cleanup used only by permanent deletion.
//!
//! There is no deletion job, no crash recovery and no filesystem step: NoEnding
//! never deletes an agent tool-owned source, so a purge is one SQLite transaction.

use rusqlite::{params, Connection, Transaction};

use crate::error::Result;

// Archive / Restore

/// The single lifecycle transition Normal → Archive. The `archived_at IS NULL`
/// guard makes archive idempotent and makes an archive racing an unarchive commit
/// exactly one transition. `Ok(false)` = session missing or already archived.
pub fn archive_session_conn(conn: &Connection, session_id: &str, ts: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE sessions SET archived_at = ?2 WHERE id = ?1 AND archived_at IS NULL",
        params![session_id, ts],
    )?;
    Ok(n > 0)
}

/// Restore without changing the session ID, messages or source cursor.
pub fn restore_session_conn(conn: &Connection, session_id: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE sessions SET archived_at = NULL WHERE id = ?1 AND archived_at IS NOT NULL",
        params![session_id],
    )?;
    Ok(n > 0)
}

// Preview counts

/// What a permanent LOCAL deletion will remove, for the confirmation preview.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PermanentDeletionCounts {
    pub message_count: i64,
}
impl PermanentDeletionCounts {
    pub fn collect(conn: &Connection, session_id: &str) -> Result<Self> {
        Ok(Self {
            message_count: conn.query_row(
                "SELECT COUNT(*) FROM session_messages WHERE session_id = ?1",
                [session_id],
                |r| r.get(0),
            )?,
        })
    }
}
// Permanent local purge

/// The whole NoEnding LOCAL purge in ONE transaction, in the fixed order.
/// Callers have already required Archive. Other sessions, physical paths,
/// and agent tool-owned sources survive.
pub fn purge_session_data_conn(tx: &Transaction, session_id: &str) -> Result<()> {
    // Cascades remove the facts, order and session document. FTS triggers
    // retire each posting from its own old text within this transaction.
    tx.execute(
        "DELETE FROM settings WHERE key IN (?1,?2)",
        [
            crate::agent_runtime::store::launch_setting(session_id),
            crate::workbench::panel_key(session_id),
        ],
    )?;
    tx.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
    Ok(())
}
