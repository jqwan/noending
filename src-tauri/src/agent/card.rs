//! IDENTITY.md is the single public document. Its specialty, introduction and
//! explicitly published contacts are editable. Names, membership, roles and access
//! always come from live registrations, never from text in a profile.
use super::{files, AgentCard, AgentFile, CardContact, ProjectAgent, Team, TeamPosition};
use crate::{
    error::{other, Result},
    storage::Db,
    workspace::home::NoEndingHome,
};
use rusqlite::Connection;
use std::{collections::HashSet, fs, path::Path};
use uuid::Uuid;

const IDENTITY: &str = "IDENTITY.md";
const LEGACY: &str = "INTRO.md";
const SPECIALTY: &str = "- 职业专长：";
const INTRO: &str = "\n\n## 简介\n\n";
const CONTACTS: &str = "\n\n## 联系会话\n\n";

#[derive(Default)]
struct Card {
    specialty: String,
    intro: String,
    contacts: Vec<CardContact>,
    positions: Vec<String>,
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
        for title in &self.positions {
            text.push_str(&format!("\n- 当前职位：{}", single_line(title)));
        }
        if !self.specialty.is_empty() {
            text.push_str(&format!("\n{SPECIALTY}{}", self.specialty));
        }
        text.push_str(INTRO);
        text.push_str(&self.intro);
        text.push_str(CONTACTS);
        if self.contacts.is_empty() {
            text.push_str("暂无公开会话。\n");
        } else {
            for (i, c) in self.contacts.iter().enumerate() {
                if i > 0 {
                    text.push('\n');
                }
                let default = if c.is_default { "（默认）" } else { "" };
                text.push_str(&format!(
                    "### {}{default}\n\n- 会话 ID：`{}`\n- 分工：{}\n",
                    c.label, c.session_id, c.responsibility
                ));
            }
        }
        text
    }

    fn parse(text: &str) -> Result<Self> {
        let malformed = || other("IDENTITY.md 格式异常，已保留原文件");
        let (head, body) = text.split_once(INTRO).ok_or_else(malformed)?;
        let (intro, entries) = body.rsplit_once(CONTACTS).ok_or_else(malformed)?;
        let mut specialties = head.lines().filter_map(|s| s.strip_prefix(SPECIALTY));
        let specialty = specialties.next().unwrap_or_default();
        if specialties.next().is_some() {
            return Err(malformed());
        }
        validate_specialty(specialty)?;
        let positions = head
            .lines()
            .filter_map(|s| s.strip_prefix("- 当前职位：").map(str::to_owned))
            .collect();
        let mut contacts = Vec::new();
        if entries.trim_end() != "暂无公开会话。" {
            for row in entries.trim_end_matches('\n').split("\n\n### ") {
                let row = if contacts.is_empty() {
                    row.strip_prefix("### ").ok_or_else(malformed)?
                } else {
                    row
                };
                let (title, data) = row.split_once("\n\n- 会话 ID：`").ok_or_else(malformed)?;
                let (id, duty) = data.split_once("`\n- 分工：").ok_or_else(malformed)?;
                let label = title.strip_suffix("（默认）");
                contacts.push(CardContact {
                    session_id: id.to_owned(),
                    label: label.unwrap_or(title).to_owned(),
                    responsibility: duty.to_owned(),
                    is_default: label.is_some(),
                });
            }
            normalize(&mut contacts)?;
        }
        Ok(Self {
            specialty: specialty.trim().into(),
            intro: intro.to_owned(),
            positions,
            contacts,
        })
    }
}

fn normalize(contacts: &mut [CardContact]) -> Result<()> {
    let mut seen = HashSet::new();
    let mut defaults = 0;
    for c in contacts.iter_mut() {
        c.label = c.label.trim().to_owned();
        c.responsibility = c.responsibility.trim().to_owned();
        let valid = |value: &str, limit| {
            !value.is_empty()
                && value.chars().count() <= limit
                && !value.chars().any(char::is_control)
        };
        if !valid(&c.label, 32) || c.label.ends_with("（默认）") || !valid(&c.responsibility, 120)
        {
            return Err(other(
                "请填写公开名称（1 至 32 字）与分工（1 至 120 字），各限一行。默认标记由系统添加。",
            ));
        }
        if !valid(&c.session_id, 128)
            || c.session_id.contains('`')
            || !seen.insert(c.session_id.clone())
        {
            return Err(other("会话 ID 无效或重复"));
        }
        defaults += usize::from(c.is_default);
    }
    if defaults > 1 {
        return Err(other("只能设置一个默认联系会话"));
    }
    if let Some(first) = contacts.first_mut() {
        if defaults == 0 {
            first.is_default = true;
        }
        contacts.sort_by_key(|c| !c.is_default);
    }
    Ok(())
}

fn eligible(conn: &Connection, id: Uuid, session: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions s
         JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id
         JOIN workspace_paths w ON w.id=a.workspace_path_id AND w.project_id=a.project_id
         JOIN projects p ON p.id=a.project_id
         WHERE a.agent_id=?1 AND s.id=?2 AND s.archived_at IS NULL AND p.visibility='normal')",
        (id.to_string(), session),
        |r| r.get(0),
    )?)
}

fn active(conn: &Connection, id: Uuid, contacts: &mut Vec<CardContact>) -> Result<()> {
    let mut kept = Vec::new();
    for c in contacts.drain(..) {
        if eligible(conn, id, &c.session_id)? {
            kept.push(c);
        }
    }
    normalize(&mut kept)?;
    *contacts = kept;
    Ok(())
}

fn titles(teams: &[Team], id: Uuid, visible: impl Fn(&TeamPosition) -> bool) -> Vec<String> {
    teams
        .iter()
        .flat_map(|team| {
            team.positions
                .iter()
                .map(move |p| (&team.content.labels, p))
        })
        .filter(|(_, p)| p.members.contains(&id) && visible(p))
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

// A partially migrated profile remains readable. Never reimport a stale legacy
// introduction over an already published card.
fn load(root: &Path) -> Result<(Card, Option<String>)> {
    let current = files::read_document(root, IDENTITY)?;
    if let Some((text, revision)) = &current {
        if text.contains(INTRO) {
            return Ok((Card::parse(text)?, Some(revision.clone())));
        }
        if !text.starts_with("# 身份\n\n- 名称：")
            || text.lines().count() != 4
            || !text.contains("\n- 智能体 ID：")
        {
            return Err(other("IDENTITY.md 不是标准的旧身份文件，已保留原文"));
        }
    }
    let intro = files::read_document(root, LEGACY)?
        .map(|(s, _)| s)
        .unwrap_or_default();
    Ok((
        Card {
            intro,
            ..Default::default()
        },
        current.map(|(_, r)| r),
    ))
}

fn store(root: &Path, id: Uuid, name: &str, card: &Card, revision: Option<&str>) -> Result<()> {
    let content = card.render(id, name);
    let hash = files::document_hash(&content);
    if revision != Some(hash.as_str()) {
        files::write_document(root, IDENTITY, revision, &content)?;
    }
    Ok(())
}

pub(super) fn initialize(
    root: &Path,
    id: Uuid,
    name: &str,
    intro: &str,
    specialty: &str,
) -> Result<()> {
    files::validate_intro(intro)?;
    validate_specialty(specialty)?;
    store(
        root,
        id,
        name,
        &Card {
            intro: intro.into(),
            specialty: specialty.trim().into(),
            ..Default::default()
        },
        None,
    )
}

// Some older builds rewrite IDENTITY.md unconditionally when starting. Keep
// one recovery copy outside the archive and only consult it for an exact
// generated legacy header of the same agent, with no legacy intro to import.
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
        || files::read_document(root, LEGACY)?.is_some()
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
    positions: Option<Vec<String>>,
    conn: &Connection,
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
    if let Some(names) = positions {
        card.positions = names;
    }
    // Archiving a contact withdraws it from the public document. Restoring a
    // session must never silently republish it. Archiving the whole profile
    // only hides the card from the directory, preserving its configuration.
    let mut retained = Vec::new();
    for c in card.contacts {
        if conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions s
               JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id
               JOIN workspace_paths w ON w.id=a.workspace_path_id AND w.project_id=a.project_id
               WHERE a.agent_id=?1 AND s.id=?2 AND s.archived_at IS NULL)",
            (id.to_string(), &c.session_id),
            |row| row.get::<_, bool>(0),
        )? {
            retained.push(c);
        }
    }
    normalize(&mut retained)?;
    card.contacts = retained;
    store(root, id, name, &card, rev.as_deref())?;
    write.published = true;
    remember(home, root, id)?;
    finish_intro_migration(root, id, name, &card)
}

// A crash after publishing the card can leave the old file behind. Retire
// only an exact duplicate, before a preset refresh changes the comparison.
fn finish_intro_migration(root: &Path, id: Uuid, name: &str, card: &Card) -> Result<()> {
    if let Some((bytes, legacy_rev)) = files::read_document_bytes(root, LEGACY)? {
        if bytes == card.intro.as_bytes()
            && files::read_document(root, IDENTITY)?
                .is_some_and(|(s, _)| s == card.render(id, name))
            && files::read_document_bytes(root, LEGACY)?.is_some_and(|(_, r)| r == legacy_rev)
        {
            fs::remove_file(root.join(LEGACY))?;
        }
    }
    Ok(())
}

pub(super) fn inspect(root: &Path) -> (AgentFile, String, Vec<CardContact>) {
    match load(root) {
        Ok((card, revision)) => {
            let state = if revision.is_some() {
                "current"
            } else {
                "missing"
            };
            (
                AgentFile {
                    content: card.intro,
                    revision,
                    state,
                },
                card.specialty,
                card.contacts,
            )
        }
        Err(_) => (
            AgentFile {
                content: String::new(),
                revision: None,
                state: "unavailable",
            },
            String::new(),
            Vec::new(),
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
        data.positions = titles(&team.teams, id, |_| true);
    }
    active(&db.read(), id, &mut data.contacts)?;
    data.identity = Card {
        specialty: data.specialty.clone(),
        intro: data.intro.content.clone(),
        contacts: data.contacts.clone(),
        positions: data.positions.clone(),
    }
    .render(id, name);
    Ok(data)
}

pub(super) fn project_public(
    db: &Db,
    home: &NoEndingHome,
    root: &Path,
    id: Uuid,
    name: String,
    access: &crate::cli::access::Access,
) -> Result<AgentCard> {
    let (intro, specialty, mut contacts) = inspect(root);
    active(&db.read(), id, &mut contacts)?;
    let teams = super::list_teams_locked(db, home)?;
    let positions = titles(&teams.teams, id, |p| {
        crate::cli::team::position_visible(access, p)
    });
    Ok(AgentCard {
        agent: super::Agent { id, name },
        specialty,
        intro: files::excerpt(&intro.content),
        revision: intro.revision,
        positions,
        contacts,
    })
}

pub(super) struct Edit {
    pub intro: String,
    pub specialty: Option<String>,
    pub contacts: Option<Vec<CardContact>>,
}

pub(super) fn edit(
    db: &Db,
    home: &NoEndingHome,
    root: &Path,
    id: Uuid,
    revision: Option<&str>,
    patch: Edit,
    actor: Option<&str>,
) -> Result<()> {
    files::validate_intro(&patch.intro)?;
    let (mut card, current) = load(root)?;
    if current.as_deref() != revision {
        return Err(other("名片已变化，请重新读取"));
    }
    if let Some(specialty) = patch.specialty {
        validate_specialty(&specialty)?;
        card.specialty = specialty.trim().into();
    }
    card.positions = if super::workspace_team_path(home).try_exists()? {
        titles(&super::list_teams_locked(db, home)?.teams, id, |_| true)
    } else {
        vec![]
    };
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
        if !eligible(&conn, id, session)? {
            return Err(other("当前会话不能修改该名片"));
        }
    }
    if let Some(mut entries) = patch.contacts {
        normalize(&mut entries)?;
        for c in &entries {
            if !eligible(&conn, id, &c.session_id)? {
                return Err(other("只能公开当前智能体档案下未归档的会话"));
            }
        }
        card.contacts = entries;
    }
    card.intro = patch.intro;
    store(root, id, &name, &card, revision)?;
    if let Err(error) = remember(home, root, id) {
        eprintln!("[noending] could not save recovery copy for {id}: {error}");
    }
    Ok(())
}

pub(super) fn refresh_preset(db: &Db, id: Uuid, root: &Path, desired: &str) -> Result<bool> {
    refresh_field(db, id, root, super::preset::Intro, desired, |card| {
        &mut card.intro
    })
}

pub(super) fn refresh_specialty(db: &Db, id: Uuid, root: &Path, desired: &str) -> Result<()> {
    validate_specialty(desired)?;
    refresh_field(
        db,
        id,
        root,
        super::preset::Specialty,
        desired.trim(),
        |card| &mut card.specialty,
    )?;
    Ok(())
}

fn refresh_field(
    db: &Db,
    id: Uuid,
    root: &Path,
    field: super::preset::Field,
    desired: &str,
    value: fn(&mut Card) -> &mut String,
) -> Result<bool> {
    let Some((text, revision)) = files::read_document(root, IDENTITY)? else {
        return Ok(false);
    };
    if !text.contains(INTRO) {
        return Ok(false);
    }
    let mut card = Card::parse(&text)?;
    let current = value(&mut card).clone();
    field.refresh(db, id, &current, desired, || {
        let name = text
            .lines()
            .next()
            .and_then(|s| s.strip_prefix("# "))
            .ok_or_else(|| other("名片标题无效"))?;
        finish_intro_migration(root, id, name, &card)?;
        *value(&mut card) = desired.into();
        store(root, id, name, &card, Some(&revision))
    })?;
    Ok(true)
}

pub(super) fn positions(teams: &[Team], id: Uuid) -> Vec<String> {
    titles(teams, id, |_| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specialty_updates_only_untouched_fields_and_cannot_inject_positions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let db = Db::open(&root.join("db")).unwrap();
        let id = Uuid::new_v4();
        let card = Card {
            specialty: String::new(),
            intro: "仅供联系\n- 职业专长：这是简介的一部分".into(),
            positions: vec!["项目负责人 · 演示".into()],
            contacts: vec![CardContact {
                session_id: "test-session".into(),
                label: "技术交流".into(),
                responsibility: "复核改动".into(),
                is_default: true,
            }],
        };
        store(root, id, "A", &card, None).unwrap();
        for invalid in ["测试\n- 当前职位：总负责人", "a\u{2028}b", &"字".repeat(81)] {
            assert!(refresh_specialty(&db, id, root, invalid).is_err());
        }
        let original = card.render(id, "A");
        for specialty in ["字".repeat(80).as_str(), "跨平台测试"] {
            refresh_specialty(&db, id, root, specialty).unwrap();
            let (saved, _) = load(root).unwrap();
            assert_eq!(saved.specialty, specialty);
            let expected = original.replacen(INTRO, &format!("\n{SPECIALTY}{specialty}{INTRO}"), 1);
            assert_eq!(saved.render(id, "A"), expected);
        }
        let (_, revision) = load(root).unwrap();
        store(root, id, "A", &card, revision.as_deref()).unwrap();
        refresh_specialty(&db, id, root, "新版专长").unwrap();
        assert_eq!(load(root).unwrap().0.render(id, "A"), original);
    }
}
