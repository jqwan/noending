//! IDENTITY.md stores only stable public fields. Contacts come from live records.
use super::{files, CardStatus, ProjectAgent, Team};
use crate::{
    error::{other, Result},
    storage::Db,
    workspace::home::NoEndingHome,
};
use std::{fs, path::Path};
use uuid::Uuid;

const IDENTITY: &str = "IDENTITY.md";
const SPECIALTY: &str = "- 职业专长：";
const OLD_INTRO: &str = "\n\n## 简介\n\n";
const CONTACTS: &str = "\n\n## 联系会话\n\n";

#[derive(Default)]
struct Card {
    specialty: String,
}

fn single_line(value: &str) -> String {
    value.replace(['\r', '\n'], " ")
}

pub(super) fn validate_specialty(value: &str) -> Result<()> {
    if value.trim().chars().count() > 80
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(other("职业专长限一行，最多 80 字"));
    }
    Ok(())
}

impl Card {
    fn render(&self, id: Uuid, name: &str) -> String {
        let mut text = format!("# {}\n\n- 智能体 ID：`{id}`", single_line(name));
        if !self.specialty.is_empty() {
            text.push_str(&format!("\n{SPECIALTY}{}", self.specialty));
        }
        text.push('\n');
        text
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
        let mut specialties = head.lines().filter_map(|s| s.strip_prefix(SPECIALTY));
        let specialty = specialties.next().unwrap_or_default();
        if specialties.next().is_some() {
            return Err(malformed());
        }
        validate_specialty(specialty)?;
        Ok(Self {
            specialty: specialty.trim().into(),
        })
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

fn titles(teams: &[Team], id: Uuid) -> Vec<String> {
    teams
        .iter()
        .flat_map(|team| {
            team.positions
                .iter()
                .map(move |p| (&team.content.labels, p))
        })
        .filter(|(_, p)| p.members.contains(&id))
        .map(|(labels, p)| {
            let name = &p.role.content.name;
            match p.kind {
                super::TeamPositionKind::ProjectLead | super::TeamPositionKind::TaskLead => {
                    format!("{} · {name}", labels.position(p.kind))
                }
                _ => name.clone(),
            }
        })
        .collect()
}

// Only used when identifying a manually provisioned starter prior to its first upgrade.
pub(super) fn matches_old_starter(root: &Path, hash: &str) -> bool {
    files::read_document(root, IDENTITY)
        .ok()
        .flatten()
        .is_some_and(|(text, _)| {
            Card::parse(&text).is_ok()
                && text
                    .rsplit_once(CONTACTS)
                    .and_then(|(profile, _)| profile.split_once(OLD_INTRO))
                    .is_some_and(|(_, old)| super::preset::fingerprint(old) == hash)
        })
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
    Ok((Card::default(), current.map(|(_, r)| r)))
}

fn store(root: &Path, id: Uuid, name: &str, card: &Card, revision: Option<&str>) -> Result<()> {
    let content = card.render(id, name);
    let hash = files::document_hash(&content);
    if revision != Some(hash.as_str()) {
        files::write_document(root, IDENTITY, revision, &content)?;
    }
    Ok(())
}

pub(super) fn initialize(root: &Path, id: Uuid, name: &str, specialty: &str) -> Result<()> {
    validate_specialty(specialty)?;
    store(
        root,
        id,
        name,
        &Card {
            specialty: specialty.trim().into(),
        },
        None,
    )
}

// Some older builds rewrite IDENTITY.md unconditionally when starting. Keep
// one recovery copy outside the archive and only consult it for an exact
// generated legacy header of the same agent. Old standalone introductions
// are no longer read and must not prevent restoration of the specialty.
// A missing or manually edited file is never interpreted as a downgrade.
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

pub(super) fn inspect(root: &Path) -> (CardStatus, String) {
    match load(root) {
        Ok((card, revision)) => {
            let state = if revision.is_some() {
                "current"
            } else {
                "missing"
            };
            (CardStatus { revision, state }, card.specialty)
        }
        Err(_) => (
            CardStatus {
                revision: None,
                state: "unavailable",
            },
            String::new(),
        ),
    }
}

pub(super) fn inspect_project(
    db: &Db,
    home: &NoEndingHome,
    root: &Path,
    id: Uuid,
    name: &str,
) -> Result<ProjectAgent> {
    let mut data = files::inspect(root);
    if super::workspace_team_path(home).try_exists()? {
        let team = super::list_teams_locked(db, home)?;
        data.positions = titles(&team.teams, id);
    }
    data.identity = Card {
        specialty: data.specialty.clone(),
    }
    .render(id, name);
    Ok(data)
}

pub(super) fn edit(
    db: &Db,
    home: &NoEndingHome,
    root: &Path,
    id: Uuid,
    revision: Option<&str>,
    specialty: String,
    actor: Option<&str>,
) -> Result<()> {
    let (mut card, current) = load(root)?;
    if current.as_deref() != revision {
        return Err(other("名片已变化，请重新读取"));
    }
    validate_specialty(&specialty)?;
    card.specialty = specialty.trim().into();
    let mut writer = db.write();
    let conn = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let name: String = conn
        .query_row(
            "SELECT p.name FROM projects p JOIN project_agents a ON a.project_id=p.id
           WHERE a.agent_id=?1 AND p.visibility='normal'",
            [id.to_string()],
            |r| r.get(0),
        )
        .map_err(|_| other("智能体不可用或已归档"))?;
    if let Some(session) = actor {
        if super::session_agent_id_conn(&conn, session)? != Some(id)
            || !super::valid_contact_directory(&conn, home, session)?
        {
            return Err(other("当前会话不能修改该名片"));
        }
    }
    store(root, id, &name, &card, revision)?;
    if let Err(error) = remember(home, root, id) {
        eprintln!("[noending] could not save recovery copy for {id}: {error}");
    }
    Ok(())
}

pub(super) fn refresh_specialty(db: &Db, id: Uuid, root: &Path, desired: &str) -> Result<()> {
    validate_specialty(desired)?;
    let Some((text, revision)) = files::read_document(root, IDENTITY)? else {
        return Ok(());
    };
    if text.starts_with("# 身份\n\n- 名称：") {
        return Ok(());
    }
    let mut card = Card::parse(&text)?;
    let current = card.specialty.clone();
    super::preset::Specialty.refresh(db, id, &current, desired.trim(), || {
        let name = text
            .lines()
            .next()
            .and_then(|s| s.strip_prefix("# "))
            .ok_or_else(|| other("名片标题无效"))?;
        card.specialty = desired.trim().into();
        store(root, id, name, &card, Some(&revision))
    })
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
        assert_eq!(compact, format!("{header}\n{SPECIALTY}测试\n"));
        assert_eq!(Card::parse(&compact).unwrap().render(id, "Quinn"), compact);
        assert!(Card::parse(&compact.replace(SPECIALTY, "随笔")).is_err());
    }

    #[test]
    fn specialty_updates_only_untouched_fields_and_cannot_inject_positions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let db = Db::open(&root.join("db")).unwrap();
        let id = Uuid::new_v4();
        let card = Card::default();
        store(root, id, "A", &card, None).unwrap();
        for invalid in ["测试\n- 当前职位：总负责人", "a\u{2028}b", &"字".repeat(81)] {
            assert!(refresh_specialty(&db, id, root, invalid).is_err());
        }
        let original = card.render(id, "A");
        for specialty in ["字".repeat(80).as_str(), "跨平台测试"] {
            refresh_specialty(&db, id, root, specialty).unwrap();
            let (saved, _) = load(root).unwrap();
            assert_eq!(saved.specialty, specialty);
            let expected = format!("{}{SPECIALTY}{specialty}\n", original);
            assert_eq!(saved.render(id, "A"), expected);
        }
        let (_, revision) = load(root).unwrap();
        store(root, id, "A", &card, revision.as_deref()).unwrap();
        refresh_specialty(&db, id, root, "新版专长").unwrap();
        assert_eq!(load(root).unwrap().0.render(id, "A"), original);
    }
}
