//! Database identity, schema creation and validation.
//!
//! Empty files are initialized atomically. Existing files must carry the
//! NoEnding identity and a supported schema version, and satisfy the declared
//! structure before any runtime defaults or persistent connection settings run.

mod development;
pub(crate) use development::preview;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{other, Result};

/// Identity written into the SQLite header, so a NoEnding database can be told
/// apart from any other SQLite file. `0x4E453031` spells "NE01".
pub const DATABASE_APPLICATION_ID: i32 = 0x4E45_3031;

/// Published persistence formats increase independently of the app version.
pub const DATABASE_FORMAT_VERSION: i64 = 1;
/// Stable identity of this format lineage; a version alone does not identify it.
pub const DATABASE_BASELINE: &str = "7dc9a8c1-4a08-4430-985b-3f591202614d";
const BASELINE_SETTING: &str = "database.baseline";
const DEFINITION_SETTING: &str = "database.definition";

/// Initialize an empty database, or validate a matching persistence format.
/// Identity and definition checks run before defaults or persistent PRAGMAs.
pub fn open_or_create(conn: &Connection) -> Result<()> {
    open(conn, false, None)
}

const BUILD_PLAN: Option<&str> = option_env!("NOENDING_DEV_CONVERSION");

pub(super) fn open_trial(conn: &Connection) -> Result<()> {
    open(conn, true, BUILD_PLAN)
}

fn open(conn: &Connection, trial: bool, plan: Option<&str>) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let application_id: i32 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !trial && application_id == 0 && version == 0 && !has_user_objects(&tx)? {
        create(&tx)?;
        tx.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2),(?3,?4)",
            params![
                BASELINE_SETTING,
                DATABASE_BASELINE,
                DEFINITION_SETTING,
                definition_fingerprint()
            ],
        )?;
        tx.pragma_update(None, "application_id", DATABASE_APPLICATION_ID)?;
        tx.pragma_update(None, "user_version", DATABASE_FORMAT_VERSION)?;
    } else if application_id == DATABASE_APPLICATION_ID && version == DATABASE_FORMAT_VERSION {
        validate_baseline(&tx)?;
        let definition: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key=?1",
                [DEFINITION_SETTING],
                |r| r.get(0),
            )
            .optional()?;
        if definition.as_deref() != Some(definition_fingerprint()) {
            let mismatch = || {
                other(
                    "数据库开发结构不匹配。请使用包含对应转换方案的受保护升级，或恢复匹配的应用。",
                )
            };
            let source = definition.as_deref().ok_or_else(mismatch)?;
            let plan = plan.filter(|_| trial).ok_or_else(mismatch)?;
            development::convert(&tx, source, plan)?;
        }
        validate(&tx)?;
    } else {
        return Err(format_mismatch(application_id, version));
    }
    tx.commit()?;
    Ok(())
}

fn validate_baseline(conn: &Connection) -> Result<()> {
    let has_settings: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='settings')",
        [],
        |r| r.get(0),
    )?;
    let baseline: Option<String> = if has_settings {
        conn.query_row(
            "SELECT value FROM settings WHERE key=?1",
            [BASELINE_SETTING],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    };
    if baseline.as_deref() != Some(DATABASE_BASELINE) {
        return Err(other("数据库基线与此版本 NoEnding 不兼容。请保留数据库，使用匹配的程序版本或经过验证的数据转换工具。"));
    }
    Ok(())
}

/// The definition identifies the exact schema within this format generation.
/// Comments and whitespace outside SQL literals
/// do not change it; data and environment-dependent defaults are excluded.
fn definition_fingerprint() -> &'static str {
    static FINGERPRINT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FINGERPRINT.get_or_init(|| {
        // JSON field names/types matter; documentation and input defaults do not.
        use sha2::{Digest, Sha256};
        let mut summary =
            serde_json::to_value(rmcp::schemars::schema_for!(crate::domain::Summary)).unwrap();
        remove_schema_annotations(&mut summary);
        let definition =
            serde_json::json!({"sql": fingerprint(&schema_parts().join("\n")), "summary": summary});
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&definition).unwrap())
        )
    })
}

fn remove_schema_annotations(schema: &mut serde_json::Value) {
    match schema {
        serde_json::Value::Object(object) => {
            for annotation in ["$schema", "title", "description", "default", "examples"] {
                object.remove(annotation);
            }
            for (key, child) in object {
                if matches!(
                    key.as_str(),
                    "properties"
                        | "$defs"
                        | "definitions"
                        | "patternProperties"
                        | "dependentSchemas"
                ) {
                    // These maps use domain field/type names, including "title".
                    if let Some(entries) = child.as_object_mut() {
                        for value in entries.values_mut() {
                            remove_schema_annotations(value);
                        }
                    }
                } else {
                    remove_schema_annotations(child);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                remove_schema_annotations(child);
            }
        }
        _ => {}
    }
}

fn fingerprint(definition: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut tokens = Vec::new();
    let mut chars = definition.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '-' && chars.peek() == Some(&'-') {
            for next in chars.by_ref() {
                if next == '\n' {
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else if matches!(c, '\'' | '"' | '`' | '[') {
            let end = if c == '[' { ']' } else { c };
            let mut token = String::from(c);
            while let Some(next) = chars.next() {
                token.push(next);
                if next == end {
                    if chars.peek() == Some(&end) {
                        token.push(chars.next().unwrap());
                    } else {
                        break;
                    }
                }
            }
            tokens.push(token);
        } else if c.is_ascii_alphanumeric() || c == '_' {
            let mut token = String::from(c);
            while chars
                .peek()
                .is_some_and(|v| v.is_ascii_alphanumeric() || *v == '_')
            {
                token.push(chars.next().unwrap());
            }
            tokens.push(token.to_ascii_lowercase());
        } else if !c.is_whitespace() {
            tokens.push(c.to_string());
        }
    }
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&tokens).expect("SQL token serialization"))
    )
}

/// Fill in the defaults that depend on the *current* environment. Runs on every
/// start, so a newly supported agent tool, a relocated `CODEX_HOME`, or a second
/// official surface gaining its own store (Antigravity's `agy` CLI) needs no
/// format change to be picked up.
///
/// Reconciliation, not migration: it inserts missing rows only, creates no
/// schema, and never overwrites registered custom sources.
pub fn reconcile_runtime_defaults(conn: &Connection) -> Result<()> {
    for agent in crate::domain::AgentTool::all() {
        for root in crate::platform::paths::agent_ingest_roots(*agent) {
            conn.execute(
                "INSERT OR IGNORE INTO ingest_sources (id, agent_tool, path, origin)
                 VALUES (?1, ?2, ?3, 'default')",
                params![
                    crate::storage::new_id(),
                    agent.as_str(),
                    root.to_string_lossy().to_string()
                ],
            )?;
        }
    }
    Ok(())
}

/// Does the file hold any object of its own? `sqlite_%` covers the internal
/// tables SQLite maintains (`sqlite_sequence`, `sqlite_stat1`, …); object names
/// with that prefix cannot be created by users.
fn has_user_objects(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name NOT LIKE 'sqlite_%')",
        [],
        |r| r.get(0),
    )?)
}

/// A database with this build's identity must also have this build's structure.
/// Every object [`CURRENT_SCHEMA`] declares has to be there, of the right kind;
/// a missing one is reported, never recreated.
fn validate(conn: &Connection) -> Result<()> {
    for object in required_objects() {
        let present: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = ?1 AND type = ?2)",
            params![object.name, object.kind],
            |r| r.get(0),
        )?;
        if !present {
            return Err(structure_mismatch(format!(
                "缺少 {} {}",
                object.kind, object.name
            )));
        }
    }
    for (table, columns) in [
        (
            "remote_mail_epochs",
            &["namespace", "peer_id", "remote_epoch"][..],
        ),
        (
            "remote_mail_links",
            &[
                "namespace",
                "peer_id",
                "epoch",
                "remote_epoch",
                "next_seq",
                "through_seq",
                "read_acks",
            ][..],
        ),
        (
            "remote_mail_sent",
            &[
                "namespace",
                "peer_id",
                "message_id",
                "seq",
                "actor",
                "event_key",
                "payload",
            ][..],
        ),
        (
            "remote_mail_received",
            &[
                "namespace",
                "peer_id",
                "remote_epoch",
                "remote_id",
                "seq",
                "payload",
            ][..],
        ),
        (
            "cli_requests",
            &[
                "actor",
                "request_id",
                "operation",
                "digest",
                "subject",
                "result",
            ][..],
        ),
        (
            "session_recovery",
            &["session_id", "operation_id", "reason", "managed", "attempt"][..],
        ),
        (
            "mailbox_reminder_progress",
            &["seq", "disposition", "lease_id", "lease_until"][..],
        ),
        (
            "message_facts",
            &["msg_key", "session_key", "source_identity_hash"][..],
        ),
        (
            "message_order",
            &["session_key", "ordinal", "msg_key", "part_end"][..],
        ),
        ("session_search", &["session_key", "title", "body"][..]),
        (
            "workstreams",
            &[
                "lead_session_id",
                "change_seq",
                "reviewed_through",
                "version",
                "status",
                "description",
                "conclusion",
            ][..],
        ),
        (
            "task_items",
            &[
                "id",
                "task_id",
                "title",
                "description",
                "status",
                "conclusion",
                "revision",
                "created_at",
                "updated_at",
            ][..],
        ),
        (
            "dispatches",
            &[
                "task_id",
                "item_id",
                "message_id",
                "target_session_id",
                "delivery",
                "closure",
                "active",
                "approved",
                "review_reply_id",
                "accepted_revision",
            ][..],
        ),
        (
            "dispatch_control",
            &[
                "dispatch_id",
                "selection",
                "attempt",
                "accepted_at",
                "issue",
                "notified",
                "terminal_id",
                "model",
                "last_progress",
                "last_seq",
            ][..],
        ),
        ("task_events", &["task_id", "kind", "lead_session_id"][..]),
        (
            "mailbox_delivery_receipts",
            &["k", "sequence_key", "digest", "message_id"][..],
        ),
        (
            "sessions",
            &["session_key", "agent_tool", "root_native_session_id"][..],
        ),
        ("agent_tool_installations", &["agent_tool"][..]),
        ("ingest_sources", &["agent_tool"][..]),
        (
            "project_agents",
            &["agent_id", "project_id", "workspace_path_id"][..],
        ),
        (
            "mailbox_receive_receipts",
            &[
                "session_id",
                "request_id",
                "sequences",
                "more",
                "retry_after_ms",
                "digest",
            ][..],
        ),
        ("schedule_templates", &["definition"][..]),
        (
            "session_schedules",
            &[
                "session_id",
                "definition",
                "next_at",
                "last_at",
                "last_result",
                "finished",
            ][..],
        ),
        ("session_contexts", &["refreshed_at"][..]),
        (
            "mailbox_messages",
            &[
                "seq",
                "id",
                "recipient_session_id",
                "sender_session_id",
                "body",
                "created_at",
                "read_at",
                "revision",
                "reply_required",
                "feedback",
                "dispatch_late",
                "remote_reply_id",
                "reply_to",
                "peer_id",
                "remote_id",
                "remote_seq",
                "remote_epoch",
                "event_key",
            ][..],
        ),
    ] {
        for column in columns {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_xinfo(?1) WHERE name=?2)",
                params![table, column],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(structure_mismatch(format!("缺少 {table}.{column}")));
            }
        }
    }
    validate_search_index(conn)
}

/// `search_index` is the one object whose kind alone is not enough: SQLite
/// records a virtual table as `type = 'table'` too, so a plain table with the
/// same name and columns would pass the object check and only fail later, on
/// the first `MATCH`.
fn validate_search_index(conn: &Connection) -> Result<()> {
    let sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'search_index'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let normalized = sql
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if !normalized.contains("using fts5")
        || !normalized.contains("content='search_content'")
        || !normalized.contains("content_rowid='id'")
    {
        return Err(structure_mismatch("search_index 不是 FTS5 索引表".into()));
    }
    Ok(())
}

fn structure_mismatch(what: String) -> crate::error::AppError {
    other(format!(
        "数据库结构校验失败（{what}）。请保留数据库，使用经过验证的备份恢复或联系维护者。"
    ))
}

/// One object the current format is made of, and the `sqlite_master` type it
/// has to be — a virtual table is still a `table`, so a same-named view can
/// never satisfy the check.
struct RequiredObject {
    kind: &'static str,
    name: &'static str,
}

/// Objects the current format is made of, read off [`CURRENT_SCHEMA`] so a new
/// table or index cannot be forgotten here.
fn schema_parts() -> [&'static str; 6] {
    [
        CURRENT_SCHEMA,
        include_str!("../remote/peers/storage.sql"),
        include_str!("../cli/receipts.sql"),
        include_str!("../background/recovery.sql"),
        crate::workspace::task_flow::SCHEMA,
        crate::workspace::dispatch::SCHEMA,
    ]
}

fn required_objects() -> Vec<RequiredObject> {
    let mut out = Vec::new();
    for (marker, kind) in [
        ("CREATE TABLE IF NOT EXISTS ", "table"),
        ("CREATE VIRTUAL TABLE IF NOT EXISTS ", "table"),
        ("CREATE UNIQUE INDEX IF NOT EXISTS ", "index"),
        ("CREATE INDEX IF NOT EXISTS ", "index"),
        ("CREATE VIEW IF NOT EXISTS ", "view"),
        ("CREATE TRIGGER IF NOT EXISTS ", "trigger"),
    ] {
        for tail in schema_parts()
            .into_iter()
            .flat_map(|ddl| ddl.split(marker).skip(1))
        {
            if let Some(name) = tail.split(|c: char| c.is_whitespace() || c == '(').next() {
                out.push(RequiredObject { kind, name });
            }
        }
    }
    out
}

fn format_mismatch(application_id: i32, version: i64) -> crate::error::AppError {
    other(format!(
        "数据库格式与此版本 NoEnding 不兼容（application_id={application_id}，\
         database_format={version}；本版本要求 application_id={DATABASE_APPLICATION_ID}，\
         required_format={DATABASE_FORMAT_VERSION}）。请保留数据库并使用兼容的程序版本；不能通过修改版本号强行打开。"
    ))
}

/// The complete current structure: every table and index this build reads or
/// writes. Fresh creation and definition validation use this source of truth.
///
/// Domain records, current summaries, synchronization state and derived search
/// structures share the same transactional database.
const CURRENT_SCHEMA: &str = r#"
    CREATE TABLE IF NOT EXISTS projects (
      id TEXT PRIMARY KEY,
      name TEXT NOT NULL,
      git_id TEXT,
      name_customized INTEGER NOT NULL DEFAULT 0,
      visibility TEXT NOT NULL DEFAULT 'normal' CHECK (visibility IN ('normal', 'archived')),
      created_at TEXT NOT NULL,
      updated_at TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS workstreams (
      id TEXT PRIMARY KEY,
      title TEXT NOT NULL,
      description TEXT NOT NULL DEFAULT '',
      lead_session_id TEXT,
      change_seq INTEGER NOT NULL DEFAULT 0,
      reviewed_through INTEGER NOT NULL DEFAULT 0 CHECK(reviewed_through BETWEEN 0 AND change_seq),
      version INTEGER NOT NULL DEFAULT 1 CHECK(version>0),
      status TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft','active','paused','completed','cancelled')),
      priority TEXT NOT NULL DEFAULT 'normal' CHECK(priority IN ('low','normal','high','urgent')),
      due_at TEXT,
      conclusion TEXT NOT NULL DEFAULT '',
      visibility TEXT NOT NULL DEFAULT 'normal',
      created_at TEXT NOT NULL,
      updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS tasks_lead ON workstreams(lead_session_id,status);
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
    -- The Logical Session: user-visible conversation and lifecycle.
    -- Identity is (agent_tool, root_native_session_id): the root source's real
    -- Resume identity. A session IS its root source: exactly one source, one
    -- cursor, one frontier per session.
    CREATE TABLE IF NOT EXISTS sessions (
      session_key INTEGER PRIMARY KEY AUTOINCREMENT CHECK(session_key > 0),
      id TEXT NOT NULL UNIQUE,
      agent_tool TEXT NOT NULL,
      root_native_session_id TEXT NOT NULL,
      title TEXT,
      cwd TEXT,
      workspace_path_id TEXT,
      -- Fork provenance only: lifecycle and Conversation stay
      -- fully independent of the fork source.
      forked_from_session_id TEXT
        REFERENCES sessions(id) ON DELETE SET NULL,
      started_at TEXT,
      last_activity_at TEXT,
      last_conversation_at TEXT,
      -- NULL = unarchived, timestamp = archived. Blocks NoEnding resume and
      -- enables permanent local deletion; ingestion/search/Context stay live.
      archived_at TEXT,
      -- The ROOT source: format descriptor, path (reveal in UI) and the
      -- adapter's non-conversation structural facts (thread_source, …).
      source_kind TEXT NOT NULL,
      source_path TEXT NOT NULL,
      metadata TEXT NOT NULL DEFAULT '{}',
      -- Where reading stopped: file identity, source-shape generation, byte
      -- frontier and the append-proof / chain-tail hashes.
      source_file_identity TEXT NOT NULL DEFAULT '',
      source_generation INTEGER NOT NULL DEFAULT 0,
      source_byte_offset INTEGER NOT NULL DEFAULT 0,
      source_last_seen_size INTEGER NOT NULL DEFAULT 0,
      source_mtime REAL,
      source_prefix_hash TEXT NOT NULL DEFAULT '',
      source_tail_hash TEXT NOT NULL DEFAULT '',
      -- The conversation fact frontier: the generation of the CURRENT
      -- conversation and how many messages the store holds.
      fact_generation INTEGER NOT NULL DEFAULT 0,
      latest_message_seq INTEGER NOT NULL DEFAULT 0,
      UNIQUE(agent_tool, root_native_session_id)
    );
    CREATE TABLE IF NOT EXISTS mailbox_receive_receipts (
      session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
      request_id TEXT NOT NULL,
      sequences TEXT CHECK(sequences IS NULL OR (json_valid(sequences) AND json_type(sequences)='array')),
      more INTEGER NOT NULL CHECK(more IN (0,1)),
      retry_after_ms INTEGER CHECK(retry_after_ms IS NULL OR (retry_after_ms>0 AND more=1)),
      digest BLOB,
      CHECK((sequences IS NULL AND digest IS NULL) OR
            (sequences IS NOT NULL AND digest IS NOT NULL AND length(digest)=32)),
      PRIMARY KEY(session_id,request_id)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS schedule_templates (
      id TEXT PRIMARY KEY,
      definition TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS session_schedules (
      id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
      definition TEXT NOT NULL,
      next_at INTEGER,
      last_at INTEGER,
      last_result TEXT,
      finished INTEGER NOT NULL DEFAULT 0 CHECK(finished IN (0,1) AND (finished=0 OR next_at IS NULL))
    );
    CREATE INDEX IF NOT EXISTS idx_session_schedules_target ON session_schedules(session_id);
    CREATE INDEX IF NOT EXISTS idx_session_schedules_due ON session_schedules(next_at) WHERE next_at IS NOT NULL;
    -- The ONLY conversation store: user/assistant turns of the root source.
    -- Identity dedup is (session_id, source_identity_hash); sequence is
    -- NoEnding's own per-session storage order, independent of the current
    -- conversation ordinal. Complete snapshots remove rows no longer
    -- referenced by the projection below.
    -- Only local storage uses integer keys. All interfaces expose stable IDs.
    CREATE TABLE IF NOT EXISTS message_facts (
      msg_key INTEGER PRIMARY KEY AUTOINCREMENT CHECK(msg_key > 0),
      id TEXT NOT NULL UNIQUE,
      session_key INTEGER NOT NULL REFERENCES sessions(session_key) ON DELETE CASCADE,
      sequence INTEGER NOT NULL,
      source_identity_hash BLOB NOT NULL CHECK(typeof(source_identity_hash)='blob' AND length(source_identity_hash)=32),
      ts TEXT,
      role TEXT NOT NULL CHECK(role IN ('user','assistant')),
      content TEXT NOT NULL,
      turn_final INTEGER NOT NULL DEFAULT 0 CHECK(turn_final IN (0,1)),
      UNIQUE(session_key, sequence),
      UNIQUE(session_key, source_identity_hash)
    );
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
    CREATE TRIGGER IF NOT EXISTS fact_identity BEFORE UPDATE OF msg_key,session_key,id ON message_facts
      BEGIN SELECT RAISE(ABORT,'immutable message identity'); END;
    CREATE VIEW IF NOT EXISTS session_messages AS
      SELECT m.id,s.id AS session_id,m.sequence,lower(hex(m.source_identity_hash)) AS source_identity_hash,
             m.ts,m.role,m.content,m.turn_final
        FROM message_facts m JOIN sessions s USING(session_key);
    CREATE VIEW IF NOT EXISTS session_message_projection AS
      SELECT s.id AS session_id,o.ordinal,m.id AS session_message_id,o.part_end
        FROM message_order o JOIN sessions s USING(session_key) JOIN message_facts m USING(msg_key);
    -- The Logical Session's Context: system-derived, read-only, one current
    -- row per Session. No row means "never generated". Summary is a structured JSON object;
    -- revision is the CAS guard, and
    -- (ingest_generation, processed_through_seq) is the Session frontier in
    -- CURRENT-message-projection ordinals.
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
    CREATE TABLE IF NOT EXISTS agent_tool_installations (
      agent_tool TEXT PRIMARY KEY,
      executable_path TEXT,
      version TEXT
    );
    CREATE TABLE IF NOT EXISTS settings (
      key TEXT PRIMARY KEY,
      value TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS ingest_sources (
      id TEXT PRIMARY KEY,
      agent_tool TEXT NOT NULL,
      path TEXT NOT NULL,
      origin TEXT NOT NULL DEFAULT 'user',   -- default | user
      UNIQUE(agent_tool, path)
    );
CREATE TABLE IF NOT EXISTS sync_checks (
  scope TEXT NOT NULL CHECK(scope IN ('all','source','session')),
  target_id TEXT NOT NULL,
  started_at TEXT NOT NULL,
  finished_at TEXT NOT NULL,
  outcome TEXT NOT NULL CHECK(outcome IN ('success','partial','failed','missing','cancelled')),
  checked_at TEXT,
  PRIMARY KEY(scope,target_id),
  CHECK(scope != 'all' OR target_id = '')
);
CREATE TRIGGER IF NOT EXISTS sync_checks_session_delete AFTER DELETE ON sessions BEGIN
  DELETE FROM sync_checks WHERE scope='session' AND target_id=old.id;
END;
CREATE TRIGGER IF NOT EXISTS sync_checks_session_source AFTER UPDATE OF source_path,source_kind ON sessions
WHEN old.source_path!=new.source_path OR old.source_kind!=new.source_kind BEGIN
  DELETE FROM sync_checks WHERE scope='session' AND target_id=old.id;
END;
CREATE TRIGGER IF NOT EXISTS sync_checks_source_delete AFTER DELETE ON ingest_sources BEGIN
  DELETE FROM sync_checks WHERE scope='source' AND target_id=old.id;
  DELETE FROM sync_checks WHERE scope='all';
END;
CREATE TRIGGER IF NOT EXISTS sync_checks_source_update AFTER UPDATE OF agent_tool,path,origin ON ingest_sources BEGIN
  DELETE FROM sync_checks WHERE scope='source' AND target_id=old.id;
  DELETE FROM sync_checks WHERE scope='all';
END;
CREATE TRIGGER IF NOT EXISTS sync_checks_source_insert AFTER INSERT ON ingest_sources BEGIN
  DELETE FROM sync_checks WHERE scope='all';
END;
    CREATE INDEX IF NOT EXISTS idx_sessions_workspace_path ON sessions(workspace_path_id);
    CREATE INDEX IF NOT EXISTS idx_sessions_activity
      ON sessions(COALESCE(last_conversation_at, last_activity_at, started_at) DESC, id);
    CREATE INDEX IF NOT EXISTS idx_sessions_unarchived_activity
      ON sessions(COALESCE(last_conversation_at, last_activity_at, started_at) DESC, id)
      WHERE archived_at IS NULL;
    CREATE INDEX IF NOT EXISTS idx_sessions_fork_parent ON sessions(forked_from_session_id);

    CREATE TABLE IF NOT EXISTS git_identities (
      id TEXT PRIMARY KEY,
      common_dir TEXT NOT NULL UNIQUE,
      metadata TEXT NOT NULL DEFAULT '{}'
    );
    CREATE TABLE IF NOT EXISTS workspace_paths (
      id TEXT PRIMARY KEY,
      canonical_path TEXT NOT NULL UNIQUE,
      project_id TEXT NOT NULL REFERENCES projects(id),
      git_state TEXT NOT NULL DEFAULT 'none',
      git_kind TEXT,
      -- Named `exists_on_disk`, not `exists`: EXISTS is a SQLite keyword and
      -- `exists INTEGER NOT NULL` is a syntax error, so the spec's column name
      -- would need quoting in every statement. The domain
      -- field stays `exists`.
      exists_on_disk INTEGER NOT NULL DEFAULT 1
    );
    CREATE TABLE IF NOT EXISTS workstream_projects (
      workstream_id TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
      project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
      PRIMARY KEY(workstream_id, project_id)
    );
    CREATE INDEX IF NOT EXISTS idx_workstream_projects_project ON workstream_projects(project_id);
    CREATE UNIQUE INDEX IF NOT EXISTS idx_workspace_paths_id_project ON workspace_paths(id,project_id);
    CREATE TABLE IF NOT EXISTS project_agents (
      agent_id TEXT NOT NULL UNIQUE,
      project_id TEXT PRIMARY KEY NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
      workspace_path_id TEXT NOT NULL UNIQUE,
      FOREIGN KEY(workspace_path_id,project_id) REFERENCES workspace_paths(id,project_id) ON UPDATE CASCADE
    );
    CREATE VIEW IF NOT EXISTS project_session_membership AS
      SELECT s.id AS session_id, wp.project_id FROM sessions s
      JOIN workspace_paths wp ON wp.id=s.workspace_path_id;

    CREATE INDEX IF NOT EXISTS idx_workspace_paths_project ON workspace_paths(project_id);

    CREATE UNIQUE INDEX IF NOT EXISTS idx_projects_git_id
      ON projects(git_id)
      WHERE git_id IS NOT NULL;

    -- Positive FTS keys address immutable message facts. Negative keys are
    -- session documents. Only indexed text is required to retire postings,
    -- even during cascades where the parent row is already gone.
    CREATE TABLE IF NOT EXISTS session_search (
      session_key INTEGER PRIMARY KEY REFERENCES sessions(session_key) ON DELETE CASCADE,
      title TEXT NOT NULL,
      body TEXT NOT NULL
    );
    CREATE VIEW IF NOT EXISTS search_content AS
      SELECT m.msg_key AS id,'message' AS kind,m.id AS ref_id,s.id AS parent_id,
             '' AS title,m.content AS body
        FROM message_facts m JOIN sessions s USING(session_key)
      UNION ALL
      SELECT -d.session_key,'session',s.id,'',d.title,d.body
        FROM session_search d JOIN sessions s USING(session_key);
    CREATE VIRTUAL TABLE IF NOT EXISTS search_index USING fts5(
      kind UNINDEXED, ref_id UNINDEXED, parent_id UNINDEXED, title, body,
      content='search_content', content_rowid='id', tokenize = 'unicode61'
    );
    CREATE TRIGGER IF NOT EXISTS message_facts_fts_insert AFTER INSERT ON message_facts BEGIN
      INSERT INTO search_index(rowid,title,body)
        VALUES(new.msg_key,'',new.content);
    END;
    CREATE TRIGGER IF NOT EXISTS message_facts_fts_delete BEFORE DELETE ON message_facts BEGIN
      INSERT INTO search_index(search_index,rowid,title,body)
        VALUES('delete',old.msg_key,'',old.content);
    END;
    CREATE TRIGGER IF NOT EXISTS message_facts_fts_update AFTER UPDATE OF content ON message_facts BEGIN
      INSERT INTO search_index(search_index,rowid,title,body)
        VALUES('delete',old.msg_key,'',old.content);
      INSERT INTO search_index(rowid,title,body)
        VALUES(new.msg_key,'',new.content);
    END;
    CREATE TRIGGER IF NOT EXISTS session_search_fts_insert AFTER INSERT ON session_search BEGIN
      INSERT INTO search_index(rowid,title,body)
        VALUES(-new.session_key,new.title,new.body);
    END;
    CREATE TRIGGER IF NOT EXISTS session_search_fts_delete BEFORE DELETE ON session_search BEGIN
      INSERT INTO search_index(search_index,rowid,title,body)
        VALUES('delete',-old.session_key,old.title,old.body);
    END;
    CREATE TRIGGER IF NOT EXISTS session_search_fts_update AFTER UPDATE OF title,body ON session_search BEGIN
      INSERT INTO search_index(search_index,rowid,title,body)
        VALUES('delete',-old.session_key,old.title,old.body);
      INSERT INTO search_index(rowid,title,body)
        VALUES(-new.session_key,new.title,new.body);
    END;
CREATE TABLE IF NOT EXISTS mailbox_messages (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE CHECK(length(id)=36 AND substr(id,9,1)='-' AND substr(id,14,1)='-'
      AND substr(id,19,1)='-' AND substr(id,24,1)='-' AND length(replace(id,'-',''))=32
      AND replace(id,'-','') NOT GLOB '*[^0-9a-f]*'),
  reply_required INTEGER NOT NULL DEFAULT 0 CHECK(reply_required IN (0,1)),
  feedback TEXT CHECK(feedback IN ('review','blocked')),
  reply_to TEXT,
  -- Only verified work replies record arrival relative to round closure.
  dispatch_late INTEGER CHECK(dispatch_late IS NULL OR (reply_to IS NOT NULL AND dispatch_late IN (0,1))),
  peer_id TEXT,
  remote_id TEXT,
  remote_seq INTEGER,
  remote_epoch TEXT,
  event_key TEXT,
  recipient_session_id TEXT REFERENCES sessions(id) ON DELETE CASCADE,
  sender_session_id TEXT NOT NULL CHECK(length(trim(sender_session_id))>0),
  remote_reply_id TEXT,
  body TEXT NOT NULL CHECK(length(trim(body)) > 0),
  created_at TEXT NOT NULL,
  read_at TEXT,
  revision INTEGER NOT NULL DEFAULT 1 CHECK(revision > 0),
  CHECK(recipient_session_id IS NOT NULL OR (reply_to IS NULL AND reply_required=1)),
  CHECK(feedback IS NULL OR reply_to IS NOT NULL),
  CHECK(reply_to IS NULL OR (length(reply_to)=36 AND reply_to!=id)),
  CHECK(sender_session_id!='system' OR (reply_to IS NULL AND reply_required=0 AND peer_id IS NULL)),
  CHECK((peer_id IS NULL AND remote_epoch IS NULL AND remote_id IS NULL AND remote_seq IS NULL AND remote_reply_id IS NULL
          AND sender_session_id NOT LIKE 'peer:%')
        OR (peer_id IS NOT NULL AND remote_epoch IS NOT NULL AND length(remote_epoch)>0 AND remote_id IS NOT NULL AND length(peer_id)=36
          AND length(sender_session_id)=78 AND substr(sender_session_id,1,42)='peer:'||peer_id||':'))
);
CREATE UNIQUE INDEX IF NOT EXISTS mail_peer_id ON mailbox_messages(peer_id,remote_epoch,remote_id);
CREATE UNIQUE INDEX IF NOT EXISTS mail_peer_sequence ON mailbox_messages(peer_id,remote_epoch,remote_seq);
CREATE UNIQUE INDEX IF NOT EXISTS mail_event ON mailbox_messages(recipient_session_id,event_key);
CREATE INDEX IF NOT EXISTS mail_reply ON mailbox_messages(reply_to);
CREATE TABLE IF NOT EXISTS summary_delegations (
  message_id TEXT PRIMARY KEY,
  event_key TEXT NOT NULL UNIQUE,
  recipient_session_id TEXT NOT NULL,
  target_id TEXT NOT NULL,
  mode TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS summary_delegations_by_target ON summary_delegations(target_id);
CREATE INDEX IF NOT EXISTS mailbox_recipient ON mailbox_messages(recipient_session_id,seq);
CREATE INDEX IF NOT EXISTS mailbox_unread ON mailbox_messages(recipient_session_id,seq) WHERE read_at IS NULL;

"#;

/// Create the current format. Only ever called for a completely empty file, so
/// every `IF NOT EXISTS` here is a fresh creation.
fn create(conn: &Connection) -> Result<()> {
    for ddl in schema_parts() {
        conn.execute_batch(ddl)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_format_identity_ignores_documentation_but_preserves_domain_field_names_and_types() {
        let mut base = serde_json::json!({"type":"object","properties":{"title":{"type":"string"},"id":{"type":"string"}},"required":["title","id"]});
        let mut documented = base.clone();
        documented["title"] = serde_json::json!("Summary item");
        documented["properties"]["title"]["description"] = serde_json::json!("Editable heading");
        documented["properties"]["id"]["default"] = serde_json::json!("");
        remove_schema_annotations(&mut base);
        remove_schema_annotations(&mut documented);
        assert_eq!(documented, base);
        assert_eq!(base["properties"]["title"]["type"], "string");
        let mut changed = base.clone();
        changed["properties"]["id"]["type"] = serde_json::json!("integer");
        remove_schema_annotations(&mut changed);
        assert_ne!(changed, base);
    }

    #[test]
    fn definition_identity_ignores_formatting_but_preserves_columns_and_literal_content() {
        let base = "CREATE TABLE t (v TEXT DEFAULT 'a b');";
        assert_eq!(
            fingerprint(base),
            fingerprint(
                "-- a comment\ncreate table t(v text /* another comment */ default 'a b');"
            )
        );
        assert_ne!(
            fingerprint(base),
            fingerprint("CREATE TABLE t (v TEXT DEFAULT 'ab');")
        );
        assert_ne!(
            fingerprint(base),
            fingerprint("CREATE TABLE t (v TEXT DEFAULT 'a b', extra TEXT);")
        );
        assert_ne!(
            fingerprint("CREATE TABLE t (v TEXT NOT NULL);"),
            fingerprint("CREATE TABLE t (v TEXTNOTNULL);")
        );
        assert_ne!(
            fingerprint("CREATE TABLE t (v TEXT DEFAULT '--');"),
            fingerprint("CREATE TABLE t (v TEXT DEFAULT '');")
        );
    }

    /// The validation list is read off the DDL, so this pins the reader itself:
    /// every object of the current format must come out of it, with the kind it
    /// must have in `sqlite_master`.
    #[test]
    fn required_objects_covers_the_whole_ddl() {
        let found: Vec<(&str, &str)> = required_objects()
            .into_iter()
            .map(|o| (o.kind, o.name))
            .collect();
        let conn = Connection::open_in_memory().unwrap();
        create(&conn).unwrap();
        let actual = conn
            .prepare(
                "SELECT type, name FROM sqlite_master
             WHERE type IN ('table', 'index', 'view', 'trigger') AND sql IS NOT NULL
               AND name NOT LIKE 'sqlite_%'
               AND name NOT IN (SELECT name FROM pragma_table_list WHERE type = 'shadow')",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()
            .unwrap();
        let parsed = found
            .iter()
            .map(|(kind, name)| (kind.to_string(), name.to_string()))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            parsed, actual,
            "the DDL reader must agree with SQLite's created objects"
        );
        assert_eq!(
            found.len(),
            found
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            "required_objects() found an object twice"
        );
    }

    /// Default ingest sources cover every surface an agent tool's conversations
    /// live on. Antigravity has two (IDE store + `agy` CLI store); the rows
    /// use the `UNIQUE(agent_tool, path)` guard to keep re-runs
    /// idempotent, and a collision of the two would surface here as 1 ≠ 2.
    #[test]
    fn reconcile_seeds_both_antigravity_stores() {
        let conn = Connection::open_in_memory().unwrap();
        create(&conn).unwrap();
        reconcile_runtime_defaults(&conn).unwrap();

        let count = |c: &Connection| -> i64 {
            c.query_row(
                "SELECT COUNT(*) FROM ingest_sources WHERE agent_tool = 'antigravity'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(count(&conn), 2, "IDE and agy CLI stores must both seed");

        let origin: String = conn.query_row(
            "SELECT origin FROM ingest_sources WHERE agent_tool = 'antigravity' AND path LIKE '%antigravity-cli'", [], |r|r.get(0)
        ).unwrap();
        assert_eq!(origin, "default");

        reconcile_runtime_defaults(&conn).unwrap();
        assert_eq!(count(&conn), 2, "re-run must not duplicate");
    }
}
