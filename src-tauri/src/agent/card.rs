//! IDENTITY.md stores only stable public fields. Contacts come from live records.
use super::{files, CardStatus, ProjectAgent};
use crate::{
    error::{other, Result},
    workspace::home::NoEndingHome,
};
use std::{fs, path::Path};
use uuid::Uuid;

const IDENTITY: &str = "IDENTITY.md";
const SPECIALTY: &str = "- 职业专长：";
const OLD_INTRO: &str = "\n\n## 简介\n\n";
const CONTACTS: &str = "\n\n## 联系会话\n\n";

#[derive(Default)]
struct Card;

fn single_line(value: &str) -> String {
    value.replace(['\r', '\n'], " ")
}

impl Card {
    fn render(&self, id: Uuid, name: &str) -> String {
        format!("# {}\n\n- 智能体 ID：`{id}`\n", single_line(name))
    }

    fn parse(text: &str) -> Result<Self> {
        let malformed = || other("IDENTITY.md 格式异常，已保留原文件");
        // Accept previously generated cards, but never copy their contacts,
        // introduction or appointment snapshot into the new document.
        let head = if let Some((profile, entries)) = text.rsplit_once(CONTACTS) {
            validate_old_contacts(entries, &malformed)?;
            profile
                .split_once(OLD_INTRO)
                .map_or(profile, |(head, _)| head)
        } else {
            text
        };
        let mut lines = head.lines();
        if !lines.next().is_some_and(|s| s.starts_with("# "))
            || lines.next() != Some("")
            || !lines
                .next()
                .is_some_and(|s| s.starts_with("- 智能体 ID：`") && s.ends_with('`'))
            || lines.any(|s| !s.starts_with(SPECIALTY) && !s.starts_with("- 当前职位："))
        {
            return Err(malformed());
        }
        // Recognize old generated lines only. Never publish them again.
        let mut retired = head.lines().filter_map(|s| s.strip_prefix(SPECIALTY));
        if retired
            .next()
            .is_some_and(|v| v.chars().count() > 80 || v.chars().any(char::is_control))
            || retired.next().is_some()
        {
            return Err(malformed());
        }
        Ok(Self)
    }
}

// Do not overwrite a manually edited document that merely resembles an old card.
fn validate_old_contacts(
    entries: &str,
    malformed: &impl Fn() -> crate::error::AppError,
) -> Result<()> {
    if entries.trim_end() == "暂无公开会话。" {
        return Ok(());
    }
    let entries = entries
        .trim_end_matches('\n')
        .strip_prefix("### ")
        .ok_or_else(malformed)?;
    for row in entries.split("\n\n### ") {
        let (title, data) = row.split_once("\n\n- 会话 ID：`").ok_or_else(malformed)?;
        let (id, rest) = data.split_once('`').ok_or_else(malformed)?;
        let duty = if rest.is_empty() {
            ""
        } else {
            rest.strip_prefix("\n- 分工：").ok_or_else(malformed)?
        };
        if title.is_empty()
            || id.is_empty()
            || [title, id, duty]
                .iter()
                .any(|v| v.chars().any(char::is_control))
        {
            return Err(malformed());
        }
    }
    Ok(())
}

fn load(root: &Path) -> Result<(Card, Option<String>)> {
    let current = files::read_document(root, IDENTITY)?;
    if let Some((text, revision)) = &current {
        if !text.starts_with("# 身份\n\n- 名称：") {
            return Ok((Card::parse(text)?, Some(revision.clone())));
        }
        if text.lines().count() != 4 || !text.contains("\n- 智能体 ID：") {
            return Err(other("IDENTITY.md 不是标准的旧身份文件，已保留原文"));
        }
    }
    Ok((Card, current.map(|(_, r)| r)))
}

fn store(root: &Path, id: Uuid, name: &str, card: &Card, revision: Option<&str>) -> Result<()> {
    let content = card.render(id, name);
    let hash = files::document_hash(&content);
    if revision != Some(hash.as_str()) {
        files::write_document(root, IDENTITY, revision, &content)?;
    }
    Ok(())
}

pub(super) fn initialize(root: &Path, id: Uuid, name: &str) -> Result<()> {
    store(root, id, name, &Card, None)
}

fn recovery_dir(home: &NoEndingHome) -> std::path::PathBuf {
    home.data_dir.join("agent-card-recovery")
}

pub(super) fn remember(home: &NoEndingHome, root: &Path, id: Uuid) -> Result<()> {
    let Some((text, hash)) = files::read_document(root, IDENTITY)? else {
        return Ok(());
    };
    let dir = recovery_dir(home);
    if !dir.try_exists()? {
        fs::create_dir(&dir)?;
    }
    let file = format!("{id}.bak");
    let previous = files::read_document(&dir, &file)?.map(|(_, v)| v);
    if previous.as_deref() != Some(&hash) {
        files::write_document(&dir, &file, previous.as_deref(), &text)?;
    }
    Ok(())
}

fn recover(home: &NoEndingHome, root: &Path, id: Uuid) -> Result<Option<Card>> {
    let Some((text, _)) = files::read_document(root, IDENTITY)? else {
        return Ok(None);
    };
    if !text.starts_with("# 身份\n\n- 名称：")
        || !text.ends_with(&format!("\n- 智能体 ID：`{id}`\n"))
        || text.lines().count() != 4
    {
        return Ok(None);
    }
    let Some((backup, _)) = files::read_document(&recovery_dir(home), &format!("{id}.bak"))? else {
        return Ok(None);
    };
    if backup.lines().nth(2) != Some(format!("- 智能体 ID：`{id}`").as_str()) {
        return Err(other("名片备份与智能体 ID 不符，已保留原文件"));
    }
    Card::parse(&backup).map(Some)
}

pub(super) fn sync(
    home: &NoEndingHome,
    root: &Path,
    id: Uuid,
    name: &str,
    write: &mut super::IdentityWrite<'_>,
) -> Result<()> {
    let (mut card, rev) = load(root)?;
    if let Some((target, revision)) = write.expected {
        if target != id || rev.as_deref() != Some(revision) {
            return Err(other("名片已变化，请重新读取"));
        }
    }
    if let Some(recovered) = recover(home, root, id)? {
        card = recovered;
    }
    store(root, id, name, &card, rev.as_deref())?;
    write.published = true;
    remember(home, root, id)?;
    Ok(())
}

pub(super) fn inspect(root: &Path) -> CardStatus {
    match load(root) {
        Ok((_, revision)) => {
            let state = if revision.is_some() {
                "current"
            } else {
                "missing"
            };
            CardStatus { revision, state }
        }
        Err(_) => CardStatus {
            revision: None,
            state: "unavailable",
        },
    }
}

pub(super) fn inspect_project(root: &Path, id: Uuid, name: &str) -> Result<ProjectAgent> {
    let mut data = files::inspect(root);
    data.identity = Card.render(id, name);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_intro_and_positions_are_omitted_from_the_compact_card() {
        let id = Uuid::new_v4();
        let header = format!("# Quinn\n\n- 智能体 ID：`{id}`");
        let old = format!(
            "{header}\n- 当前职位：测试负责人\n{SPECIALTY}测试{OLD_INTRO}旧简介{CONTACTS}暂无公开会话。\n"
        );
        let compact = Card::parse(&old).unwrap().render(id, "Quinn");
        assert_eq!(compact, format!("{header}\n"));
        assert_eq!(Card::parse(&compact).unwrap().render(id, "Quinn"), compact);
        assert!(Card::parse(&old.replace(SPECIALTY, "随笔")).is_err());
    }
}
