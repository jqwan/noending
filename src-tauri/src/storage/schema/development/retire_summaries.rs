//! One development-only retirement. No user-provided table names or SQL.
use super::*;

// Used exclusively by the in-memory rehearsal and synthetic tests. Reuse the
// unchanged target objects so any unrelated schema difference fails the check.
pub(super) fn predecessor(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute_batch(r#"
DROP VIEW session_message_projection;
DROP TABLE message_order;
CREATE TABLE IF NOT EXISTS session_contexts (
      session_id TEXT PRIMARY KEY
        REFERENCES sessions(id) ON DELETE CASCADE,
      summary TEXT NOT NULL DEFAULT '{"items":[]}'
        CHECK(json_valid(summary) AND json_type(summary) = 'object' AND json_type(summary, '$.items') IS 'array'),
      revision INTEGER NOT NULL DEFAULT 0,
      ingest_generation INTEGER NOT NULL DEFAULT 0,
      processed_through_seq INTEGER NOT NULL DEFAULT 0,
      updated_at TEXT NOT NULL,
      refreshed_at TEXT
    );
CREATE TABLE IF NOT EXISTS summary_delegations (
  message_id TEXT PRIMARY KEY,
  event_key TEXT NOT NULL UNIQUE,
  recipient_session_id TEXT NOT NULL,
  target_id TEXT NOT NULL,
  mode TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS summary_delegations_by_target ON summary_delegations(target_id);
CREATE TABLE IF NOT EXISTS message_order (
      session_key INTEGER NOT NULL,
      ordinal INTEGER NOT NULL CHECK(ordinal>0),
      msg_key INTEGER NOT NULL REFERENCES message_facts(msg_key) ON DELETE CASCADE,
      part_end INTEGER NOT NULL CHECK(part_end>0),
      PRIMARY KEY(session_key, ordinal)
    ) WITHOUT ROWID;
    CREATE UNIQUE INDEX IF NOT EXISTS idx_projection_message ON message_order(msg_key);
    CREATE UNIQUE INDEX IF NOT EXISTS idx_projection_parts ON message_order(session_key,part_end);
    CREATE TRIGGER IF NOT EXISTS order_owns_message BEFORE INSERT ON message_order
      WHEN NOT EXISTS(SELECT 1 FROM message_facts WHERE msg_key=new.msg_key AND session_key=new.session_key)
      BEGIN SELECT RAISE(ABORT,'message belongs to a different session'); END;
    CREATE TRIGGER IF NOT EXISTS order_identity BEFORE UPDATE OF msg_key,session_key ON message_order
      BEGIN SELECT RAISE(ABORT,'replace order membership atomically'); END;
CREATE VIEW IF NOT EXISTS session_message_projection AS
      SELECT s.id AS session_id,o.ordinal,m.id AS session_message_id,o.part_end
        FROM message_order o JOIN sessions s USING(session_key) JOIN message_facts m USING(msg_key);
"#)?;
    Ok(())
}

pub(super) fn apply(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    // Preserve mail history. Only a matched, still-unread system delegation
    // becomes inert. The normal read trigger also releases its reminder.
    tx.execute_batch(
        "UPDATE mailbox_messages AS m SET read_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),revision=revision+1
         WHERE m.read_at IS NULL AND m.sender_session_id='system' AND m.peer_id IS NULL
           AND m.event_key GLOB 'summary:*' AND EXISTS (
             SELECT 1 FROM summary_delegations d WHERE d.message_id=m.id
               AND d.event_key=m.event_key AND d.recipient_session_id=m.recipient_session_id);
         UPDATE cli_requests SET subject=NULL,result=NULL WHERE operation='submit_extraction';
         DROP TABLE summary_delegations;
         DROP TABLE session_contexts;
         DROP INDEX idx_projection_parts;
         DROP VIEW session_message_projection;
         ALTER TABLE message_order DROP COLUMN part_end;
         CREATE VIEW session_message_projection AS
      SELECT s.id AS session_id,o.ordinal,m.id AS session_message_id
        FROM message_order o JOIN sessions s USING(session_key) JOIN message_facts m USING(msg_key);"
    )?;
    Ok(())
}

#[test]
fn retirement_is_atomic_and_keeps_history_search_tasks_and_other_mail() {
    for add_ideas in [false, true] {
        verify_retirement(add_ideas);
    }
}

#[cfg(test)]
fn verify_retirement(add_ideas: bool) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("retire.db");
    let conn = Connection::open(&file).unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    open_or_create(&conn).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    predecessor(&tx).unwrap();
    if add_ideas {
        tx.execute("DROP TABLE ideas", []).unwrap();
    } else {
        tx.execute(
            "INSERT INTO ideas(id,title,created_at,updated_at) VALUES('idea','keep','now','now')",
            [],
        )
        .unwrap();
    }
    tx.execute_batch(r#"
        UPDATE settings SET value='previous' WHERE key='database.definition';
        INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,source_byte_offset,fact_generation,latest_message_seq)
            VALUES ('s','codex','native','jsonl','/source',8123,3,2);
        INSERT INTO message_facts(id,session_key,sequence,source_identity_hash,role,content)
            SELECT 'one',session_key,1,zeroblob(32),'user','uniqueneedle' FROM sessions;
        INSERT INTO message_facts(id,session_key,sequence,source_identity_hash,role,content)
            SELECT 'two',session_key,2,randomblob(32),'assistant','reply' FROM sessions;
        INSERT INTO message_order SELECT session_key,3-sequence,msg_key,3-sequence FROM message_facts;
        INSERT INTO session_contexts(session_id,summary,updated_at) VALUES ('s','{"items":[{"title":"remove"}]}','now');
        INSERT INTO workstreams(id,title,created_at,updated_at) VALUES('task','keep','now','now');
        INSERT INTO mailbox_messages(id,sender_session_id,recipient_session_id,event_key,body,created_at) VALUES
          ('11111111-1111-1111-1111-111111111111','system','s','summary:old','obsolete','now'),
          ('22222222-2222-2222-2222-222222222222','system','s','schedule:live','keep','now'),
          ('33333333-3333-3333-3333-333333333333','s','s',NULL,'keep','now');
        INSERT INTO mailbox_reminder_progress(seq,disposition) SELECT seq,'passive' FROM mailbox_messages;
        INSERT INTO summary_delegations VALUES('11111111-1111-1111-1111-111111111111','summary:old','s','s','update');
        INSERT INTO cli_requests VALUES('s','retired','submit_extraction',zeroblob(32),'obsolete','{}'),
                                        ('s','keep','task:create',zeroblob(32),'task','{}');
    "#).unwrap();
    tx.commit().unwrap();
    let mut clauses = vec!["retire-session-summaries".into()];
    if add_ideas {
        clauses.push("add-table:ideas".into());
    }
    let report = preview(&clauses).unwrap();
    assert_eq!(report["before_retirement"], catalog(&conn).unwrap());
    let mut plan = serde_json::json!({
        "source":"previous","target":report["definition"],"catalog":report["before_retirement"],
        "alter":[],"retire":"session_summaries"
    });
    let run = |p: &serde_json::Value| open(&conn, true, Some(&p.to_string()));
    assert!(open_or_create(&conn).is_err());
    plan["add_table"] = "unrelated".into();
    assert!(run(&plan).is_err());
    plan["add_table"] = "ideas".into();
    if !add_ideas {
        assert!(run(&plan).is_err());
        plan.as_object_mut().unwrap().remove("add_table");
    }
    // Even if an unrelated object was present in the supplied source hash,
    // the final catalog must reject it and roll back every data/DDL change.
    conn.execute_batch("CREATE TABLE unexpected(id)").unwrap();
    assert!(run(&plan).is_err());
    let mut bad = plan.clone();
    bad["catalog"] = catalog(&conn).unwrap().into();
    assert!(run(&bad).unwrap_err().to_string().contains("全新建库"));
    let count = |sql| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM session_contexts"), 1);
    assert_eq!(
        count("SELECT count(*) FROM sqlite_schema WHERE name='ideas'"),
        i64::from(!add_ideas)
    );
    assert_eq!(
        count("SELECT count(*) FROM mailbox_messages WHERE read_at IS NULL"),
        3
    );
    assert_eq!(count("SELECT count(*) FROM mailbox_reminder_progress"), 3);
    conn.execute_batch("DROP TABLE unexpected").unwrap();
    run(&plan).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM ideas WHERE title='keep'"),
        i64::from(!add_ideas)
    );
    assert_eq!(catalog(&conn).unwrap(), report["catalog"]);
    assert_eq!(
        count("SELECT count(*) FROM mailbox_messages WHERE read_at IS NULL AND body='keep'"),
        2
    );
    assert_eq!(count("SELECT count(*) FROM mailbox_reminder_progress"), 2);
    assert_eq!(
        count("SELECT count(*) FROM cli_requests WHERE result IS NOT NULL AND request_id='keep'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM cli_requests WHERE result IS NULL AND request_id='retired'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM workstreams WHERE title='keep'"),
        1
    );
    assert_eq!(count("SELECT source_byte_offset FROM sessions WHERE root_native_session_id='native' AND fact_generation=3 AND latest_message_seq=2"),8123);
    assert_eq!(
        count("SELECT ordinal FROM session_message_projection WHERE session_message_id='one'"),
        2
    );
    assert_eq!(
        count("SELECT count(*) FROM search_index WHERE search_index MATCH 'uniqueneedle'"),
        1
    );
    drop(conn);
    let reopened = Connection::open(file).unwrap();
    open_or_create(&reopened).unwrap();
    open(&reopened, true, Some(&plan.to_string())).unwrap();
    assert_eq!(catalog(&reopened).unwrap(), report["catalog"]);
}
