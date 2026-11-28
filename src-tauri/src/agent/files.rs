//! The archive files are the source of the content shown in the project.
use super::{Agent, AgentFile, AgentPatch, ExtractionAgentProfile, ProjectAgent};
use crate::error::{other, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

const AGENTS: &str = "AGENTS.md";
const SOUL: &str = "SOUL.md";
const ROLE: &str = "ROLE.md";
const USER: &str = "USER.md";
const INTRO: &str = "INTRO.md";
const IDENTITY: &str = "IDENTITY.md";
const CLAUDE: &str = "CLAUDE.md";
const STANDARD_ENTRY: &str = include_str!("templates/AGENTS.md");

pub(super) fn read_intro(root: &Path) -> String {
    inspect_document(root, INTRO).content
}

pub(super) fn seed_intro(root: &Path, content: &str) -> Result<()> {
    Ok(create_document(root, INTRO, content)?)
}

pub(super) fn extraction_profile(root: &Path, agent: Agent) -> Result<ExtractionAgentProfile> {
    let read = |file| -> Result<String> {
        Ok(read_document(root, file)?.map_or_else(String::new, |(content, _)| content))
    };
    Ok(ExtractionAgentProfile {
        agent,
        soul: read(SOUL)?,
        role: read(ROLE)?,
    })
}

fn read_document(root: &Path, name: &str) -> Result<Option<(String, String)>> {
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
    let instructions = fs::read_to_string(&path)?;
    let revision = format!("{:x}", Sha256::digest(instructions.as_bytes()));
    Ok(Some((instructions, revision)))
}

pub fn inspect(root: &Path) -> ProjectAgent {
    let agents = inspect_document(root, AGENTS);
    ProjectAgent {
        guide_is_default: agents.content == STANDARD_ENTRY,
        claude_md_missing: matches!(
            fs::symlink_metadata(root.join(CLAUDE)),
            Err(error) if error.kind() == ErrorKind::NotFound
        ),
        agents,
        soul: inspect_document(root, SOUL),
        role: inspect_document(root, ROLE),
        user: inspect_document(root, USER),
        intro: inspect_document(root, INTRO),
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

pub fn initialize(root: &Path, soul: Option<&str>, role: Option<&str>) -> Result<()> {
    if let Some((content, revision)) = read_document(root, AGENTS)? {
        if content != STANDARD_ENTRY {
            save_document(root, AGENTS, &revision, STANDARD_ENTRY)?;
        }
    }
    for (name, content) in [
        (AGENTS, STANDARD_ENTRY),
        (SOUL, soul.unwrap_or(include_str!("templates/SOUL.md"))),
        (ROLE, role.unwrap_or_default()),
        (CLAUDE, "@AGENTS.md\n"),
    ] {
        match create_document(root, name, content) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub(super) fn sync_identity(root: &Path, id: &str, name: &str) -> Result<()> {
    let name = name.replace(['\r', '\n'], " ");
    let content = format!("# 身份\n\n- 名称：{name}\n- 智能体 ID：`{id}`\n");
    match read_document(root, IDENTITY)? {
        Some((current, _)) if current == content => Ok(()),
        Some((_, revision)) => save_document(root, IDENTITY, &revision, &content),
        None => Ok(create_document(root, IDENTITY, &content)?),
    }
}

fn create_document(root: &Path, name: &str, content: &str) -> std::io::Result<()> {
    let path = root.join(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(error) = file
        .write_all(content.as_bytes())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(())
}

pub fn save(root: &Path, revision: &str, patch: AgentPatch) -> Result<()> {
    let (name, content) = match patch {
        AgentPatch::Agents { content } => (AGENTS, content),
        AgentPatch::Soul { content } => (SOUL, content),
        AgentPatch::Role { content } => (ROLE, content),
    };
    save_document(root, name, revision, &content)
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
        if !read_document(root, name)?.is_some_and(|(_, current)| current == revision) {
            return Err(other(format!("{name} 已变化，请重新读取")));
        }
        fs::set_permissions(&temporary, fs::symlink_metadata(&path)?.permissions())?;
        fs::rename(&temporary, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
