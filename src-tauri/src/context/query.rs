//! Scoped database reads. Guards contain only identities and progress; bodies
//! are selected when the agent tool requests a page, never exported or cached.
use super::{stale, SessionSnapshot};
use crate::error::{other, Result};
use crate::storage::Db;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub(super) struct Input<'a> {
    pub snapshot: &'a SessionSnapshot,
    pub include_summary: bool,
}

pub(super) fn message_time(conn: &Connection, id: &str, ordinal: i64) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT m.ts FROM session_message_projection p JOIN session_messages m ON m.id=p.session_message_id WHERE p.session_id=?1 AND p.ordinal=?2", params![id,ordinal], |r| r.get(0)).optional()?.flatten())
}

pub(super) fn session_summary(
    conn: &Connection,
    id: &str,
    revision: i64,
) -> Result<Option<crate::domain::Summary>> {
    let sql = "SELECT revision,summary FROM session_contexts WHERE session_id=?1";
    let row: Option<(i64, crate::domain::Summary)> = conn
        .query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if row.as_ref().map_or(0, |r| r.0) != revision {
        return Err(stale());
    }
    Ok(row.map(|r| r.1).filter(|s| !s.is_empty()))
}

impl Input<'_> {
    pub fn count(&self, conn: &Connection) -> Result<usize> {
        let snapshot = self.snapshot;
        let from = snapshot.from;
        Ok(crate::storage::message_query::part_count(
            conn,
            &snapshot.session.id,
            from,
            snapshot.latest,
        )? + 2)
    }
    pub fn page(
        &self,
        db: &Db,
        cursor: usize,
        limit: usize,
        search: Option<&str>,
    ) -> Result<Value> {
        let conn = db.read();
        // Short read transaction makes each page consistent. No transaction is
        // held while the agent tool thinks or invokes its next command.
        let tx = conn.unchecked_transaction()?;
        let checked_count = || -> Result<usize> {
            let total = self.count(&tx)?;
            if cursor > total {
                return Err(other("游标超出输入范围"));
            }
            Ok(total)
        };
        let value = {
            let Self {
                snapshot,
                include_summary,
            } = self;
            snapshot.validate(&tx)?;
            session_page(
                &tx,
                snapshot,
                *include_summary,
                cursor,
                limit,
                search,
                checked_count()?,
            )?
        };
        tx.commit()?;
        Ok(value)
    }
}

fn session_page(
    conn: &Connection,
    s: &SessionSnapshot,
    include_summary: bool,
    cursor: usize,
    limit: usize,
    search: Option<&str>,
    total: usize,
) -> Result<Value> {
    let from = s.from;
    let mut records = Vec::new();
    if search.is_none() && cursor == 0 {
        let current = session_summary(conn, &s.session.id, s.revision())?;
        records.push(json!({"cursor":0,"record":{"type":"session","session_id":s.session.id,"project_id":s.session.project_id,"title":s.session.title,
            "working_directory":s.session.cwd,"agent":s.session.agent,"current_summary":if include_summary {current.as_ref()} else {None},
            "item_identities":current.as_ref().map(|s|s.identities()).unwrap_or_default(),
            "started_at":s.session.started_at,"last_message_at":s.last_message_at(),"summary_through_at":s.summary_through_at.as_deref(),
            "from_sequence":from+1,"through_sequence":s.latest,"message_count":s.latest-from}}));
    }
    records.extend(crate::storage::message_query::parts(
        conn,
        &s.session.id,
        from,
        s.latest,
        cursor,
        limit + 1,
        search,
    )?);
    if search.is_none() && records.len() <= limit && cursor <= total - 1 {
        records.push(
            json!({"cursor":total-1,"record":{"type":"end","marker":"END_OF_SESSION_INPUT"}}),
        );
    }
    let has_more = records.len() > limit;
    records.truncate(limit);
    let next = has_more.then(|| records.last().unwrap()["cursor"].as_u64().unwrap() as usize + 1);
    Ok(json!({"records":records,"next_cursor":next,"end":!has_more,"total_records":total}))
}
