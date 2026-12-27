//! Read-only desktop projections. No session paths, raw tool output or internal errors.
use crate::{
    cli::{CliError, CliResult},
    storage::Db,
    terminal::TerminalRegistry,
};
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::OnceLock};

fn unavailable(_: impl std::fmt::Display) -> CliError {
    CliError::new("operation_rejected", "暂时无法读取工作区。")
}

// A reader's data_version changes on commits from any other connection. Scope
// it to this process and include live activity, which does not require a commit.
pub(super) fn directory_version(db: &Db, registry: &TerminalRegistry) -> CliResult<Value> {
    static INSTANCE: OnceLock<String> = OnceLock::new();
    let instance = INSTANCE.get_or_init(crate::storage::new_id);
    let version: i64 = db
        .read()
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .map_err(unavailable)?;
    let active: Vec<_> = registry
        .list()
        .into_iter()
        .filter(|t| t.live && t.session_id.is_some())
        .map(|t| (t.session_id, t.terminal_id, t.activity))
        .collect();
    Ok(json!(super::auth::digest(
        &json!([instance, version, active]).to_string()
    )))
}

pub(super) fn search(db: &Db, query: &HashMap<String, String>) -> CliResult<Value> {
    let invalid = || CliError::new("invalid_arguments", "请输入有效的搜索内容。");
    let term = query
        .get("q")
        .map(|q| q.trim())
        .filter(|q| !q.is_empty() && q.len() <= 1024 && !q.chars().any(char::is_control))
        .ok_or_else(invalid)?;
    let session = query.get("session_id").map(String::as_str);
    if session.is_some_and(|s| {
        s.is_empty()
            || s.len() > 128
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    }) {
        return Err(invalid());
    }
    let before = query
        .get("before_ordinal")
        .map(|s| {
            s.parse::<i64>()
                .ok()
                .filter(|n| *n > 0 && session.is_some())
                .ok_or_else(invalid)
        })
        .transpose()?;
    let result = crate::search::messages::history_page(db, term, session, before, true)
        .map_err(unavailable)?;
    let conn = db.read();
    let mut ordinal = conn
        .prepare_cached(
            "SELECT p.ordinal FROM session_message_projection p
         JOIN sessions s ON s.id=p.session_id
         WHERE p.session_id=?1 AND p.session_message_id=?2 AND s.archived_at IS NULL",
        )
        .map_err(unavailable)?;
    let mut items = Vec::new();
    for hit in result.items {
        if let Some(pos) = ordinal
            .query_row([&hit.session_id, &hit.id], |r| r.get::<_, i64>(0))
            .optional()
            .map_err(unavailable)?
        {
            let mut item = json!(hit);
            item["ordinal"] = json!(pos);
            items.push(item);
        }
    }
    Ok(json!({"items":items,"has_more":result.has_more}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AgentTool, ParsedSessionMessage, SessionMessageRole, SourceCursorUpdate};
    #[test]
    fn current_history_respects_scope_visibility_and_directory_invalidation() {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("test.db")).unwrap();
        let registry = TerminalRegistry::new(None);
        let first = directory_version(&db, &registry).unwrap();
        let (id, _) = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "native",
                Some("标题"),
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        db.commit_ingest(
            &id,
            &[ParsedSessionMessage {
                source_message_id: Some("msg".into()),
                role: SessionMessageRole::Assistant,
                ts: None,
                content: "搜索片段 two words".into(),
            }],
            &SourceCursorUpdate {
                file_identity: "fixture".into(),
                generation: 0,
                byte_offset: 100,
                last_seen_size: 100,
                mtime: None,
                start_byte_offset: 0,
                prefix_hash: String::new(),
            },
        )
        .unwrap();
        let version = directory_version(&db, &registry).unwrap();
        assert_ne!(first, version);
        assert_eq!(directory_version(&db, &registry).unwrap(), version);
        let mut q = HashMap::from([("q".to_string(), "片段".to_string())]);
        let page = search(&db, &q).unwrap();
        assert_eq!(page["items"][0]["ordinal"], 1);
        assert_eq!(page["items"][0]["session_id"], id);
        q.insert("session_id".into(), "different".into());
        assert_eq!(search(&db, &q).unwrap()["items"], json!([]));
        q.insert("session_id".into(), id.clone());
        q.insert("q".into(), "two".into());
        assert_eq!(search(&db, &q).unwrap()["items"][0]["ordinal"], 1);
        q.insert("before_ordinal".into(), "1".into());
        assert_eq!(search(&db, &q).unwrap()["items"], json!([]));
        q.remove("session_id");
        assert!(search(&db, &q).is_err());
        q.insert("session_id".into(), id.clone());
        q.insert("before_ordinal".into(), "invalid".into());
        assert!(search(&db, &q).is_err());
        q.insert("before_ordinal".into(), "2".into());
        assert_eq!(search(&db, &q).unwrap()["items"][0]["ordinal"], 1);
        db.write()
            .execute(
                "UPDATE sessions SET archived_at=? WHERE id=?",
                rusqlite::params![crate::storage::now(), id],
            )
            .unwrap();
        for term in ["two", "片段"] {
            q.insert("q".into(), term.into());
            assert_eq!(search(&db, &q).unwrap()["items"], json!([]));
        }
        assert!(search(&db, &HashMap::new()).is_err());
    }
}
