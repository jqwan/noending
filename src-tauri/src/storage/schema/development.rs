//! A development build can carry one reviewed delta. Never load instructions
//! from a live Home, a caller, or a file beside the installed executable.
use super::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    source: String,
    target: String,
    catalog: String,
    alter: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    add_table: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    merge_dispatch: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    drop_dispatch_unmanaged: bool,
}

mod merge_dispatch;

fn catalog(conn: &Connection) -> Result<String> {
    let mut hash = Sha256::new();
    let mut stmt = conn.prepare(
        "SELECT type,name,tbl_name,sql FROM sqlite_schema
         WHERE name NOT GLOB 'sqlite_*' ORDER BY name,type",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        for index in 0..4 {
            hash.update(row.get::<_, String>(index)?.replace("\r\n", "\n"));
            hash.update([0]);
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

// The same SQLite library and statement restrictions apply to rehearsal and launch.
fn alter(tx: &rusqlite::Transaction<'_>, clauses: &[String]) -> Result<()> {
    for clause in clauses {
        if clause.contains([';', '\0']) {
            return Err(other("开发转换只接受独立的 ALTER TABLE 子句"));
        }
        tx.execute(&format!("ALTER TABLE {clause}"), [])?;
    }
    Ok(())
}

// Resolve a single ordinary table in a fresh, compiled schema. Never take
// CREATE statements from a plan, a caller, or the database being upgraded.
fn table_ddl(target: &Connection, name: &str) -> Result<String> {
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || !required_objects()
            .iter()
            .any(|o| o.kind == "table" && o.name == name)
    {
        return Err(other("只能新增目标构建中定义的普通表"));
    }
    target
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1
         AND sql GLOB 'CREATE TABLE *'
         AND NOT EXISTS (SELECT 1 FROM sqlite_schema WHERE tbl_name=?1
                         AND type IN ('trigger','index') AND sql IS NOT NULL)",
            [name],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| other("新增表必须是无独立索引或触发器的普通表"))
}

// Reconstruct the one permitted predecessor on a fresh in-memory target.
// DROP would also erase an unexpected index or trigger on the old table,
// so comparing only the resulting catalog would not be sufficient.
fn with_dispatch_unmanaged(target: &Connection) -> Result<String> {
    target.execute(
        "CREATE TABLE dispatch_unmanaged (session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE)",
        [],
    )?;
    let previous = catalog(target)?;
    drop_dispatch_unmanaged(target)?;
    Ok(previous)
}

fn drop_dispatch_unmanaged(conn: &Connection) -> Result<()> {
    if conn
        .prepare("PRAGMA main.foreign_key_check(dispatch_unmanaged)")?
        .exists([])?
    {
        return Err(other("旧退出托管记录引用的会话不存在"));
    }
    conn.execute("DROP TABLE main.dispatch_unmanaged", [])?;
    Ok(())
}

/// Only the schema compiled into this executable is visible. Never resolve a
/// Home or accept a database path, even when called from an embedded terminal.
pub(crate) fn preview(clauses: &[String]) -> Result<serde_json::Value> {
    let conn = Connection::open_in_memory()?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    open_or_create(&conn)?;
    let before = catalog(&conn)?;
    let tx = conn.unchecked_transaction()?;
    // Older binaries can only rehearse ALTER. Reconstruct other predecessors
    // in memory and apply the same conversion used during trial.
    let previous = match clauses {
        [clause] if clause == "drop-dispatch-unmanaged" => {
            Some(("with_dispatch_unmanaged", with_dispatch_unmanaged(&tx)?))
        }
        [clause] if clause == "merge-dispatch" => {
            merge_dispatch::predecessor(&tx)?;
            let source = catalog(&tx)?;
            merge_dispatch::apply(&tx)?;
            Some(("before_merge", source))
        }
        [clause] if clause.starts_with("add-table:") => {
            let name = &clause["add-table:".len()..];
            let ddl = table_ddl(&tx, name)?;
            tx.execute(&format!(r#"DROP TABLE "{name}""#), [])?;
            let source = catalog(&tx)?;
            tx.execute(&ddl, [])?;
            Some(("without_table", source))
        }
        _ => {
            alter(&tx, clauses)?;
            None
        }
    };
    let after = catalog(&tx)?;
    if previous.is_some() && after != before {
        return Err(other("转换演练与目标构建不一致"));
    }
    tx.rollback()?;
    let embedded: Option<Plan> = BUILD_PLAN.map(serde_json::from_str).transpose()?;
    let mut report = serde_json::json!({
        "application_id": DATABASE_APPLICATION_ID,
        "format": DATABASE_FORMAT_VERSION,
        "baseline": DATABASE_BASELINE,
        "definition": definition_fingerprint(),
        "catalog": before,
        "result": after,
        "embedded": embedded,
    });
    if let Some((key, source)) = previous {
        report[key] = source.into();
    }
    Ok(report)
}

// The original title is already in sessions.title. Retire only the local
// override and its derived index entries, never write it to a native source.
fn retire_session_aliases(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    if !tx
        .prepare("SELECT 1 FROM pragma_table_xinfo('sessions') WHERE name='custom_title'")?
        .exists([])?
    {
        return Ok(());
    }
    // The session_search update trigger replaces the matching FTS postings.
    tx.execute(
        "UPDATE session_search AS d SET title=COALESCE(s.title,s.agent_tool)
         FROM sessions AS s WHERE d.session_key=s.session_key AND s.custom_title IS NOT NULL
         AND d.title IS NOT COALESCE(s.title,s.agent_tool)",
        [],
    )?;
    tx.execute(
        "DELETE FROM settings WHERE key GLOB 'session.new-title.*'",
        [],
    )?;
    Ok(())
}

pub(super) fn convert(tx: &rusqlite::Transaction<'_>, source: &str, plan: &str) -> Result<()> {
    let plan: Plan = serde_json::from_str(plan)?;
    if plan.source != source
        || plan.target != definition_fingerprint()
        || plan.catalog != catalog(tx)?
    {
        return Err(other("开发转换方案与源库、实际结构或目标构建不匹配"));
    }

    let expected = Connection::open_in_memory()?;
    create(&expected)?;
    match (
        plan.drop_dispatch_unmanaged,
        plan.merge_dispatch,
        &plan.add_table,
        plan.alter.as_slice(),
    ) {
        (true, false, None, []) => {
            if with_dispatch_unmanaged(&expected)? != plan.catalog {
                return Err(other("源结构与移除退出托管表的方案不匹配"));
            }
            drop_dispatch_unmanaged(tx)?;
        }
        (false, true, None, []) => merge_dispatch::apply(tx)?,
        (false, false, Some(name), []) => {
            tx.execute(&table_ddl(&expected, name)?, [])?;
        }
        (false, false, None, [_, ..]) => {
            retire_session_aliases(tx)?;
            alter(tx, &plan.alter)?;
        }
        _ => return Err(other("每次仅可执行一种已演练的非空开发转换")),
    }
    if catalog(tx)? != catalog(&expected)? {
        return Err(other("开发转换后的结构与全新建库不一致"));
    }
    if tx.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? != "ok"
        || tx.prepare("PRAGMA foreign_key_check")?.exists([])?
    {
        return Err(other("开发转换后数据库完整性检查失败"));
    }
    tx.execute(
        "INSERT INTO search_index(search_index,rank) VALUES('integrity-check',1)",
        [],
    )?;
    if tx.execute(
        "UPDATE settings SET value=?1 WHERE key=?2 AND value=?3",
        params![plan.target, DEFINITION_SETTING, source],
    )? != 1
    {
        return Err(other("开发转换期间数据库标识发生变化"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trial_adds_only_the_compiled_table_and_preserves_existing_data_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        open_or_create(&conn).unwrap();
        conn.execute_batch(
            "DROP TABLE task_worktrees;
             INSERT INTO schedule_templates(id,definition) VALUES('keep','original');
             UPDATE settings SET value='draft' WHERE key='database.definition';",
        )
        .unwrap();
        let source = catalog(&conn).unwrap();
        let report = preview(&["add-table:task_worktrees".into()]).unwrap();
        assert_eq!(report["without_table"], source);
        assert_eq!(report["result"], report["catalog"]);
        let plan = serde_json::json!({
            "source":"draft", "target":report["definition"], "catalog":source,
            "alter":[], "add_table":"task_worktrees"
        });
        let run = |p: &serde_json::Value| open(&conn, true, Some(&p.to_string()));
        assert!(open_or_create(&conn).is_err());
        assert!(open(&conn, false, Some(&plan.to_string())).is_err());
        assert!(open(&conn, true, None).is_err());
        for (key, value) in [
            ("source", serde_json::json!("unknown")),
            ("target", serde_json::json!("unknown")),
            ("catalog", serde_json::json!("unknown")),
            (
                "add_table",
                serde_json::json!("task_worktrees; DROP TABLE settings"),
            ),
            ("add_table", serde_json::json!("settings")),
            ("alter", serde_json::json!(["settings ADD COLUMN extra"])),
            ("sql", serde_json::json!("CREATE TABLE other(id)")),
        ] {
            let mut bad = plan.clone();
            bad[key] = value;
            assert!(run(&bad).is_err(), "{key}");
        }
        // Even a plan naming the observed source cannot authorize a second
        // difference. Failure after CREATE must roll the table back too.
        conn.execute_batch("CREATE TABLE unexpected(id)").unwrap();
        assert!(run(&plan).is_err());
        let mut other = plan.clone();
        other["catalog"] = catalog(&conn).unwrap().into();
        assert!(run(&other).unwrap_err().to_string().contains("全新建库"));
        conn.execute_batch("DROP TABLE unexpected").unwrap();
        assert_eq!(catalog(&conn).unwrap(), source);
        run(&plan).unwrap();
        drop(conn);
        let reopened = Connection::open(&path).unwrap();
        open_or_create(&reopened).unwrap();
        open(&reopened, true, Some(&plan.to_string())).unwrap();
        assert_eq!(catalog(&reopened).unwrap(), report["catalog"]);
        assert_eq!(
            reopened
                .query_row(
                    "SELECT definition FROM schedule_templates WHERE id='keep'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            "original"
        );
        assert_eq!(
            reopened
                .query_row("SELECT count(*) FROM task_worktrees", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            reopened
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            DATABASE_FORMAT_VERSION
        );
    }

    #[test]
    fn drop_dispatch_unmanaged_requires_exact_predecessor_and_preserves_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unmanaged.db");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        open_or_create(&db).unwrap();
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS dispatch_unmanaged (session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE);
             INSERT INTO sessions(id,agent_tool,root_native_session_id,title,source_kind,source_path)
                VALUES('s','pi','native','Original','test','source');
             INSERT INTO dispatch_unmanaged VALUES('s');
             INSERT INTO dispatch_exclusions(scope,kind,subject) VALUES('task','session','s');
             UPDATE settings SET value='previous' WHERE key='database.definition';",
        ).unwrap();
        let report = preview(&["drop-dispatch-unmanaged".into()]).unwrap();
        assert_eq!(catalog(&db).unwrap(), report["with_dispatch_unmanaged"]);
        assert_eq!(report["result"], report["catalog"]);
        let plan = serde_json::json!({
            "source":"previous","target":report["definition"],"catalog":report["with_dispatch_unmanaged"],
            "alter":[],"drop_dispatch_unmanaged":true
        });
        let run = |p: &serde_json::Value| open(&db, true, Some(&p.to_string()));
        assert!(open(&db, false, Some(&plan.to_string())).is_err());
        for (key, value) in [
            ("merge_dispatch", serde_json::json!(true)),
            ("add_table", serde_json::json!("ideas")),
            ("alter", serde_json::json!(["settings DROP COLUMN value"])),
            ("drop_dispatch_unmanaged", serde_json::json!("sessions")),
        ] {
            let mut mixed = plan.clone();
            mixed[key] = value;
            assert!(run(&mixed).is_err(), "{key}");
        }
        // This index would disappear with the table. A matching supplied
        // catalog alone must not be enough to authorize its deletion.
        db.execute_batch("CREATE INDEX unexpected ON dispatch_unmanaged(session_id)")
            .unwrap();
        let mut drift = plan.clone();
        drift["catalog"] = catalog(&db).unwrap().into();
        assert!(run(&drift).is_err());
        db.execute_batch("DROP INDEX unexpected").unwrap();

        // A check after DROP alone would miss dangling references.
        db.pragma_update(None, "foreign_keys", false).unwrap();
        db.execute("INSERT INTO dispatch_unmanaged VALUES('missing')", [])
            .unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        assert!(run(&plan).unwrap_err().to_string().contains("会话不存在"));
        db.execute(
            "DELETE FROM dispatch_unmanaged WHERE session_id='missing'",
            [],
        )
        .unwrap();

        // Interrupt the last write, after DROP and the integrity checks.
        db.execute_batch(
            "CREATE TEMP TRIGGER interrupt BEFORE UPDATE ON main.settings
            WHEN new.key='database.definition' BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
        )
        .unwrap();
        assert!(run(&plan).unwrap_err().to_string().contains("interrupted"));
        assert_eq!(catalog(&db).unwrap(), report["with_dispatch_unmanaged"]);
        assert!(db
            .prepare("SELECT 1 FROM dispatch_unmanaged WHERE session_id='s'")
            .unwrap()
            .exists([])
            .unwrap());
        db.execute_batch("DROP TRIGGER temp.interrupt").unwrap();
        run(&plan).unwrap();
        drop(db);

        let db = Connection::open(&path).unwrap();
        open_or_create(&db).unwrap();
        open(&db, true, Some(&plan.to_string())).unwrap();
        assert_eq!(catalog(&db).unwrap(), report["catalog"]);
        let exists = |sql| db.prepare(sql).unwrap().exists([]).unwrap();
        assert!(!exists(
            "SELECT 1 FROM sqlite_schema WHERE name='dispatch_unmanaged'"
        ));
        assert!(exists("SELECT 1 FROM sessions WHERE id='s' AND title='Original' AND root_native_session_id='native'"));
        assert!(exists("SELECT 1 FROM dispatch_exclusions WHERE scope='task' AND kind='session' AND subject='s'"));
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            DATABASE_FORMAT_VERSION
        );
    }

    #[test]
    fn dropping_local_titles_preserves_source_titles_and_replaces_search_terms_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("titles.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        open_or_create(&conn).unwrap();
        conn.execute_batch(
            "ALTER TABLE sessions ADD COLUMN custom_title TEXT;
             UPDATE settings SET value='previous' WHERE key='database.definition';
             INSERT INTO settings(key,value) VALUES
                ('session.new-title.codex.n','pending'),('session.new-title-other','keep');
             INSERT INTO sessions(id,agent_tool,root_native_session_id,title,custom_title,source_kind,source_path)
             VALUES ('a','codex','n','OriginalName','OldAlias','test','a'),
                    ('b','pi','m',NULL,'OtherAlias','test','b');
             INSERT INTO session_search(session_key,title,body)
                SELECT session_key,custom_title,'project' FROM sessions;",
        ).unwrap();
        let source = catalog(&conn).unwrap();
        let plan = serde_json::json!({
            "source":"previous", "target":definition_fingerprint(), "catalog":source,
            "alter":["sessions DROP COLUMN custom_title"]
        });
        let mut bad = plan.clone();
        bad["alter"] = serde_json::json!([
            "sessions DROP COLUMN custom_title",
            "settings ADD COLUMN extra"
        ]);
        assert!(open(&conn, true, Some(&bad.to_string())).is_err());
        assert_eq!(catalog(&conn).unwrap(), source);
        let exists = |sql| conn.prepare(sql).unwrap().exists([]).unwrap();
        assert!(exists(
            "SELECT 1 FROM settings WHERE key='session.new-title.codex.n'"
        ));
        assert!(exists(
            "SELECT 1 FROM search_index WHERE search_index MATCH 'OldAlias'"
        ));

        open(&conn, true, Some(&plan.to_string())).unwrap();
        drop(conn);
        let conn = Connection::open(&path).unwrap();
        open_or_create(&conn).unwrap();
        open(&conn, true, Some(&plan.to_string())).unwrap();
        let exists = |sql| conn.prepare(sql).unwrap().exists([]).unwrap();
        assert!(!exists(
            "SELECT 1 FROM pragma_table_xinfo('sessions') WHERE name='custom_title'"
        ));
        assert!(!exists(
            "SELECT 1 FROM settings WHERE key GLOB 'session.new-title.*'"
        ));
        assert!(exists(
            "SELECT 1 FROM settings WHERE key='session.new-title-other' AND value='keep'"
        ));
        assert!(exists(
            "SELECT 1 FROM sessions WHERE id='a' AND title='OriginalName'"
        ));
        assert!(exists(
            "SELECT 1 FROM sessions WHERE id='b' AND title IS NULL"
        ));
        assert!(!exists(
            "SELECT 1 FROM search_index WHERE search_index MATCH 'OldAlias OR OtherAlias'"
        ));
        assert!(exists("SELECT 1 FROM search_index WHERE search_index MATCH 'OriginalName' AND ref_id='a' AND body='project'"));
        assert!(exists(
            "SELECT 1 FROM search_index WHERE search_index MATCH 'pi' AND ref_id='b'"
        ));
    }

    #[test]
    fn conversion_requires_a_trial_exact_pair_and_catalog_and_is_atomic() {
        let conn = Connection::open_in_memory().unwrap();
        assert!(open_trial(&conn).is_err());
        assert!(!has_user_objects(&conn).unwrap());
        open_or_create(&conn).unwrap();
        conn.execute_batch(
            "ALTER TABLE settings ADD COLUMN retired TEXT;
             INSERT INTO settings(key,value,retired) VALUES('sentinel','preserved','old');
             UPDATE settings SET value='draft' WHERE key='database.definition';",
        )
        .unwrap();
        let snapshot = preview(&["settings ADD COLUMN retired TEXT".into()]).unwrap();
        assert_eq!(snapshot["result"], catalog(&conn).unwrap());
        let mut plan = serde_json::json!({
            "source": "draft", "target": snapshot["definition"], "catalog": snapshot["result"],
            "alter": ["settings DROP COLUMN retired"]
        });
        let run = |plan: &serde_json::Value| open(&conn, true, Some(&plan.to_string()));
        assert!(open_or_create(&conn).is_err());
        assert!(open(&conn, false, Some(&plan.to_string())).is_err());
        assert!(open(&conn, true, None).is_err());
        for key in ["source", "target", "catalog"] {
            let mut wrong = plan.clone();
            wrong[key] = "unknown".into();
            assert!(run(&wrong).is_err());
        }
        let mut interrupted = plan.clone();
        interrupted["alter"] =
            serde_json::json!(["settings DROP COLUMN retired", "settings ADD COLUMN extra"]);
        assert!(run(&interrupted).is_err());
        conn.execute_batch("CREATE INDEX unexpected ON settings(retired)")
            .unwrap();
        assert!(run(&plan).is_err());
        conn.execute_batch("DROP INDEX unexpected").unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT retired FROM settings WHERE key='sentinel'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "old"
        );
        run(&plan).unwrap();
        plan["alter"] = serde_json::json!(["settings DROP COLUMN value"]);
        run(&plan).unwrap();
        open_or_create(&conn).unwrap();
        assert_eq!(
            conn.query_row("SELECT value FROM settings WHERE key='sentinel'", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "preserved"
        );
    }
}
