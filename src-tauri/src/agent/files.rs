//! The archive files are the source of the content shown in the project.
use super::{preset, AgentFile, AgentPatch, AgentTemplateDocuments, ProjectAgent};
use crate::error::{other, AppError, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

const AGENTS: &str = "AGENTS.md";
const SOUL: &str = "SOUL.md";
const USER: &str = "USER.md";
const PEERS: &str = "PEERS.md";
const STANDARD_SOUL: &str = include_str!("templates/SOUL.md");
const HEARTBEAT: &str = "HEARTBEAT.md";
const CLAUDE: &str = "CLAUDE.md";
const PERSONAL_SPACE: &str = "personal";
const PERSONAL_SPACE_INITIALIZED: &str = ".personal-space-initialized";
pub(super) const STANDARD_ENTRY: &str = include_str!("templates/AGENTS.md");
pub(super) const STANDARD_HEARTBEAT: &str = include_str!("templates/HEARTBEAT.md");
const INTRO_LIMIT: usize = 200;

pub(super) fn excerpt(content: &str) -> String {
    let text = content.trim();
    if text.chars().nth(INTRO_LIMIT).is_some() {
        return text.chars().take(INTRO_LIMIT - 1).chain(['…']).collect();
    }
    content.to_owned()
}

pub(super) fn validate_intro(content: &str) -> Result<()> {
    if content.trim().chars().count() > INTRO_LIMIT {
        return Err(other(format!("名片简介不能超过 {INTRO_LIMIT} 字")));
    }
    Ok(())
}

pub(super) fn initialize_profile(root: &Path, documents: &AgentTemplateDocuments) -> Result<()> {
    if let Some(content) = &documents.user {
        create_document(root, USER, content)?;
    }
    if let Some(content) = &documents.peers {
        create_document(root, PEERS, content)?;
    }
    if let Some(content) = &documents.heartbeat {
        create_document(root, HEARTBEAT, content)?;
    }
    initialize(root, documents.agents.as_deref(), documents.soul.as_deref())
}

fn create_entry_points(root: &Path, guide: &str) -> Result<()> {
    create_missing_document(root, AGENTS, guide)?;
    create_missing_document(root, CLAUDE, "@AGENTS.md\n")
}

fn seed_heartbeat(root: &Path) -> Result<()> {
    create_missing_document(root, HEARTBEAT, STANDARD_HEARTBEAT)
}

/// Record installed defaults with the new archive registration. Explicit
/// template overrides are independent, even if they match an old default.
pub(super) fn record_created_defaults(
    tx: &rusqlite::Transaction<'_>,
    id: uuid::Uuid,
    documents: &AgentTemplateDocuments,
    is_preset: bool,
) -> Result<()> {
    let record = |field: preset::Field, supplied: Option<&str>, default: &str| -> Result<()> {
        let desired = preset::fingerprint(default);
        let installed = if supplied.is_none_or(|text| preset::fingerprint(text) == desired) {
            desired
        } else {
            // No shipped value was applied. Keep the field out of legacy detection.
            String::new()
        };
        tx.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2)",
            [field.key(id), installed],
        )?;
        Ok(())
    };
    record(preset::Guide, documents.agents.as_deref(), STANDARD_ENTRY)?;
    record(
        preset::Heartbeat,
        documents.heartbeat.as_deref(),
        STANDARD_HEARTBEAT,
    )?;
    if is_preset {
        record(
            preset::ProfileSoul,
            None,
            documents.soul.as_deref().unwrap_or_default(),
        )?;
        record(
            preset::Specialty,
            None,
            documents.specialty.as_deref().unwrap_or_default(),
        )?;
        record(
            preset::Intro,
            None,
            documents.intro.as_deref().unwrap_or_default(),
        )?;
    } else {
        record(preset::Soul, documents.soul.as_deref(), STANDARD_SOUL)?;
    }
    Ok(())
}

pub(super) fn refresh_defaults(
    db: &crate::storage::Db,
    id: uuid::Uuid,
    root: &Path,
    is_preset: bool,
) -> Result<()> {
    create_entry_points(root, STANDARD_ENTRY)?;
    seed_heartbeat(root)?;
    refresh_document(db, id, root, preset::Guide, STANDARD_ENTRY)?;
    refresh_document(db, id, root, preset::Heartbeat, STANDARD_HEARTBEAT)?;
    if !is_preset {
        refresh_document(db, id, root, preset::Soul, STANDARD_SOUL)?;
    }
    Ok(())
}

pub(super) fn refresh_profile_defaults(
    db: &crate::storage::Db,
    id: uuid::Uuid,
    root: &Path,
    soul: &str,
    intro: &str,
) -> Result<()> {
    refresh_document(db, id, root, preset::ProfileSoul, soul)?;
    if !super::card::refresh_preset(db, id, root, intro)? {
        refresh_document(db, id, root, preset::Intro, intro)?;
    }
    Ok(())
}

fn refresh_document(
    db: &crate::storage::Db,
    id: uuid::Uuid,
    root: &Path,
    field: preset::Field,
    desired: &str,
) -> Result<()> {
    let Some((bytes, revision)) = read_document_bytes(root, field.name())? else {
        return Ok(());
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(());
    };
    field.refresh(db, id, text, desired, || {
        save_document(root, field.name(), &revision, desired)
    })
}

pub(super) fn seed_personal_space(root: &Path) -> Result<()> {
    // Keep provisioning state outside the agent-owned space so removing its
    // files or the whole directory does not trigger a later restore.
    match fs::symlink_metadata(root.join(PERSONAL_SPACE_INITIALIZED)) {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let personal = root.join(PERSONAL_SPACE);
    match fs::create_dir(&personal) {
        Ok(()) => {
            if let Err(error) = create_document(
                &personal,
                "README.md",
                include_str!("templates/personal/README.md"),
            ) {
                let _ = fs::remove_dir(&personal);
                return Err(error.into());
            }
            create_document(
                &personal,
                "WORK.md",
                include_str!("templates/personal/WORK.md"),
            )?;
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    Ok(create_document(root, PERSONAL_SPACE_INITIALIZED, "")?)
}

pub(super) fn read_document_bytes(root: &Path, name: &str) -> Result<Option<(Vec<u8>, String)>> {
    let path = root.join(name);
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(metadata) if !metadata.is_dir() => return Err(other("智能体档案目录不可用")),
        Ok(_) => {}
    }
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(metadata) if !metadata.is_file() => return Err(other(format!("{name} 必须是普通文件"))),
        Ok(_) => {}
    }
    let instructions = fs::read(&path)?;
    let revision = document_hash(&instructions);
    Ok(Some((instructions, revision)))
}

pub(crate) fn read_document(root: &Path, name: &str) -> Result<Option<(String, String)>> {
    read_document_bytes(root, name)?
        .map(|(bytes, revision)| {
            Ok((
                String::from_utf8(bytes)
                    .map_err(|_| other(format!("{name} 不是有效的 UTF-8 文件")))?,
                revision,
            ))
        })
        .transpose()
}

pub fn inspect(root: &Path) -> ProjectAgent {
    let (intro, specialty, contacts) = super::card::inspect(root);
    ProjectAgent {
        agents: inspect_document(root, AGENTS),
        soul: inspect_document(root, SOUL),
        heartbeat: inspect_document(root, HEARTBEAT),
        user: inspect_document(root, USER),
        peers: inspect_document(root, PEERS),
        intro,
        specialty,
        contacts,
        positions: Vec::new(),
        identity: String::new(),
    }
}

fn inspect_document(root: &Path, name: &str) -> AgentFile {
    match read_document(root, name) {
        Ok(Some((content, revision))) => AgentFile {
            content,
            revision: Some(revision),
            state: "current",
        },
        result => AgentFile {
            content: String::new(),
            revision: None,
            state: if result.is_err() {
                "unavailable"
            } else {
                "missing"
            },
        },
    }
}

pub(super) fn initialize(root: &Path, agents: Option<&str>, soul: Option<&str>) -> Result<()> {
    create_entry_points(root, agents.unwrap_or(STANDARD_ENTRY))?;
    create_missing_document(root, SOUL, soul.unwrap_or(STANDARD_SOUL))?;
    seed_heartbeat(root)?;
    seed_personal_space(root)
}

fn create_document(root: &Path, name: &str, content: &str) -> std::io::Result<()> {
    create_document_bytes(root, name, content.as_bytes())
}

fn create_missing_document(root: &Path, name: &str, content: &str) -> Result<()> {
    match create_document(root, name, content) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => Ok(result?),
    }
}

fn create_document_bytes(root: &Path, name: &str, content: &[u8]) -> std::io::Result<()> {
    let path = root.join(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(error) = file.write_all(content).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(())
}

pub(crate) fn document_hash(content: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(content))
}

pub(crate) fn write_document(
    root: &Path,
    name: &str,
    previous: Option<&str>,
    content: &str,
) -> Result<()> {
    match previous {
        Some(revision) => save_document(root, name, revision, content),
        None => {
            let temporary = format!(".{name}-{}.tmp", crate::storage::new_id());
            create_document(root, &temporary, content)?;
            let staged = root.join(temporary);
            let result = match fs::hard_link(&staged, root.join(name)) {
                Err(error) if error.kind() == ErrorKind::Unsupported => {
                    create_document(root, name, content)
                }
                result => result,
            };
            let _ = fs::remove_file(staged);
            Ok(result?)
        }
    }
}

pub(super) fn save(root: &Path, revision: Option<&str>, patch: AgentPatch) -> Result<()> {
    let (name, content) = match patch {
        AgentPatch::Agents { content } => (AGENTS, content),
        AgentPatch::Soul { content } => (SOUL, content),
        AgentPatch::Heartbeat { content } => (HEARTBEAT, content),
        AgentPatch::User { content } => (USER, content),
        AgentPatch::Peers { content } => (PEERS, content),
        AgentPatch::Intro { .. } | AgentPatch::Card { .. } => {
            return Err(other("名片必须通过智能体身份更新"))
        }
    };
    match write_document(root, name, revision, &content) {
        Err(AppError::Io(error)) if error.kind() == ErrorKind::AlreadyExists => {
            Err(other(format!("{name} 已变化，请重新读取")))
        }
        result => result,
    }
}

fn save_document(root: &Path, name: &str, revision: &str, content: &str) -> Result<()> {
    let path = root.join(name);
    let temporary = root.join(format!(".{name}-{}.tmp", crate::storage::new_id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::set_permissions(&temporary, fs::symlink_metadata(&path)?.permissions())?;
        crate::platform::file_lock::publish(&temporary, &path, || {
            if !read_document_bytes(root, name)?.is_some_and(|(_, current)| current == revision) {
                return Err(other(format!("{name} 已变化，请重新读取")));
            }
            Ok(())
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
