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

/// Archive → Normal: same Session id; messages, the source cursor and
/// the consumption frontier were never touched, so the next reconcile simply resumes.
pub fn restore_session_conn(conn: &Connection, session_id: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE sessions SET archived_at = NULL WHERE id = ?1 AND archived_at IS NOT NULL",
        params![session_id],
    )?;
    Ok(n > 0)
}

// FTS

/// Drop a permanently deleted session's message rows from the FTS index. Message
/// rows carry `parent_id = session_id`, so one delete covers the session.
///
/// Errors propagate so permanent deletion and search cleanup commit atomically.
pub fn unindex_session_conn(conn: &Connection, session_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM search_documents WHERE kind = 'message' AND parent_id = ?1",
        params![session_id],
    )?;
    // Permanent deletion removes the Session document too.
    conn.execute(
        "DELETE FROM search_documents WHERE kind = 'session' AND ref_id = ?1",
        params![session_id],
    )?;
    Ok(())
}

// Preview counts

/// What a permanent LOCAL deletion will remove, for the confirmation preview.
/// Workstreams / WorkspacePaths / Projects and surviving
/// Context content are deliberately absent — they are KEPT.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PermanentDeletionCounts {
    pub message_count: i64,
    /// Current Session Context row.
    pub session_context_count: i64,
}

impl PermanentDeletionCounts {
    pub fn collect(conn: &Connection, session_id: &str) -> Result<Self> {
        let count = |sql: &str| -> Result<i64> {
            Ok(conn.query_row(sql, params![session_id], |r| r.get(0))?)
        };
        Ok(Self {
            message_count: count("SELECT COUNT(*) FROM session_messages WHERE session_id = ?1")?,
            session_context_count: count(
                "SELECT COUNT(*) FROM session_contexts WHERE session_id = ?1",
            )?,
        })
    }
}

// Permanent local purge

/// The whole NoEnding LOCAL purge in ONE transaction, in the fixed order.
/// Callers have already required Archive. Other sessions, physical paths,
/// task summaries and agent tool-owned sources survive.
pub fn purge_session_data_conn(tx: &Transaction, session_id: &str) -> Result<()> {
    // The Session's current summary.
    tx.execute(
        "DELETE FROM session_contexts WHERE session_id = ?1",
        params![session_id],
    )?;
    // The current-message projection goes with the conversation.
    tx.execute(
        "DELETE FROM session_message_projection WHERE session_id = ?1",
        params![session_id],
    )?;
    // External FTS content must still exist when its postings are removed.
    // A search failure rolls back the entire purge.
    unindex_session_conn(tx, session_id)?;
    // The conversation store goes with the session.
    tx.execute(
        "DELETE FROM session_messages WHERE session_id = ?1",
        params![session_id],
    )?;
    // The session row itself, last, once nothing references it.
    tx.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
    Ok(())
}
