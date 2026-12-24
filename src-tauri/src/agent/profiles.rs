use super::*;
use crate::{
    domain::*,
    error::{other, AppError, Result},
    storage::{agent_profiles as repo, new_id, Db},
    workspace::{project, wiring::WorkspaceLayer},
};
use rusqlite::OptionalExtension;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(crate) fn lock(home: &NoEndingHome) -> Result<std::fs::File> {
    fs::create_dir_all(&home.runtime_dir)?;
    // Older desktops use the same Home and archive paths.
    Ok(crate::platform::file_lock::exclusive_wait(
        &home.runtime_dir.join("assistant-profiles.lock"),
        std::time::Duration::from_secs(10),
    )?)
}
pub(super) fn registered_path_conn(
    conn: &rusqlite::Connection,
    project_id: &str,
) -> Result<Option<(uuid::Uuid, WorkspacePath)>> {
    let Some((id, path_id)) = repo::registration_for_project(conn, project_id)? else {
        return Ok(None);
    };
    crate::storage::workspace::get_workspace_path_conn(conn, &path_id)?
        .map(|path| Some((id, path)))
        .ok_or_else(|| other("智能体档案目录未登记"))
}
fn ensure_profile_parent(home: &NoEndingHome) -> Result<()> {
    let parent = directory(home);
    match fs::symlink_metadata(&parent) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&parent)?,
        Err(error) => return Err(error.into()),
        Ok(metadata) if !metadata.is_dir() => return Err(other("智能体空间目录已被替换")),
        Ok(_) => {}
    }
    let actual = fs::canonicalize(directory(home))?;
    let expected = fs::canonicalize(&home.root)?.join(ARCHIVE_DIRECTORY_NAME);
    if crate::workspace::path_identity_of(&actual.to_string_lossy())
        != crate::workspace::path_identity_of(&expected.to_string_lossy())
    {
        return Err(other("智能体空间目录指向其他位置，未修改目录"));
    }
    Ok(())
}
pub(crate) fn archive_path_id(home: &NoEndingHome, id: uuid::Uuid) -> Result<String> {
    crate::workspace::path_identity_of(&directory(home).join(id.to_string()).to_string_lossy())
        .ok_or_else(|| other("智能体档案目录无效"))
}

pub(crate) fn session_agent_id(db: &Db, session: &str) -> Result<Option<uuid::Uuid>> {
    session_agent_id_conn(&db.read(), session)
}

pub(crate) fn session_agent_id_conn(
    conn: &rusqlite::Connection,
    session: &str,
) -> Result<Option<uuid::Uuid>> {
    let row = conn
        .query_row(
            "SELECT a.agent_id,s.cwd,w.canonical_path,member.id,a.workspace_path_id FROM sessions s
         JOIN workspace_paths member ON member.id=s.workspace_path_id
         JOIN project_agents a ON a.project_id=member.project_id
         JOIN workspace_paths w ON w.id=a.workspace_path_id AND w.project_id=a.project_id
         WHERE s.id=?1",
            [session],
            |row| {
                Ok((
                    repo::read_agent_id(row, 0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((id, cwd, registered, member, archive)) = row else {
        return Ok(None);
    };
    if member == archive {
        // Keep the historical identity of the registered root, but never
        // trust a stale path ID pointing to a different working directory.
        if let Some(cwd) = cwd {
            #[cfg(target_os = "macos")]
            if let Some(root) = Path::new(&registered).parent().and_then(Path::parent) {
                if crate::workspace::archive_paths::retired_agent_cwd(root, &cwd) {
                    return Ok(None);
                }
            }
            let Some(actual) = crate::workspace::path_identity_of(&cwd) else {
                return Ok(None);
            };
            if actual != member
                && !crate::workspace::resolver::physical_directory(&registered)
                    .is_some_and(|root| crate::workspace::path_identity(&root) == actual)
            {
                return Ok(None);
            }
        }
        return Ok(Some(id));
    }
    // SQLite can report a physical Home (/private/var instead of /var).
    // Preserve the archive's registered spelling for path IDs, checking that
    // both names actually refer to the same Home before resolving a member.
    let Some(home) = registered_home(conn, &registered) else {
        return Ok(None);
    };
    let valid = cwd.is_some()
        && super::ContactProfile::load(conn, &home, &member)?
            .is_some_and(|profile| profile.matches(cwd.as_deref()));
    Ok(valid.then_some(id))
}

pub(crate) fn registered_home(conn: &rusqlite::Connection, archive: &str) -> Option<NoEndingHome> {
    let root = Path::new(archive).parent()?.parent()?;
    let base = crate::storage::storage_home_root(Path::new(conn.path()?))?;
    if root != base && root.canonicalize().ok()? != base.canonicalize().ok()? {
        return None;
    }
    NoEndingHome::new(root.to_str()?, None)
}

pub(crate) fn list_public_agents(db: &Db, name: Option<&str>) -> Result<Vec<Agent>> {
    let filter = name.unwrap_or_default().trim().to_lowercase();
    Ok(repo::registered_agents(&db.read(), false)?
        .into_iter()
        .filter(|row| filter.is_empty() || row.name.to_lowercase().contains(&filter))
        .map(|row| Agent {
            id: row.id,
            name: row.name,
        })
        .collect())
}

fn archive_error(error: AppError) -> String {
    match error {
        AppError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => "档案目录不存在".into(),
        AppError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            "无权访问档案目录".into()
        }
        AppError::Other(message) => message,
        _ => "档案目录不可用".into(),
    }
}

pub fn board_profiles(db: &Db, home: &NoEndingHome) -> Result<Vec<AgentBoardProfile>> {
    let rows = repo::registered_agents(&db.read(), true)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let mut profile = AgentBoardProfile {
                id: row.id,
                project_id: row.project_id,
                warning: None,
            };
            match validated_archive_root(home, Path::new(&row.path)) {
                Ok(root) => {
                    if files::inspect(&root).agents.state != "current" {
                        profile.warning = Some("运行指南缺失或不可用".into());
                    }
                }
                Err(error) => profile.warning = Some(archive_error(error)),
            }
            profile
        })
        .collect())
}

/// Only operational hints for the caller. No paths, personal
/// content, hidden session identifiers or schedule details leave the host.
pub(crate) fn health(
    db: &Db,
    home: &NoEndingHome,
    access: &crate::cli::access::Access,
    raw: &str,
) -> crate::cli::CliResult<serde_json::Value> {
    use crate::cli::access::denied;
    use serde_json::json;
    let id = uuid::Uuid::parse_str(raw).map_err(|_| denied())?;
    if !access.active_agent || access.agent_id != Some(id) {
        return Err(denied());
    }
    let (_, path) = project_archive_by_id(db, home, id)?
        .filter(|(p, _)| p.visibility == "normal")
        .ok_or_else(denied)?;
    let Ok(root) = validate_directory(home, &path) else {
        return Ok(json!({"id":id,"archive":"unavailable"}));
    };
    let missing = (files::inspect(&root).agents.state != "current")
        .then_some(preset::GUIDE_NAME)
        .into_iter()
        .collect::<Vec<_>>();
    let sessions = super::contacts::sessions(home, &db.read(), &path, &root)?;
    Ok(json!({"id":id,"archive":"registered","missing":missing,"contact_count":sessions.len()}))
}

pub(super) fn project_archive_by_id(
    db: &Db,
    home: &NoEndingHome,
    id: uuid::Uuid,
) -> Result<Option<(Project, WorkspacePath)>> {
    let conn = db.read();
    let path_id = archive_path_id(home, id)?;
    let Some(project_id) = conn
        .query_row(
            "SELECT project_id FROM project_agents WHERE agent_id=?1 AND workspace_path_id=?2",
            rusqlite::params![id.to_string(), path_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let project = crate::storage::workspace::get_project_conn(&conn, &project_id)?
        .ok_or_else(|| other("智能体项目不存在"))?;
    let path = crate::storage::workspace::get_workspace_path_conn(&conn, &path_id)?
        .ok_or_else(|| other("智能体档案目录未登记"))?;
    Ok(Some((project, path)))
}

pub(crate) fn agent_identity(
    db: &Db,
    home: &NoEndingHome,
    id: uuid::Uuid,
) -> Result<Option<Agent>> {
    let Some((project, path)) = project_archive_by_id(db, home, id)? else {
        return Ok(None);
    };
    validate_directory(home, &path)?;
    Ok(Some(Agent {
        id,
        name: project.name,
    }))
}

fn expected_directory(home: &NoEndingHome, path: &WorkspacePath) -> Result<PathBuf> {
    let name = Path::new(&path.canonical_path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| uuid::Uuid::parse_str(name).is_ok())
        .ok_or_else(|| other("智能体档案目录名称无效"))?;
    let expected = directory(home).join(name);
    if crate::workspace::path_identity_of(&path.canonical_path).as_deref() != Some(&path.id)
        || crate::workspace::path_identity_of(&expected.to_string_lossy()).as_deref()
            != Some(&path.id)
    {
        return Err(other("智能体档案目录位置已变化"));
    }
    Ok(expected)
}

pub(crate) fn registered_location(raw: &Path, path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    for alias in ["/tmp", "/var", "/etc"] {
        if let Ok(suffix) = raw.strip_prefix(alias) {
            return Path::new("/private").join(&alias[1..]).join(suffix) == path;
        }
    }
    #[cfg(windows)]
    return crate::workspace::is_within(&raw.to_string_lossy(), &path.to_string_lossy())
        && crate::workspace::is_within(&path.to_string_lossy(), &raw.to_string_lossy());
    #[cfg(not(windows))]
    {
        raw == path
    }
}

/// A secondary path shares the project identity, never the archive's physical
/// location. Reject redirects, protected storage and another profile's tree.
pub(crate) fn validate_member_path(
    home: &NoEndingHome,
    member: &WorkspacePath,
    archive: &WorkspacePath,
    root: &Path,
) -> Option<PathBuf> {
    let raw = Path::new(&member.canonical_path);
    if member.project_id != archive.project_id || !fs::symlink_metadata(raw).ok()?.is_dir() {
        return None;
    }
    let actual = raw.canonicalize().ok()?;
    let base = home.root.canonicalize().ok()?;
    if let Ok(relative) = raw.strip_prefix(&archive.canonical_path) {
        if actual != root.join(relative) {
            return None;
        }
    } else {
        if actual.starts_with(&base)
            || base.starts_with(&actual)
            || raw.starts_with(&home.root)
            || !registered_location(raw, &actual)
        {
            return None;
        }
        // An unrelated folder recreated at a former checkout path cannot
        // acquire the agent's privileges from the old registration alone.
        if member.git_state != git_state::NONE
            && !crate::workspace::archive_git::linked(root, &actual)
        {
            return None;
        }
    }
    Some(actual)
}

pub(crate) fn validate_directory(home: &NoEndingHome, path: &WorkspacePath) -> Result<PathBuf> {
    let expected = expected_directory(home, path)?;
    validated_archive_root(home, &expected)
}

fn validated_archive_root(home: &NoEndingHome, expected: &Path) -> Result<PathBuf> {
    let metadata = fs::symlink_metadata(expected)?;
    if !metadata.is_dir() {
        return Err(other("智能体档案目录已被替换"));
    }
    let canonical = fs::canonicalize(expected)?;
    let parent = fs::canonicalize(directory(home))?;
    let home_parent = fs::canonicalize(&home.root)?.join(ARCHIVE_DIRECTORY_NAME);
    if crate::workspace::path_identity_of(&parent.to_string_lossy())
        != crate::workspace::path_identity_of(&home_parent.to_string_lossy())
        || canonical.parent() != Some(parent.as_path())
    {
        return Err(other("智能体档案目录位置已变化或不属于当前 Home"));
    }
    Ok(canonical)
}

pub(crate) struct StagedProfileDirectory {
    original: PathBuf,
    staged: PathBuf,
}

impl StagedProfileDirectory {
    pub(crate) fn restore(self) -> Result<()> {
        if fs::symlink_metadata(&self.original).is_ok() {
            return Err(other(format!(
                "原目录已被占用，智能体文件保留在 {}",
                self.staged.display()
            )));
        }
        fs::rename(&self.staged, &self.original).map_err(|error| {
            other(format!(
                "无法恢复智能体档案目录 {}：{error}",
                self.staged.display()
            ))
        })
    }

    pub(crate) fn delete(self) -> Result<()> {
        fs::remove_dir_all(&self.staged).map_err(|error| {
            other(format!(
                "智能体档案目录未能完全删除，请检查 {}：{error}",
                self.staged.display()
            ))
        })
    }
}

pub(crate) fn stage_profile_directory(
    home: &NoEndingHome,
    path: &WorkspacePath,
) -> Result<Option<StagedProfileDirectory>> {
    let expected = expected_directory(home, path)?;
    match fs::symlink_metadata(&expected) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(metadata) if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() => {
            return Err(other("智能体档案目录已被替换，无法删除目录"));
        }
        Ok(_) => {}
    }
    let original = validate_directory(home, path)?;
    let staged = original.with_file_name(format!(".deleting-{}", new_id()));
    fs::rename(&original, &staged)?;
    Ok(Some(StagedProfileDirectory { original, staged }))
}

pub fn create_profile(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    input: AgentCreate,
) -> Result<Project> {
    create_user_profile(db, home, layer, input).map(|(_, project)| project)
}

pub(crate) fn create_user_profile(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    input: AgentCreate,
) -> Result<(uuid::Uuid, Project)> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    let name = input.name.as_str();
    let guide = input.agents.as_deref().unwrap_or_default();
    crate::storage::ensure_not_empty("智能体名称", name)?;
    let agent_id = uuid::Uuid::new_v4();
    let id = agent_id.to_string();
    ensure_profile_parent(home)?;
    let root = directory(home).join(&id);
    let staging = home.runtime_dir.join(format!("agent-create-{id}"));
    fs::create_dir(&staging)?;
    if let Err(error) = files::initialize(&staging, guide) {
        // This unpublished staging directory was allocated by this call in the
        // application's runtime area and contains only its generated entries.
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    if let Err(error) =
        crate::platform::file_lock::publish(&staging, &root, || match root.symlink_metadata() {
            Ok(_) => Err(other("智能体档案目录已存在，未覆盖原内容")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        })
    {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    let projection = layer.projection();
    let observation = projection.observer().observe(&root.to_string_lossy());
    let registered = db.tx(|tx| {
        let path = project::create_profile_directory_conn(tx, &observation)?;
        let project = crate::storage::workspace::rename_project_conn(tx, &path.project_id, name)?;
        repo::register(tx, agent_id, &path)?;
        files::record_created_guide(tx, agent_id, guide)?;
        Ok(project)
    });
    if registered.is_err() {
        let _ = fs::remove_dir_all(&root);
    }
    registered.map(|project| (agent_id, project))
}

pub(crate) fn own_launch_target(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    target: uuid::Uuid,
) -> Result<Option<(uuid::Uuid, String)>> {
    let _guard = lock(home)?;
    let actor = target;
    {
        let conn = db.read();
        let tx = conn.unchecked_transaction()?;
        if session_agent_id_conn(&tx, session)? != Some(actor)
            || !valid_contact_directory(&tx, home, session)?
        {
            return Ok(None);
        }
        tx.commit()?;
    }
    let Some((project, path)) = project_archive_by_id(db, home, target)? else {
        return Ok(None);
    };
    if project.visibility != "normal"
        || path.project_id != project.id
        || crate::workspace::path_identity_of(&path.canonical_path).as_deref()
            != Some(path.id.as_str())
    {
        return Ok(None);
    }
    let Ok(root) = super::profiles::validate_directory(home, &path) else {
        return Ok(None);
    };
    // canonicalize returns a verbatim path on Windows. cmd.exe treats that
    // spelling as UNC and silently starts npm shims in the Windows directory.
    #[cfg(windows)]
    let root = {
        let cwd = crate::platform::paths::normalize_external_path(&root);
        if cwd.canonicalize()? != root {
            return Ok(None);
        }
        cwd
    };
    Ok(root.to_str().map(|cwd| (actor, cwd.to_owned())))
}

pub(crate) fn active_agent(conn: &rusqlite::Connection, agent_id: uuid::Uuid) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM project_agents a JOIN projects p ON p.id=a.project_id
          WHERE a.agent_id=?1 AND p.visibility='normal')",
        [agent_id.to_string()],
        |row| row.get(0),
    )?)
}

pub(crate) fn project_agent(
    db: &Db,
    home: &NoEndingHome,
    project: &Project,
    paths: &[WorkspacePath],
) -> Result<Option<ProjectAgentDetail>> {
    let registered = repo::registration_for_project(&db.read(), &project.id)?;
    registered
        .map(|(agent_id, id)| {
            let _guard = lock(home)?;
            let path = paths
                .iter()
                .find(|path| path.id == id)
                .ok_or_else(|| other("智能体档案目录未登记"))?;
            let (files, archive_error) = match validate_directory(home, path) {
                Ok(root) => (files::inspect(&root), None),
                Err(error) => (
                    ProjectAgent {
                        agents: AgentFile::unavailable(),
                    },
                    Some(archive_error(error)),
                ),
            };
            Ok(ProjectAgentDetail {
                files,
                archive_error,
                id: agent_id,
                workspace_path_id: id,
            })
        })
        .transpose()
}

// Only the registered root under this Home is owned by NoEnding. A missing
// secondary directory or linked worktree must stay missing.
fn refresh_archive(db: &Db, home: &NoEndingHome, agent: &repo::RegisteredAgent) -> Result<()> {
    let (id, path) = registered_path_conn(&db.read(), &agent.project_id)?
        .ok_or_else(|| other("智能体档案目录未登记"))?;
    if id != agent.id
        || path.project_id != agent.project_id
        || path.id != archive_path_id(home, id)?
    {
        return Err(other("智能体档案目录与登记不符"));
    }
    let expected = expected_directory(home, &path)?;
    let created = match fs::symlink_metadata(&expected) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ensure_profile_parent(home)?;
            fs::create_dir(&expected)?;
            true
        }
        Err(error) => return Err(error.into()),
        Ok(_) => false,
    };
    let root = validated_archive_root(home, &expected)?;
    if created || !path.exists {
        let (state, kind) = if created {
            (git_state::NONE, None)
        } else {
            (path.git_state.as_str(), path.git_kind.as_deref())
        };
        crate::storage::workspace::update_workspace_path_observation_conn(
            &db.write(),
            &path.id,
            true,
            state,
            kind,
        )?;
    }
    files::refresh_defaults(db, id, &root)?;
    files::retire_generated_files(&root, id, &agent.name)
}

/// Run once at startup. One unavailable archive must not block other agents.
pub(crate) fn refresh_archive_files(db: &Db, home: &NoEndingHome) -> Result<()> {
    let _lock = lock(home)?;
    let agents = repo::registered_agents(&db.read(), true)?;
    for agent in agents {
        if let Err(error) = refresh_archive(db, home, &agent) {
            eprintln!(
                "[noending] could not prepare agent archive for {}: {error}",
                agent.project_id
            );
        }
    }
    Ok(())
}

/// Resolve any registered member directory, validating its owning archive.
pub(crate) fn resolve_archive(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
    path: &str,
) -> Result<Option<uuid::Uuid>> {
    let Some(path_id) = crate::workspace::path_identity_of(path) else {
        return Ok(None);
    };
    let conn = db.read();
    let Some(member) = crate::storage::workspace::get_workspace_path_conn(&conn, &path_id)? else {
        return Ok(None);
    };
    if member.project_id != project_id {
        return Ok(None);
    }
    let Some((agent_id, _)) = repo::registration_for_project(&conn, project_id)? else {
        return Ok(None);
    };
    if !super::ContactProfile::load(&conn, home, &path_id)?.is_some_and(|p| p.matches(Some(path))) {
        return Ok(None);
    }
    Ok(Some(agent_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDirectory(PathBuf);

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> (tempfile::TempDir, NoEndingHome, Db, WorkspaceLayer) {
        let temp = tempfile::tempdir().unwrap();
        let home =
            NoEndingHome::new(temp.path().canonicalize().unwrap().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        (temp, home, db, layer)
    }

    #[test]
    fn startup_recreates_registered_roots_only_and_keeps_their_identities() {
        let (_temp, home, db, layer) = fixture();
        let id = test_profile(&db, &home, &layer);
        let (project, path) = project_archive_by_id(&db, &home, id).unwrap().unwrap();
        let root = directory(&home).join(id.to_string());
        let secondary = root.join("worktrees/dev");
        crate::storage::workspace::insert_workspace_path_conn(
            &db.write(),
            secondary.to_str().unwrap(),
            &project.id,
        )
        .unwrap();
        fs::remove_dir_all(directory(&home)).unwrap();
        crate::storage::workspace::update_workspace_path_observation_conn(
            &db.write(),
            &path.id,
            false,
            git_state::NONE,
            None,
        )
        .unwrap();
        drop(db);
        let db = Db::open(&home.db_path).unwrap();
        refresh_archive_files(&db, &home).unwrap();
        let (same_project, restored) = project_archive_by_id(&db, &home, id).unwrap().unwrap();
        assert_eq!(same_project.id, project.id);
        assert_eq!(restored.id, path.id);
        assert!(restored.exists);
        assert!(!secondary.exists());
        assert_eq!(fs::read_to_string(root.join("AGENTS.md")).unwrap(), "");
        assert_eq!(
            fs::read_to_string(root.join("CLAUDE.md")).unwrap(),
            "@AGENTS.md\n"
        );

        fs::write(root.join("AGENTS.md"), "我的指南").unwrap();
        fs::remove_file(root.join("CLAUDE.md")).unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("AGENTS.md")).unwrap(),
            "我的指南"
        );
        assert_eq!(
            fs::read_to_string(root.join("CLAUDE.md")).unwrap(),
            "@AGENTS.md\n"
        );
        fs::write(root.join("CLAUDE.md"), "我的入口").unwrap();
        fs::remove_file(root.join("AGENTS.md")).unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert_eq!(fs::read_to_string(root.join("AGENTS.md")).unwrap(), "");
        assert_eq!(
            fs::read_to_string(root.join("CLAUDE.md")).unwrap(),
            "我的入口"
        );
        assert!(board_profiles(&db, &home).unwrap()[0].warning.is_none());
    }

    #[test]
    fn a_blocked_archive_does_not_prevent_startup_for_other_agents() {
        let (_temp, home, db, layer) = fixture();
        let bad = test_profile(&db, &home, &layer);
        let good = test_profile(&db, &home, &layer);
        let bad_dir = directory(&home).join(bad.to_string());
        let good_dir = directory(&home).join(good.to_string());
        fs::remove_dir_all(&bad_dir).unwrap();
        fs::write(&bad_dir, "keep").unwrap();
        fs::remove_dir_all(&good_dir).unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert_eq!(fs::read_to_string(&bad_dir).unwrap(), "keep");
        assert!(good_dir.join("AGENTS.md").is_file());
        let rows = board_profiles(&db, &home).unwrap();
        assert!(rows.iter().find(|r| r.id == bad).unwrap().warning.is_some());
        assert!(rows
            .iter()
            .find(|r| r.id == good)
            .unwrap()
            .warning
            .is_none());
    }

    #[cfg(unix)]
    #[test]
    fn startup_does_not_follow_redirected_archive_or_parent() {
        use std::os::unix::fs::symlink;
        let (_temp, home, db, layer) = fixture();
        let id = test_profile(&db, &home, &layer);
        let parent = directory(&home);
        let root = parent.join(id.to_string());
        let outside = home.root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::remove_dir_all(&root).unwrap();
        symlink(&outside, &root).unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        fs::remove_file(&root).unwrap();
        fs::remove_dir(&parent).unwrap();
        symlink(&outside, &parent).unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert!(!outside.join(id.to_string()).exists());
    }

    #[test]
    fn startup_updates_default_instructions_and_preserves_custom_instructions() {
        let temp = TestDirectory(
            std::env::temp_dir().join(format!("noending-guide-{}", uuid::Uuid::new_v4())),
        );
        let home = NoEndingHome::new(temp.0.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        let projection = layer.projection();
        let id = uuid::Uuid::new_v4();
        let archive = directory(&home).join(id.to_string());
        fs::create_dir_all(&archive).unwrap();
        let observation = projection.observer().observe(&archive.to_string_lossy());
        db.tx(|tx| {
            let path = project::create_profile_directory_conn(tx, &observation)?;
            Ok(repo::register(tx, id, &path)?)
        })
        .unwrap();
        let guide = archive.join("AGENTS.md");
        let default_guide = include_str!("templates/AGENTS.md");
        let old = "Old default guide";
        fs::write(&guide, old).unwrap();
        db.set_setting(&preset::guide_key(id), &preset::fingerprint(old))
            .unwrap();
        let name = repo::registered_agents(&db.read(), true).unwrap()[0]
            .name
            .clone();
        let identity = archive.join("IDENTITY.md");
        fs::write(&identity, format!("# {name}\n\n- 智能体 ID：`{id}`\n")).unwrap();
        let marker = archive.join(".personal-space-initialized");
        fs::write(&marker, "").unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert_eq!(fs::read_to_string(&guide).unwrap(), default_guide);
        assert!(!identity.exists() && !marker.exists() && !archive.join("personal").exists());
        assert_eq!(
            fs::read_to_string(archive.join("CLAUDE.md")).unwrap(),
            "@AGENTS.md\n"
        );
        refresh_archive_files(&db, &home).unwrap();
        assert!(!identity.exists());

        fs::write(&guide, "我的指南").unwrap();
        fs::write(&identity, "私人文件").unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert_eq!(fs::read_to_string(&guide).unwrap(), "我的指南");
        assert_eq!(fs::read_to_string(&identity).unwrap(), "私人文件");
    }
}
