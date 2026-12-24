//! Maintain the current conversation order and turn boundaries during ingestion.
//! A full rewrite retires old facts from the projection without changing message IDs.
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{other, Result};
use crate::storage::Db;

// Fact generation and the current-message projection

/// What maintaining the projection did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectionOutcome {
    /// Nothing changed (an unchanged re-scan, or an append that deduped away).
    Unchanged,
    /// New messages were appended to the current generation.
    Appended,
    /// The whole conversation was replaced and the generation was raised.
    NewGeneration,
}

/// The session's fact frontier: `(fact_generation, latest_message_seq)`, read
/// straight off the flattened `sessions` row. No row is impossible (FK), but a
/// missing read still answers the zero frontier.
pub fn get_ingest_state_conn(conn: &Connection, session_id: &str) -> Result<(i64, i64)> {
    Ok(conn
        .query_row(
            "SELECT fact_generation, latest_message_seq FROM sessions WHERE id = ?1",
            params![session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((0, 0)))
}

/// The ordered message ids of the CURRENT conversation.
pub fn projection_ids_conn(conn: &Connection, session_id: &str) -> Result<Vec<String>> {
    let mut st = conn.prepare(
        "SELECT session_message_id FROM session_message_projection
         WHERE session_id = ?1 ORDER BY ordinal",
    )?;
    let rows = st
        .query_map(params![session_id], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn set_ingest_state_conn(
    conn: &Connection,
    session_id: &str,
    generation: i64,
    latest_message_seq: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET fact_generation = ?2, latest_message_seq = ?3 WHERE id = ?1",
        params![session_id, generation, latest_message_seq],
    )?;
    Ok(())
}

/// Recompute the turn-final flag over the CURRENT conversation: an assistant
/// message is its turn's final reply exactly when the next projected message
/// is not another assistant message (nothing follows, or the user spoke
/// again). An append that continues a turn demotes the formerly-final reply,
/// so appends recheck the previous tail and the newly projected messages.
/// Replacements recompute the whole current conversation.
///
/// Projection ordinals are consecutive by construction (appends extend the
/// sequence; a replacement restarts it), so "next" is ordinal + 1.
fn recompute_turn_finals_conn(conn: &Connection, session_id: &str, from: i64) -> Result<()> {
    conn.execute(
        "UPDATE message_facts SET turn_final = 0
         WHERE turn_final != 0 AND msg_key IN
           (SELECT msg_key FROM message_order WHERE session_key=(SELECT session_key FROM sessions WHERE id=?1) AND ordinal>=?2)",
        params![session_id,from],
    )?;
    conn.execute(
        "UPDATE message_facts SET turn_final = 1
         WHERE role='assistant' AND msg_key IN (
           SELECT p.msg_key FROM message_order p
           LEFT JOIN message_order n ON n.session_key=p.session_key AND n.ordinal=p.ordinal+1
           LEFT JOIN message_facts nm ON nm.msg_key=n.msg_key
           WHERE p.session_key=(SELECT session_key FROM sessions WHERE id=?1)
             AND p.ordinal>=?2 AND (n.msg_key IS NULL OR nm.role!='assistant'))",
        params![session_id, from],
    )?;
    Ok(())
}

fn append_projection_conn(
    conn: &Connection,
    session_id: &str,
    ids: &[String],
    start_ordinal: i64,
) -> Result<i64> {
    let mut ordinal = start_ordinal;
    let mut ins = conn.prepare(
        "INSERT INTO message_order(session_key,ordinal,msg_key)
         SELECT m.session_key,?2,m.msg_key
         FROM message_facts m JOIN sessions s USING(session_key)
         WHERE m.id=?3 AND s.id=?1",
    )?;
    for id in ids {
        ordinal += 1;
        if ins.execute(params![session_id, ordinal, id])? != 1 {
            return Err(other("会话消息与当前顺序不匹配"));
        }
    }
    Ok(ordinal)
}

/// Maintain the current-message projection inside the ingest transaction.
///
/// * `current_ids` — the ordered message ids of THIS read, including messages
///   that deduped onto existing rows (they are still part of the conversation).
/// * `full_rescan` — the read started at byte 0.
/// The caller rejects incomplete full reads before inserting any facts.
pub fn apply_projection_conn(
    conn: &Connection,
    session_id: &str,
    current_ids: &[String],
    full_rescan: bool,
) -> Result<ProjectionOutcome> {
    let state = get_ingest_state_conn(conn, session_id)?;

    if !full_rescan {
        // Incremental and source-continuous: extend the current generation.
        if current_ids.is_empty() {
            return Ok(ProjectionOutcome::Unchanged);
        }
        let mut contains = conn.prepare(
            "SELECT EXISTS(SELECT 1 FROM session_message_projection
             WHERE session_id = ?1 AND session_message_id = ?2)",
        )?;
        let mut fresh = Vec::new();
        for id in current_ids {
            if !contains.query_row(params![session_id, id], |r| r.get::<_, bool>(0))? {
                fresh.push(id.clone());
            }
        }
        if fresh.is_empty() {
            return Ok(ProjectionOutcome::Unchanged);
        }
        let end = append_projection_conn(conn, session_id, &fresh, state.1)?;
        set_ingest_state_conn(conn, session_id, state.0, end)?;
        recompute_turn_finals_conn(conn, session_id, state.1.max(1))?;
        return Ok(ProjectionOutcome::Appended);
    }

    // A complete full re-scan.
    let existing = projection_ids_conn(conn, session_id)?;
    if existing == current_ids {
        return Ok(ProjectionOutcome::Unchanged);
    }
    if !existing.is_empty() && current_ids.starts_with(&existing[..]) {
        let fresh: Vec<String> = current_ids[existing.len()..].to_vec();
        let end = append_projection_conn(conn, session_id, &fresh, state.1)?;
        set_ingest_state_conn(conn, session_id, state.0, end)?;
        recompute_turn_finals_conn(conn, session_id, state.1.max(1))?;
        return Ok(ProjectionOutcome::Appended);
    }

    // The conversation itself changed (rewrite / truncate / reorder): raise the
    // fact generation and atomically replace the whole projection. The commit
    // then removes messages that are no longer part of this conversation.
    conn.execute(
        "DELETE FROM message_order WHERE session_key=(SELECT session_key FROM sessions WHERE id=?1)",
        params![session_id],
    )?;
    let generation = state.0 + 1;
    let end = append_projection_conn(conn, session_id, current_ids, 0)?;
    set_ingest_state_conn(conn, session_id, generation, end)?;
    recompute_turn_finals_conn(conn, session_id, 1)?;
    Ok(ProjectionOutcome::NewGeneration)
}

// Db-level wrappers

impl Db {
    /// The session's fact frontier: `(fact_generation, latest_message_seq)`.
    pub fn get_session_ingest_state(&self, session_id: &str) -> Result<(i64, i64)> {
        let conn = self.read();
        get_ingest_state_conn(&conn, session_id)
    }

    /// The ordered message ids of a Session's CURRENT conversation.
    pub fn message_projection_ids(&self, session_id: &str) -> Result<Vec<String>> {
        let conn = self.read();
        projection_ids_conn(&conn, session_id)
    }
}
