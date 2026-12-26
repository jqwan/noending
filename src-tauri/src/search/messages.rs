//! Desktop search of conversation texts and a single session's inbox.
use super::{to_fts_query, CURRENT_MESSAGE_GUARD};
use crate::{error::Result, storage::Db};
use rusqlite::{params, Row};
use serde::Serialize;

const RESULT_LIMIT: usize = 20;
const SNIPPET_LENGTH: usize = 160;

#[derive(Serialize)]
pub struct MessageSearchHit {
    pub id: String,
    pub session_id: String,
    pub title: Option<String>,
    pub timestamp: Option<String>,
    pub snippet: String,
}

#[derive(Serialize)]
pub struct MessageSearchResults {
    pub items: Vec<MessageSearchHit>,
    pub has_more: bool,
}

impl MessageSearchResults {
    fn new(mut items: Vec<MessageSearchHit>) -> Self {
        let has_more = items.len() > RESULT_LIMIT;
        items.truncate(RESULT_LIMIT);
        Self { items, has_more }
    }
}

fn read_hit(row: &Row<'_>, snippet: String) -> rusqlite::Result<MessageSearchHit> {
    Ok(MessageSearchHit {
        id: row.get(0)?,
        session_id: row.get(1)?,
        title: row.get(2)?,
        timestamp: row.get(3)?,
        snippet,
    })
}

/// Search only current conversation prose. The literal pass handles partial
/// words, Chinese substrings and punctuation that FTS5 does not tokenize.
pub fn history(db: &Db, query: &str, session_id: Option<&str>) -> Result<MessageSearchResults> {
    find_history(db, query, session_id, false)
}

pub(crate) fn active_history(
    db: &Db,
    query: &str,
    session_id: Option<&str>,
) -> Result<MessageSearchResults> {
    find_history(db, query, session_id, true)
}

fn find_history(
    db: &Db,
    query: &str,
    session_id: Option<&str>,
    active_only: bool,
) -> Result<MessageSearchResults> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(MessageSearchResults::new(Vec::new()));
    }
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    // unicode61 groups continuous CJK text into words. Search literal CJK
    // substrings even if the same text also occurs as a complete FTS token.
    let items = if query.chars().any(is_cjk) {
        let items = literal_history(&tx, query, session_id, active_only)?;
        if items.is_empty() {
            indexed_history(&tx, query, session_id, active_only)?
        } else {
            items
        }
    } else {
        let items = indexed_history(&tx, query, session_id, active_only)?;
        if items.is_empty() {
            literal_history(&tx, query, session_id, active_only)?
        } else {
            items
        }
    };
    tx.commit()?;
    Ok(MessageSearchResults::new(items))
}

fn is_cjk(ch: char) -> bool {
    matches!(ch, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}')
}

fn indexed_history(
    conn: &rusqlite::Connection,
    query: &str,
    session_id: Option<&str>,
    active_only: bool,
) -> Result<Vec<MessageSearchHit>> {
    let visibility = if active_only {
        "AND s.archived_at IS NULL"
    } else {
        ""
    };
    let join = "JOIN session_messages m ON m.id=search_index.ref_id
                JOIN sessions s ON s.id=m.session_id";
    let mut statement = conn.prepare(&format!(
        "SELECT m.id,m.session_id,s.title,m.ts,snippet(search_index,4,'「','」','…',10)
         FROM search_index {join}
         WHERE search_index MATCH ?1 AND search_index.kind='message'
           AND (?2 IS NULL OR m.session_id=?2) AND {CURRENT_MESSAGE_GUARD} {visibility}
         ORDER BY bm25(search_index),m.ts DESC,m.id LIMIT ?3"
    ))?;
    let expression = format!("body : ({})", to_fts_query(query));
    let rows = statement.query_map(params![expression, session_id, RESULT_LIMIT + 1], |row| {
        let excerpt: String = row.get(4)?;
        let start = excerpt.find('「').unwrap_or_default();
        read_hit(row, summarize(&excerpt, start, None))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn literal_history(
    conn: &rusqlite::Connection,
    query: &str,
    session_id: Option<&str>,
    active_only: bool,
) -> Result<Vec<MessageSearchHit>> {
    let visibility = if active_only {
        "AND s.archived_at IS NULL"
    } else {
        ""
    };
    let scoped = if session_id.is_some() {
        "AND p.session_id=?2"
    } else {
        ""
    };
    let mut statement = conn.prepare(&format!(
        "SELECT m.id,m.session_id,s.title,m.ts,m.content
         FROM session_message_projection p
         JOIN session_messages m ON m.id=p.session_message_id
         JOIN sessions s ON s.id=p.session_id
         WHERE instr(lower(m.content),lower(?1))>0 {scoped} {visibility}
         ORDER BY m.ts DESC,m.id LIMIT ?3"
    ))?;
    let rows = statement.query_map(params![query, session_id, RESULT_LIMIT + 1], |row| {
        read_literal_hit(row, query)
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn mailbox(db: &Db, session_id: &str, query: &str) -> Result<MessageSearchResults> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(MessageSearchResults::new(Vec::new()));
    }
    let conn = db.read();
    let mut statement = conn.prepare(
        &format!("SELECT m.id,m.recipient_session_id,
                CASE WHEN m.peer_id IS NOT NULL THEN '远程会话'
                     WHEN m.sender_session_id='system' THEN 'NoEnding'
                     WHEN m.sender_session_id='user' THEN '用户'
                     WHEN s.id IS NULL THEN '已删除会话' ELSE s.title END,
                m.created_at,m.body
         FROM {} m LEFT JOIN sessions s ON m.peer_id IS NULL AND s.id=m.sender_session_id
         WHERE m.recipient_session_id=?1 AND (m.id=?2 OR (?4=0 AND instr(lower(m.body),lower(?2))>0))
         ORDER BY m.seq DESC LIMIT ?3", crate::storage::mailbox::MAIL),
    )?;
    // A copied message ID must not also match replies quoting the original ID.
    let exact = uuid::Uuid::parse_str(query).is_ok_and(|id| id.to_string() == query);
    let rows = statement.query_map(params![session_id, query, RESULT_LIMIT + 1, exact], |row| {
        read_literal_hit(row, query)
    })?;
    Ok(MessageSearchResults::new(
        rows.collect::<rusqlite::Result<Vec<_>>>()?,
    ))
}

fn read_literal_hit(row: &Row<'_>, query: &str) -> rusqlite::Result<MessageSearchHit> {
    let body: String = row.get(4)?;
    let start = body.to_ascii_lowercase().find(&query.to_ascii_lowercase());
    read_hit(
        row,
        summarize(&body, start.unwrap_or_default(), start.map(|_| query.len())),
    )
}

/// Keep the hit near the beginning, including when it is deep inside a long
/// message or a single long CJK token. The offsets are UTF-8 byte boundaries.
fn summarize(body: &str, hit: usize, match_len: Option<usize>) -> String {
    let start = body[..hit]
        .char_indices()
        .rev()
        .nth(28)
        .map_or(0, |(idx, _)| idx);
    let end = body[start..]
        .char_indices()
        .nth(SNIPPET_LENGTH)
        .map_or(body.len(), |(idx, _)| start + idx);
    let excerpt = match match_len {
        Some(len) if hit + len <= end => {
            format!(
                "{}「{}」{}",
                &body[start..hit],
                &body[hit..hit + len],
                &body[hit + len..end]
            )
        }
        _ => body[start..end].to_owned(),
    };
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        excerpt.split_whitespace().collect::<Vec<_>>().join(" "),
        if end < body.len() { "…" } else { "" },
    )
}
