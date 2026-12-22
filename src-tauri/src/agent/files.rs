//! The archive files are the source of the content shown in the project.
use super::{preset, AgentFile, AgentPatch, AgentTemplateDocuments, ProjectAgent};
use crate::error::{other, AppError, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

use preset::GUIDE_NAME as AGENTS;
const CLAUDE: &str = "CLAUDE.md";
pub(super) const STANDARD_ENTRY: &str = include_str!("templates/AGENTS.md");
pub(super) fn initialize(root: &Path, guide: Option<&str>) -> Result<()> {
    create_missing_document(root, AGENTS, guide.unwrap_or(STANDARD_ENTRY))?;
    create_missing_document(root, CLAUDE, "@AGENTS.md\n")
}

/// Record installed defaults with the new archive registration. Explicit
/// template overrides are independent, even if they match an old default.
pub(super) fn record_created_defaults(
    tx: &rusqlite::Transaction<'_>,
    id: uuid::Uuid,
    documents: &AgentTemplateDocuments,
) -> Result<()> {
    let desired = preset::fingerprint(STANDARD_ENTRY);
    let installed = if documents
        .agents
        .as_deref()
        .is_none_or(|text| preset::fingerprint(text) == desired)
    {
        desired
    } else {
        String::new()
    };
    tx.execute(
        "INSERT INTO settings(key,value) VALUES(?1,?2)",
        [preset::guide_key(id), installed],
    )?;
    Ok(())
}

pub(super) fn refresh_defaults(db: &crate::storage::Db, id: uuid::Uuid, root: &Path) -> Result<()> {
    initialize(root, None)?;
    let Some((text, revision)) = read_document(root, AGENTS)? else {
        return Ok(());
    };
    preset::refresh(db, id, &text, STANDARD_ENTRY, || {
        save_document(root, AGENTS, &revision, STANDARD_ENTRY)
    })
}

/// Retire only exact NoEnding output in a validated, locked archive. Leave
/// custom files, directories and symlinks alone.
pub(super) fn retire_generated_files(root: &Path, id: uuid::Uuid, name: &str) -> Result<()> {
    let display = name.replace(['\r', '\n'], " ");
    let generated = format!("# {display}\n\n- 智能体 ID：`{id}`\n");
    for (file, expected) in [
        ("IDENTITY.md", generated.as_str()),
        (".personal-space-initialized", ""),
    ] {
        let path = root.join(file);
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == expected.len() as u64)
            && fs::read(&path)? == expected.as_bytes()
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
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
    ProjectAgent {
        agents: inspect_document(root, AGENTS),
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
    let AgentPatch::Agents { content } = patch;
    let name = AGENTS;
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
