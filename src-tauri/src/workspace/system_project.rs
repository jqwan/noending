//! NoEnding's own storage is a single project. Register directories as they are
//! used, without walking databases, logs, or an agent's private archive.
use super::{
    home::NoEndingHome,
    identity::{is_within, normalize_path, path_identity},
    project::{EnsureOutcome, WorkspacePolicy},
    resolver::physical_directory,
};
use crate::{
    domain::{git_state, GitDetection, WorkspaceObservation},
    error::{other, Result},
    storage::{self, workspace as store, Db},
};
use rusqlite::Connection;
use std::collections::BTreeSet;

pub const SYSTEM_PROJECT_ID: &str = "noending-system";

pub(crate) fn observation(policy: &dyn WorkspacePolicy, raw: &str) -> Option<WorkspaceObservation> {
    let path = normalize_path(raw)?;
    if !policy.in_storage_home(&path) {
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
pub(crate) fn owner(conn: &Connection, policy: &dyn WorkspacePolicy, path: &str) -> Result<String> {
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
                    if relative.as_os_str().is_empty() || actual != base.join(relative) {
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
            return Ok(project);
        }
    }
    Ok(SYSTEM_PROJECT_ID.into())
}

pub(crate) fn owns_path(db: &Db, home: &NoEndingHome, raw: &str) -> Result<bool> {
    let policy = super::wiring::HomePolicy::new(home);
    let Some(obs) = observation(&policy, raw) else {
        return Ok(false);
    };
    Ok(owner(&db.read(), &policy, &obs.canonical_path)? == SYSTEM_PROJECT_ID)
}

fn ensure_system_row(conn: &Connection) -> Result<()> {
    conn.execute("INSERT OR IGNORE INTO projects(id,name,git_id,name_customized,visibility,created_at,updated_at)
                  VALUES (?1,'系统项目',NULL,0,'normal',?2,?2)",rusqlite::params![SYSTEM_PROJECT_ID,storage::now()])?;
    Ok(())
}

pub(super) fn attach(
    conn: &Connection,
    policy: &dyn WorkspacePolicy,
    obs: &WorkspaceObservation,
) -> Result<EnsureOutcome> {
    let project = owner(conn, policy, &obs.canonical_path)?;
    if project == SYSTEM_PROJECT_ID {
        ensure_system_row(conn)?;
    }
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

fn top_level_directories(root: &str) -> Result<BTreeSet<String>> {
    let mut paths = BTreeSet::from([root.to_owned()]);
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            paths.insert(entry.path().to_string_lossy().into_owned());
        }
    }
    Ok(paths)
}

pub(crate) fn discover_directories(db: &Db, policy: &dyn WorkspacePolicy) -> Result<()> {
    let root = policy
        .storage_root()
        .ok_or_else(|| other("系统项目缺少存储根目录"))?;
    let paths = top_level_directories(root)?;
    db.tx(|tx| {
        for path in paths {
            if let Some(obs) = observation(policy, &path) {
                attach(tx, policy, &obs)?;
            }
        }
        Ok(())
    })
}

pub(crate) fn initialize(db: &Db, home: &NoEndingHome, policy: &dyn WorkspacePolicy) -> Result<()> {
    let mut paths = top_level_directories(&home.root_str())?;
    db.tx(|tx| {
        for path in store::list_workspace_paths_conn(tx)? {
            if policy.in_storage_home(&path.canonical_path) {
                paths.insert(path.canonical_path);
            } else if path.project_id == SYSTEM_PROJECT_ID {
                // Following a Home relocation the old directory still belongs
                // to its historical sessions, but no longer to system storage.
                let ordinary =
                    super::project::create_project_row(tx, &path.canonical_path, None, "normal")?;
                store::reassign_workspace_path_project_conn(tx, &path.id, &ordinary.id)?;
            }
        }
        for path in paths {
            if let Some(obs) = observation(policy, &path) {
                attach(tx, policy, &obs)?;
            }
        }
        // Older versions deliberately skipped the root and reserved app directories.
        let sessions = {
            let mut st = tx.prepare(
                "SELECT id,cwd FROM sessions WHERE workspace_path_id IS NULL AND cwd IS NOT NULL",
            )?;
            let rows =
                st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (id, cwd) in sessions {
            if let Some(obs) = observation(policy, &cwd) {
                let path = attach(tx, policy, &obs)?.path;
                storage::session_paths::attach_session_workspace_path_conn(
                    tx,
                    &id,
                    Some(&path.id),
                )?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::AgentTool,
        workspace::{project, wiring::WorkspaceLayer},
    };

    #[test]
    fn storage_membership_is_idempotent_and_preserves_agent_trees_and_history() {
        let temp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(temp.path().join("state").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        let projection = layer.projection();
        let policy = projection.policy();
        let agent = uuid::Uuid::new_v4();
        let archive = home.root.join("agents").join(agent.to_string());
        let personal = archive.join("personal");
        std::fs::create_dir_all(&personal).unwrap();
        let agent_project = db
            .tx(|tx| {
                let root = observation(policy, archive.to_str().unwrap()).unwrap();
                let path = project::create_profile_directory_conn(tx, &root)?;
                storage::agent_profiles::register(tx, agent, &path)?;
                Ok(path.project_id)
            })
            .unwrap();
        let (session, _) = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "historical-storage",
                None,
                Some(home.data_dir.to_str().unwrap()),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        for _ in 0..2 {
            initialize(&db, &home, policy).unwrap();
        }
        assert_eq!(
            db.get_session(&session)
                .unwrap()
                .unwrap()
                .project_id
                .as_deref(),
            Some(SYSTEM_PROJECT_ID)
        );
        assert_eq!(db.list_projects().unwrap().len(), 2);
        assert!(!owns_path(&db, &home, personal.to_str().unwrap()).unwrap());
        let personal_path = db
            .tx(|tx| {
                layer
                    .projection()
                    .ensure_path_outcome(tx, personal.to_str().unwrap())
            })
            .unwrap()
            .unwrap()
            .path;
        assert_eq!(personal_path.project_id, agent_project);
        assert!(owns_path(&db, &home, home.runtime_dir.to_str().unwrap()).unwrap());
        #[cfg(unix)]
        {
            std::fs::remove_dir(&personal).unwrap();
            std::os::unix::fs::symlink(&home.data_dir, &personal).unwrap();
            assert!(owns_path(&db, &home, personal.to_str().unwrap()).unwrap());
            assert!(owns_path(&db, &home, home.data_dir.to_str().unwrap()).unwrap());
            let alias = archive.join("storage-link");
            std::os::unix::fs::symlink(&home.data_dir, &alias).unwrap();
            assert!(owns_path(&db, &home, alias.to_str().unwrap()).unwrap());
        }
        assert!(project::set_project_archived(&db, SYSTEM_PROJECT_ID, true).is_err());
        assert!(project::merge_projects(&db, SYSTEM_PROJECT_ID, &agent_project).is_err());
        assert!(project::rename_project(&db, &home, SYSTEM_PROJECT_ID, "ordinary").is_err());
        // After changing the configured Home, historical sessions keep their
        // physical directory, and a new session can target the new root.
        let moved = NoEndingHome::new(temp.path().join("other").to_str().unwrap(), None).unwrap();
        moved.ensure_dirs().unwrap();
        initialize(
            &db,
            &moved,
            WorkspaceLayer::new(&moved).projection().policy(),
        )
        .unwrap();
        assert_ne!(
            db.get_session(&session)
                .unwrap()
                .unwrap()
                .project_id
                .as_deref(),
            Some(SYSTEM_PROJECT_ID)
        );
        assert!(owns_path(&db, &moved, moved.root.to_str().unwrap()).unwrap());
    }
}
