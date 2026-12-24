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
}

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

/// Only the schema compiled into this executable is visible. Never resolve a
/// Home or accept a database path, even when called from an embedded terminal.
pub(crate) fn preview(clauses: &[String]) -> Result<serde_json::Value> {
    let conn = Connection::open_in_memory()?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    open_or_create(&conn)?;
    let before = catalog(&conn)?;
    let tx = conn.unchecked_transaction()?;
    alter(&tx, clauses)?;
    let after = catalog(&tx)?;
    tx.rollback()?;
    let embedded: Option<Plan> = BUILD_PLAN.map(serde_json::from_str).transpose()?;
    Ok(serde_json::json!({
        "application_id": DATABASE_APPLICATION_ID,
        "format": DATABASE_FORMAT_VERSION,
        "baseline": DATABASE_BASELINE,
        "definition": definition_fingerprint(),
        "catalog": before,
        "result": after,
        "embedded": embedded,
    }))
}

pub(super) fn convert(tx: &rusqlite::Transaction<'_>, source: &str, plan: &str) -> Result<()> {
    let plan: Plan = serde_json::from_str(plan)?;
    if plan.source != source
        || plan.target != definition_fingerprint()
        || plan.alter.is_empty()
        || plan.catalog != catalog(tx)?
    {
        return Err(other("开发转换方案与源库、实际结构或目标构建不匹配"));
    }

    alter(tx, &plan.alter)?;
    let expected = Connection::open_in_memory()?;
    create(&expected)?;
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
