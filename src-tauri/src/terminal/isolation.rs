//! Filesystem grants for embedded CLIs. The host resolves registered projects;
//! the OS constrains the CLI and its descendants before they execute.
#[cfg(target_os = "macos")]
mod antigravity;
#[cfg(target_os = "macos")]
pub(super) mod macos;
#[cfg(target_os = "macos")]
mod system_proxy;
pub(crate) use macos::{
    clean_stale_credentials, isolated_transcript, native_source_is_physical,
    native_sqlite_is_physical,
};

use crate::{
    domain::AgentTool,
    error::{other, Result},
    storage::Db,
    workspace::{home::NoEndingHome, project::SYSTEM_PROJECT_ID},
};
use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileScope {
    project: String,
    agent: Option<uuid::Uuid>,
    cwd: PathBuf,
    writable: BTreeSet<PathBuf>,
    excluded: BTreeSet<PathBuf>,
    protected_home: Option<PathBuf>,
    own_home_paths: BTreeSet<PathBuf>,
}

fn real_directory(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok().filter(|path| path.is_dir())
}

impl FileScope {
    pub(super) fn resolve(
        db: &Db,
        home: &NoEndingHome,
        cwd: &Path,
        session_id: Option<&str>,
        user_initiated: bool,
    ) -> Result<Self> {
        let cwd = real_directory(cwd).ok_or_else(|| other("隔离终端需要一个存在的项目目录。"))?;
        let home_root =
            real_directory(&home.root).ok_or_else(|| other("NoEnding 存储目录不可用。"))?;
        let session = session_id
            .map(|id| {
                db.get_session(id)?
                    .filter(|session| !session.is_archived())
                    .ok_or_else(|| other("隔离终端需要当前未归档的会话。"))
            })
            .transpose()?;
        let catalog = crate::agent::list_teams(db, home)?;
        let connection = db.read();
        let read = connection.unchecked_transaction()?;
        let registered = crate::storage::workspace::list_workspace_paths_conn(&read)?;
        let agents = crate::storage::agent_profiles::registered_agents(&read, true)?;
        let agent_projects: HashSet<_> = agents
            .iter()
            .map(|agent| agent.project_id.as_str())
            .collect();
        let physical: Vec<_> = registered
            .iter()
            .filter_map(|row| {
                let raw = Path::new(&row.canonical_path);
                let path = real_directory(raw)?;
                if let Ok(relative) = raw
                    .strip_prefix(&home.root)
                    .or_else(|_| raw.strip_prefix(&home_root))
                {
                    if path != home_root.join(relative) {
                        return None;
                    }
                } else if path.starts_with(&home_root) {
                    return None;
                }
                if std::fs::symlink_metadata(raw).is_ok_and(|meta| meta.is_symlink()) {
                    return None;
                }
                Some((row, path))
            })
            .collect();
        let policy = crate::workspace::wiring::HomePolicy::new(home);
        let system_owner;
        let project = if cwd.starts_with(&home_root) {
            let path = cwd.to_str().ok_or_else(|| other("工作目录编码无效。"))?;
            system_owner = crate::workspace::system_project::owner(&read, &policy, path)?;
            system_owner.as_str()
        } else {
            physical
                .iter()
                .filter(|(_, path)| cwd.starts_with(path))
                .max_by_key(|(_, path)| path.components().count())
                .map(|(row, _)| row.project_id.as_str())
                .ok_or_else(|| other("工作目录未归属已登记项目，无法隔离启动。"))?
        };
        if (project == SYSTEM_PROJECT_ID && !user_initiated)
            || session
                .as_ref()
                .is_some_and(|session| session.project_id.as_deref() != Some(project))
        {
            return Err(other("会话没有当前项目的终端启动权限。"));
        }
        let registration = agents.iter().find(|agent| agent.project_id == project);
        if registration.is_some_and(|agent| agent.archived) {
            return Err(other("智能体档案已归档，无法隔离启动。"));
        }
        let agent = match &session {
            Some(session) => crate::agent::session_agent_id_conn(&read, &session.id)?,
            None => registration
                .filter(|agent| real_directory(Path::new(&agent.path)).as_ref() == Some(&cwd))
                .map(|agent| agent.id),
        };
        let mut projects = HashSet::from([project.to_owned()]);
        if let Some(id) = agent {
            add_role_projects(&read, id, catalog, &mut projects)?;
        }
        let mut result = Self::project_scope(
            project,
            agent,
            cwd,
            home_root,
            home,
            &physical,
            &agent_projects,
            &projects,
        )?;
        let mut verified = BTreeSet::new();
        for path in std::mem::take(&mut result.own_home_paths) {
            let Some(actual) = path.to_str() else {
                continue;
            };
            if crate::workspace::system_project::owner(&read, &policy, actual)? == project {
                verified.insert(path);
            }
        }
        result.own_home_paths = verified;
        if result
            .protected_home
            .as_ref()
            .is_some_and(|root| result.cwd.starts_with(root))
            && !result
                .own_home_paths
                .iter()
                .any(|path| result.cwd.starts_with(path))
        {
            return Err(other("工作目录与系统存储范围重叠，已拒绝隔离启动。"));
        }
        if agent.is_none() && project != SYSTEM_PROJECT_ID {
            if let Some(archive) =
                registration.and_then(|entry| real_directory(Path::new(&entry.path)))
            {
                result.excluded.insert(archive);
            }
        }
        read.commit()?;
        Ok(result)
    }

    pub(super) fn retains(&self, current: &Self) -> bool {
        if self.project != current.project
            || self.agent != current.agent
            || self.cwd != current.cwd
            || !self.writable.is_subset(&current.writable)
            || !self.own_home_paths.is_subset(&current.own_home_paths)
            || self.protected_home != current.protected_home
        {
            return false;
        }
        !current.excluded.iter().any(|new| {
            self.writable
                .iter()
                .any(|old| old.starts_with(new) || new.starts_with(old))
                && !self.excluded.iter().any(|old| new.starts_with(old))
                && !self.protected_home.as_ref().is_some_and(|home| {
                    new.starts_with(home)
                        && !self
                            .own_home_paths
                            .iter()
                            .any(|old| old.starts_with(new) || new.starts_with(old))
                })
        })
    }

    fn project_scope(
        project: &str,
        agent: Option<uuid::Uuid>,
        cwd: PathBuf,
        home: PathBuf,
        layout: &NoEndingHome,
        physical: &[(&crate::domain::WorkspacePath, PathBuf)],
        agent_projects: &HashSet<&str>,
        projects: &HashSet<String>,
    ) -> Result<Self> {
        let mut writable = BTreeSet::new();
        let mut excluded = BTreeSet::new();
        let protected_home = (project != SYSTEM_PROJECT_ID).then(|| home.clone());
        let system_roots = [
            layout.data_dir.clone(),
            layout.runtime_dir.clone(),
            layout.logs_dir.clone(),
            home.join("teams"),
            home.join("role-templates"),
            home.join("agent-templates"),
            home.join("skills"),
            home.join("terminal-state"),
        ];
        let system_roots: Vec<_> = system_roots
            .into_iter()
            .map(|path| path.canonicalize().unwrap_or(path))
            .collect();
        let own_home_paths = if agent.is_some() {
            physical
                .iter()
                .filter(|(row, path)| {
                    row.project_id == project
                        && path != &home
                        && path.starts_with(&home)
                        && !system_roots
                            .iter()
                            .any(|system| path.starts_with(system) || system.starts_with(path))
                })
                .map(|(_, path)| path.clone())
                .collect::<BTreeSet<_>>()
        } else {
            BTreeSet::new()
        };
        if project == SYSTEM_PROJECT_ID {
            writable.insert(home.clone());
            excluded.insert(home.join("agents"));
            for (row, path) in physical {
                if agent_projects.contains(row.project_id.as_str()) {
                    excluded.insert(path.clone());
                }
            }
        } else {
            for (row, path) in physical {
                if projects.contains(&row.project_id) && row.project_id != SYSTEM_PROJECT_ID {
                    writable.insert(path.clone());
                }
            }
            for (row, path) in physical {
                if !projects.contains(&row.project_id)
                    && row.project_id != SYSTEM_PROJECT_ID
                    && writable.iter().any(|allowed| path.starts_with(allowed))
                {
                    excluded.insert(path.clone());
                }
            }
        }
        if !writable.iter().any(|root| cwd.starts_with(root))
            || excluded.iter().any(|root| cwd.starts_with(root))
            || protected_home
                .as_ref()
                .is_some_and(|root| cwd.starts_with(root))
                && !own_home_paths.iter().any(|root| cwd.starts_with(root))
        {
            return Err(other("工作目录与隔离范围冲突，无法启动。"));
        }
        Ok(Self {
            cwd,
            writable,
            excluded,
            project: project.into(),
            agent,
            protected_home,
            own_home_paths,
        })
    }
}

fn add_role_projects(
    read: &rusqlite::Connection,
    agent: uuid::Uuid,
    catalog: crate::agent::TeamCatalog,
    projects: &mut HashSet<String>,
) -> Result<()> {
    use crate::agent::TeamPositionKind::{Chief, Office, ProjectLead, TaskLead};
    let mut all_ordinary = false;
    for seat in catalog.teams.into_iter().flat_map(|team| team.positions) {
        if !seat.members.contains(&agent) {
            continue;
        }
        match (seat.kind, seat.target_id) {
            (Chief | Office, _) => all_ordinary = true,
            (ProjectLead, Some(target)) => {
                projects.insert(target);
            }
            (TaskLead, Some(target)) => {
                projects.extend(
                    crate::storage::workstream_projects::project_ids_for_workstream(read, &target)?,
                );
            }
            _ => {}
        }
    }
    if all_ordinary {
        let mut query = read.prepare(
            "SELECT p.id FROM projects p WHERE NOT EXISTS (
                SELECT 1 FROM project_agents a WHERE a.project_id=p.id
            )",
        )?;
        for row in query.query_map([], |row| row.get::<_, String>(0))? {
            projects.insert(row?);
        }
    }
    projects.remove(SYSTEM_PROJECT_ID);
    let mut profiles = read.prepare("SELECT project_id,agent_id FROM project_agents")?;
    let rows = profiles.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            crate::storage::agent_profiles::read_agent_id(row, 1)?,
        ))
    })?;
    for row in rows {
        let (project, owner) = row?;
        if owner != agent {
            projects.remove(&project);
        }
    }
    Ok(())
}

/// Cheap between filesystem rechecks. SQLite's reader data_version changes
/// on commits from the writer, including another desktop process.
pub(super) fn stamp(db: &Db, home: &NoEndingHome) -> Result<(i64, Option<(SystemTime, u64)>)> {
    let version = db
        .read()
        .pragma_query_value(None, "data_version", |r| r.get(0))?;
    let team = match std::fs::metadata(crate::agent::workspace_team_path(home)) {
        Ok(metadata) => Some((metadata.modified()?, metadata.len())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    Ok((version, team))
}

pub(super) fn unavailable(tool: AgentTool) -> crate::error::AppError {
    other(format!(
        "此平台暂不支持 {} 的内嵌终端文件隔离，已拒绝启动。",
        tool.display_name()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent::{self, TeamEdit, TeamPositionKind},
        domain::Project,
        storage::workspace,
    };

    #[test]
    fn role_changes_expand_next_launch_and_revoke_the_running_grant_only_when_narrower() {
        let fixture = tempfile::tempdir().unwrap();
        let parent = fixture.path().canonicalize().unwrap();
        let home = NoEndingHome::new(parent.join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let member = uuid::Uuid::new_v4();
        let stranger = uuid::Uuid::new_v4();
        let archive = home.root.join("agents").join(member.to_string());
        let other_archive = home.root.join("agents").join(stranger.to_string());
        let attached = home.root.join("attached");
        let archived_worktree = parent.join("another-worktree");
        let linked = parent.join("linked-project");
        let outside = tempfile::tempdir().unwrap();
        let outside = outside.path().canonicalize().unwrap();
        for path in [
            &archive,
            &other_archive,
            &attached,
            &archived_worktree,
            &linked,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::os::unix::fs::symlink(&outside, home.root.join("redirect")).unwrap();
        for (id, visibility) in [
            ("member", "normal"),
            ("stranger", "normal"),
            ("parent", "normal"),
            ("linked", "normal"),
            ("archived", "archived"),
            (SYSTEM_PROJECT_ID, "normal"),
        ] {
            db.upsert_project(&Project {
                id: id.into(),
                name: id.into(),
                git_id: None,
                name_customized: true,
                visibility: visibility.into(),
                created_at: "2026-01-01".into(),
                updated_at: "2026-01-01".into(),
            })
            .unwrap();
        }
        let conn = db.write();
        for (path, project) in [
            (&archive, "member"),
            (&other_archive, "stranger"),
            (&attached, "member"),
            (&parent, "parent"),
            (&linked, "linked"),
            (&archived_worktree, "archived"),
            (&home.root.join("redirect"), "member"),
        ] {
            workspace::insert_workspace_path_conn(&conn, path.to_str().unwrap(), project).unwrap();
        }
        for (project, id, path) in [
            ("member", member, &archive),
            ("stranger", stranger, &other_archive),
        ] {
            let path_id = crate::workspace::path_identity(path.to_str().unwrap());
            conn.execute("INSERT INTO project_agents(agent_id, project_id, workspace_path_id) VALUES (?1,?2,?3)",
                rusqlite::params![id.to_string(), project, path_id]).unwrap();
        }
        drop(conn);
        let task =
            crate::workspace::workstream::create_workstream(&db, "task", "", &["linked".into()])
                .unwrap();
        let resolve = || FileScope::resolve(&db, &home, &archive, None, true).unwrap();
        let read = || agent::list_teams(&db, &home).unwrap().teams.pop().unwrap();
        let changes = |edit| agent::change_team(&db, &home, read().version, edit).unwrap();
        let id = |kind, target: Option<&str>| -> uuid::Uuid {
            read()
                .positions
                .into_iter()
                .find(|pos| pos.kind == kind && pos.target_id.as_deref() == target)
                .unwrap()
                .role
                .version
                .id
                .parse()
                .unwrap()
        };
        let chief = id(TeamPositionKind::Chief, None);
        let office = changes(TeamEdit::CreatePosition {
            kind: TeamPositionKind::Office,
            input: agent::RoleContent {
                name: "Office".into(),
                description: String::new(),
                prompt: String::new(),
            },
            template: None,
        })
        .positions
        .into_iter()
        .find(|pos| pos.kind == TeamPositionKind::Office)
        .unwrap()
        .role
        .version
        .id
        .parse()
        .unwrap();
        let specialist = id(TeamPositionKind::Specialist, None);
        let task_seat = id(TeamPositionKind::TaskLead, Some(&task.id));
        let appoint = |position_id| {
            changes(TeamEdit::Appoint {
                position_id,
                agent_id: member,
            })
        };
        let dismiss = |position_id| {
            changes(TeamEdit::Dismiss {
                position_id,
                agent_id: member,
            })
        };
        let initial = resolve();
        assert_eq!(
            initial.writable,
            BTreeSet::from([archive.clone(), attached.clone()])
        );
        assert_eq!(initial.own_home_paths, initial.writable);
        appoint(specialist);
        assert_eq!(resolve(), initial);

        appoint(task_seat);
        let lead = resolve();
        assert!(initial.retains(&lead));
        assert!(lead.writable.contains(&linked));
        assert!(!lead.writable.contains(&archived_worktree));
        assert!(!lead.writable.contains(&outside));
        dismiss(task_seat);
        assert!(!lead.retains(&resolve()));

        for position in [chief, office] {
            appoint(position);
            let office_scope = resolve();
            assert!(office_scope.writable.contains(&parent));
            assert!(office_scope.writable.contains(&archived_worktree));
            assert!(office_scope.writable.contains(&linked));
            assert_eq!(office_scope.protected_home.as_ref(), Some(&home.root));
            assert!(office_scope.excluded.contains(&other_archive));
            assert_eq!(office_scope.own_home_paths, initial.own_home_paths);
            dismiss(position);
            assert!(!office_scope.retains(&resolve()));
        }
        let system = FileScope::resolve(&db, &home, &home.root, None, true).unwrap();
        assert_eq!(system.writable, BTreeSet::from([home.root.clone()]));
        assert!(!system.excluded.contains(&outside));
        assert!(system.excluded.contains(&attached));
        assert!(FileScope::resolve(&db, &home, &home.root, None, false).is_err());
    }
}
