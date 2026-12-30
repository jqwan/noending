//! NoEnding names are independent of the title learned from the transcript.
use super::{index_session_conn, Db};
use crate::domain::AgentTool;
use crate::error::{other, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;

impl Db {
    pub(crate) fn custom_session_title(&self, id: &str) -> Result<Option<String>> {
        Ok(self.read().query_row(
            "SELECT custom_title FROM sessions WHERE id=?1",
            [id],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn rename_session(&self, id: &str, title: Option<&str>) -> Result<()> {
        let title = title.map(str::trim);
        if title.is_some_and(|s| {
            s.is_empty() || s.chars().count() > 80 || s.chars().any(char::is_control)
        }) {
            return Err(other("会话名称须为 1 至 80 个字符，不能含换行或控制字符"));
        }
        self.tx(|tx| set_title(tx, id, title))
    }

    // For a system terminal there is no PTY binding callback. The tool's
    // reserved ID is the only link to later discovery, even across restarts.
    pub(crate) fn expect_random_session_title(
        &self,
        agent: AgentTool,
        native: &str,
        cwd: &str,
    ) -> Result<()> {
        let path =
            crate::workspace::path_identity_of(cwd).ok_or_else(|| other("无法识别启动目录"))?;
        self.tx(|tx| {
            // Do not retain starters that never produced a history file.
            tx.execute("DELETE FROM settings WHERE key GLOB 'session.new-title.*'
                AND json_extract(value,'$.expires') < unixepoch()", [])?;
            let existing: Option<(String, Option<String>)> = tx.query_row(
                "SELECT id,workspace_path_id FROM sessions WHERE agent_tool=?1 AND root_native_session_id=?2",
                params![agent.as_str(), native], |r| Ok((r.get(0)?, r.get(1)?))
            ).optional()?;
            if let Some((id, current)) = existing {
                if current.as_ref() == Some(&path) {
                    assign_random(tx, &id)?;
                }
            } else {
                tx.execute("INSERT OR IGNORE INTO settings(key,value)
                    VALUES(?1,json_object('path',?2,'expires',unixepoch()+86400))",
                    params![pending_key(agent, native), path])?;
            }
            Ok(())
        })
    }

    pub(crate) fn assign_random_session_title(&self, id: &str) -> Result<Option<String>> {
        self.tx(|tx| assign_random(tx, id))
    }
}

fn pending_key(agent: AgentTool, native: &str) -> String {
    format!("session.new-title.{}.{native}", agent.as_str())
}

pub(super) fn consume_pending(
    conn: &Connection,
    id: &str,
    agent: AgentTool,
    native: &str,
    path: Option<&str>,
) -> Result<()> {
    if !crate::adapters::adapter_for(agent).supports_prespecified_session_id() {
        return Ok(());
    }
    let matched = conn.query_row("DELETE FROM settings WHERE key=?1
        RETURNING json_extract(value,'$.path') IS ?2 AND json_extract(value,'$.expires') >= unixepoch()",
        params![pending_key(agent, native), path], |r| r.get::<_, bool>(0)).optional()?;
    if matched == Some(true) {
        assign_random(conn, id)?;
    }
    Ok(())
}

fn set_title(conn: &Connection, id: &str, title: Option<&str>) -> Result<()> {
    if conn.execute(
        "UPDATE sessions SET custom_title=?2 WHERE id=?1",
        params![id, title],
    )? == 0
    {
        return Err(other("会话不存在"));
    }
    index_session_conn(conn, id)
}

// Only called for a verified, newly launched automation session. Select and
// reserve the name in the same writer transaction, including archived names.
fn assign_random(conn: &Connection, session_id: &str) -> Result<Option<String>> {
    let project: Option<String> = conn.query_row(
        "SELECT m.project_id FROM sessions s JOIN project_session_membership m ON m.session_id=s.id
         WHERE s.id=?1 AND s.custom_title IS NULL AND s.archived_at IS NULL",
        [session_id], |r| r.get(0),
    ).optional()?;
    let Some(project) = project else {
        return Ok(None);
    };
    let mut stmt = conn.prepare_cached(
        "SELECT COALESCE(s.custom_title,s.title) FROM sessions s
         JOIN project_session_membership m ON m.session_id=s.id
         WHERE m.project_id=?1 AND COALESCE(s.custom_title,s.title) IS NOT NULL",
    )?;
    let taken = stmt
        .query_map([project], |r| {
            Ok(r.get::<_, String>(0)?.trim().to_ascii_lowercase())
        })?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    // The desktop has a single build-time language, including headless launches.
    let english = include_str!("../../../index.html").contains(r#"<html lang="en"#);
    let name = choose_name(english, uuid::Uuid::new_v4().as_u128() as usize, &taken);
    set_title(conn, session_id, Some(&name))?;
    Ok(Some(name))
}

fn choose_name(english: bool, seed: usize, taken: &HashSet<String>) -> String {
    let (prefix, noun, sep): (&[&str], &[&str], _) = if english {
        (
            &[
                "", "Amber", "Blue", "Bright", "Calm", "Coral", "Crimson", "Distant", "Emerald",
                "Golden", "Hidden", "Ivory", "Jade", "Lunar", "Misty", "Quiet", "Red", "Silver",
                "Snowy", "Solar", "Swift", "Velvet", "Wild", "Winter",
            ],
            &[
                "Badger", "Brook", "Cedar", "Comet", "Cove", "Dawn", "Dune", "Echo", "Falcon",
                "Fern", "Finch", "Fox", "Grove", "Heron", "Hill", "Lake", "Lynx", "Maple",
                "Meadow", "Moon", "Otter", "Owl", "Pine", "Raven", "Reef", "River", "Sparrow",
                "Star", "Willow", "Wren",
            ],
            " ",
        )
    } else {
        (
            &[
                "青", "白", "碧", "苍", "春", "夏", "秋", "冬", "晴", "晓", "暮", "远", "清", "静",
                "月", "星", "云", "雪", "烟", "墨", "金", "银", "南", "北", "初夏", "深秋", "山间",
                "林间", "海上", "湖畔", "雨后", "天边", "晨间", "午夜", "风中", "雾里", "远方",
                "晴空", "长夜", "落日",
            ],
            &[
                "山", "川", "谷", "野", "林", "松", "竹", "岚", "溪", "舟", "湖", "帆", "峰", "泉",
                "藤", "鹭", "岛", "桥", "塘", "湾", "鹿", "鸟", "鹤", "鹊", "飞鸟", "流星", "花火",
                "极光", "灯塔", "回声", "白鲸", "山雀", "松林", "星河", "风铃", "萤火", "来信",
                "微光", "潮汐", "云海",
            ],
            "",
        )
    };
    let count = prefix.len() * noun.len();
    let start = seed % count;
    for i in 0..count {
        let n = (start + i) % count;
        let left = prefix[n / noun.len()];
        let right = noun[n % noun.len()];
        if !left.is_empty() && (right.starts_with(left) || left.ends_with(right)) {
            continue;
        }
        let name = if left.is_empty() {
            right.to_string()
        } else {
            format!("{left}{sep}{right}")
        };
        if !taken.contains(&name.to_ascii_lowercase()) {
            return name;
        }
    }
    // Very large projects can exhaust the dictionary.
    let base = noun[start % noun.len()];
    (2..)
        .map(|i| format!("{base}{i}"))
        .find(|s| !taken.contains(&s.to_ascii_lowercase()))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_pairs_are_short_and_collisions_skip_taken_names() {
        for english in [true, false] {
            let mut taken = HashSet::new();
            for _ in 0..100 {
                let name = choose_name(english, 0, &taken);
                if english {
                    assert!((1..=2).contains(&name.split_whitespace().count()));
                    assert!(name.is_ascii());
                } else {
                    assert!((2..=4).contains(&name.chars().count()));
                    assert!(name.chars().all(|c| !c.is_ascii()));
                }
                assert!(taken.insert(name.to_ascii_lowercase()));
            }
        }
    }

    #[test]
    fn naming_before_and_after_discovery_survives_rename_refresh_and_reset() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("test.db");
        let cwd = crate::workspace::normalize_path(dir.path().to_str().unwrap()).unwrap();
        let db = Db::open(&file)?;
        db.write().execute(
            "INSERT INTO projects(id,name,created_at,updated_at) VALUES ('p','demo','','')",
            [],
        )?;
        let path = super::super::workspace::insert_workspace_path_conn(&db.write(), &cwd, "p")?;
        let agent = AgentTool::Pi;
        db.expect_random_session_title(agent, "early", &cwd)?;
        db.expect_random_session_title(
            agent,
            "elsewhere",
            dir.path().join("elsewhere").to_str().unwrap(),
        )?;
        drop(db);
        let db = Db::open(&file)?;
        let ingest = |native: &str, title: &str| {
            db.upsert_logical_session(
                agent,
                native,
                Some(title),
                None,
                Some(&cwd),
                Some(&path),
                None,
                None,
                None,
                "fixture",
                native,
                &serde_json::json!({}),
            )
            .map(|r| r.0)
        };
        let early = ingest("early", "收信")?;
        let first = db.custom_session_title(&early)?.unwrap();
        for id in ["manual", "elsewhere"] {
            assert_eq!(db.custom_session_title(&ingest(id, "收信")?)?, None);
        }
        let late = ingest("late", "收信")?;
        db.expect_random_session_title(agent, "late", &cwd)?;
        assert_ne!(first, db.custom_session_title(&late)?.unwrap());
        for bad in ["  ", "bad\nname", &"字".repeat(81)] {
            assert!(db.rename_session(&early, Some(bad)).is_err());
        }
        db.rename_session(&early, Some("  小满手记  "))?;
        assert_eq!(db.assign_random_session_title(&early)?, None);
        assert_eq!(early, ingest("early", "新的原生标题")?);
        let title = || db.get_session(&early).unwrap().unwrap().title.unwrap();
        assert_eq!(title(), "小满手记");
        let indexed = || {
            db.read().query_row("SELECT d.title FROM session_search d JOIN sessions s USING(session_key) WHERE s.id=?1",[&early],|r|r.get::<_, String>(0)).unwrap()
        };
        assert_eq!(indexed(), title());
        db.rename_session(&early, None)?;
        assert_eq!(title(), "新的原生标题");
        assert_eq!(indexed(), title());
        ingest("early", "再次同步")?;
        assert_eq!(title(), "再次同步");
        Ok(())
    }
}
