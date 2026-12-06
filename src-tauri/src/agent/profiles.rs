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

const NOENDING_PRESET_ID: &str = "agent.preset.noending.id";
const MOM_PRESET_ID: &str = "agent.preset.mom.id";
const NED_NAME_APPLIED: &str = "agent.preset.noending.ned_name_applied";

pub(crate) fn lock(home: &NoEndingHome) -> Result<std::fs::File> {
    fs::create_dir_all(&home.runtime_dir)?;
    // Older desktops use the same Home and archive paths.
    Ok(crate::platform::file_lock::exclusive_wait(
        &home.runtime_dir.join("assistant-profiles.lock"),
        std::time::Duration::from_secs(10),
    )?)
}
fn registered_path(db: &Db, project_id: &str) -> Result<(uuid::Uuid, WorkspacePath)> {
    registered_path_conn(&db.read(), project_id)?.ok_or_else(|| other("项目没有智能体设置"))
}

fn registered_path_conn(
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
    fs::create_dir_all(directory(home))?;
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
    Ok(db.read().query_row(
        "SELECT a.agent_id FROM sessions s JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id WHERE s.id=?1",
        [session], |row| repo::read_agent_id(row,0)).optional()?)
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

pub(crate) fn list_team_agents(db: &Db) -> Result<Vec<TeamAgent>> {
    Ok(repo::registered_agents(&db.read(), true)?
        .into_iter()
        .map(|row| TeamAgent {
            agent: Agent {
                id: row.id,
                name: row.name,
            },
            project_id: row.project_id,
            archived: row.archived,
        })
        .collect())
}

pub fn board_profiles(db: &Db, home: &NoEndingHome) -> Result<Vec<AgentBoardProfile>> {
    let rows = repo::registered_agents(&db.read(), true)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let mut profile = AgentBoardProfile {
                id: row.id,
                project_id: row.project_id,
                intro: String::new(),
                roles: Vec::new(),
                warning: None,
            };
            match validated_archive_root(home, Path::new(&row.path)) {
                Ok(root) => {
                    let intro = files::read_intro(&root);
                    let lines = || intro.lines().map(str::trim).filter(|line| !line.is_empty());
                    let excerpt = lines()
                        .find(|line| !line.starts_with('#'))
                        .or_else(|| lines().next())
                        .unwrap_or("")
                        .trim_start_matches('#')
                        .trim();
                    profile.intro = excerpt.chars().take(200).collect();
                    if excerpt.chars().nth(200).is_some() {
                        profile.intro.push('…');
                    }
                    match super::roles::role_names(&root) {
                        Ok(names) => profile.roles = names,
                        Err(_) => profile.warning = Some("职位档案无法读取".into()),
                    }
                }
                Err(_) => profile.warning = Some("档案目录不可用".into()),
            }
            profile
        })
        .collect())
}

pub(crate) fn public_card(
    db: &Db,
    home: &NoEndingHome,
    id: uuid::Uuid,
) -> Result<Option<AgentCard>> {
    let Some((project, path)) = project_archive_by_id(db, home, id)? else {
        return Ok(None);
    };
    let intro = validate_directory(home, &path)
        .ok()
        .map(|root| files::read_intro(&root))
        .unwrap_or_default();
    Ok(Some(AgentCard {
        agent: Agent {
            id,
            name: project.name,
        },
        intro,
    }))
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
    if crate::workspace::path_identity_of(&expected.to_string_lossy()).as_deref() != Some(&path.id)
    {
        return Err(other("智能体档案目录位置已变化"));
    }
    Ok(expected)
}

pub(super) fn validate_directory(home: &NoEndingHome, path: &WorkspacePath) -> Result<PathBuf> {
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

fn prepare_default_skill(
    db: &Db,
    home: &NoEndingHome,
    roots: &crate::skills::Roots,
    cwd: &Path,
) -> Result<()> {
    crate::skills::prepare_noending_skill(db, home, &crate::cli::executable()?)?;
    let registry = crate::skills::load_skill_registry(db)?;
    let source = registry
        .sources
        .iter()
        .find(|s| s.name == "noending")
        .ok_or_else(|| other("NoEnding 技能未安装，请在技能管理中恢复"))?;
    crate::skills::prepare_project_skill_entries(
        roots,
        &[cwd.to_path_buf()],
        &source.id,
        Some(&source.path),
    )?;
    crate::skills::invalidate_catalog();
    Ok(())
}
pub fn create_profile(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    input: AgentCreate,
) -> Result<Project> {
    create_profile_with_roots(db, home, layer, input, &crate::skills::Roots::current()?)
}
/// Explicit roots keep native loading locations isolated in tests and local QA.
pub fn create_profile_with_roots(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    input: AgentCreate,
    roots: &crate::skills::Roots,
) -> Result<Project> {
    let role = input
        .role_md
        .filter(|prompt| !prompt.trim().is_empty())
        .map(|prompt| AgentRoleInput {
            name: "自定义职责".into(),
            description: String::new(),
            prompt,
        });
    create_user_profile(
        db,
        home,
        layer,
        roots,
        AgentProfileInput {
            name: input.name,
            soul_md: input.soul_md,
            intro: None,
        },
        role,
    )
    .map(|(_, project)| project)
}

pub(crate) fn create_user_profile(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    roots: &crate::skills::Roots,
    input: AgentProfileInput,
    initial_role: Option<AgentRoleInput>,
) -> Result<(uuid::Uuid, Project)> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    create_profile_locked(db, home, layer, roots, input, initial_role, None)
}

/// Each preset keeps its own identity marker, including after permanent deletion.
pub fn prepare_preset_profiles(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    roots: &crate::skills::Roots,
) -> Result<()> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    if db.get_setting(NED_NAME_APPLIED)?.is_none() {
        if let Some(id) = db.get_setting(NOENDING_PRESET_ID)? {
            let id = uuid::Uuid::parse_str(&id).map_err(|_| other("预置助手 ID 无效"))?;
            if let Some((project, _)) = project_archive_by_id(db, home, id)? {
                if project.name == "NoEnding 助手" {
                    project::rename_project_locked(db, home, &project.id, "Ned")?;
                }
            }
        }
        db.set_setting(NED_NAME_APPLIED, "1")?;
    }
    if db.get_setting(NOENDING_PRESET_ID)?.is_none() {
        create_profile_locked(
            db,
            home,
            layer,
            roots,
            AgentProfileInput {
                name: "Ned".into(),
                soul_md: Some(include_str!("templates/noending/SOUL.md").into()),
                intro: Some(include_str!("templates/noending/INTRO.md").into()),
            },
            Some(AgentRoleInput {
                name: "NoEnding 工作区助手".into(),
                description: "解答产品用法、核对工作区进展、按请求整理摘要。".into(),
                prompt: include_str!("templates/noending/role-prompt.md").into(),
            }),
            Some(NOENDING_PRESET_ID),
        )?;
    }
    if db.get_setting(MOM_PRESET_ID)?.is_none() {
        create_profile_locked(
            db,
            home,
            layer,
            roots,
            AgentProfileInput {
                name: "Mom".into(),
                soul_md: Some(include_str!("templates/mom/SOUL.md").into()),
                intro: Some(include_str!("templates/mom/INTRO.md").into()),
            },
            Some(AgentRoleInput {
                name: "智能体设计师".into(),
                description: "设计、试用和调校面向具体场景的 NoEnding 智能体。".into(),
                prompt: include_str!("templates/mom/role-prompt.md").into(),
            }),
            Some(MOM_PRESET_ID),
        )?;
    }
    Ok(())
}

fn create_profile_locked(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    roots: &crate::skills::Roots,
    seed: AgentProfileInput,
    initial_role: Option<AgentRoleInput>,
    preset_key: Option<&str>,
) -> Result<(uuid::Uuid, Project)> {
    crate::storage::ensure_not_empty("智能体名称", &seed.name)?;
    let role = initial_role.map(AgentRoleInput::normalize).transpose()?;
    let agent_id = uuid::Uuid::new_v4();
    let id = agent_id.to_string();
    ensure_profile_parent(home)?;
    let root = directory(home).join(&id);
    let staging = home.runtime_dir.join(format!("agent-create-{id}"));
    fs::create_dir(&staging)?;
    let preparation = (|| {
        files::initialize(&staging, seed.soul_md.as_deref())?;
        super::roles::create_roles(&staging, agent_id, role)?;
        files::sync_identity(&staging, &id, seed.name.trim())?;
        if let Some(intro) = seed.intro.as_deref() {
            files::seed_intro(&staging, intro)?;
        }
        prepare_default_skill(db, home, roots, &staging)
    })();
    if let Err(error) = preparation {
        // This unpublished staging directory was allocated by this call in the
        // application's runtime area and contains only its generated entries.
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    if root.exists() {
        let _ = fs::remove_dir_all(&staging);
        return Err(other("智能体档案目录已存在，未覆盖原内容"));
    }
    if let Err(error) = fs::rename(&staging, &root) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error.into());
    }
    let projection = layer.projection();
    let observation = projection.observer().observe(&root.to_string_lossy());
    let registered = db.tx(|tx| {
        let path = project::ensure_workspace_path_conn(tx, &observation, projection.policy())?.path;
        let project =
            crate::storage::workspace::rename_project_conn(tx, &path.project_id, &seed.name)?;
        repo::register(tx, agent_id, &path)?;
        if let Some(key) = preset_key {
            tx.execute("INSERT INTO settings(key,value) VALUES(?1,?2)", [key, &id])?;
        }
        Ok(project)
    });
    if registered.is_err() {
        let _ = fs::remove_dir_all(&root);
    }
    registered.map(|project| (agent_id, project))
}

pub(crate) fn project_agent(
    db: &Db,
    project_id: &str,
    paths: &[WorkspacePath],
) -> Result<Option<ProjectAgentDetail>> {
    let conn = db.read();
    repo::registration_for_project(&conn, project_id)?
        .map(|(agent_id, id)| {
            let path = paths
                .iter()
                .find(|path| path.id == id)
                .ok_or_else(|| other("智能体档案目录未登记"))?;
            let root = Path::new(&path.canonical_path);
            let home = root
                .parent()
                .and_then(Path::parent)
                .ok_or_else(|| other("智能体档案目录位置无效。"))?;
            let (roles, role_error) = match super::roles::archive_roles(root, home) {
                Ok(roles) => (roles, None),
                Err(error) => (Vec::new(), Some(error.to_string())),
            };
            Ok(ProjectAgentDetail {
                files: files::inspect(root),
                id: agent_id,
                roles,
                role_error,
                workspace_path_id: id,
            })
        })
        .transpose()
}

pub fn update_profile(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
    revision: Option<&str>,
    patch: AgentPatch,
) -> Result<ProjectAgent> {
    let _lock = lock(home)?;
    let (_, path) = registered_path(db, project_id)?;
    let root = validate_directory(home, &path)?;
    files::save(&root, revision, patch)?;
    Ok(files::inspect(&root))
}

pub fn prepare_profile_files(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
) -> Result<ProjectAgent> {
    let _lock = lock(home)?;
    let (id, path) = registered_path(db, project_id)?;
    let expected = expected_directory(home, &path)?;
    if let Err(error) = fs::symlink_metadata(&expected) {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error.into());
        }
        ensure_profile_parent(home)?;
        fs::create_dir(&expected)?;
    }
    let root = validate_directory(home, &path)?;
    let project = db
        .get_project(project_id)?
        .ok_or_else(|| other("智能体项目不存在"))?;
    files::sync_identity(&root, &id.to_string(), &project.name)?;
    files::initialize(&root, None)?;
    super::roles::ensure_role_file(&root)?;
    Ok(files::inspect(&root))
}

/// Synchronize a generated identity while the caller holds the archive lock.
pub(crate) fn sync_project_identity(
    conn: &rusqlite::Connection,
    home: &NoEndingHome,
    project: &Project,
) -> Result<bool> {
    let Some((id, root)) = registered_archive(conn, home, &project.id)? else {
        return Ok(false);
    };
    files::sync_identity(&root, &id.to_string(), &project.name)?;
    Ok(true)
}

fn registered_archive(
    conn: &rusqlite::Connection,
    home: &NoEndingHome,
    project_id: &str,
) -> Result<Option<(uuid::Uuid, PathBuf)>> {
    let Some((id, path)) = registered_path_conn(conn, project_id)? else {
        return Ok(None);
    };
    match validate_directory(home, &path) {
        Ok(root) => Ok(Some((id, root))),
        Err(AppError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Refresh generated identities and add missing heartbeat instructions to registered archives.
pub(crate) fn refresh_archive_files(db: &Db, home: &NoEndingHome) -> Result<()> {
    let _lock = lock(home)?;
    let conn = db.read();
    let project_ids = {
        let mut stmt = conn.prepare("SELECT project_id FROM project_agents")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for project_id in project_ids {
        if let Some(project) = crate::storage::workspace::get_project_conn(&conn, &project_id)? {
            let result = (|| {
                if let Some((id, root)) = registered_archive(&conn, home, &project_id)? {
                    files::sync_identity(&root, &id.to_string(), &project.name)?;
                    files::seed_heartbeat(&root)?;
                }
                Ok::<(), AppError>(())
            })();
            if let Err(error) = result {
                eprintln!("[noending] could not prepare agent archive for {project_id}: {error}");
            }
        }
    }
    Ok(())
}

/// Resolve the identity of the registered archive directory in this Home.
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
    let Some((agent_id, registered_project)) = repo::registration_for_path(&conn, &path_id)? else {
        return Ok(None);
    };
    if registered_project != project_id {
        return Ok(None);
    }
    let Some(path) = crate::storage::workspace::get_workspace_path_conn(&conn, &path_id)? else {
        return Ok(None);
    };
    drop(conn);
    if validate_directory(home, &path).is_err() {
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

    #[test]
    fn startup_adds_a_missing_heartbeat_without_resetting_archive_instructions() {
        let temp = TestDirectory(
            std::env::temp_dir().join(format!("noending-heartbeat-{}", uuid::Uuid::new_v4())),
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
            let path = project::ensure_workspace_path_conn(tx, &observation, projection.policy())?;
            Ok(repo::register(tx, id, &path.path)?)
        })
        .unwrap();
        let guide = archive.join("AGENTS.md");
        let heartbeat = archive.join("HEARTBEAT.md");
        let custom_guide = "按用户确认的验收范围检查结果。";
        fs::write(&guide, custom_guide).unwrap();

        refresh_archive_files(&db, &home).unwrap();
        assert!(!fs::read_to_string(&heartbeat).unwrap().trim().is_empty());
        let custom_heartbeat = "只检查等待验收的发布事项。";
        fs::write(&heartbeat, custom_heartbeat).unwrap();

        refresh_archive_files(&db, &home).unwrap();
        assert_eq!(fs::read_to_string(&guide).unwrap(), custom_guide);
        assert_eq!(fs::read_to_string(&heartbeat).unwrap(), custom_heartbeat);
    }
}
