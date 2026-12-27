//! Search behavior contract.
//!
//! FTS5 answers token queries; a query its tokenizer cannot match still finds
//! the document through the LIKE pass. Only Logical Session documents and ROOT
//! conversation messages are indexed — and a trashed session's rows are hidden
//! by the read-side lifecycle guard, not only by the unindex-on-trash write.

use noending::domain::{AgentTool, SessionMessageRole};
use noending::lifecycle;
use noending::storage::{new_id, Db};
use noending_lib as noending;
use std::ops::Deref;
use support::search_messages as search;

mod support;

struct TestDb {
    db: Option<Db>,
    dir: std::path::PathBuf,
}

impl Deref for TestDb {
    type Target = Db;
    fn deref(&self) -> &Self::Target {
        self.db.as_ref().unwrap()
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        self.db.take();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn open_db(tag: &str) -> TestDb {
    let dir = std::env::temp_dir().join(format!("noending-search-{tag}-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Db::open(&dir.join("test.db")).unwrap();
    TestDb { db: Some(db), dir }
}

#[test]
fn desktop_message_search_finds_current_prose_and_locates_intermediate_replies() {
    use noending::search::messages::history;
    let db = open_db("desktop-history");
    let body = format!("{}这里确定了迁移边界。", "前面的内容".repeat(70));
    let mut intermediate = support::parsed_message("m2", SessionMessageRole::Assistant, body);
    intermediate.ts = Some("2026-11-20T12:00:00Z".into());
    let original = [
        support::parsed_message("m1", SessionMessageRole::User, "先确认 SQLite 约束"),
        intermediate,
        support::parsed_message("m3", SessionMessageRole::Assistant, "最后再做回归"),
    ];
    let (session, stored) = support::seed_conversation(&db, AgentTool::Codex, "context", &original);
    let (other, _) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "other",
        &[support::parsed_message(
            "m1",
            SessionMessageRole::User,
            "迁移边界",
        )],
    );
    db.upsert_logical_session_unchecked(
        AgentTool::Codex,
        "title",
        Some("SQLite"),
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    lifecycle::archive_session(&db, &session.id).unwrap();

    let hits = history(&db, "SQLite", None).unwrap().items;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, stored[0].id);
    assert!(hits[0].snippet.contains("「SQLite」"));
    let hits = history(&db, "迁移边界", None).unwrap().items;
    assert_eq!(
        hits.len(),
        2,
        "standalone tokens and embedded CJK matches are both found"
    );
    let hits = history(&db, "迁移边界", Some(&session.id)).unwrap().items;
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.id, stored[1].id);
    assert_eq!(hit.session_id, session.id);
    assert_eq!(hit.title, session.title);
    assert_eq!(hit.timestamp.as_deref(), Some("2026-11-20T12:00:00Z"));
    assert!(hit.snippet.starts_with('…') && hit.snippet.contains("「迁移边界」"));
    let window = db.message_context(&session.id, &hit.id).unwrap().unwrap();
    assert_eq!(
        window
            .messages
            .iter()
            .map(|m| m.message.id.as_str())
            .collect::<Vec<_>>(),
        stored.iter().map(|m| m.id.as_str()).collect::<Vec<_>>()
    );
    assert!(!window.messages[1].message.turn_final);
    assert!(window.messages.iter().all(|m| m.turn.is_none()));
    assert!(db.message_context(&other.id, &hit.id).unwrap().is_none());

    db.commit_ingest(
        &session.id,
        &[original[0].clone(), original[2].clone()],
        &support::seed_source(1),
    )
    .unwrap();
    assert!(db.message_context(&session.id, &hit.id).unwrap().is_none());
    assert!(history(&db, "迁移边界", Some(&session.id))
        .unwrap()
        .items
        .is_empty());
}

#[test]
fn inbox_search_matches_old_and_unread_mail_within_the_recipient() {
    use noending::search::messages::mailbox;
    let db = open_db("desktop-mailbox");
    let (recipient, _) = support::seed_conversation(&db, AgentTool::Codex, "recipient", &[]);
    let (sender, _) = support::seed_conversation(&db, AgentTool::Codex, "sender", &[]);
    let older = db
        .mailbox_send(&recipient.id, Some(&sender.id), "关于部署的交接")
        .unwrap();
    db.mailbox_mark(&recipient.id, &older.id, older.revision, true)
        .unwrap();
    let newer = db
        .mailbox_send(&recipient.id, None, "部署可以开始了")
        .unwrap();
    let other = db.mailbox_send(&sender.id, None, "部署已完成").unwrap();

    let hits = mailbox(&db, &recipient.id, "部署").unwrap().items;
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        [newer.id.as_str(), older.id.as_str()]
    );
    assert_eq!(hits[0].title.as_deref(), Some("NoEnding"));
    assert!(hits[0].snippet.contains("「部署」"));
    assert!(mailbox(&db, &recipient.id, &other.id)
        .unwrap()
        .items
        .is_empty());
    let hit = mailbox(&db, &recipient.id, &newer.id)
        .unwrap()
        .items
        .remove(0);
    assert_eq!(hit.timestamp.as_deref(), Some(newer.created_at.as_str()));
    assert!(db
        .mailbox_read(&recipient.id, &hit.id)
        .unwrap()
        .read_at
        .is_none());
}

#[test]
fn inbox_search_uses_authoritative_origin_and_full_ids_even_when_quoted() {
    use noending::search::messages::mailbox;
    let db = open_db("inbox-origin");
    let (recipient, _) = support::seed_conversation(&db, AgentTool::Codex, "recipient", &[]);
    let first = "abcd1234-0000-4000-a000-000000000001";
    let second = "abcd1234-0000-4000-a000-000000000002";
    for (id, body) in [(first, "部署安排"), (second, first)] {
        db.write().execute(
            "INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at,peer_id,remote_id,remote_epoch)
             VALUES(?1,?2,'peer:'||?5||':'||?6,?3,?4,?5,?6,'incoming')",
            rusqlite::params![id,recipient.id,body,noending::storage::now(),noending::storage::new_id(),noending::storage::new_id()],
        ).unwrap();
    }
    for (id, title) in [(first, "远程会话"), (second, "远程会话")] {
        let hits = mailbox(&db, &recipient.id, id).unwrap().items;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, id);
        assert_eq!(hits[0].title.as_deref(), Some(title));
    }
    assert!(mailbox(&db, &recipient.id, &first[..8])
        .unwrap()
        .items
        .iter()
        .all(|h| h.id != first));
}

/// Object lookup matches literal substrings, including punctuation.
#[test]
fn object_lookup_matches_substrings_and_literal_wildcards() {
    use noending::search::{
        navigation::lookup,
        objects::{matching_ids, ObjectKind},
    };
    let db = open_db("object-literals");
    for (id, name) in [
        ("a", "NoEndingFoobar"),
        ("b", "hello_world"),
        ("c", "progress 100%"),
        ("d", "ordinary title"),
    ] {
        db.upsert_project(&support::project(id.into(), name))
            .unwrap();
    }
    for (query, id) in [("Foob", "a"), ("_", "b"), ("%", "c")] {
        assert_eq!(
            matching_ids(
                &db,
                ObjectKind::Project,
                query,
                &["a", "b", "c", "d"].map(str::to_owned)
            )
            .unwrap(),
            vec![id]
        );
        let hits: Vec<_> = lookup(&db, query)
            .unwrap()
            .items
            .into_iter()
            .filter(|h| h.kind == ObjectKind::Project)
            .collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].ref_id, id);
    }
    assert!(lookup(&db, "nothing-here").unwrap().items.is_empty());
}

/// A ROOT conversation message is searchable by its content, with
/// `ref_id` = the message id and `parent_id` = the session id — and there is NO
/// length filter: a short message is as findable as a long one. Every
/// stored message IS the curated conversation.
#[test]
fn search_finds_long_and_short_messages_and_session_titles_after_reopen() {
    let mut db = open_db("message");
    let long = "决定使用 SQLite 作为本地存储，因为它是单文件、零配置且可嵌入的。";
    let short = "先做迁移";
    let (_session, stored) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "root-search-1",
        &[
            support::parsed_message("m1", SessionMessageRole::User, long),
            support::parsed_message("m2", SessionMessageRole::User, short),
        ],
    );
    let (session, _) = db
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "root-doc-1",
            Some("quant script debug"),
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();

    // An untitled session is still documented, under the agent's name.
    let (untitled, _) = db
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "root-doc-2",
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    // Search must survive a restart using only the ingestion transaction;
    // startup performs no global document backfill.
    drop(db.db.take());
    db.db = Some(Db::open(&db.dir.join("test.db")).unwrap());

    let hits = search(&db, "SQLite", 20).unwrap();
    let message_hits: Vec<_> = hits.iter().filter(|h| h.kind == "message").collect();
    assert_eq!(message_hits.len(), 1, "{hits:?}");
    assert_eq!(message_hits[0].ref_id, stored[0].id);
    assert_eq!(
        message_hits[0].parent_id, _session.id,
        "a message's parent is its session"
    );

    // No length filter: the five-character message is indexed and found.
    let hits = search(&db, "迁移", 20).unwrap();
    assert!(
        hits.iter()
            .any(|h| h.kind == "message" && h.ref_id == stored[1].id),
        "a short message must be searchable: {hits:?}"
    );

    let hits = search(&db, "quant", 20).unwrap();
    let session_hits: Vec<_> = hits.iter().filter(|h| h.kind == "session").collect();
    assert_eq!(session_hits.len(), 1, "{hits:?}");
    assert_eq!(session_hits[0].ref_id, session);
    assert_eq!(session_hits[0].title, "quant script debug");

    let hits = search(&db, "codex", 20).unwrap();
    assert!(
        hits.iter()
            .any(|h| h.kind == "session" && h.ref_id == untitled),
        "an untitled session falls back to the agent name as its title: {hits:?}"
    );
}

/// Lifecycle × search (doc): trashing unindexes the session's
/// messages and its own document; restoring reindexes the same durable rows.
#[test]
fn archive_keeps_session_and_messages_searchable() {
    let db = open_db("lifecycle");
    let (_session, stored) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "root-lifecycle-1",
        &[support::parsed_message(
            "m1",
            SessionMessageRole::User,
            "the sqlite storage decision lives here",
        )],
    );

    assert!(
        search(&db, "sqlite", 20)
            .unwrap()
            .iter()
            .any(|h| h.kind == "message"),
        "searchable before trash"
    );

    lifecycle::archive_session(&db, &_session.id).unwrap();
    let hits = search(&db, "sqlite", 20).unwrap();
    assert!(
        hits.iter()
            .any(|h| h.kind == "message" && h.ref_id == stored[0].id),
        "archive keeps messages searchable: {hits:?}"
    );
    let documents = search(&db, "codex", 20).unwrap();
    assert!(
        documents
            .iter()
            .any(|h| h.kind == "session" && h.ref_id == _session.id),
        "archive keeps the session document searchable: {documents:?}"
    );

    lifecycle::restore_session(&db, &_session.id).unwrap();
    let hits = search(&db, "sqlite", 20).unwrap();
    assert!(
        hits.iter()
            .any(|h| h.kind == "message" && h.ref_id == stored[0].id),
        "restore reindexes the durable rows: {hits:?}"
    );
    // The session DOCUMENT is rebuilt as well — an untitled session's document
    // title falls back to the agent name, which is how it is findable.
    let hits = search(&db, "codex", 20).unwrap();
    assert!(
        hits.iter()
            .any(|h| h.kind == "session" && h.ref_id == _session.id),
        "restore rebuilds the session document: {hits:?}"
    );
}

/// Unprojected messages must not surface, even when FTS has postings.
#[test]
fn search_excludes_unprojected_facts_and_preserves_archive_visibility() {
    let db = open_db("stale-guard");
    let (session, stored) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "root-stale-1",
        &[support::parsed_message(
            "m1",
            SessionMessageRole::User,
            "unique stale marker text",
        )],
    );
    lifecycle::archive_session(&db, &session.id).unwrap();
    db.write().execute("INSERT INTO message_facts(id,session_key,sequence,source_identity_hash,role,content)
        SELECT 'stale-msg',session_key,2,zeroblob(32),'user','unique stale marker text' FROM sessions WHERE id=?1",
        [&session.id]).unwrap();
    db.write()
        .execute(
            "UPDATE session_search SET title='unique stale marker title'
         WHERE session_key=(SELECT session_key FROM sessions WHERE id=?1)",
            [&session.id],
        )
        .unwrap();
    let hits = search(&db, "unique stale marker", 20).unwrap();
    assert!(
        !hits.iter().any(|h| h.ref_id == "stale-msg"),
        "a stale message row of a trashed session must never surface: {hits:?}"
    );
    assert!(
        hits.iter()
            .any(|h| h.kind == "session" && h.ref_id == session.id),
        "an archived session document remains searchable: {hits:?}"
    );

    lifecycle::restore_session(&db, &session.id).unwrap();
    let hits = search(&db, "unique stale marker", 20).unwrap();
    assert!(
        hits.iter()
            .any(|h| h.kind == "message" && h.ref_id == stored[0].id),
        "restore reindexes and the guard lets the live rows through: {hits:?}"
    );
}

/// Routing ids remain available on hits, but only title/body are searchable.
#[test]
fn search_indexes_content_without_tokenizing_routing_metadata() {
    let db = open_db("metadata-unindexed");
    let (session, messages) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "routingnativeonly",
        &[support::parsed_message(
            "routingmessageonly",
            SessionMessageRole::User,
            "Searchable prose",
        )],
    );
    for metadata in [
        "message",
        messages[0].id.as_str(),
        session.id.as_str(),
        "routingmessageonly",
        "routingnativeonly",
    ] {
        let hits = search(&db, metadata, 10).unwrap();
        assert!(
            !hits.iter().any(|h| h.kind == "message"),
            "message routing metadata must not be tokenized: {hits:?}"
        );
    }
    for content in ["prose", "archable"] {
        let hits = search(&db, content, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].ref_id, messages[0].id);
        assert_eq!(hits[0].parent_id, session.id);
    }
}

#[test]
fn message_search_uses_external_prose_and_keeps_fts_consistent_after_retirement() {
    use noending::domain::SourceCursorUpdate;
    let db = open_db("external-prose");
    let prose = format!("uniqueposting {}", "正文只保留一份。".repeat(4000));
    let (session, stored) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "external-prose",
        &[support::parsed_message(
            "m1",
            SessionMessageRole::User,
            &prose,
        )],
    );
    let hits = search(&db, "uniqueposting", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].ref_id, stored[0].id);
    assert!(hits[0].snippet.contains("uniqueposting"));
    assert_eq!(search(&db, "只保留", 10).unwrap()[0].ref_id, stored[0].id);
    db.write()
        .execute(
            "INSERT INTO search_index(search_index,rank) VALUES('integrity-check',1)",
            [],
        )
        .unwrap();
    db.commit_ingest(
        &session.id,
        &[],
        &SourceCursorUpdate {
            file_identity: "replacement".into(),
            generation: 1,
            byte_offset: 0,
            last_seen_size: 0,
            mtime: None,
            start_byte_offset: 0,
            prefix_hash: String::new(),
        },
    )
    .unwrap();
    assert!(search(&db, "uniqueposting", 10).unwrap().is_empty());
    db.write()
        .execute(
            "INSERT INTO search_index(search_index,rank) VALUES('integrity-check',1)",
            [],
        )
        .unwrap();
    // Cascading removal also retires postings before their source prose goes.
    let (cascade, _) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "external-cascade",
        &[support::parsed_message(
            "cascade",
            SessionMessageRole::User,
            "cascadeposting",
        )],
    );
    db.write()
        .execute("DELETE FROM sessions WHERE id=?1", [&cascade.id])
        .unwrap();
    let remaining: i64 = db
        .read()
        .query_row(
            "SELECT COUNT(*) FROM search_content WHERE kind='message' AND parent_id=?1",
            [&cascade.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(remaining, 0);
    db.write()
        .execute(
            "INSERT INTO search_index(search_index,rank) VALUES('integrity-check',1)",
            [],
        )
        .unwrap();
}

#[test]
fn fts_tracks_message_title_and_directory_updates_across_rollback_rebuild_and_cascade() {
    use rusqlite::Connection;

    let db = open_db("fts-update");
    let (session, messages) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "fts-update",
        &[support::parsed_message(
            "m",
            SessionMessageRole::User,
            "oldprose",
        )],
    );
    let update = |conn: &Connection, prefix: &str| {
        conn.execute(
            "UPDATE message_facts SET content=?1 WHERE id=?2",
            [&format!("{prefix}prose"), &messages[0].id],
        )
        .unwrap();
        conn.execute(
            "UPDATE sessions SET title=?1,cwd=?2 WHERE id=?3",
            [
                &format!("{prefix}title"),
                &format!("/{prefix}directory"),
                &session.id,
            ],
        )
        .unwrap();
        noending::storage::index_session_conn(conn, &session.id).unwrap();
    };
    // MATCH bypasses the substring fallback, which would mask missing postings.
    let check = |conn: &Connection, active: Option<&str>| {
        for prefix in ["old", "new"] {
            for (column, word, id) in [
                ("body", "prose", &messages[0].id),
                ("title", "title", &session.id),
                ("body", "directory", &session.id),
            ] {
                let query = format!("{column}:{prefix}{word}");
                let mut stmt = conn
                    .prepare("SELECT ref_id FROM search_index WHERE search_index MATCH ?1")
                    .unwrap();
                let hits = stmt
                    .query_map([&query], |row| row.get::<_, String>(0))
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap();
                let expected = if active == Some(prefix) {
                    vec![id.clone()]
                } else {
                    vec![]
                };
                assert_eq!(hits, expected, "{query}");
            }
        }
        conn.execute(
            "INSERT INTO search_index(search_index,rank) VALUES('integrity-check',1)",
            [],
        )
        .unwrap();
        assert!(!conn
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap());
    };

    {
        let mut conn = db.write();
        update(&conn, "old");
        check(&conn, Some("old"));
        let tx = conn.transaction().unwrap();
        update(&tx, "new");
        check(&tx, Some("new"));
        tx.rollback().unwrap();
        check(&conn, Some("old"));
        let tx = conn.transaction().unwrap();
        update(&tx, "new");
        tx.commit().unwrap();
        check(&conn, Some("new"));
    }
    db.backfill_search_index().unwrap();
    let conn = db.write();
    check(&conn, Some("new"));
    assert_eq!(
        conn.execute("DELETE FROM sessions WHERE id=?1", [&session.id])
            .unwrap(),
        1
    );
    check(&conn, None);
}

#[test]
fn navigation_lookup_matches_objects_and_paths_but_excludes_content() {
    use noending::search::navigation::lookup;
    use noending::search::objects::ObjectKind;
    let db = open_db("navigation-scope");
    let project = support::project("nav-project".into(), "Needle Project");
    db.upsert_project(&project).unwrap();
    let mut task = support::workstream("nav-task".into(), "Needle Task");
    task.description = "contentonly".into();
    db.upsert_workstream(&task).unwrap();
    let (session, _) = support::seed_conversation(
        &db,
        AgentTool::Codex,
        "nav-session",
        &[support::parsed_message(
            "m",
            SessionMessageRole::User,
            "contentonly",
        )],
    );
    db.tx(|tx| {
        noending::storage::workspace::insert_workspace_path_conn(tx,"/work/100%_done",&project.id)?;
        tx.execute("UPDATE sessions SET title='Needle Session',cwd='/work/100%_done',archived_at='now' WHERE id=?1",[&session.id])?;
        tx.execute("UPDATE workstreams SET visibility='archived' WHERE id=?1",[&task.id])?;


        Ok(())
    }).unwrap();
    let document_kinds: Vec<String> = {
        let conn = db.read();
        let mut stmt = conn
            .prepare("SELECT DISTINCT kind FROM search_content ORDER BY kind")
            .unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<std::result::Result<_, _>>().unwrap()
    };
    assert_eq!(document_kinds, vec!["message", "session"]);
    assert_eq!(
        db.read()
            .query_row("SELECT count(*) FROM session_search", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(
        !search(&db, "contentonly", 20).unwrap().is_empty(),
        "content remains available to the separate search service"
    );
    assert!(
        lookup(&db, "contentonly").unwrap().items.is_empty(),
        "lookup must not match summaries, descriptions or message text"
    );
    let result = lookup(&db, "nEeDlE").unwrap();
    assert!(!result.has_more);
    let ids: std::collections::BTreeSet<_> =
        result.items.iter().map(|h| h.ref_id.as_str()).collect();
    assert_eq!(
        ids,
        std::collections::BTreeSet::from([
            project.id.as_str(),
            task.id.as_str(),
            session.id.as_str()
        ])
    );
    assert!(
        result
            .items
            .iter()
            .find(|h| h.kind == ObjectKind::Session)
            .unwrap()
            .archived
    );
    assert!(
        result
            .items
            .iter()
            .find(|h| h.kind == ObjectKind::Workstream)
            .unwrap()
            .archived
    );
    let paths = lookup(&db, "100%_").unwrap();
    assert_eq!(paths.items.len(), 2);
    assert!(paths.items.iter().all(|h| h.hint == "/work/100%_done"));
    assert!(
        lookup(&db, "100xx").unwrap().items.is_empty(),
        "percent and underscore must match literally"
    );
}

#[test]
fn navigation_lookup_includes_agents_without_detection_and_reports_truncation() {
    use noending::search::navigation::lookup;
    use noending::search::objects::ObjectKind;
    let db = open_db("navigation-agents");
    let initial = lookup(&db, "").unwrap();
    assert!(initial
        .items
        .iter()
        .all(|h| h.kind == ObjectKind::AgentTool));
    let qoder = lookup(&db, "qcoder").unwrap();
    assert_eq!(qoder.items.len(), 1);
    assert_eq!(qoder.items[0].agent, Some(AgentTool::Qoder));
    assert_eq!(qoder.items[0].kind, ObjectKind::AgentTool);
    for i in 0..30 {
        let task = support::workstream(format!("nav-{i:02}"), format!("Codex task {i}"));
        db.upsert_workstream(&task).unwrap();
    }
    let result = lookup(&db, "codex").unwrap();
    assert!(result.has_more);
    assert!(result.items.len() < 31);
    assert_eq!(
        result.items[0].kind,
        ObjectKind::AgentTool,
        "exact AgentTool names remain ahead of broad prefix matches"
    );
    assert_eq!(result.items[0].agent, Some(AgentTool::Codex));
    let narrow = lookup(&db, "Codex task 29").unwrap();
    assert!(!narrow.has_more);
    assert_eq!(narrow.items.len(), 1);
    assert_eq!(narrow.items[0].ref_id, "nav-29");
    assert!(
        lookup(&db, "")
            .unwrap()
            .items
            .iter()
            .all(|h| h.kind == ObjectKind::AgentTool),
        "default suggestions must not preload task records"
    );
}

#[test]
fn board_matches_are_complete_and_exclude_non_identity_fields() {
    use noending::search::{
        navigation::lookup,
        objects::{matching_ids, ObjectKind},
    };
    let db = open_db("board-match-range");
    let mut expected = Vec::new();
    for n in 0..35 {
        let id = format!("task-{n:02}");
        let mut task = support::workstream(id.clone(), format!("Shared title {n}"));
        if n == 34 {
            task.visibility = "archived".into();
        }
        db.upsert_workstream(&task).unwrap();
        expected.push(id);
    }
    assert_eq!(
        matching_ids(&db, ObjectKind::Workstream, " Shared title ", &expected).unwrap(),
        expected
    );
    // Scope is a query constraint: matching objects outside it never return.
    let scope = vec![
        "task-34".into(),
        "task-02".into(),
        "task-34".into(),
        "missing".into(),
    ];
    assert_eq!(
        matching_ids(&db, ObjectKind::Workstream, "Shared", &scope).unwrap(),
        vec!["task-02", "task-34"]
    );
    assert_eq!(
        matching_ids(&db, ObjectKind::Workstream, "", &scope).unwrap(),
        vec!["task-02", "task-34"]
    );
    assert!(matching_ids(&db, ObjectKind::Workstream, "Shared", &[])
        .unwrap()
        .is_empty());
    assert!(
        matching_ids(&db, ObjectKind::AgentTool, "claude", &["codex".into()])
            .unwrap()
            .is_empty()
    );
    let preview = lookup(&db, "Shared title").unwrap();
    assert_eq!(preview.items.len(), 20);
    assert!(preview.has_more);
    let mut content = support::workstream("other".into(), "Unrelated");
    content.description = "descriptiononly".into();
    db.upsert_workstream(&content).unwrap();
    for query in ["descriptiononly", "other"] {
        assert_eq!(
            matching_ids(&db, ObjectKind::Workstream, query, &[content.id.clone()]).unwrap(),
            vec![content.id.as_str()]
        );
    }
    assert_eq!(
        matching_ids(
            &db,
            ObjectKind::AgentTool,
            "claude",
            &["claude_code".into(), "codex".into()]
        )
        .unwrap(),
        vec!["claude_code"]
    );
    let (session, _) = support::seed_conversation(&db, AgentTool::Codex, "native-exact-id", &[]);
    db.write().execute(
        r#"UPDATE sessions SET source_path='/logs/rollout-fixture.jsonl', metadata='{"rollout_id":"source-exact-id"}' WHERE id=?1"#,
        [&session.id],
    ).unwrap();
    for query in [
        session.id.as_str(),
        "native-exact-id",
        "source-exact-id",
        "rollout-fixture.jsonl",
        &format!("NoEnding ID：{}", session.id),
    ] {
        assert_eq!(
            matching_ids(&db, ObjectKind::Session, query, &[session.id.clone()]).unwrap(),
            vec![session.id.as_str()]
        );
        assert_eq!(lookup(&db, query).unwrap().items[0].ref_id, session.id);
    }
    assert!(
        matching_ids(&db, ObjectKind::Session, "exact-id", &[session.id.clone()])
            .unwrap()
            .is_empty()
    );
    assert!(
        matching_ids(&db, ObjectKind::Session, "Codex", &[session.id.clone()])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn navigation_lookup_searches_skills_by_name_id_and_description_while_default_remains_clean() {
    use noending::search::{
        navigation::lookup,
        objects::{matching_ids, ObjectKind},
    };
    use noending::skills::{self, SkillSource};

    let db = open_db("navigation-skills");

    let mut registry = skills::load_skill_registry(&db).unwrap();
    registry.sources.push(SkillSource {
        id: "git-commit-helper".into(),
        name: "Git Commit".into(),
        description: "Assists with generating conventional commit messages".into(),
        path: "/mock/git-commit/SKILL.md".into(),
    });
    registry.sources.push(SkillSource {
        id: "deploy-pipeline".into(),
        name: "Deploy Cloud".into(),
        description: "CI/CD deployment utilities".into(),
        path: "/mock/deploy/SKILL.md".into(),
    });
    skills::save_skill_registry(&db, &registry).unwrap();

    // Default suggestions still never return skills.
    assert!(lookup(&db, "")
        .unwrap()
        .items
        .iter()
        .all(|h| h.kind != ObjectKind::Skill));

    // Match by name
    let by_name = lookup(&db, "Git Commit").unwrap();
    let hit = by_name
        .items
        .iter()
        .find(|h| h.kind == ObjectKind::Skill)
        .expect("found by name");
    assert_eq!(hit.ref_id, "git-commit-helper");
    assert_eq!(hit.title, "Git Commit");
    assert_eq!(
        hit.hint,
        "Assists with generating conventional commit messages"
    );
    assert_eq!(hit.agent, None);
    assert!(!hit.archived);

    // Match by id
    let by_id = lookup(&db, "deploy-pipeline").unwrap();
    let hit_id = by_id
        .items
        .iter()
        .find(|h| h.kind == ObjectKind::Skill)
        .expect("found by id");
    assert_eq!(hit_id.ref_id, "deploy-pipeline");
    assert_eq!(hit_id.title, "Deploy Cloud");

    // Match by description substring
    let by_desc = lookup(&db, "conventional commit").unwrap();
    let hit_desc = by_desc
        .items
        .iter()
        .find(|h| h.kind == ObjectKind::Skill)
        .expect("found by description");
    assert_eq!(hit_desc.ref_id, "git-commit-helper");

    // A partial name still finds the skill.
    let rank_test = lookup(&db, "Deploy").unwrap();
    let hit_rank = rank_test
        .items
        .iter()
        .find(|h| h.kind == ObjectKind::Skill)
        .expect("found by prefix");
    assert_eq!(hit_rank.ref_id, "deploy-pipeline");

    // Matching IDs helper
    let matches = matching_ids(
        &db,
        ObjectKind::Skill,
        "commit",
        &["git-commit-helper".into(), "deploy-pipeline".into()],
    )
    .unwrap();
    assert_eq!(matches, vec!["git-commit-helper"]);
}

#[test]
fn navigation_lookup_with_context_discovers_disk_skills() {
    use noending::search::navigation::lookup_with_context;
    use noending::search::objects::ObjectKind;
    use noending::skills::Roots;

    let db = open_db("navigation-disk-skills");
    let temp_root = std::env::temp_dir().join(format!(
        "noending-test-roots-{}",
        noending::storage::new_id()
    ));
    let home = temp_root.join("home");
    let skill_dir = home.join(".agents/skills/formatter");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: Code Formatter\ndescription: Formats codebase according to rules\n---\n",
    )
    .unwrap();

    let roots = Roots {
        codex: home.join(".codex"),
        claude: home.join(".claude"),
        pi: home.join(".pi/agent"),
        dsh: home.join(".dsh"),
        home: home.clone(),
    };

    let result = lookup_with_context(&db, "Formatter", Some(&roots), None).unwrap();
    let skill = result
        .items
        .iter()
        .find(|h| h.kind == ObjectKind::Skill)
        .expect("skill found on disk");
    assert_eq!(skill.title, "Code Formatter");
    assert_eq!(skill.hint, "Formats codebase according to rules");

    let _ = std::fs::remove_dir_all(&temp_root);
}

#[test]
fn navigation_finds_registered_agents_and_board_catalogs_by_id() {
    use noending::search::{
        navigation::lookup_with_context,
        objects::{matching_ids, ObjectKind},
    };
    use noending::skills::Roots;
    use noending::workspace::home::NoEndingHome;

    let db = open_db("board-catalogs");
    let home = NoEndingHome::new(db.dir.to_str().unwrap(), None).unwrap();
    db.upsert_workstream(&support::workstream(
        "unique-task".into(),
        "Singular Verification Task",
    ))
    .unwrap();

    let agent_id = uuid::Uuid::new_v4();
    let project_id = "registered-agent-project";
    db.upsert_project(&support::project(project_id.into(), "Release Agent"))
        .unwrap();
    db.upsert_project(&support::project("ordinary-project".into(), "Ordinary"))
        .unwrap();
    db.tx(|tx| {
        let archive = home.root.join("agents").join(agent_id.to_string());
        let path = noending::storage::workspace::insert_workspace_path_conn(
            tx,
            archive.to_str().unwrap(),
            project_id,
        )?;
        tx.execute(
            "INSERT INTO project_agents(agent_id,project_id,workspace_path_id) VALUES (?1,?2,?3)",
            rusqlite::params![agent_id.to_string(), project_id, path],
        )?;
        Ok(())
    })
    .unwrap();
    let roots = Roots {
        codex: home.root.join(".codex"),
        claude: home.root.join(".claude"),
        pi: home.root.join(".pi/agent"),
        dsh: home.root.join(".dsh"),
        home: home.root.clone(),
    };
    std::fs::create_dir_all(&roots.codex).unwrap();
    std::fs::write(
        roots.codex.join("config.toml"),
        "[plugins.'Toolkit@Local']\nenabled = true\n",
    )
    .unwrap();
    let lookup = |query| lookup_with_context(&db, query, Some(&roots), Some(&home)).unwrap();
    let task_matches = lookup("Singular Verification Task").items;
    assert!(task_matches.iter().any(|item| item.ref_id == "unique-task"));
    assert!(task_matches
        .iter()
        .all(|item| item.kind == ObjectKind::Workstream));
    let schedule = serde_json::json!({
        "name": "Scheduled release review",
        "description": "Check release notes",
        "frequency": {"kind": "interval", "minutes": 30},
    });
    db.write()
        .execute(
            "INSERT INTO schedule_templates(id,definition) VALUES (?1,?2)",
            rusqlite::params!["review-schedule", schedule.to_string()],
        )
        .unwrap();
    let schedule_id = lookup("Scheduled release review")
        .items
        .into_iter()
        .find(|hit| hit.kind == ObjectKind::ScheduleTemplate)
        .unwrap()
        .ref_id;
    let package_id = lookup("Toolkit")
        .items
        .into_iter()
        .find(|hit| hit.kind == ObjectKind::Package)
        .unwrap()
        .ref_id;
    let agent = agent_id.to_string();
    // A title identical to an ID is still a match, but the ID match comes first.
    db.upsert_workstream(&support::workstream(
        "task-titled-like-agent".into(),
        &agent,
    ))
    .unwrap();
    for (query, kind, id) in [
        (agent.as_str(), ObjectKind::Agent, project_id),
        (project_id, ObjectKind::Agent, project_id),
        ("ordinary-project", ObjectKind::Project, "ordinary-project"),
        (
            schedule_id.as_str(),
            ObjectKind::ScheduleTemplate,
            schedule_id.as_str(),
        ),
        (
            package_id.as_str(),
            ObjectKind::Package,
            package_id.as_str(),
        ),
    ] {
        let hits = lookup(query).items;
        assert_eq!(
            (hits[0].kind, hits[0].ref_id.as_str()),
            (kind, id),
            "{query}"
        );
    }
    assert_eq!(
        matching_ids(&db, ObjectKind::Project, &agent, &[project_id.into()]).unwrap(),
        [project_id]
    );
}

#[test]
fn task_board_search_matches_item_titles_and_delivery_only_within_the_candidate_set() {
    use noending::search::objects::{matching_ids, ObjectKind};
    let db = open_db("shared-conclusions");
    for id in ["visible", "excluded"] {
        db.upsert_workstream(&support::workstream(id.into(), "Build"))
            .unwrap();
        db.write()
            .execute(
                "UPDATE workstreams SET conclusion='已交付功能' WHERE id=?",
                [id],
            )
            .unwrap();
        db.write()
            .execute(
                "INSERT INTO task_items(id, task_id, title, created_at, updated_at)
            VALUES(?1,?1,'待补跨平台验收',?2,?2)",
                rusqlite::params![id, noending::storage::now()],
            )
            .unwrap();
    }
    db.write()
        .execute(
            "INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,
          target_session_id,project_id,native_id,tool,path_id,message_id,
          active,created_at,updated_at)
         VALUES('d','visible','visible',1,'local','s','x','p','n','codex','p','00000000-0000-4000-8000-000000000003',
          0,'t','t')",
            [],
        )
        .unwrap();
    db.write()
        .execute(
            "INSERT INTO mailbox_messages(id,reply_required,sender_session_id,body,created_at)
        VALUES('00000000-0000-4000-8000-000000000003',1,'s','私有指令','t')",
            [],
        )
        .unwrap();
    let search =
        |query| matching_ids(&db, ObjectKind::Workstream, query, &["visible".into()]).unwrap();
    assert_eq!(search("跨平台"), ["visible"]);
    assert_eq!(search("已交付"), ["visible"]);
    assert!(search("私有指令").is_empty());
}

#[test]
fn chat_search_pages_use_projection_positions_even_if_fresh_replies_arrive() {
    use noending::search::messages::history_page;
    let db = open_db("chat-pages");
    let mut messages = (1..=45)
        .map(|n| {
            support::parsed_message(
                format!("m{n}"),
                if n % 3 == 1 {
                    SessionMessageRole::User
                } else {
                    SessionMessageRole::Assistant
                },
                format!("跨页校验测试 search-hit {n}"),
            )
        })
        .collect::<Vec<_>>();
    let (s, _) = support::seed_conversation(&db, AgentTool::Codex, "pages", &messages);
    support::seed_conversation(&db, AgentTool::Codex, "unrelated", &messages[..1]);
    let search = |before| history_page(&db, "校验", Some(&s.id), before, false).unwrap();
    let first = search(None);
    assert!(first.has_more);
    assert_eq!(first.items.len(), 20);
    assert_eq!(first.items[0].ordinal, Some(45));
    let cursor = first.items.last().unwrap().ordinal;
    messages.push(support::parsed_message(
        "m46",
        SessionMessageRole::Assistant,
        "新回复 校验",
    ));
    db.commit_ingest(&s.id, &messages, &support::seed_source(1))
        .unwrap();
    let second = search(cursor);
    assert!(second.has_more);
    let third = search(second.items.last().unwrap().ordinal);
    assert!(!third.has_more);
    let positions = first
        .items
        .into_iter()
        .chain(second.items)
        .chain(third.items)
        .map(|m| m.ordinal.unwrap())
        .collect::<Vec<_>>();
    assert_eq!(positions, (1..=45).rev().collect::<Vec<_>>());
    assert_eq!(search(None).items[0].ordinal, Some(46));
    assert!(history_page(&db, "校验", None, Some(10), false).is_err());
    assert!(history_page(&db, "校验", Some(&s.id), Some(0), false).is_err());
}
