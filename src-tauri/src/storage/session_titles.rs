//! The only persisted name is the one reported by the native session.
use super::{index_session_conn, Db};
use crate::domain::{AgentTool, Session};
use crate::error::{other, Result};
use std::collections::HashSet;

pub(crate) fn can_rename(agent: AgentTool) -> bool {
    matches!(
        agent,
        AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Pi
    )
}

pub(crate) fn validated(title: &str) -> Result<&str> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 80 || title.chars().any(char::is_control) {
        return Err(other("会话名称须为 1 至 80 个字符，不能含换行或控制字符"));
    }
    Ok(title)
}

impl Db {
    // Only called after the native operation succeeded. An ingestion pass
    // always supersedes this cache, including a later rename outside NoEnding.
    pub(crate) fn cache_native_title(&self, s: &Session, title: &str) -> Result<()> {
        self.tx(|tx| {
            let changed = tx.execute(
                "UPDATE sessions SET title=?1 WHERE id=?2 AND agent_tool=?3
                 AND root_native_session_id=?4 AND (title IS ?5 OR title=?1)",
                rusqlite::params![
                    title,
                    s.id,
                    s.agent.as_str(),
                    s.root_native_session_id,
                    s.title
                ],
            )?;
            if changed != 1 {
                return Err(other("原生名称已更新，会话身份已变化，请重新同步"));
            }
            index_session_conn(tx, &s.id)
        })
    }
    pub(crate) fn random_session_name(&self, cwd: Option<&str>) -> Result<String> {
        let path = cwd.and_then(crate::workspace::path_identity_of);
        let c = self.read();
        let mut stmt = c.prepare_cached(
            "SELECT s.title FROM sessions s JOIN project_session_membership m ON m.session_id=s.id
             WHERE m.project_id=(SELECT project_id FROM workspace_paths WHERE id=?1) AND s.title IS NOT NULL")?;
        let taken = stmt
            .query_map([path], |r| {
                Ok(r.get::<_, String>(0)?.trim().to_ascii_lowercase())
            })?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        let english = include_str!("../../../index.html").contains(r#"<html lang="en"#);
        Ok(choose_name(
            english,
            uuid::Uuid::new_v4().as_u128() as usize,
            &taken,
        ))
    }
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
    fn native_name_has_no_reset_or_unsupported_override() {
        assert_eq!(validated(" 星河 ").unwrap(), "星河");
        for name in ["", "  ", "a\nb", &"字".repeat(81)] {
            assert!(validated(name).is_err());
        }
        assert!(!can_rename(AgentTool::Antigravity));
    }
}
