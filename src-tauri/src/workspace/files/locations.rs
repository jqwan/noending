//! Resolve file references against the current project's registered roots.
use super::{component, open_file, system_alias, FileScope, MAX_DEPTH};
use crate::error::{other, Result};
use crate::{domain::WorkspacePath, storage::Db, workspace::home::NoEndingHome};
use serde::Serialize;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileLocation {
    pub(super) root_id: String,
    pub(super) path: Vec<String>,
}

pub fn locate(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
    input: &str,
    cwd: Option<&str>,
) -> Result<Vec<FileLocation>> {
    if input.is_empty() || input.len() > 32768 || input.chars().any(char::is_control) {
        return Err(other("请输入有效的项目文件路径。"));
    }
    let path = Path::new(input);
    let rows = db.list_workspace_paths()?;
    let roots: Vec<_> = rows
        .iter()
        .filter(|row| row.project_id == project_id)
        .collect();
    let find = |root: &WorkspacePath, relative: &Path| {
        let scope = FileScope::from_registry(db, home, root, &rows).ok()?;
        let path = checked_segments(&scope, relative)?;
        open_file(&scope, &path).ok()?;
        Some(FileLocation {
            root_id: root.id.clone(),
            path,
        })
    };
    // A single absolute pathname has one meaning even if a project registered
    // both an outer and an inner directory. Prefer the closest root.
    let from_absolute = |absolute: &Path| -> Result<(bool, Option<FileLocation>)> {
        let target = system_alias(absolute, false)?;
        let target = crate::workspace::vault::logical(&system_alias(&home.root, false)?, &target);
        let mut matching = Vec::new();
        for root in &roots {
            let base = system_alias(Path::new(&root.canonical_path), false)?;
            if let Some(relative) = relative_to(&target, &base) {
                matching.push((base.components().count(), *root, relative));
            }
        }
        matching.sort_by_key(|(length, _, _)| std::cmp::Reverse(*length));
        Ok((
            !matching.is_empty(),
            matching
                .into_iter()
                .find_map(|(_, root, rel)| find(root, &rel)),
        ))
    };

    if path.is_absolute() {
        let (within, location) = from_absolute(path)?;
        if !within {
            return Err(other("文件路径不在当前项目的关联目录内。"));
        }
        return Ok(location.into_iter().collect());
    }
    // Root-relative and drive-relative inputs on Windows depend on ambient
    // process state. A project reference must supply its own drive or root.
    if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))) {
        return Err(other("请输入含完整根目录的路径或项目内的相对路径。"));
    }
    if let Some(cwd) = cwd.map(Path::new).filter(|cwd| cwd.is_absolute()) {
        let (within, location) = from_absolute(&cwd.join(path))?;
        if let Some(location) = location {
            return Ok(vec![location]);
        }
        // Explicit ./ and ../ paths are relative to this cwd. Substituting a
        // different project's root could silently open an unrelated file.
        if within
            && matches!(
                path.components().next(),
                Some(Component::ParentDir | Component::CurDir)
            )
        {
            return Ok(Vec::new());
        }
    }
    Ok(roots
        .into_iter()
        .filter_map(|root| find(root, path))
        .collect())
}

fn relative_to(path: &Path, base: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    for expected in base.components() {
        let actual = parts.next()?;
        #[cfg(windows)]
        let same = actual.as_os_str().to_str()?.to_lowercase()
            == expected.as_os_str().to_str()?.to_lowercase();
        #[cfg(not(windows))]
        let same = actual == expected;
        if !same {
            return None;
        }
    }
    Some(parts.as_path().into())
}

fn checked_segments(scope: &FileScope, relative: &Path) -> Option<Vec<String>> {
    let mut segments = Vec::new();
    for part in relative.components() {
        match part {
            Component::Normal(name) => {
                let name = name.to_str()?;
                component(name).ok()?;
                segments.push(name.to_owned());
                if segments.len() > MAX_DEPTH + 1 {
                    return None;
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                // Only collapse a parent step after traversing the directory
                // under the same no-follow, nested-project and Home checks.
                scope.directory(&segments).ok()?;
                segments.pop()?;
            }
            _ => return None,
        }
    }
    Some(segments)
}
