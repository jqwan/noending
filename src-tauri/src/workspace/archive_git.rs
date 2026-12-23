//! Attach a checkout to an agent only on evidence from its registered repository.
//! Repository URLs, folder names and a one-way .git pointer are not membership.
use super::{
    identity::{normalize_path, path_identity, same_location},
    project::WorkspacePolicy,
};
use crate::{
    domain::{GitDetection, Project},
    error::{other, Result},
    storage::{agent_profiles, workspace as store},
};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

pub(super) fn probe_candidate(policy: &dyn WorkspacePolicy, path: &str) -> bool {
    let Some(home) = policy.storage_root() else {
        return false;
    };
    let root = Path::new(home).join("agents");
    let dir = Path::new(path);
    let Ok(relative) = dir.strip_prefix(&root) else {
        return false;
    };
    relative
        .components()
        .next()
        .and_then(|v| v.as_os_str().to_str())
        .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok())
        && super::resolver::has_repository_marker(path)
        && !policy.is_reserved(path)
        && dir
            .canonicalize()
            .ok()
            .zip(root.canonicalize().ok())
            .is_some_and(|(actual, base)| actual == base.join(relative))
}

fn git_pointer(path: &Path, prefix: &str) -> Option<PathBuf> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 65536 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    path.parent()?
        .join(text.strip_prefix(prefix)?.trim_end())
        .canonicalize()
        .ok()
}

// Git records both sides of a linked checkout. Check both before exposing an
// identity, including when the directory was deleted and later recreated.
pub(crate) fn linked(root: &Path, checkout: &Path) -> bool {
    let dot = checkout.join(".git");
    let Some(admin) = git_pointer(&dot, "gitdir: ") else {
        return false;
    };
    let Ok(repo) = root.join(".git").canonicalize() else {
        return false;
    };
    admin.parent() == Some(repo.join("worktrees").as_path())
        && git_pointer(&admin.join("commondir"), "").as_ref() == Some(&repo)
        && git_pointer(&admin.join("gitdir"), "").as_ref() == Some(&dot)
}

pub(super) fn owner(
    conn: &Connection,
    policy: &dyn WorkspacePolicy,
    git: &GitDetection,
    path: &str,
) -> Result<Option<Project>> {
    let GitDetection::Detected {
        common_dir,
        worktrees,
        ..
    } = git
    else {
        return Ok(None);
    };
    let Some(home) = policy.storage_root() else {
        return Ok(None);
    };
    let Some(root) = Path::new(common_dir)
        .parent()
        .filter(|_| Path::new(common_dir).ends_with(".git"))
    else {
        return Ok(None);
    };
    let Some(id) = root
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
    else {
        return Ok(None);
    };
    let registered = Path::new(home).join("agents").join(id.to_string());
    let Some(key) = normalize_path(&registered.to_string_lossy()) else {
        return Ok(None);
    };
    let Some((agent, project)) = agent_profiles::registration_for_path(conn, &path_identity(&key))?
    else {
        return Ok(None);
    };
    if agent != id
        || !registered.canonicalize().ok().is_some_and(|dir| {
            normalize_path(&dir.to_string_lossy())
                .is_some_and(|p| same_location(&p, &root.to_string_lossy()))
        })
    {
        return Ok(None);
    }
    let canonical = Path::new(path)
        .canonicalize()
        .map_err(|_| other("工作目录不可用"))?;
    if !same_location(&key, path)
        && !(worktrees.iter().any(|w| same_location(w, path)) && linked(&registered, &canonical))
    {
        return Err(other("无法核实智能体 Git 工作树的双向关联"));
    }
    store::get_project_conn(conn, &project)
}
