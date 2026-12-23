//! Resolve registered archives before ordinary workspace paths. Never scan Home to create projects.
use super::{
    identity::{is_within, normalize_path, path_identity},
    project::{EnsureOutcome, WorkspacePolicy},
    resolver::physical_directory,
};
use crate::{
    domain::{git_state, GitDetection, WorkspaceObservation},
    error::{other, Result},
    storage::{workspace as store, Db},
};
use rusqlite::Connection;

#[cfg(target_os = "macos")]
mod retired;
#[cfg(target_os = "macos")]
pub(crate) use retired::{reclassify_vault_sessions, retired_agent_cwd};

pub(crate) fn observation(policy: &dyn WorkspacePolicy, raw: &str) -> Option<WorkspaceObservation> {
    let path = normalize_path(raw)?;
    #[cfg(target_os = "macos")]
    if let Some(obs) = policy
        .storage_root()
        .and_then(|root| retired::observe(root.as_ref(), &path))
    {
        return Some(obs);
    }
    if !policy.in_storage_home(&path) {
        return None;
    }
    let path = policy
        .storage_root()
        .map(|root| {
            super::vault::logical(std::path::Path::new(root), std::path::Path::new(&path))
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or(path);
    // A registered archive can host its own Git repository. Keep storage
    // internals on the path-only resolver, including vault and runtime files.
    if super::archive_git::probe_candidate(policy, &path) {
        return None;
    }
    Some(WorkspaceObservation {
        path_id: path_identity(&path),
        exists: policy.exists_on_disk(&path),
        canonical_path: path,
        git: GitDetection::None,
    })
}

/// A registered agent project's directories take precedence, including a
/// separately attached directory and its children. Never infer an agent from a name.
pub(crate) fn owner(
    conn: &Connection,
    policy: &dyn WorkspacePolicy,
    path: &str,
) -> Result<Option<String>> {
    #[cfg(target_os = "macos")]
    if policy
        .storage_root()
        .is_some_and(|root| retired_agent_cwd(root.as_ref(), path))
    {
        return Ok(None);
    }
    let mut stmt = conn.prepare(
        "SELECT w.canonical_path,w.project_id FROM workspace_paths w
         JOIN project_agents a ON a.project_id=w.project_id ORDER BY length(w.canonical_path) DESC, w.id",
    )?;
    let physical = physical_directory(path);
    let home = policy.storage_root().map(std::path::Path::new);
    let home_physical = home.and_then(|path| path.canonicalize().ok());
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (root, project) = row?;
        if let (Some(home), Some(base)) = (home, &home_physical) {
            let root_path = std::path::Path::new(&root);
            if let Ok(actual) = root_path.canonicalize() {
                // A directory previously registered inside an archive may now
                // be a link. Its new target must never become a permission root.
                if let Ok(relative) = root_path
                    .strip_prefix(home)
                    .or_else(|_| root_path.strip_prefix(base))
                {
                    if relative.as_os_str().is_empty()
                        || actual != super::vault::physical(base, relative)
                    {
                        continue;
                    }
                } else if actual.starts_with(base) || base.starts_with(&actual) {
                    continue;
                }
            }
        }
        // An alias inside an archive can point back to system storage. Compare
        // physical paths when both exist, lexical paths only for offline history.
        let in_archive = match (&physical, physical_directory(&root)) {
            (Some(path), Some(root)) => is_within(path, &root),
            _ => is_within(path, &root),
        };
        if in_archive {
            return Ok(Some(project));
        }
    }
    Ok(None)
}

// Older builds registered Home and every top-level folder on startup. Discard
// only unused generated entries; keep history, links and context on the same ID.
pub(crate) fn retire_legacy_project(db: &Db) -> Result<()> {
    const OLD: &str = "noending-system";
    db.tx(|tx| {
        let Some(project) = store::get_project_conn(tx, OLD)? else {
            return Ok(());
        };
        if project.name_customized || project.name != "系统项目" {
            return Ok(());
        }
        let in_use: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM project_agents WHERE project_id=?1)
                OR EXISTS(SELECT 1 FROM workstream_projects WHERE project_id=?1)",
            [OLD],
            |row| row.get(0),
        )?;
        if !in_use {
            tx.execute(
                "DELETE FROM workspace_paths WHERE project_id=?1
                AND NOT EXISTS (SELECT 1 FROM sessions WHERE workspace_path_id=workspace_paths.id
                    OR (workspace_path_id IS NULL AND cwd=workspace_paths.canonical_path))",
                [OLD],
            )?;
        }
        let paths = store::list_workspace_paths_for_project_conn(tx, OLD)?;
        if !paths.is_empty() || in_use {
            let name = paths
                .first()
                .and_then(|path| std::path::Path::new(&path.canonical_path).file_name())
                .and_then(|n| n.to_str())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or("历史工作目录");
            store::rename_project_conn(tx, OLD, name)?;
        } else {
            tx.execute("DELETE FROM projects WHERE id=?1", [OLD])?;
        }
        Ok(())
    })
}

pub(super) fn attach(
    conn: &Connection,
    policy: &dyn WorkspacePolicy,
    obs: &WorkspaceObservation,
) -> Result<EnsureOutcome> {
    let project = match owner(conn, policy, &obs.canonical_path)? {
        Some(id) => id,
        None => match store::get_workspace_path_conn(conn, &obs.path_id)? {
            Some(row)
                if crate::storage::agent_profiles::path_for_project(conn, &row.project_id)?
                    .is_none() =>
            {
                row.project_id
            }
            // A secondary path may have been attached by physical containment.
            // Never move the registered archive itself, even on a malformed DB.
            #[cfg(target_os = "macos")]
            Some(_)
                if policy
                    .storage_root()
                    .is_some_and(|root| retired_agent_cwd(root.as_ref(), &obs.canonical_path))
                    && crate::storage::agent_profiles::registration_for_path(
                        conn,
                        &obs.path_id,
                    )?
                    .is_none() =>
            {
                super::project::create_project_row(conn, &obs.canonical_path, None, "normal")?.id
            }
            Some(_) => return Err(other("智能体档案路径已变化，请重新核对目录。")),
            None => {
                super::project::create_project_row(conn, &obs.canonical_path, None, "normal")?.id
            }
        },
    };
    if let Some(existing) = store::get_workspace_path_conn(conn, &obs.path_id)? {
        if existing.project_id == project
            && existing.exists == obs.exists
            && existing.git_state == git_state::NONE
            && existing.git_kind.is_none()
        {
            return Ok(EnsureOutcome {
                path: existing,
                discovered: vec![],
            });
        }
        if existing.project_id != project {
            store::reassign_workspace_path_project_conn(conn, &obs.path_id, &project)?;
        }
    } else {
        store::insert_workspace_path_conn(conn, &obs.canonical_path, &project)?;
    }
    store::update_workspace_path_observation_conn(
        conn,
        &obs.path_id,
        obs.exists,
        git_state::NONE,
        None,
    )?;
    let path =
        store::get_workspace_path_conn(conn, &obs.path_id)?.ok_or_else(|| other("目录登记失败"))?;
    Ok(EnsureOutcome {
        path,
        discovered: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{home::NoEndingHome, wiring::WorkspaceLayer};
    #[test]
    fn legacy_sessions_keep_their_project_and_unused_roots_are_not_recreated() {
        let temp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(temp.path().join("state").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        retire_legacy_project(&db).unwrap();
        assert!(db.list_projects().unwrap().is_empty());
        let id = "noending-system";
        db.write().execute("INSERT INTO projects(id,name,created_at,updated_at) VALUES(?1,'系统项目','now','now')",[id]).unwrap();
        let path = store::insert_workspace_path_conn(&db.write(), &home.root_str(), id).unwrap();
        store::insert_workspace_path_conn(&db.write(), home.logs_dir.to_str().unwrap(), id)
            .unwrap();
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id) VALUES('s','codex','s','jsonl','/s',?1)",[&path]).unwrap();
        for _ in 0..2 {
            retire_legacy_project(&db).unwrap();
        }
        assert_ne!(db.get_project(id).unwrap().unwrap().name, "系统项目");
        assert_eq!(db.list_workspace_paths().unwrap().len(), 1);
        assert_eq!(
            db.get_session("s").unwrap().unwrap().project_id.as_deref(),
            Some(id)
        );
        let outcome = layer
            .projection()
            .ensure_path_outcome(&db.write(), home.data_dir.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert_ne!(outcome.path.project_id, id);
    }
}
