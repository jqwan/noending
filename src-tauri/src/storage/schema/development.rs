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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retire: Option<Retirement>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Retirement {
    SessionSummaries,
    ItemText,
}

mod item_letters;
mod retire_summaries;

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

/// Only the schema compiled into this executable is visible. Never resolve a
/// Home or accept a database path, even when called from an embedded terminal.
pub(crate) fn preview(clauses: &[String]) -> Result<serde_json::Value> {
    let conn = Connection::open_in_memory()?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    open_or_create(&conn)?;
    let before = catalog(&conn)?;
    let tx = conn.unchecked_transaction()?;
    // Older binaries can only rehearse ALTER. Reconstruct the predecessor
    // here, in memory, then execute the very same CREATE used during trial.
    let mut previous = None;
    let without_table = match clauses {
        [clause] if clause == "retire-item-text" => {
            item_letters::predecessor(&tx)?;
            previous = Some(catalog(&tx)?);
            item_letters::apply(&tx)?;
            None
        }
        [clause, rest @ ..] if clause == "retire-session-summaries" => {
            // Only on this empty, throwaway database. Some installations skipped
            // the build that introduced the library.
            let ideas = match rest {
                [] => None,
                [add] if add == "add-table:ideas" => {
                    let ddl = table_ddl(&tx, "ideas")?;
                    tx.execute("DROP TABLE ideas", [])?;
                    Some(ddl)
                }
                _ => return Err(other("移除会话摘要仅可同时补建想法表")),
            };
            retire_summaries::predecessor(&tx)?;
            previous = Some(catalog(&tx)?);
            if let Some(ddl) = ideas {
                tx.execute(&ddl, [])?;
            }
            retire_summaries::apply(&tx)?;
            None
        }
        [clause] if clause.starts_with("add-table:") => {
            let name = &clause["add-table:".len()..];
            let ddl = table_ddl(&tx, name)?;
            tx.execute(&format!(r#"DROP TABLE "{name}""#), [])?;
            let source = catalog(&tx)?;
            tx.execute(&ddl, [])?;
            Some(source)
        }
        _ => {
            alter(&tx, clauses)?;
            None
        }
    };
    let after = catalog(&tx)?;
    if (without_table.is_some() || previous.is_some()) && after != before {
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
    if let Some(source) = without_table {
        report["without_table"] = source.into();
    }
    if let Some(source) = previous {
        report["before_retirement"] = source.into();
    }
    Ok(report)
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
    match (&plan.retire, &plan.add_table, plan.alter.as_slice()) {
        (Some(Retirement::ItemText), None, []) => item_letters::apply(tx)?,
        (Some(Retirement::SessionSummaries), None, []) => retire_summaries::apply(tx)?,
        (Some(Retirement::SessionSummaries), Some(name), []) if name == "ideas" => {
            tx.execute(&table_ddl(&expected, "ideas")?, [])?;
            retire_summaries::apply(tx)?;
        }
        (None, Some(name), []) => {
            tx.execute(&table_ddl(&expected, name)?, [])?;
        }
        (None, None, [_, ..]) => alter(tx, &plan.alter)?,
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
            "DROP TABLE ideas;
             INSERT INTO schedule_templates(id,definition) VALUES('keep','original');
             UPDATE settings SET value='draft' WHERE key='database.definition';",
        )
        .unwrap();
        let source = catalog(&conn).unwrap();
        let report = preview(&["add-table:ideas".into()]).unwrap();
        assert_eq!(report["without_table"], source);
        assert_eq!(report["result"], report["catalog"]);
        let plan = serde_json::json!({
            "source":"draft", "target":report["definition"], "catalog":source,
            "alter":[], "add_table":"ideas"
        });
        let run = |p: &serde_json::Value| open(&conn, true, Some(&p.to_string()));
        assert!(open_or_create(&conn).is_err());
        assert!(open(&conn, false, Some(&plan.to_string())).is_err());
        assert!(open(&conn, true, None).is_err());
        for (key, value) in [
            ("source", serde_json::json!("unknown")),
            ("target", serde_json::json!("unknown")),
            ("catalog", serde_json::json!("unknown")),
            ("add_table", serde_json::json!("ideas; DROP TABLE settings")),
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
                .query_row("SELECT count(*) FROM ideas", [], |r| r.get::<_, i64>(0))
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
