//! The archive files are the source of the content shown in the project.
use super::{preset, AgentFile, ProjectAgent};
use crate::error::{other, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

use preset::GUIDE_NAME as AGENTS;
const CLAUDE: &str = "CLAUDE.md";
pub(super) const STANDARD_ENTRY: &str = include_str!("templates/AGENTS.md");
pub(super) fn initialize(root: &Path, guide: &str) -> Result<()> {
    create_missing_document(root, AGENTS, guide)?;
    create_missing_document(root, CLAUDE, "@AGENTS.md\n")
}

/// Only a copy of the generic guide follows future updates. Blank is intentional.
pub(super) fn record_created_guide(
    tx: &rusqlite::Transaction<'_>,
    id: uuid::Uuid,
    guide: &str,
) -> Result<()> {
    let desired = preset::fingerprint(STANDARD_ENTRY);
    let installed = if preset::fingerprint(guide) == desired {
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
    let installed = db.get_setting(&preset::guide_key(id))?;
    let guide = if installed.as_deref() == Some("") {
        ""
    } else {
        STANDARD_ENTRY
    };
    initialize(root, guide)?;
    let guide = STANDARD_ENTRY;
    let Some((text, revision)) = read_document(root, AGENTS)? else {
        return Ok(());
    };
    preset::refresh(db, id, &text, guide, || {
        save_document(root, AGENTS, &revision, guide)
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
        Ok(metadata) if !metadata.is_dir() => return Err(other("文件所在目录不可用")),
        Ok(_) => {}
    }
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(metadata) if !metadata.is_file() => return Err(other(format!("{name} 必须是普通文件"))),
        Ok(_) => {}
    }
    // Project and global guides may live in externally managed directories.
    // Check the actual open handle too, including hard links and swapped files.
    use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt, OpenOptionsSyncExt};
    use std::io::Read;
    let directory = cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No).nonblock(true);
    let mut file = directory.open_with(name, &options)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(other(format!("{name} 必须是独立的普通文件")));
    }
    let mut instructions = Vec::new();
    file.read_to_end(&mut instructions)?;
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

pub(super) fn inspect_document(root: &Path, name: &str) -> AgentFile {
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
        #[cfg(windows)]
        None => {
            // Move the complete file into place without requiring NTFS hard
            // links or overwriting a document created since the last read.
            let mut staged = tempfile::NamedTempFile::new_in(root)?;
            staged.write_all(content.as_bytes())?;
            staged.as_file().sync_all()?;
            staged
                .persist_noclobber(root.join(name))
                .map_err(|e| e.error)?;
            Ok(())
        }
        #[cfg(not(windows))]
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
