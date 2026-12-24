//! Pin the physical vault and its children. Never authorize a reparse point.
use super::{metadata, ordinary, DATA_DIR_NAME, NAME, REMOTE_DIR_NAME};
use crate::{error::Result, workspace::home::DB_FILE_NAME};
use std::{
    fs, io,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::*;
fn points_to(link: &Path, dest: &Path) -> bool {
    let Ok(target) = link.read_link() else {
        return false;
    };
    let Some(path) = dest.to_str() else {
        return false;
    };
    target == dest || target == Path::new(path.strip_prefix(r"\\?\").unwrap_or(path))
}

pub(super) fn managed(link: &Path, dest: &Path) -> Result<bool> {
    let dest = dest.canonicalize()?;
    Ok(junction::exists(link)? && points_to(link, &dest) && link.canonicalize()? == dest)
}

pub(crate) fn legacy_teams_alias(root: &Path) -> io::Result<bool> {
    let path = root.join("teams");
    let Some(m) = metadata(&path)? else {
        return Ok(false);
    };
    if !super::redirect(&m) {
        return Ok(false);
    }
    let vault = root.join(NAME);
    let dest = vault.join("teams");
    if ordinary(&vault, true).ok() == Some(true)
        && ordinary(&dest, true).ok() == Some(true)
        && ordinary(&vault.join(".noending-v1"), false).ok() == Some(true)
        && managed(&path, &dest).unwrap_or(false)
    {
        return Ok(true);
    }
    Err(io::ErrorKind::InvalidInput.into())
}

pub(crate) fn check_lock(root: &Path) -> Result<()> {
    let access = root.join(".access");
    if ordinary(&access, true)? {
        ordinary(&access.join("lock"), false)?;
    }
    Ok(())
}

// Keep each real directory pinned for the lifetime of the client.
fn pin(path: &Path) -> io::Result<fs::File> {
    let handle = fs::File::options()
        // Attribute-only opens do not participate in Windows share checks.
        .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)?;
    let meta = handle.metadata()?;
    if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0) || !meta.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(handle)
}

pub(crate) fn validate(root: &Path) -> Result<Vec<fs::File>> {
    let mut pins = Vec::new();
    for name in [NAME, DATA_DIR_NAME, REMOTE_DIR_NAME, "runtime"] {
        let path = root.join(name);
        if ordinary(&path, true)? {
            pins.push(pin(&path)?)
        }
    }
    ordinary(&root.join("agents"), true)?;
    ordinary(&root.join(DATA_DIR_NAME).join(DB_FILE_NAME), false)?;
    Ok(pins)
}
