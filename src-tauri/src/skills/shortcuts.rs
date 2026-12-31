//! Keep official shortcuts out of the standalone skills catalog. Codex uses
//! links for built-ins. Templates and one-level scanners use stamped folders.
pub(crate) use super::operations::is_link;
use super::operations::{create_dir_link, remove_link, replace_dir_link};
use crate::domain::AgentTool;
use crate::error::{other, Result};
use std::collections::BTreeMap;
use std::{fs, path::Path};

pub(crate) const NATIVE_MARKER: &str = ".noending-shortcut.json";

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
pub(crate) struct Stamp {
    pub tool: AgentTool,
    pub skill: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
    pub files: BTreeMap<String, String>,
}

pub(crate) fn stamp(dir: &Path) -> Option<Stamp> {
    let marker = dir.join(NATIVE_MARKER);
    if is_link(dir)
        || is_link(&marker)
        || !marker.is_file()
        || marker.metadata().ok()?.len() > 16384
    {
        return None;
    }
    serde_json::from_slice(&fs::read(marker).ok()?).ok()
}

pub(crate) fn managed_native(dir: &Path, tool: AgentTool) -> bool {
    dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        n.starts_with("ne-")
            && stamp(dir).is_some_and(|s| {
                let entry = dir.join("SKILL.md");
                s.tool == tool
                    && s.skill == n
                    && !is_link(&entry)
                    && entry
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024)
                    && fs::read(entry)
                        .is_ok_and(|bytes| s.files.get("SKILL.md") == Some(&super::key(bytes)))
            })
    })
}

const DIR: &str = "noending-official";
const MARKER: &str = ".noending-shortcuts";
const OWNER: &str = "noending-codex-shortcuts-v1\n";

pub(super) fn managed(dir: &Path) -> bool {
    dir.file_name().is_some_and(|name| name == DIR)
        && !is_link(dir)
        && !is_link(&dir.join(MARKER))
        && fs::read_to_string(dir.join(MARKER)).as_deref().ok() == Some(OWNER)
}

pub(crate) fn project(codex: &Path, skills: &Path, names: &[&str], enabled: bool) -> Result<()> {
    let _guard = super::MUTATION
        .lock()
        .map_err(|_| other("配置操作锁不可用"))?;
    if !codex.is_dir() {
        return Ok(());
    }
    let parent = codex.join("skills");
    let dir = parent.join(DIR);
    if !managed(&dir) {
        if !enabled {
            return Ok(());
        }
        if fs::symlink_metadata(&dir).is_ok() {
            return Err(other(
                "Codex 技能目录 noending-official 已被占用，原内容已保留",
            ));
        }
        fs::create_dir_all(&parent)?;
        let stage = tempfile::tempdir_in(&parent)?;
        fs::write(stage.path().join(MARKER), OWNER)?;
        fs::rename(stage.path(), &dir)?;
    }
    for name in names {
        let link = dir.join(name);
        let source = skills.join(name);
        if is_link(&link) {
            let old = fs::read_link(&link)?;
            if !old.ends_with(Path::new("official-plugins/codex/skills").join(name)) {
                return Err(other(format!("Codex 快捷入口 {name} 指向其他目录，已保留")));
            }
            if !enabled {
                remove_link(&link)?;
            } else if old != source
                && fs::canonicalize(&link).ok() != fs::canonicalize(&source).ok()
            {
                replace_dir_link(&link, &source)?;
            }
        } else if enabled {
            create_dir_link(&source, &link)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_follow_plugin_enablement_and_home_without_touching_user_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let names = ["ne-task", "ne-recall"];
        let target = |home: &str| {
            let base = root.join(home).join("official-plugins/codex/skills");
            for name in names {
                fs::create_dir_all(base.join(name)).unwrap();
                fs::write(base.join(name).join("SKILL.md"), home).unwrap();
            }
            base
        };
        let first = target("one");
        let second = target("two");
        let dir = root.join("skills").join(DIR);
        project(root, &first, &names, false).unwrap();
        assert!(!dir.exists());
        for base in [&first, &first, &second] {
            project(root, base, &names, true).unwrap();
            assert!(managed(&dir));
            for name in names {
                assert_eq!(
                    dir.join(name).canonicalize().unwrap(),
                    base.join(name).canonicalize().unwrap()
                );
            }
        }
        fs::write(dir.join("notes"), "user").unwrap();
        project(root, &second, &names, false).unwrap();
        assert!(!dir.join("ne-task").exists());
        assert!(second.join("ne-task/SKILL.md").exists());
        assert_eq!(fs::read_to_string(dir.join("notes")).unwrap(), "user");
        fs::remove_file(dir.join(MARKER)).unwrap();
        assert!(project(root, &first, &names, true).is_err());
        assert!(!dir.join("ne-task").exists());
    }
}
