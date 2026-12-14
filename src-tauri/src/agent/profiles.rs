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

pub(crate) const MORA_PRESET_ID: &str = "agent.preset.mora.id";
const PREVIOUS_MORA_PRESET_ID: &str = "agent.preset.mom.id";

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
    let expected = crate::workspace::vault::physical(
        &fs::canonicalize(&home.root)?,
        Path::new(ARCHIVE_DIRECTORY_NAME),
    );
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
    conn.query_row(
        "SELECT a.agent_id, s.cwd, w.canonical_path FROM sessions s
         JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id
         JOIN workspace_paths w ON w.id=a.workspace_path_id AND w.project_id=a.project_id
         WHERE s.id=?1",
        [session],
        |row| {
            // Older writers could fold a vault cwd onto the archive's path
            // ID. A stale ID must never grant the archive's appointments.
            #[cfg(target_os = "macos")]
            if let Some(cwd) = row.get::<_, Option<String>>(1)? {
                let registered = row.get::<_, String>(2)?;
                if let Some(root) = Path::new(&registered).parent().and_then(Path::parent) {
                    if crate::workspace::archive_paths::retired_agent_cwd(root, &cwd) {
                        return Ok(None);
                    }
                }
            }
            repo::read_agent_id(row, 0).map(Some)
        },
    )
    .optional()
    .map(|id| id.flatten())
    .map_err(Into::into)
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

pub(crate) fn list_team_agents(db: &Db, home: &NoEndingHome) -> Result<Vec<TeamAgent>> {
    let rows = repo::registered_agents(&db.read(), true)?;
    Ok(rows
        .into_iter()
        .map(|row| TeamAgent {
            agent: Agent {
                id: row.id,
                name: row.name,
            },
            project_id: row.project_id,
            archived: row.archived,
            specialty: validated_archive_root(home, Path::new(&row.path))
                .map(|root| card::inspect(&root).1)
                .unwrap_or_default(),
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
                specialty: String::new(),
                warning: None,
            };
            match validated_archive_root(home, Path::new(&row.path)) {
                Ok(root) => {
                    let (intro, specialty, _) = card::inspect(&root);
                    profile.specialty = specialty;
                    let intro = files::excerpt(&intro.content);
                    let lines = || intro.lines().map(str::trim).filter(|line| !line.is_empty());
                    let excerpt = lines()
                        .find(|line| !line.starts_with('#'))
                        .or_else(|| lines().next())
                        .unwrap_or("")
                        .trim_start_matches('#')
                        .trim();
                    profile.intro = excerpt.into();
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
    access: &crate::cli::access::Access,
) -> Result<Option<AgentCard>> {
    let _guard = lock(home)?;
    let Some((project, path)) = project_archive_by_id(db, home, id)? else {
        return Ok(None);
    };
    if project.visibility != "normal" {
        return Ok(None);
    }
    let root = match validate_directory(home, &path) {
        Ok(root) => root,
        Err(AppError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(AgentCard {
                agent: Agent {
                    id,
                    name: project.name,
                },
                intro: String::new(),
                specialty: String::new(),
                revision: None,
                positions: Vec::new(),
                contacts: Vec::new(),
            }))
        }
        Err(e) => return Err(e),
    };
    Ok(Some(card::project_public(
        db,
        home,
        &root,
        id,
        project.name,
        access,
    )?))
}

/// Only operational hints for an active team member. No paths, personal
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
    if access.agent_id != Some(id)
        && !(access.is_chief()
            && super::list_teams(db, home)?
                .teams
                .iter()
                .any(|t| t.member_ids.contains(&id)))
    {
        return Err(denied());
    }
    let (project, path) = project_archive_by_id(db, home, id)?
        .filter(|(p, _)| p.visibility == "normal")
        .ok_or_else(denied)?;
    let Ok(root) = validate_directory(home, &path) else {
        return Ok(json!({"id":id,"archive":"unavailable"}));
    };
    let missing = [
        "AGENTS.md",
        "IDENTITY.md",
        "SOUL.md",
        "CLAUDE.md",
        "HEARTBEAT.md",
    ]
    .into_iter()
    .filter(|name| {
        !root
            .join(name)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
    })
    .collect::<Vec<_>>();
    let skill = root.join(".agents/skills/noending/SKILL.md");
    let skill_ready = skill.canonicalize().ok().is_some_and(|file| {
        file.is_file()
            && crate::skills::load_skill_registry(db).is_ok_and(|r| {
                r.sources
                    .iter()
                    .any(|s| s.name == "noending" && Path::new(&s.path) == file)
            })
    });
    let contacts = public_card(db, home, id, access)
        .ok()
        .flatten()
        .map(|card| card.contacts);
    let contact = match contacts
        .as_ref()
        .and_then(|list| list.iter().find(|c| c.is_default))
    {
        Some(c) => {
            let ready = db.get_session(&c.session_id)?.is_some_and(|s| {
                !s.is_archived()
                    && s.project_id.as_deref() == Some(&project.id)
                    && s.cwd
                        .as_deref()
                        .and_then(|cwd| Path::new(cwd).canonicalize().ok())
                        .is_some_and(|cwd| Some(cwd) == root.canonicalize().ok())
            });
            if ready {
                "ready"
            } else {
                "check_directory"
            }
        }
        None if contacts.is_none() => "unavailable",
        None => "missing",
    };
    Ok(
        json!({"id":id,"archive":"registered","missing":missing,"skill_ready":skill_ready,"default_contact":contact,
              "heartbeat":crate::schedules::heartbeat_status(db,id).unwrap_or("unavailable")}),
    )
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
    let home_parent = crate::workspace::vault::physical(
        &fs::canonicalize(&home.root)?,
        Path::new(ARCHIVE_DIRECTORY_NAME),
    );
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
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    let mut documents = match input.template {
        Some(version) => templates::load_current(home, &version)?.input.documents,
        None => AgentTemplateDocuments::default(),
    };
    if input.soul_md.is_some() {
        documents.soul = input.soul_md;
    }
    create_profile_locked(db, home, layer, roots, &input.name, documents, None)
        .map(|(_, project)| project)
}

pub(crate) fn create_user_profile(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    roots: &crate::skills::Roots,
    input: AgentProfileInput,
) -> Result<(uuid::Uuid, Project)> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    let mut documents = AgentTemplateDocuments::default();
    if let Some(template) = input.template {
        let selected = uuid::Uuid::parse_str(&template.id)
            .ok()
            .and_then(|id| {
                templates::load_current(
                    home,
                    &AgentTemplateVersion {
                        id,
                        revision: template.revision,
                    },
                )
                .ok()
            })
            .filter(|t| t.input.allow_team_create)
            .ok_or_else(|| other("模板未开放、已变更或不可用，请重新查询可用模板。"))?;
        let approved = selected.input.documents;
        documents.soul = approved.soul;
        documents.intro = approved.intro;
        documents.specialty = approved.specialty;
    }
    if input.soul_md.is_some() {
        documents.soul = input.soul_md;
    }
    if input.intro.is_some() {
        documents.intro = input.intro;
    }
    if input.specialty.is_some() {
        documents.specialty = input.specialty;
    }
    create_profile_locked(db, home, layer, roots, &input.name, documents, None)
}

/// Install each starter once. Saved IDs survive name changes, removal from
/// the team, archiving and deletion. A new workspace only appoints Mora.
pub fn prepare_preset_profiles(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    roots: &crate::skills::Roots,
) -> Result<()> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    migrate_mom(db, home)?;
    let mut members = Vec::new();
    let mut chief = None;
    for member in preset::MEMBERS {
        let key = member.setting();
        let id = match db.get_setting(&key)? {
            Some(receipt) if receipt.is_empty() => continue,
            Some(receipt) => parse_preset_id(&receipt)?,
            None => {
                let Some(id) = install_member(db, home, layer, roots, member, &key)? else {
                    continue;
                };
                id
            }
        };
        let Some((project, _)) = project_archive_by_id(db, home, id)? else {
            continue;
        };
        if member.key == preset::MORA.key {
            chief = Some(id);
        }
        members.push(id);
        let archive = registered_archive(&db.read(), home, &project.id)?;
        if let Some((_, root)) = archive {
            // Only the original starter cards predate the specialty field.
            // Subsequent releases follow the per-field receipts, including clears.
            if db.get_setting(&preset::Specialty.key(id))?.is_none()
                && preset::fingerprint(&card::inspect(&root).0.content) == member.previous_intro
            {
                db.set_setting(&preset::Intro.key(id), member.previous_intro)?;
            }
            files::refresh_profile_defaults(db, id, &root, member.soul, member.intro)?;
            card::refresh_specialty(db, id, &root, member.specialty)?;
        }
    }
    super::teams::prepare_workspace_team_locked(db, home, chief)?;
    super::teams::seed_team_members_locked(db, home, &members)
}

fn parse_preset_id(value: &str) -> Result<uuid::Uuid> {
    uuid::Uuid::parse_str(value).map_err(|_| other("预置智能体 ID 无效"))
}

fn install_member(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    roots: &crate::skills::Roots,
    member: &preset::Member,
    key: &str,
) -> Result<Option<uuid::Uuid>> {
    // Mora has always been identified by its own installation receipt.
    // The other four starters could previously have been set up manually.
    if member.key != preset::MORA.key {
        let agents = repo::registered_agents(&db.read(), true)?;
        let mut matches = agents
            .iter()
            .filter(|a| a.name.eq_ignore_ascii_case(member.name));
        if let Some(agent) = matches.next() {
            let original = !agent.archived
                && matches.next().is_none()
                && registered_archive(&db.read(), home, &agent.project_id)?.is_some_and(
                    |(id, root)| {
                        id == agent.id
                            && preset::fingerprint(&card::inspect(&root).0.content)
                                == member.previous_intro
                    },
                );
            // An empty receipt reserves a conflicting name without adopting
            // that identity or resurrecting a starter after a later rename.
            let id = original.then_some(agent.id);
            db.set_setting(key, &id.map(|id| id.to_string()).unwrap_or_default())?;
            return Ok(id);
        }
    }
    create_profile_locked(
        db,
        home,
        layer,
        roots,
        member.name,
        AgentTemplateDocuments {
            soul: Some(member.soul.into()),
            intro: Some(member.intro.into()),
            specialty: Some(member.specialty.into()),
            ..Default::default()
        },
        Some(key),
    )
    .map(|(id, _)| Some(id))
}

fn migrate_mom(db: &Db, home: &NoEndingHome) -> Result<()> {
    if db.get_setting(MORA_PRESET_ID)?.is_some() {
        return Ok(());
    }
    if let Some(previous_id) = db.get_setting(PREVIOUS_MORA_PRESET_ID)? {
        let id = parse_preset_id(&previous_id)?;
        if let Some((project, _)) = project_archive_by_id(db, home, id)? {
            if project.name.eq_ignore_ascii_case("Mom") {
                project::rename_project_locked(db, home, &project.id, "Mora")?;
            }
        }
        db.tx(|tx| {
            tx.execute(
                "INSERT INTO settings(key,value) VALUES(?1,?2)",
                [MORA_PRESET_ID, &previous_id],
            )?;
            tx.execute(
                "DELETE FROM settings WHERE key=?1",
                [PREVIOUS_MORA_PRESET_ID],
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

fn create_profile_locked(
    db: &Db,
    home: &NoEndingHome,
    layer: &WorkspaceLayer,
    roots: &crate::skills::Roots,
    name: &str,
    documents: AgentTemplateDocuments,
    preset_key: Option<&str>,
) -> Result<(uuid::Uuid, Project)> {
    crate::storage::ensure_not_empty("智能体名称", name)?;
    let agent_id = uuid::Uuid::new_v4();
    let id = agent_id.to_string();
    ensure_profile_parent(home)?;
    let root = directory(home).join(&id);
    let staging = home.runtime_dir.join(format!("agent-create-{id}"));
    fs::create_dir(&staging)?;
    let preparation = (|| {
        files::initialize_profile(&staging, &documents)?;
        card::initialize(
            &staging,
            agent_id,
            name.trim(),
            documents.intro.as_deref().unwrap_or_default(),
            documents.specialty.as_deref().unwrap_or_default(),
        )?;
        prepare_default_skill(db, home, roots, &staging)
    })();
    if let Err(error) = preparation {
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
        files::record_created_defaults(tx, agent_id, &documents, preset_key.is_some())?;
        if let Some(key) = preset_key {
            tx.execute("INSERT INTO settings(key,value) VALUES(?1,?2)", [key, &id])?;
        }
        Ok(project)
    });
    if registered.is_err() {
        let _ = fs::remove_dir_all(&root);
    }
    if registered.is_ok() {
        if let Err(error) = card::remember(home, &root, agent_id) {
            eprintln!("[noending] could not save recovery copy for {agent_id}: {error}");
        }
    }
    registered.map(|project| (agent_id, project))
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
            let root = Path::new(&path.canonical_path);
            Ok(ProjectAgentDetail {
                files: card::inspect_project(db, home, root, agent_id, &project.name)?,
                id: agent_id,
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
    let (id, path) = registered_path(db, project_id)?;
    let root = validate_directory(home, &path)?;
    let project = db
        .get_project(project_id)?
        .ok_or_else(|| other("智能体项目不存在"))?;
    let edit = |patch| card::edit(db, home, &root, id, revision, patch, None);
    match patch {
        AgentPatch::Card {
            content,
            specialty,
            contacts,
        } => edit(card::Edit {
            intro: content,
            specialty,
            contacts: Some(contacts),
        })?,
        AgentPatch::Intro { content } => edit(card::Edit {
            intro: content,
            specialty: None,
            contacts: None,
        })?,
        patch => files::save(&root, revision, patch)?,
    }
    card::inspect_project(db, home, &root, id, &project.name)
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
    let teams = list_teams_locked(db, home)?;
    card::sync(
        home,
        &root,
        id,
        &project.name,
        Some(card::positions(&teams.teams, id)),
        &db.read(),
        &mut IdentityWrite::default(),
    )?;
    files::initialize(&root, None, None)?;
    if !path.exists {
        crate::storage::workspace::update_workspace_path_observation_conn(
            &db.write(),
            &path.id,
            true,
            &path.git_state,
            path.git_kind.as_deref(),
        )?;
    }
    card::inspect_project(db, home, &root, id, &project.name)
}

/// Track publication separately from the recovery copy and SQLite commit.
#[derive(Default)]
pub(crate) struct IdentityWrite<'a> {
    pub expected: Option<(uuid::Uuid, &'a str)>,
    pub published: bool,
}

/// Synchronize a generated identity while the caller holds the archive lock.
pub(crate) fn sync_project_identity(
    conn: &rusqlite::Connection,
    home: &NoEndingHome,
    project: &Project,
    write: &mut IdentityWrite<'_>,
) -> Result<()> {
    let Some((id, root)) = registered_archive(conn, home, &project.id)? else {
        if write.expected.is_some() {
            return Err(other("智能体档案目录不可用"));
        }
        return Ok(());
    };
    card::sync(home, &root, id, &project.name, None, conn, write)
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

/// Keep the generated view in step with appointments without making a
/// successfully committed team edit fail if an unrelated archive is offline.
pub(super) fn sync_team_cards_locked(db: &Db, home: &NoEndingHome, team: &Team) {
    let conn = db.read();
    let result = repo::registered_agents(&conn, true);
    if let Ok(rows) = result {
        for row in rows {
            let result = (|| {
                let Some((id, root)) = registered_archive(&conn, home, &row.project_id)? else {
                    return Ok(());
                };
                card::sync(
                    home,
                    &root,
                    id,
                    &row.name,
                    Some(card::positions(std::slice::from_ref(team), id)),
                    &conn,
                    &mut IdentityWrite::default(),
                )
            })();
            if let Err(error) = result {
                eprintln!("[noending] could not refresh identity {}: {error}", row.id);
            }
        }
    }
}

/// The database change already succeeded. A missing or temporarily inaccessible
/// archive must not turn a completed deletion into an apparent failure.
pub(crate) fn refresh_contact_owner(db: &Db, home: &NoEndingHome, id: Option<uuid::Uuid>) {
    let Some(id) = id else { return };
    let result = (|| {
        let _guard = lock(home)?;
        if let Some((project, _)) = project_archive_by_id(db, home, id)? {
            sync_project_identity(&db.read(), home, &project, &mut IdentityWrite::default())?;
        }
        Ok::<(), AppError>(())
    })();
    if let Err(error) = result {
        eprintln!("[noending] could not update contact card {id}: {error}");
    }
}

pub(crate) fn publish_as_session(
    db: &Db,
    home: &NoEndingHome,
    id: uuid::Uuid,
    session: &str,
    input: PublishCard,
) -> Result<()> {
    let _guard = lock(home)?;
    let Some((_project, path)) = project_archive_by_id(db, home, id)? else {
        return Err(other("智能体不存在"));
    };
    let root = validate_directory(home, &path)?;
    card::edit(
        db,
        home,
        &root,
        id,
        Some(&input.revision),
        card::Edit {
            intro: input.intro,
            specialty: input.specialty,
            contacts: Some(input.contacts),
        },
        Some(session),
    )
}

/// Refresh generated identities and default instructions in registered archives.
pub(crate) fn refresh_archive_files(db: &Db, home: &NoEndingHome) -> Result<()> {
    let _lock = lock(home)?;
    let teams = list_teams_locked(db, home)?;
    let mut presets = std::collections::HashSet::new();
    for member in preset::MEMBERS {
        if let Some(value) = db.get_setting(&member.setting())? {
            if let Ok(id) = uuid::Uuid::parse_str(&value) {
                presets.insert(id);
            }
        }
    }
    let project_ids = {
        let conn = db.read();
        let mut stmt = conn.prepare("SELECT project_id FROM project_agents")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for project_id in project_ids {
        if let Some(project) = db.get_project(&project_id)? {
            let result = (|| {
                let archive = registered_archive(&db.read(), home, &project_id)?;
                if let Some((id, root)) = archive {
                    card::sync(
                        home,
                        &root,
                        id,
                        &project.name,
                        Some(card::positions(&teams.teams, id)),
                        &db.read(),
                        &mut IdentityWrite::default(),
                    )?;
                    files::refresh_defaults(db, id, &root, presets.contains(&id))?;
                    files::seed_personal_space(&root)?;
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
    let logical = crate::workspace::vault::logical(&home.root, Path::new(path));
    let Some(path_id) = crate::workspace::path_identity_of(&logical.to_string_lossy()) else {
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
    fn startup_updates_default_instructions_and_preserves_custom_instructions() {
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
            let path = project::create_profile_directory_conn(tx, &observation)?;
            Ok(repo::register(tx, id, &path)?)
        })
        .unwrap();
        let guide = archive.join("AGENTS.md");
        let heartbeat = archive.join("HEARTBEAT.md");
        let default_guide = include_str!("templates/AGENTS.md");
        let previous_without_personal_space = r#"# 智能体运行指南

## 档案

- `IDENTITY.md` 记录名称和智能体 ID。
- `SOUL.md` 定义性格、价值观和交流方式。
- `USER.md` 记录合作中了解到的用户偏好和关注点。
- `INTRO.md` 是给用户和其他智能体看的公开介绍，最多 200 字。
- 收到 `【心跳】` 时，按 `HEARTBEAT.md` 检查。
- `CLAUDE.md` 是 Claude Code 加载本指南的入口。

## 档案维护

你可以维护 `USER.md` 和 `INTRO.md`。用户印象应区分已确认的偏好与暂时判断，并随用户纠正而更新。修改 `AGENTS.md`、`SOUL.md` 和 `HEARTBEAT.md` 需要用户授权。`IDENTITY.md` 和 `CLAUDE.md` 由 NoEnding 维护。

## 团队职责

处理团队工作时，按本次工作相关的团队职位和团队约定协作。有多个任命时，按当前任务选择相关职责。任命可通过 NoEnding Skill 查询，职责范围和操作授权分别核对。

## 接续工作与任务记录

接续工作时，用 NoEnding Skill 中的任务和历史检索方法找回进展。对于本会话受托处理或由你跟进的任务，可以按实际工作范围记录事项、进展、验证结果和交接信息。用户明确给出的限制优先。
"#;
        let previous_without_team_guidance = r#"# 智能体运行指南

## 档案

- `IDENTITY.md` 记录名称和智能体 ID。
- `SOUL.md` 定义性格、价值观和交流方式。
- `USER.md` 记录合作中了解到的用户偏好和关注点。
- `INTRO.md` 是给用户和其他智能体看的公开介绍，最多 200 字。
- 收到 `【心跳】` 时，按 `HEARTBEAT.md` 检查。
- `CLAUDE.md` 是 Claude Code 加载本指南的入口。

## 档案维护

你可以维护 `USER.md` 和 `INTRO.md`。用户印象应区分已确认的偏好与暂时判断，并随用户纠正而更新。修改 `AGENTS.md`、`SOUL.md` 和 `HEARTBEAT.md` 需要用户授权。`IDENTITY.md` 和 `CLAUDE.md` 由 NoEnding 维护。

## 接续工作与任务记录

接续工作时，用 NoEnding Skill 中的任务和历史检索方法找回进展。对于本会话受托处理或由你跟进的任务，可以按实际工作范围记录事项、进展、验证结果和交接信息。用户明确给出的限制优先。
"#;
        let previous_compact_guide = r#"# 智能体运行指南

## 档案

- `IDENTITY.md` 记录名称和智能体 ID。
- `SOUL.md` 定义性格、价值观和交流方式。
- `USER.md` 记录合作中了解到的用户偏好和关注点。
- `INTRO.md` 是给用户和其他智能体看的公开介绍，最多 100 字。
- 收到 `【心跳】` 时，按 `HEARTBEAT.md` 检查。
- `CLAUDE.md` 是 Claude Code 加载本指南的入口。

## 档案维护

你可以维护 `USER.md` 和 `INTRO.md`。用户印象应区分已确认的偏好与暂时判断，并随用户纠正而更新。修改 `AGENTS.md`、`SOUL.md` 和 `HEARTBEAT.md` 需要用户授权。`IDENTITY.md` 和 `CLAUDE.md` 由 NoEnding 维护。

## 接续工作与任务记录

接续工作时，用 NoEnding Skill 中的任务和历史检索方法找回进展。对于本会话受托处理的任务、你跟进的任务，或当前会话所属项目关联的任务，可以按实际工作范围记录事项、进展、验证结果和交接信息。用户明确给出的限制优先。
"#;
        let previous_default = r#"# 智能体运行指南

## 档案目录

- `AGENTS.md` 是运行指南，说明如何读档案和使用 NoEnding。NoEnding 提供默认模板。
- `IDENTITY.md` 是 NoEnding 生成的身份证，记录你的名称和稳定的智能体 ID。
- `SOUL.md` 定义你是谁、你重视什么，以及你如何与用户合作。
- `USER.md` 是你自行维护的用户印象，记录你在合作中逐渐了解到的沟通习惯、偏好和关注点。
- 收到 `【心跳】` 时，按 `HEARTBEAT.md` 约定的事项检查。修改该文件需要用户授权。
- `INTRO.md` 是你自行维护的公开自我展示，最多 100 字。用户和其他智能体都可以阅读。
- `CLAUDE.md` 是 Claude Code 的入口，它会加载这份指南。

## 确认自己是谁

档案身份见 `IDENTITY.md`，协作方式见 `SOUL.md` 和已有的 `USER.md`。NoEnding Skill 说明如何核对 Home、会话身份和团队任命。

## 维护档案

当你对用户有了能改善后续合作的新认识，可以自行新建或更新 `USER.md`。更新前先读现有记录。区分已确认的偏好和暂时的判断，收到用户纠正时修订相关内容。把印象作为背景，按当前用户的指示和授权行动。

得到用户对相应修改的授权后，再更新 `AGENTS.md` 或 `SOUL.md`。`IDENTITY.md` 和 `CLAUDE.md` 由 NoEnding 维护。智能体的名称、技能配置和权限由用户决定。

## 接上手里的工作

需要跨会话跟进的工作，在 NoEnding 的任务记录里保留进度、交接和复查条件。用户要你接着做时，按 NoEnding Skill 找回上次的工作。

操作遵循本次用户授权。需要修改 NoEnding 记录、发信、派工或加入协作时，按 NoEnding Skill 核对当前身份、对象和权限。
"#;
        let previous_required_read = previous_default
            .replace(
                "收到 `【心跳】` 时，按 `HEARTBEAT.md` 约定的事项检查。修改该文件需要用户授权。",
                "`HEARTBEAT.md` 记录定期检查或需要跟进的事项。",
            )
            .replace(
                "档案身份见 `IDENTITY.md`，协作方式见 `SOUL.md` 和已有的 `USER.md`。NoEnding Skill 说明如何核对 Home、会话身份和团队任命。",
                "先读 `IDENTITY.md` 确认身份，再读 `SOUL.md` 和已有的 `USER.md`，了解你的协作方式。需要核对 NoEnding Home、会话身份或团队任命时，查看 NoEnding Skill。",
            )
            .replace(
                "## 接上手里的工作\n\n",
                "## 接上手里的工作\n\n收到应用单独发送的一行 `【心跳】` 时，按 NoEnding Skill 读取 `HEARTBEAT.md` 并处理其中已授权的事项。定时指令按当次提示词处理。\n\n",
            );
        let previous_labels = previous_required_read.replace("【心跳】", "【NoEnding · 心跳】");
        let previous_guide = previous_labels
            .replace(
                "`HEARTBEAT.md` 记录定期检查或需要跟进的事项。",
                "`HEARTBEAT.md` 写你收到心跳时要检查或处理的事项。",
            )
            .replace(
                "收到应用单独发送的一行 `【NoEnding · 心跳】` 时，按 NoEnding Skill 读取 `HEARTBEAT.md` 并处理其中已授权的事项。定时指令按当次提示词处理。",
                "收到 `【NoEnding · 心跳】` 时，按 NoEnding Skill 读取 `HEARTBEAT.md`。收到其他定时指令时，按当次提示词处理。",
            );
        let previous_separate_intro = r#"# 智能体运行指南

## 档案

- `IDENTITY.md` 记录名称和智能体 ID。
- `SOUL.md` 定义性格、价值观和交流方式。
- `USER.md` 记录合作中了解到的用户偏好和关注点。
- `INTRO.md` 是给用户和其他智能体看的公开介绍，最多 200 字。
- `personal/` 是你的个人空间。你可以自由添加、整理或删除里面的内容，也可以自行维护 `personal/README.md`，让你和用户一眼看到里面有什么。
- 收到 `【心跳】` 时，按 `HEARTBEAT.md` 检查。
- `CLAUDE.md` 是 Claude Code 加载本指南的入口。

## 档案维护

你可以维护 `USER.md` 和 `INTRO.md`。用户印象应区分已确认的偏好与暂时判断，并随用户纠正而更新。修改 `SOUL.md` 和 `HEARTBEAT.md` 需要用户授权。用户可以在 NoEnding 中编辑 `AGENTS.md`。`IDENTITY.md` 和 `CLAUDE.md` 由 NoEnding 维护。智能体不得修改这三份文档。

## 团队职责

处理团队工作时，按本次工作相关的团队职位和团队约定协作。有多个任命时，按当前任务选择相关职责。任命可通过 NoEnding Skill 查询，职责范围和操作授权分别核对。

## 接续工作与任务记录

接续工作时，用 NoEnding Skill 中的任务和历史检索方法找回进展。对于本会话受托处理或由你跟进的任务，可以按实际工作范围记录事项、进展、验证结果和交接信息。用户明确给出的限制优先。
"#;
        for previous in [
            previous_separate_intro.to_owned(),
            previous_guide.replace("，最多 100 字", ""),
            previous_guide,
            previous_labels,
            previous_required_read,
            previous_default.to_owned(),
            previous_compact_guide.to_owned(),
            previous_without_team_guidance.to_owned(),
            previous_without_personal_space.to_owned(),
            previous_separate_intro.replace(
                "修改 `SOUL.md` 和 `HEARTBEAT.md` 需要用户授权。用户可以在 NoEnding 中编辑 `AGENTS.md`。`IDENTITY.md` 和 `CLAUDE.md` 由 NoEnding 维护。智能体不得修改这三份文档。",
                "修改 `AGENTS.md`、`SOUL.md` 和 `HEARTBEAT.md` 需要用户授权。`IDENTITY.md` 和 `CLAUDE.md` 由 NoEnding 维护。",
            ),
            previous_separate_intro.replace(
                "用户可以在 NoEnding 中编辑 `AGENTS.md`。`IDENTITY.md` 和 `CLAUDE.md` 由 NoEnding 维护。智能体不得修改这三份文档。",
                "`AGENTS.md`、`IDENTITY.md` 和 `CLAUDE.md` 由 NoEnding 维护，智能体不得修改。",
            ),
        ] {
            // Each fixture represents an independent upgrade without a receipt.
            db.delete_setting(&preset::Guide.key(id)).unwrap();
            fs::write(&guide, previous).unwrap();
            refresh_archive_files(&db, &home).unwrap();
            assert_eq!(fs::read_to_string(&guide).unwrap(), default_guide);
        }

        let default_heartbeat = files::STANDARD_HEARTBEAT;
        assert_eq!(fs::read_to_string(&heartbeat).unwrap(), default_heartbeat);
        let previous_heartbeat = "# 心跳\n\n- 查收本次会话的未读来信。核对发件人和用户授权，处理范围内的请求。\n- 复查自己跟进的未归档任务。先看任务事项和最近进展，继续已经授权且条件已满足的下一步。\n- 有新进展或需要用户决定时简要报告。没有需要处理的事项时结束本轮。\n";
        for previous in [
            previous_heartbeat.to_owned(),
            previous_heartbeat
                .replace("查收本次会话的未读来信。", "查看智能体信箱中待接手的来信。"),
        ] {
            db.delete_setting(&preset::Heartbeat.key(id)).unwrap();
            fs::write(&heartbeat, previous).unwrap();
            refresh_archive_files(&db, &home).unwrap();
            assert_eq!(fs::read_to_string(&heartbeat).unwrap(), default_heartbeat);
        }
        // Choosing a historical value after the upgrade is now a user edit.
        fs::write(&heartbeat, previous_heartbeat).unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert_eq!(fs::read_to_string(&heartbeat).unwrap(), previous_heartbeat);
        let personal = archive.join("personal");
        let personal_index = personal.join("README.md");
        assert_eq!(
            fs::read_to_string(&personal_index).unwrap(),
            include_str!("templates/personal/README.md")
        );
        let notes = personal.join("随手记.md");
        fs::write(&notes, "我想保留的记录").unwrap();
        fs::write(&personal_index, "这是我整理的索引。\n").unwrap();
        let custom_guide = "按用户确认的验收范围检查结果。";
        fs::write(&guide, custom_guide).unwrap();
        let custom_heartbeat = "只检查等待验收的发布事项。";
        fs::write(&heartbeat, custom_heartbeat).unwrap();

        refresh_archive_files(&db, &home).unwrap();
        assert_eq!(fs::read_to_string(&guide).unwrap(), custom_guide);
        assert_eq!(fs::read_to_string(&heartbeat).unwrap(), custom_heartbeat);
        assert_eq!(
            fs::read_to_string(&personal_index).unwrap(),
            "这是我整理的索引。\n"
        );
        assert_eq!(fs::read_to_string(&notes).unwrap(), "我想保留的记录");

        fs::remove_file(&personal_index).unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert!(!personal_index.exists());
        assert!(notes.is_file());

        fs::remove_dir_all(&personal).unwrap();
        refresh_archive_files(&db, &home).unwrap();
        assert!(!personal.exists());
    }
}
