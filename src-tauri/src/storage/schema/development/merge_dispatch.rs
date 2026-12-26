//! Fold the one-to-one dispatch state into the round without replacing the
//! dispatch table. Its review, mailbox and foreign key protections stay live.
use super::*;

// Only used to rehearse the exact previous development catalog in memory.
pub(super) fn predecessor(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute_batch(r#"
DROP TRIGGER dispatch_release_runtime;
DROP VIEW dispatch_state;
DROP TRIGGER dispatch_remove_unsent;
ALTER TABLE dispatches DROP COLUMN last_seq;
ALTER TABLE dispatches DROP COLUMN last_progress;
ALTER TABLE dispatches DROP COLUMN model;
ALTER TABLE dispatches DROP COLUMN terminal_id;
ALTER TABLE dispatches DROP COLUMN notified;
ALTER TABLE dispatches DROP COLUMN issue;
ALTER TABLE dispatches DROP COLUMN accepted_at;
ALTER TABLE dispatches DROP COLUMN attempt;
ALTER TABLE dispatches DROP COLUMN selection;
CREATE TABLE IF NOT EXISTS dispatch_control (
 dispatch_id TEXT PRIMARY KEY REFERENCES dispatches(id) ON DELETE CASCADE,
 selection TEXT CHECK(selection IS NULL OR json_type(selection)='object'),
 attempt INTEGER NOT NULL DEFAULT 1 CHECK(attempt IN (1,2)),
 accepted_at TEXT, issue TEXT NOT NULL DEFAULT '', notified TEXT NOT NULL DEFAULT '[]' CHECK(json_type(notified)='array'),
 terminal_id TEXT, model TEXT NOT NULL DEFAULT '',
 last_progress TEXT,last_seq INTEGER NOT NULL DEFAULT -1
);
CREATE TRIGGER IF NOT EXISTS dispatch_control_init AFTER INSERT ON dispatches BEGIN
 INSERT INTO dispatch_control(dispatch_id) VALUES(new.id);
END;
-- A withdrawal alone is not proof of a stop. Keep the selection (including
-- peer exclusion scope), attempt, acceptance and diagnostics for history.
CREATE TRIGGER IF NOT EXISTS dispatch_control_retire AFTER UPDATE OF active,verified_stop,review_reply_id ON dispatches
 WHEN new.active=0 AND new.stop_verified=1 AND (old.active=1 OR old.stop_verified=0) BEGIN
 UPDATE dispatch_control SET notified='[]',terminal_id=NULL,model='',last_progress=NULL,last_seq=-1
 WHERE dispatch_id=new.id;
END;
-- A cold launch can return its terminal ID after the verdict committed.
CREATE TRIGGER IF NOT EXISTS dispatch_late_terminal AFTER UPDATE OF terminal_id ON dispatch_control
 WHEN new.terminal_id IS NOT NULL AND EXISTS(
   SELECT 1 FROM dispatches WHERE id=new.dispatch_id AND active=0 AND stop_verified=1
 ) BEGIN
 UPDATE dispatch_control SET terminal_id=NULL WHERE dispatch_id=new.dispatch_id;
END;
CREATE VIEW IF NOT EXISTS dispatch_state AS
 SELECT d.*,
   coalesce(d.task_id, (SELECT 'peer:'||d.workspace_id||':'||json_extract(k.selection,'$.remote_task_id')
      FROM dispatch_control k WHERE k.dispatch_id=d.id), '') AS exclusion_scope,
   CASE
   -- A withdrawal and its reply receipt may arrive in the same sync, in
   -- either order. Neither receipt alone proves the worker has stopped.
   WHEN d.closure='withdrawn' THEN CASE WHEN m.remote_reply_id IS NULL THEN 'superseded' ELSE 'ended' END
   WHEN d.closure IS NOT NULL THEN d.closure
   WHEN m.remote_reply_id IS NOT NULL OR EXISTS(
      SELECT 1 FROM mailbox_messages r WHERE r.reply_to=d.message_id AND r.dispatch_late=0
   ) THEN 'replied' ELSE 'none' END AS feedback
 FROM dispatches d LEFT JOIN mailbox_messages m ON m.id=d.message_id;
CREATE TRIGGER IF NOT EXISTS dispatch_remove_unsent AFTER UPDATE OF delivery ON dispatches
 WHEN new.delivery IN ('failed','revoked') AND new.attempted_at IS NULL AND new.confirmed_at IS NULL
 AND NOT EXISTS(SELECT 1 FROM dispatch_control WHERE dispatch_id=new.id AND accepted_at IS NOT NULL)
 AND NOT EXISTS(SELECT 1 FROM mailbox_messages WHERE reply_to=new.message_id AND dispatch_late IS NOT NULL)
 BEGIN
 UPDATE mailbox_messages SET recipient_session_id=NULL WHERE id=new.message_id AND recipient_session_id=new.target_session_id
 AND read_at IS NULL AND reply_to IS NULL;
 END;
"#)?;
    Ok(())
}

pub(super) fn apply(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let rounds: usize = tx.query_row("SELECT count(*) FROM dispatches", [], |r| r.get(0))?;
    let controls: usize =
        tx.query_row("SELECT count(*) FROM dispatch_control", [], |r| r.get(0))?;
    if rounds != controls {
        return Err(other("派工轮次和运行记录数量不一致"));
    }
    tx.execute_batch(
        "
DROP TRIGGER dispatch_control_init;
DROP TRIGGER dispatch_control_retire;
DROP TRIGGER dispatch_late_terminal;
DROP VIEW dispatch_state;
DROP TRIGGER dispatch_remove_unsent;
ALTER TABLE dispatches ADD COLUMN selection TEXT
 CHECK(selection IS NULL OR json_type(selection)='object');
ALTER TABLE dispatches ADD COLUMN attempt INTEGER NOT NULL DEFAULT 1
 CHECK(attempt IN (1,2));
ALTER TABLE dispatches ADD COLUMN accepted_at TEXT;
ALTER TABLE dispatches ADD COLUMN issue TEXT NOT NULL DEFAULT '';
ALTER TABLE dispatches ADD COLUMN notified TEXT NOT NULL DEFAULT '[]'
 CHECK(json_type(notified)='array');
ALTER TABLE dispatches ADD COLUMN terminal_id TEXT;
ALTER TABLE dispatches ADD COLUMN model TEXT NOT NULL DEFAULT '';
ALTER TABLE dispatches ADD COLUMN last_progress TEXT;
ALTER TABLE dispatches ADD COLUMN last_seq INTEGER NOT NULL DEFAULT -1;
",
    )?;
    let copied = tx.execute(
        "UPDATE dispatches AS d SET
         (selection,attempt,accepted_at,issue,notified,terminal_id,model,last_progress,last_seq)=
         (c.selection,c.attempt,c.accepted_at,c.issue,c.notified,c.terminal_id,c.model,c.last_progress,c.last_seq)
         FROM dispatch_control c WHERE c.dispatch_id=d.id", [])?;
    if copied != rounds {
        return Err(other("存在无法匹配的派工轮次"));
    }
    tx.execute("DROP TABLE dispatch_control", [])?;
    // Recreate only missing objects, from the same definitions as a fresh Home.
    tx.execute_batch(crate::workspace::dispatch::SCHEMA)?;
    Ok(())
}

#[test]
fn merge_dispatch_preserves_history_live_state_and_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dispatch.db");
    let db = Connection::open(&path).unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    open_or_create(&db).unwrap();
    let tx = db.unchecked_transaction().unwrap();
    predecessor(&tx).unwrap();
    tx.execute_batch(r#"
        UPDATE settings SET value='previous' WHERE key='database.definition';
        INSERT INTO workstreams(id,title,created_at,updated_at) VALUES('t','title','1','2');
        INSERT INTO task_items(id,task_id,title,status,created_at,updated_at) VALUES('i','t','item','active','1','2');
        INSERT INTO mailbox_messages(id,reply_required,sender_session_id,body,created_at)
            VALUES('11111111-1111-1111-1111-111111111111',1,'s','instruction','1');
        INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,target_session_id,
            project_id,native_id,tool,path_id,message_id,created_at,updated_at) VALUES
            ('d','t','i',1,'local','s','x','p','n','codex','path','11111111-1111-1111-1111-111111111111','1','2'),
            ('r',NULL,NULL,2,'link','peer:link:user','y','p','m','codex','path','remote','1','2');
        UPDATE dispatch_control SET selection='{"remote_task_id":"t"}' WHERE dispatch_id='r';
        UPDATE dispatch_control SET selection='{}', attempt=2, accepted_at='3', issue='slow', notified='["e"]',
          terminal_id='term', model='test', last_progress='4', last_seq=8 WHERE dispatch_id='d';
    "#).unwrap();
    tx.commit().unwrap();
    let report = preview(&["merge-dispatch".into()]).unwrap();
    assert_eq!(catalog(&db).unwrap(), report["before_merge"]);
    let plan = serde_json::json!({"source":"previous","target":report["definition"],
        "catalog":report["before_merge"],"alter":[],"merge_dispatch":true})
    .to_string();
    // Same cardinality but mismatched identities must undo the ALTERs as well.
    db.execute(
        "UPDATE dispatch_control SET dispatch_id=NULL WHERE dispatch_id='r'",
        [],
    )
    .unwrap();
    assert!(open(&db, true, Some(&plan))
        .unwrap_err()
        .to_string()
        .contains("无法匹配"));
    assert_eq!(catalog(&db).unwrap(), report["before_merge"]);
    db.execute(
        "UPDATE dispatch_control SET dispatch_id='r' WHERE dispatch_id IS NULL",
        [],
    )
    .unwrap();
    assert!(open(&db, false, Some(&plan)).is_err());
    open(&db, true, Some(&plan)).unwrap();
    drop(db);
    let db = Connection::open(&path).unwrap();
    open_or_create(&db).unwrap();
    open(&db, true, Some(&plan)).unwrap();
    assert_eq!(catalog(&db).unwrap(), report["catalog"]);
    let exists = |sql| db.prepare(sql).unwrap().exists([]).unwrap();
    assert!(exists(
        r#"SELECT 1 FROM dispatches d JOIN mailbox_messages m ON d.message_id=m.id
      WHERE d.id='d' AND m.body='instruction' AND selection='{}' AND attempt=2 AND accepted_at='3'
      AND issue='slow' AND notified='["e"]' AND terminal_id='term' AND model='test' AND last_progress='4' AND last_seq=8"#
    ));
    assert!(exists(
        "SELECT 1 FROM dispatch_state WHERE id='r' AND exclusion_scope='peer:link:t'"
    ));
    db.execute("UPDATE dispatches SET active=0 WHERE id='d'", [])
        .unwrap();
    assert!(exists(
        "SELECT 1 FROM dispatches WHERE id='d' AND terminal_id='term'"
    ));
    db.execute("UPDATE dispatches SET verified_stop='ok' WHERE id='d'", [])
        .unwrap();
    db.execute("UPDATE dispatches SET terminal_id='late' WHERE id='d'", [])
        .unwrap();
    assert!(exists("SELECT 1 FROM dispatches WHERE id='d' AND terminal_id IS NULL AND notified='[]' AND model=''
       AND last_progress IS NULL AND last_seq=-1 AND attempt=2 AND issue='slow' AND accepted_at='3'"));
}
