//! Export only the selected Antigravity CLI conversation into its private tool Home.
use crate::error::{other, Result};
use rusqlite::{backup::Backup, params_from_iter, types::Value, Connection, OpenFlags};
use std::{fs, path::Path, time::Duration};

const CATALOG: &str = "conversation_summaries.db";
const TABLE: &str = "conversation_summaries";

fn require_database(path: &Path) -> Result<()> {
    // SQLite opens sidecars relative to the database name, even with a read-only connection.
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(name) {
            Ok(meta) if meta.file_type().is_file() => {}
            Err(error) if !suffix.is_empty() && error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(other("Antigravity 数据库或辅助文件不是可验证的普通文件。")),
        }
    }
    Ok(())
}

// The source schema is application data. Preserve column names, types and simple
// native defaults, without executing schema SQL, triggers, indexes or views from it.
fn identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn simple_default(value: &str) -> bool {
    matches!(
        value.to_ascii_uppercase().as_str(),
        "NULL" | "FALSE" | "TRUE" | "CURRENT_TIMESTAMP" | "''" | "\"\""
    ) || value.parse::<i64>().is_ok()
}

fn export_summary(source: &Connection, destination: &Path, id: &str) -> Result<()> {
    let mut schema = source.prepare(
        "SELECT name, upper(type), \"notnull\", dflt_value, pk, hidden
         FROM pragma_table_xinfo(?1,'catalog') ORDER BY cid",
    )?;
    let mut rows = schema.query([TABLE])?;
    let mut names = Vec::new();
    let mut definitions = Vec::new();
    let mut found_id = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        let kind: String = row.get(1)?;
        let default: Option<String> = row.get(3)?;
        if !matches!(
            kind.as_str(),
            "TEXT" | "INTEGER" | "INT" | "NUMERIC" | "BOOLEAN" | "DATETIME" | "REAL" | "BLOB"
        ) || default.as_ref().is_some_and(|v| !simple_default(v))
            || row.get::<_, i32>(5)? != 0
        {
            return Err(other("Antigravity 索引含未支持的字段格式。"));
        }
        let key = row.get::<_, i32>(4)? != 0;
        if key != (name == "conversation_id") {
            return Err(other("Antigravity 索引主键不匹配。"));
        }
        found_id |= key;
        let name = identifier(&name);
        let mut declaration = format!("{name} {kind}");
        if key {
            declaration.push_str(" PRIMARY KEY");
        }
        if row.get::<_, bool>(2)? {
            declaration.push_str(" NOT NULL");
        }
        if let Some(default) = default {
            declaration.push_str(" DEFAULT ");
            declaration.push_str(&default);
        }
        names.push(name);
        definitions.push(declaration);
    }
    if !found_id {
        return Err(other("Antigravity 会话索引缺少会话 ID。"));
    }
    let columns = names.join(",");
    let values = source.query_row(
        &format!("SELECT {columns} FROM catalog.conversation_summaries WHERE conversation_id=?1"),
        [id],
        |row| {
            (0..names.len())
                .map(|i| row.get::<_, Value>(i))
                .collect::<rusqlite::Result<Vec<_>>>()
        },
    )?;
    let output = Connection::open(destination)?;
    output.execute(
        &format!(
            "CREATE TABLE conversation_summaries ({})",
            definitions.join(",")
        ),
        [],
    )?;
    let placeholders = vec!["?"; values.len()].join(",");
    output.execute(
        &format!("INSERT INTO conversation_summaries ({columns}) VALUES ({placeholders})"),
        params_from_iter(values),
    )?;
    Ok(())
}

pub(super) fn seed(source: &Path, relative: &Path, state: &Path, native_id: &str) -> Result<()> {
    let id = uuid::Uuid::parse_str(native_id).map_err(|_| other("Antigravity 会话 ID 无效。"))?;
    let filename = format!("{id}.db");
    if id.to_string() != native_id
        || relative != Path::new("conversations").join(&filename)
        || !source.ends_with(relative)
    {
        return Err(other("Antigravity 原生会话路径与会话 ID 不匹配。"));
    }
    let root = source
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| other("Antigravity 会话目录无效。"))?;
    let catalog = root.join(CATALOG);
    require_database(source)?;
    require_database(&catalog)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let mut db = Connection::open_with_flags(source, flags)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON")?;
    db.execute(
        "ATTACH DATABASE ?1 AS catalog",
        [catalog
            .to_str()
            .ok_or_else(|| other("索引路径需要 UTF-8"))?],
    )?;
    let tx = db.transaction()?;
    // Establish both read snapshots before copying. Online backup includes committed WAL frames.
    let matches = tx.query_row("SELECT EXISTS(SELECT 1 FROM main.trajectory_meta WHERE cascade_id=?1)
           AND NOT EXISTS(SELECT 1 FROM main.trajectory_meta WHERE cascade_id IS NOT ?1)
           AND EXISTS(SELECT 1 FROM catalog.pragma_table_list WHERE schema='catalog' AND name='conversation_summaries' AND type='table')
           AND EXISTS(SELECT 1 FROM catalog.conversation_summaries WHERE conversation_id=?1)", [native_id], |r|r.get::<_,bool>(0))?;
    if !matches {
        return Err(other("Antigravity 会话正文、索引与原生 ID 不一致。"));
    }
    let folder = state.join("conversations");
    fs::create_dir_all(&folder)?;
    let dest = folder.join(filename);
    if dest.try_exists()? || state.join(CATALOG).try_exists()? {
        return Err(other("隔离目录已包含 Antigravity 记录，已拒绝覆盖。"));
    }
    let mut out = Connection::open(dest)?;
    Backup::new(&tx, &mut out)?.run_to_completion(128, Duration::from_millis(1), None)?;
    drop(out);
    export_summary(&tx, &state.join(CATALOG), native_id)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_keeps_committed_wal_and_only_the_selected_conversation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("antigravity-cli");
        let dest = temp.path().join("private");
        let conv = root.join("conversations");
        fs::create_dir_all(&conv).unwrap();
        fs::create_dir(&dest).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let other = uuid::Uuid::new_v4().to_string();
        let selected = conv.join(format!("{id}.db"));
        let live = Connection::open(&selected).unwrap();
        live.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
          CREATE TABLE trajectory_meta(cascade_id TEXT); CREATE TABLE steps(idx INTEGER PRIMARY KEY, payload TEXT);").unwrap();
        live.execute("INSERT INTO trajectory_meta VALUES(?1)", [&id])
            .unwrap();
        live.execute("INSERT INTO steps VALUES(0,'only in committed WAL')", [])
            .unwrap();
        let catalog = Connection::open(root.join(CATALOG)).unwrap();
        catalog.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
          CREATE TABLE conversation_summaries(conversation_id TEXT PRIMARY KEY, title TEXT NOT NULL DEFAULT '', n INTEGER DEFAULT -1);
          CREATE TABLE unrelated(secret TEXT);
          INSERT INTO unrelated VALUES('unrelated-schema-data');
          CREATE INDEX index_by_title ON conversation_summaries(title);").unwrap();
        catalog.execute("INSERT INTO conversation_summaries VALUES(?1,'selected',7),(?2,'another-private-title',1)", [&id,&other]).unwrap();
        let relative = selected.strip_prefix(&root).unwrap();
        fs::write(conv.join(format!("{other}.db")), b"another-conversation").unwrap();
        let err = seed(&selected, relative, &dest, &other).unwrap_err();
        assert!(err.to_string().contains("ID 不匹配"));
        seed(&selected, relative, &dest, &id).unwrap();
        assert!(seed(&selected, relative, &dest, &id).is_err());
        let exported = Connection::open(dest.join(relative)).unwrap();
        assert_eq!(
            exported
                .query_row("SELECT payload FROM steps", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "only in committed WAL"
        );
        let index = Connection::open(dest.join(CATALOG)).unwrap();
        assert_eq!(
            index
                .query_row(
                    "SELECT conversation_id,title,n,COUNT(*) FROM conversation_summaries",
                    [],
                    |r| Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i32>(2)?,
                        r.get::<_, i64>(3)?
                    ))
                )
                .unwrap(),
            (id, "selected".into(), 7, 1)
        );
        let bytes = fs::read(dest.join(CATALOG)).unwrap();
        for denied in [
            other.as_str(),
            "another-private-title",
            "unrelated-schema-data",
        ] {
            assert!(!bytes
                .windows(denied.len())
                .any(|window| window == denied.as_bytes()));
        }
        drop(exported);
        assert_eq!(fs::read_dir(dest.join("conversations")).unwrap().count(), 1);
        assert_eq!(
            catalog
                .query_row("SELECT COUNT(*) FROM conversation_summaries", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            2
        );
    }
}
