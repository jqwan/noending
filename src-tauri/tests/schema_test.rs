//! Database creation, identity checks, structural integrity and durable reopening.

use noending::storage::{Db, DATABASE_APPLICATION_ID, DATABASE_FORMAT_VERSION};
use noending_lib as noending;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

struct TempDb {
    dir: PathBuf,
    path: PathBuf,
}

impl TempDb {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn db_path(tag: &str) -> TempDb {
    let dir = std::env::temp_dir().join(format!(
        "noending-schema-{tag}-{}",
        noending::storage::new_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    TempDb {
        path: dir.join("noending.db"),
        dir,
    }
}

fn user_version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap()
}

fn application_id(conn: &Connection) -> i32 {
    conn.query_row("PRAGMA application_id", [], |row| row.get(0))
        .unwrap()
}

fn object_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = ?1)",
        [name],
        |row| row.get(0),
    )
    .unwrap()
}

fn object_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| row.get(0))
        .unwrap()
}

fn journal_mode(conn: &Connection) -> String {
    conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap()
}

/// `Db` has no `Debug`, and a failure should print the message the user sees.
fn open_error(path: &Path) -> String {
    match Db::open(path) {
        Ok(_) => panic!("{} must be refused", path.display()),
        Err(e) => e.to_string(),
    }
}

#[test]
fn fresh_database_has_the_current_identity_and_valid_structure() {
    let path = db_path("current");
    let db = Db::open(path.path()).unwrap();
    assert_eq!(application_id(&db.read()), DATABASE_APPLICATION_ID);
    assert_eq!(
        db.write()
            .query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(user_version(&db.read()), DATABASE_FORMAT_VERSION);
    let integrity: String = db
        .read()
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let mailbox_tables = db
        .read()
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE '%mailbox%' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        mailbox_tables,
        [
            "mailbox_delivery_receipts",
            "mailbox_messages",
            "mailbox_receive_receipts",
            "mailbox_reminder_progress"
        ]
    );
    let columns = db
        .read()
        .prepare("SELECT name FROM pragma_table_info('task_items') ORDER BY cid")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        columns,
        [
            "id",
            "task_id",
            "title",
            "description",
            "status",
            "conclusion",
            "revision",
            "created_at",
            "updated_at",
        ]
    );
    let controls = db
        .read()
        .prepare("SELECT name FROM pragma_table_info('dispatch_control') ORDER BY cid")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        controls,
        [
            "dispatch_id",
            "selection",
            "attempt",
            "accepted_at",
            "issue",
            "notified",
            "terminal_id",
            "model",
            "last_progress",
            "last_seq"
        ]
    );
    for name in ["dispatch_replies", "dispatch_reconcile"] {
        assert!(!object_exists(&db.read(), name));
    }
    for (table, column) in [
        ("dispatches", "feedback"),
        ("mailbox_messages", "kind"),
        ("mailbox_messages", "origin"),
        ("mailbox_messages", "thread_id"),
        ("dispatches", "instruction"),
        ("mailbox_receive_receipts", "result"),
    ] {
        assert!(!db
            .read()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
                [table, column],
                |r| r.get::<_, bool>(0)
            )
            .unwrap());
    }
    let sources = db.list_ingest_sources().unwrap();
    assert!(!sources.is_empty());
    assert!(sources.iter().all(|source| source.origin == "default"));
}

/// The integrity rules the Logical Session tables promise are actually
/// enforced by the schema itself, not only by the storage code: the role
/// CHECK, the sequence/identity uniqueness, the root-identity uniqueness, and
/// the cascade that keeps a purge atomic.
#[test]
fn logical_session_schema_enforces_its_invariants() {
    let path = db_path("invariants");
    let db = Db::open(path.path()).unwrap();

    let insert_session = |db: &Db, id: &str, root: &str| {
        db.write()
            .execute(
                "INSERT INTO sessions (id, agent_tool, root_native_session_id, source_kind, source_path)
                 VALUES (?1, 'codex', ?2, 'test', '/tmp/source')",
                rusqlite::params![id, root],
            )
            .unwrap();
    };

    insert_session(&db, "s1", "root-1");

    // CHECK + UNIQUE on the conversation store.
    let insert_message = |db: &Db, id: &str, sequence: i64, role: &str, hash: &str| {
        db.write().execute(
            "INSERT INTO message_facts
               (id, session_key, sequence, source_identity_hash, role, content)
             SELECT ?1,session_key,?2,?3,?4,'content' FROM sessions WHERE id='s1'",
            rusqlite::params![
                id,
                sequence,
                {
                    use sha2::{Digest, Sha256};
                    Sha256::digest(hash.as_bytes()).to_vec()
                },
                role
            ],
        )
    };
    insert_message(&db, "msg-1", 1, "user", "hash-1").unwrap();
    let bad_role = insert_message(&db, "msg-role", 2, "system", "hash-role");
    assert!(
        bad_role.is_err(),
        "role CHECK must reject values outside user|assistant"
    );
    let dup_sequence = insert_message(&db, "msg-seq", 1, "assistant", "hash-seq");
    assert!(
        dup_sequence.is_err(),
        "UNIQUE(session_id, sequence) must refuse a reused sequence"
    );
    let dup_identity = insert_message(&db, "msg-hash", 3, "user", "hash-1");
    assert!(
        dup_identity.is_err(),
        "UNIQUE(session_id, source_identity_hash) must refuse a re-ingested message"
    );

    // UNIQUE(agent, root_native_session_id) — one Logical Session per root
    // Resume identity; re-discovery updates in place instead of duplicating.
    let dup_session = db.write().execute(
        "INSERT INTO sessions (id, agent_tool, root_native_session_id, source_kind, source_path)
         VALUES ('s-dup', 'codex', 'root-1', 'test', '/tmp/source')",
        [],
    );
    assert!(
        dup_session.is_err(),
        "a (agent, root_native_session_id) pair must be unique"
    );

    // Public IDs stay textual. Fact storage and both order indexes use compact keys.
    let shape: (String, i64, String) = db
        .read()
        .query_row(
            "SELECT typeof(session_key),length(source_identity_hash),typeof(source_identity_hash)
         FROM message_facts WHERE id='msg-1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(shape, ("integer".to_string(), 32, "blob".to_string()));
    insert_session(&db, "s2", "root-2");
    assert!(db.write().execute("INSERT INTO message_order SELECT (SELECT session_key FROM sessions WHERE id='s2'),1,msg_key,1 FROM message_facts WHERE id='msg-1'",[]).is_err());
    assert!(db
        .write()
        .execute(
            "UPDATE message_facts SET source_identity_hash=zeroblob(31) WHERE id='msg-1'",
            []
        )
        .is_err());

    // CASCADE — deleting the session takes everything with it in one step:
    // messages, the projection, and the Context frontier.
    db.write()
        .execute(
            "INSERT INTO session_contexts (session_id, updated_at) VALUES ('s1', 't')",
            [],
        )
        .unwrap();

    db.write()
        .execute(
            "INSERT INTO message_order SELECT session_key,1,msg_key,1 FROM message_facts WHERE id='msg-1'",
            [],
        )
        .unwrap();
    db.write()
        .execute("DELETE FROM sessions WHERE id = 's1'", [])
        .unwrap();

    for table in ["message_facts", "message_order"] {
        assert_eq!(
            db.read()
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    db.write()
        .execute(
            "INSERT INTO search_index(search_index,rank) VALUES('integrity-check',1)",
            [],
        )
        .unwrap();
    for (table, key_column, what) in [
        ("session_messages", "session_id", "messages"),
        ("session_message_projection", "session_id", "projection"),
        ("session_contexts", "session_id", "context frontier"),
    ] {
        let n: i64 = db
            .read()
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE {key_column} = 's1'"),
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "cascade delete must remove {what} ({table})");
    }
}

/// Reopening a current-format database reads the format marker and checks the
/// structure: the data survives and startup runs no DDL at all — the object set
/// is exactly the one creation left behind.
#[test]
fn current_format_database_reopens_without_reinitialization() {
    let path = db_path("reopen");
    let db = Db::open(path.path()).unwrap();
    db.write()
        .execute(
            "INSERT INTO settings (key, value) VALUES ('schema-test', 'persists')",
            [],
        )
        .unwrap();
    let objects = object_count(&db.read());
    drop(db);

    let reopened = Db::open(path.path()).unwrap();
    assert_eq!(application_id(&reopened.read()), DATABASE_APPLICATION_ID);
    assert_eq!(user_version(&reopened.read()), DATABASE_FORMAT_VERSION);
    assert_eq!(
        object_count(&reopened.read()),
        objects,
        "startup created or dropped an object on an existing database"
    );
    assert_eq!(
        reopened
            .read()
            .query_row(
                "SELECT value FROM settings WHERE key = 'schema-test'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "persists"
    );
}

/// The format gate runs before any persistent PRAGMA, so a database we refuse
/// keeps the journal mode it had: `journal_mode = WAL` rewrites the file header
/// and must never reach a file that is not ours.
#[test]
fn a_refused_database_is_never_switched_to_wal() {
    let foreign = db_path("foreign-journal");
    let conn = Connection::open(foreign.path()).unwrap();
    conn.execute("CREATE TABLE foo (a TEXT)", []).unwrap();
    let before = journal_mode(&conn);
    drop(conn);

    assert!(Db::open(foreign.path()).is_err());

    let conn = Connection::open(foreign.path()).unwrap();
    assert_ne!(before, "wal", "the fixture must not start in WAL");
    assert_eq!(
        journal_mode(&conn),
        before,
        "a refused file must keep its journal mode"
    );

    // The same holds for our own identity in a generation this build refuses.
    let newer = db_path("newer-version-journal");
    let db = Db::open(newer.path()).unwrap();
    let objects = object_count(&db.read());
    db.write()
        .pragma_update(None, "user_version", DATABASE_FORMAT_VERSION + 1)
        .unwrap();
    let wal = journal_mode(&db.read());
    drop(db);

    assert!(Db::open(newer.path()).is_err());
    let conn = Connection::open(newer.path()).unwrap();
    assert_eq!(journal_mode(&conn), wal);
    assert_eq!(
        object_count(&conn),
        objects,
        "a refused generation must not have objects added to it"
    );
}

/// "No repair" must never mean "no validation": a database carrying this
/// build's identity but missing part of its structure is refused rather than
/// quietly completed, and the missing object is not recreated.
#[test]
fn incomplete_current_format_database_is_refused_without_repair() {
    for (tag, damage, missing) in [
        (
            "missing-table",
            vec!["DROP TABLE session_contexts"],
            "session_contexts",
        ),
        (
            "missing-index",
            vec!["DROP INDEX idx_projection_message"],
            "idx_projection_message",
        ),
        (
            "missing-fts",
            vec!["DROP TABLE search_index"],
            "search_index",
        ),
        (
            "missing-projection-index",
            vec!["DROP INDEX idx_projection_parts"],
            "idx_projection_parts",
        ),
        (
            "missing-search-view",
            vec!["DROP VIEW search_content"],
            "search_content",
        ),
        (
            "missing-search-trigger",
            vec!["DROP TRIGGER session_search_fts_delete"],
            "session_search_fts_delete",
        ),
        // A same-named view is not the table the format declares: the check
        // matches on `sqlite_master.type` too.
        (
            "view-impersonator",
            vec![
                "DROP TABLE session_contexts",
                "CREATE VIEW session_contexts AS SELECT 1 AS id",
            ],
            "session_contexts",
        ),
    ] {
        let path = db_path(tag);
        let db = Db::open(path.path()).unwrap();
        for sql in damage {
            db.write().execute(sql, []).unwrap();
        }
        drop(db);

        let err = open_error(path.path());
        assert!(
            err.contains(missing),
            "refusal must name the missing object, got: {err}"
        );

        // Startup neither completed the schema nor rewrote what was there.
        let now_a_table: bool = Connection::open(path.path())
            .unwrap()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = ?1 AND type = 'table')",
                [missing],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            !now_a_table,
            "startup repaired {missing} instead of refusing the database"
        );
    }
}

/// The search index is the FTS5 virtual table the format declares: a plain
/// table with the same name and columns would satisfy a name+type check and
/// then fail on the first `MATCH`.
#[test]
fn a_plain_table_cannot_stand_in_for_the_fts_index() {
    let path = db_path("plain-index");
    let db = Db::open(path.path()).unwrap();
    db.write()
        .execute_batch(
            "DROP TABLE search_index;
             CREATE TABLE search_index (
               kind TEXT NOT NULL, ref_id TEXT NOT NULL, parent_id TEXT NOT NULL,
               title TEXT NOT NULL, body TEXT NOT NULL
             );",
        )
        .unwrap();
    drop(db);

    let err = open_error(path.path());
    assert!(
        err.to_lowercase().contains("fts5"),
        "refusal must name the FTS5 index, got: {err}"
    );
}

#[test]
fn foreign_sqlite_files_are_refused_without_writes_even_with_the_current_version() {
    for version in [0, DATABASE_FORMAT_VERSION] {
        let path = db_path("foreign");
        let conn = Connection::open(path.path()).unwrap();
        conn.execute_batch(
            "CREATE TABLE projects(id TEXT); INSERT INTO projects VALUES('foreign-data');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        drop(conn);

        let before = std::fs::read(path.path()).unwrap();
        let err = open_error(path.path());
        assert!(err.contains("application_id=0"), "{err}");
        assert!(
            err.contains(&format!("required_format={DATABASE_FORMAT_VERSION}")),
            "{err}"
        );
        assert_eq!(
            std::fs::read(path.path()).unwrap(),
            before,
            "version {version}"
        );
    }
}

/// Invalid and newer version markers cannot bypass the supported-schema gate.
#[test]
fn unsupported_version_markers_preserve_the_database() {
    for unsupported in [0, DATABASE_FORMAT_VERSION + 1] {
        let path = db_path("unsupported");
        let db = Db::open(path.path()).unwrap();
        assert_eq!(application_id(&db.read()), DATABASE_APPLICATION_ID);
        db.write()
            .pragma_update(None, "user_version", unsupported)
            .unwrap();
        db.set_setting("preserved", "keep").unwrap();
        drop(db);
        let bytes = std::fs::read(path.path()).unwrap();
        let err = open_error(path.path());
        assert_eq!(std::fs::read(path.path()).unwrap(), bytes);
        assert!(
            err.contains(&format!("database_format={unsupported}"))
                && err.contains(&format!("required_format={DATABASE_FORMAT_VERSION}")),
            "refusal must name the found and required formats, got: {err}"
        );
    }
}

/// The environment-dependent defaults are reconciled on EVERY start, not only
/// when the database is created: a relocated `CODEX_HOME` or a newly supported
/// AgentTool must not need a format change. Reconciliation only inserts what is
/// missing.
#[test]
fn runtime_defaults_are_reconciled_on_every_start() {
    let path = db_path("defaults");
    let db = Db::open(path.path()).unwrap();
    let seeded_sources: i64 = db
        .read()
        .query_row("SELECT COUNT(*) FROM ingest_sources", [], |row| row.get(0))
        .unwrap();
    // A source the user added: reconciliation must never touch it.
    db.write()
        .execute(
            "INSERT INTO ingest_sources (id, agent_tool, path, origin)
             VALUES ('user-src', 'codex', '/mine', 'user')",
            [],
        )
        .unwrap();
    db.write()
        .execute("DELETE FROM ingest_sources WHERE origin = 'default'", [])
        .unwrap();
    drop(db);

    let reopened = Db::open(path.path()).unwrap();
    assert_eq!(
        reopened
            .read()
            .query_row(
                "SELECT COUNT(*) FROM ingest_sources WHERE origin = 'default'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        seeded_sources,
        "default ingest sources must be reconciled on every start"
    );
    let (path, origin): (String, String) = reopened
        .read()
        .query_row(
            "SELECT path, origin FROM ingest_sources WHERE id = 'user-src'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((path.as_str(), origin.as_str()), ("/mine", "user"));
}

#[test]
fn matching_version_does_not_bypass_baseline_or_development_definition_checks() {
    for (marker, expected) in [
        ("database.baseline", "基线"),
        ("database.definition", "开发结构"),
    ] {
        let path = db_path("definition-mismatch");
        let db = Db::open(path.path()).unwrap();
        db.set_setting("preserved", "keep this data").unwrap();
        db.set_setting(marker, "another definition").unwrap();
        drop(db);
        let bytes = std::fs::read(path.path()).unwrap();
        assert!(open_error(path.path()).contains(expected));
        assert_eq!(std::fs::read(path.path()).unwrap(), bytes);
    }
}

#[test]
fn matching_definition_does_not_bypass_required_column_checks() {
    for (table, column) in [
        ("sessions", "agent_tool"),
        ("sessions", "root_native_session_id"),
        ("agent_tool_installations", "agent_tool"),
        ("ingest_sources", "agent_tool"),
        ("task_items", "conclusion"),
        ("dispatches", "approved"),
    ] {
        let path = db_path(table);
        let db = Db::open(path.path()).unwrap();
        db.write()
            .execute_batch(&format!(
                "ALTER TABLE {table} RENAME COLUMN {column} TO damaged"
            ))
            .unwrap();
        drop(db);
        let bytes = std::fs::read(path.path()).unwrap();
        assert!(open_error(path.path()).contains(&format!("{table}.{column}")));
        assert_eq!(std::fs::read(path.path()).unwrap(), bytes);
    }
}

#[test]
fn a_missing_baseline_cannot_be_silently_adopted_even_when_the_version_matches() {
    let path = db_path("missing-baseline");
    let db = Db::open(path.path()).unwrap();
    db.set_setting("preserved", "keep this data").unwrap();
    db.write()
        .execute("DELETE FROM settings WHERE key='database.baseline'", [])
        .unwrap();
    drop(db);
    let bytes = std::fs::read(path.path()).unwrap();
    assert!(open_error(path.path()).contains("基线"));
    assert_eq!(std::fs::read(path.path()).unwrap(), bytes);
}

#[test]
fn failed_initialization_rolls_back_schema_and_identity_and_can_be_retried() {
    let path = db_path("creation-rollback");
    let conn = Connection::open(path.path()).unwrap();
    conn.execute_batch("PRAGMA page_size=512; PRAGMA max_page_count=1;")
        .unwrap();
    assert!(noending::storage::schema::open_or_create(&conn).is_err());
    assert_eq!(application_id(&conn), 0);
    assert_eq!(user_version(&conn), 0);
    assert_eq!(object_count(&conn), 0);
    conn.execute_batch("PRAGMA max_page_count=10000;").unwrap();
    noending::storage::schema::open_or_create(&conn).unwrap();
    assert_eq!(application_id(&conn), DATABASE_APPLICATION_ID);
    assert_eq!(user_version(&conn), DATABASE_FORMAT_VERSION);
    assert!(object_exists(&conn, "mailbox_messages"));
}

#[test]
fn generated_letters_require_a_local_source_and_a_unique_event_per_recipient() {
    let path = db_path("generated-letters");
    let db = Db::open(path.path()).unwrap();
    let c = db.write();
    c.execute_batch(
        "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
         VALUES ('a','codex','a','test','a'),('b','codex','b','test','b')",
    )
    .unwrap();
    let insert = |recipient: &str, sender: Option<&str>, key: &str| {
        c.execute(
        "INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,event_key,body,created_at)
         VALUES(?,?,?,?, 'letter','stamp')",rusqlite::params![noending::storage::new_id(),recipient,sender,key])
    };
    assert!(insert("a", None, "missing").is_err());
    assert!(insert("a", Some("peer:fake:sender"), "fake").is_err());
    insert("a", Some("system"), "schedule:1").unwrap();
    assert!(insert("a", Some("system"), "schedule:1").is_err());
    insert("b", Some("system"), "schedule:1").unwrap();
    for assignment in [
        "feedback='review'",
        "reply_required=1",
        "reply_to='x'",
        "peer_id='peer'",
        "remote_id='id'",
        "remote_seq=1",
    ] {
        assert!(
            c.execute(&format!("UPDATE mailbox_messages SET {assignment}"), [])
                .is_err(),
            "{assignment}"
        );
    }
}
