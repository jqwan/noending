//! Upgrade the previous development schema without rewriting any letter or round.
use super::*;

// Rebuild only the empty rehearsal schema. No supplied SQL runs against a Home.
pub(super) fn predecessor(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute_batch(r#"
ALTER TABLE mailbox_messages DROP COLUMN headers;
DROP TABLE task_items;
    CREATE TABLE IF NOT EXISTS task_items (
      id TEXT PRIMARY KEY,
      task_id TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
      title TEXT NOT NULL CHECK(length(trim(title)) > 0),
      description TEXT NOT NULL DEFAULT '',
      status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','active','completed','cancelled')),
      conclusion TEXT NOT NULL DEFAULT '',
      revision INTEGER NOT NULL DEFAULT 1 CHECK(revision > 0),
      created_at TEXT NOT NULL,
      updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS task_items_by_task ON task_items(task_id,created_at,id);
CREATE TRIGGER IF NOT EXISTS task_initial_completion BEFORE INSERT ON task_items
 WHEN new.status='completed' AND trim(new.conclusion)='' BEGIN
 SELECT RAISE(ABORT,'自办完成需要结论');
END;
CREATE TRIGGER IF NOT EXISTS task_completion_source BEFORE UPDATE OF status,conclusion,revision ON task_items
 WHEN new.status='completed' AND (trim(new.conclusion)='') != EXISTS(
   SELECT 1 FROM dispatches WHERE task_id=new.task_id AND item_id=new.id AND accepted_revision=new.revision
 ) BEGIN
 SELECT RAISE(ABORT,'事项完成需要唯一的自办结论或派工验收依据');
END;
"#)?;
    Ok(())
}

pub(super) fn apply(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "DROP TRIGGER task_initial_completion;
         DROP TRIGGER task_completion_source;
         ALTER TABLE task_items DROP COLUMN description;
         ALTER TABLE task_items DROP COLUMN conclusion;
         ALTER TABLE mailbox_messages ADD COLUMN headers TEXT CHECK(headers IS NULL OR json_type(headers)='object');",
    )?;
    Ok(())
}

#[test]
fn removes_only_redundant_item_fields_and_preserves_rounds_on_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("items.db");
    let c = Connection::open(&path).unwrap();
    c.pragma_update(None, "foreign_keys", true).unwrap();
    open_or_create(&c).unwrap();
    let tx = c.unchecked_transaction().unwrap();
    predecessor(&tx).unwrap();
    tx.execute_batch("
        UPDATE settings SET value='prior' WHERE key='database.definition';
        INSERT INTO workstreams(id,title,conclusion,created_at,updated_at) VALUES('t','title','delivery','1','2');
        INSERT INTO task_items(id,task_id,title,status,description,conclusion,revision,created_at,updated_at) VALUES
            ('i','t','item','active','instruction','',2,'1','2'),
            ('j','t','self','completed','requirements','done',3,'1','2');
        INSERT INTO mailbox_messages(id,reply_required,sender_session_id,body,created_at)
            VALUES('11111111-1111-1111-1111-111111111111',1,'s','instruction','1');
        INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,target_session_id,
            project_id,native_id,tool,path_id,message_id,created_at,updated_at)
            VALUES('d','t','i',1,'local','s','x','p','n','codex','path','11111111-1111-1111-1111-111111111111','1','2');
    ").unwrap();
    tx.commit().unwrap();
    let report = preview(&["retire-item-text".into()]).unwrap();
    assert_eq!(report["before_retirement"], catalog(&c).unwrap());
    let plan = serde_json::json!({"source":"prior","target":report["definition"],
        "catalog":report["before_retirement"],"alter":[],"retire":"item_text"});
    assert!(open_or_create(&c).is_err());
    assert!(open(&c, false, Some(&plan.to_string())).is_err());
    c.execute_batch("CREATE TABLE unexpected(id)").unwrap();
    let mut bad = plan.clone();
    bad["catalog"] = catalog(&c).unwrap().into();
    assert!(open(&c, true, Some(&bad.to_string()))
        .unwrap_err()
        .to_string()
        .contains("全新建库"));
    let count = |sql| c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM task_items WHERE conclusion='done'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM sqlite_schema WHERE name='task_completion_source'"),
        1
    );
    c.execute_batch("DROP TABLE unexpected").unwrap();
    open(&c, true, Some(&plan.to_string())).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM task_items WHERE id='j' AND revision=3 AND status='completed'"),
        1
    );
    assert_eq!(count("SELECT count(*) FROM dispatches d JOIN mailbox_messages m ON m.id=d.message_id WHERE m.body='instruction' AND d.item_id='i' AND m.headers IS NULL"),1);
    assert_eq!(
        count("SELECT count(*) FROM workstreams WHERE conclusion='delivery'"),
        1
    );
    assert_eq!(count("SELECT count(*) FROM pragma_table_info('task_items') WHERE name IN ('description','conclusion')"),0);
    drop(c);
    let reopened = Connection::open(&path).unwrap();
    open_or_create(&reopened).unwrap();
    open(&reopened, true, Some(&plan.to_string())).unwrap();
    assert_eq!(catalog(&reopened).unwrap(), report["catalog"]);
}
