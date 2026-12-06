//! Team positions, rosters and project links are kept in one revisioned document.
use super::{files, lock, profiles::project_archive_by_id, roles::*};
use crate::{
    error::{other, Result},
    storage::{workspace::project_merge_targets_conn, Db},
    workspace::home::NoEndingHome,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{btree_map::Entry, BTreeMap, HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const SCHEMA_VERSION: u32 = 1;
const WORKSPACE_STEWARD_TEAM: Uuid = uuid::uuid!("bd83ff7c-43f1-4da7-bb26-788e47d9229d");
const WORKSPACE_STEWARD_POSITION: Uuid = uuid::uuid!("8a3dba7a-32d5-4687-ad23-987c5cac81e3");

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TeamInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub guidelines: String,
}

impl TeamInput {
    fn normalize(mut self) -> Result<Self> {
        self.name = name(&self.name, "团队名称")?;
        self.description = self.description.trim().into();
        Ok(self)
    }
}

#[derive(Serialize)]
pub struct Team {
    #[serde(flatten)]
    pub(crate) version: RoleVersion,
    #[serde(flatten)]
    pub(crate) content: TeamInput,
    pub(crate) project_ids: Vec<String>,
    pub(crate) positions: Vec<TeamPosition>,
}

#[derive(Serialize)]
pub(crate) struct TeamPosition {
    #[serde(flatten)]
    pub(crate) role: TeamRole,
    members: Vec<Uuid>,
}

#[derive(Serialize)]
pub struct TeamCatalog {
    pub(crate) teams: Vec<Team>,
    unreadable_teams: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum TeamEdit {
    Update {
        input: TeamInput,
    },
    SetProjects {
        project_ids: Vec<String>,
    },
    CreatePosition {
        input: RoleContent,
        template: Option<RoleVersion>,
    },
    UpdatePosition {
        position_id: Uuid,
        input: RoleContent,
    },
    RestorePosition {
        position_id: Uuid,
        template: RoleVersion,
    },
    DeletePosition {
        position_id: Uuid,
    },
    SetMembers {
        position_id: Uuid,
        members: Vec<Uuid>,
    },
}

#[derive(Serialize)]
pub struct TeamRoleApplication {
    team_id: Uuid,
    team_name: String,
    role: TeamRole,
}

#[derive(Deserialize)]
pub struct TeamRoleApplicationVersion {
    team_id: Uuid,
    #[serde(flatten)]
    role: RoleVersion,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredTeam {
    schema_version: u32,
    id: Uuid,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    project_ids: Vec<String>,
    #[serde(default)]
    positions: Vec<StoredPosition>,
    team: TeamInput,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPosition {
    #[serde(default)]
    members: Vec<Uuid>,
    role: StoredRole,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceStewardPreset {
    team: TeamInput,
    position: RoleContent,
}

struct TeamDocument {
    stored: StoredTeam,
    revision: String,
}

impl TeamDocument {
    fn project(self, home: &NoEndingHome) -> Team {
        Team {
            version: RoleVersion {
                id: self.stored.id.to_string(),
                revision: self.revision,
            },
            content: self.stored.team,
            project_ids: self.stored.project_ids,
            positions: self
                .stored
                .positions
                .into_iter()
                .map(|position| {
                    let template = position
                        .role
                        .template_id
                        .and_then(|id| resolve_template(&home.root, id));
                    TeamPosition {
                        role: position.role.project(template),
                        members: position.members,
                    }
                })
                .collect(),
        }
    }

    fn position_index(&self, id: Uuid) -> Result<usize> {
        self.stored
            .positions
            .iter()
            .position(|position| position.role.id == id)
            .ok_or_else(|| other("团队职位已删除，请重新读取。"))
    }

    fn save(&self, root: &Path) -> Result<String> {
        save(root, &self.stored, Some(&self.revision))
    }
}

fn directory(home: &NoEndingHome) -> PathBuf {
    home.root.join("teams")
}

fn filename(id: Uuid) -> String {
    format!("{id}.toml")
}

fn team_id(id: &str) -> Result<Uuid> {
    Uuid::parse_str(id).map_err(|_| other("团队 ID 无效。"))
}

fn load(root: &Path, id: Uuid) -> Result<Option<TeamDocument>> {
    let file = filename(id);
    let Some((text, revision)) = files::read_document(root, &file)? else {
        return Ok(None);
    };
    let stored: StoredTeam = parse(&file, &text)?;
    let mut positions = HashSet::new();
    if stored.schema_version != SCHEMA_VERSION
        || stored.id != id
        || stored.team.name.trim().is_empty()
        || stored.team.name.contains(['\r', '\n'])
        || stored.positions.iter().any(|position| {
            !position.role.has_valid_name()
                || !positions.insert(position.role.id)
                || position.members.iter().collect::<HashSet<_>>().len() != position.members.len()
        })
    {
        return Err(other(format!("{file} 的版本、名称、职位 ID 或成员无效。")));
    }
    if stored.project_ids.iter().any(|id| id.trim().is_empty())
        || stored.project_ids.iter().collect::<HashSet<_>>().len() != stored.project_ids.len()
    {
        return Err(other(format!("{file} 的关联项目 ID 无效或重复。")));
    }
    Ok(Some(TeamDocument { stored, revision }))
}

fn load_current(root: &Path, version: &RoleVersion) -> Result<TeamDocument> {
    load(root, team_id(&version.id)?)?
        .filter(|document| document.revision == version.revision)
        .ok_or_else(|| other("团队已修改或删除，请重新读取。"))
}

fn save(root: &Path, team: &StoredTeam, revision: Option<&str>) -> Result<String> {
    write_toml(root, &filename(team.id), revision, team)
}

fn documents(home: &NoEndingHome) -> Result<(Vec<TeamDocument>, Vec<String>)> {
    let root = directory(home);
    match fs::symlink_metadata(&root) {
        Ok(metadata) if !metadata.is_dir() => return Err(other("团队目录必须是普通目录。")),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok((vec![], vec![])),
        Err(error) => return Err(error.into()),
    }
    let mut teams = Vec::new();
    let mut unreadable = Vec::new();
    for entry in fs::read_dir(&root)? {
        let file = entry?.file_name();
        let Some(id) = file
            .to_str()
            .and_then(|file| file.strip_suffix(".toml"))
            .and_then(|stem| Uuid::parse_str(stem).ok())
            .filter(|id| file.to_str() == Some(filename(*id).as_str()))
        else {
            continue;
        };
        match load(&root, id) {
            Ok(Some(team)) => teams.push(team),
            Ok(None) => {}
            Err(error) => unreadable.push(error.to_string()),
        }
    }
    teams.sort_by(|a, b| {
        (&a.stored.team.name, a.stored.id).cmp(&(&b.stored.team.name, b.stored.id))
    });
    unreadable.sort();
    Ok((teams, unreadable))
}

fn resolve_project_links(project_ids: &mut Vec<String>, merged_projects: &HashMap<String, String>) {
    for id in project_ids.iter_mut() {
        if let Some(survivor) = merged_projects.get(id) {
            id.clone_from(survivor);
        }
    }
    let mut seen = HashSet::new();
    project_ids.retain(|id| seen.insert(id.clone()));
}

pub fn list_teams(db: &Db, home: &NoEndingHome) -> Result<TeamCatalog> {
    let (teams, unreadable_teams) = documents(home)?;
    let merged_projects = project_merge_targets_conn(&db.read())?;
    Ok(TeamCatalog {
        teams: teams
            .into_iter()
            .map(|mut team| {
                resolve_project_links(&mut team.stored.project_ids, &merged_projects);
                team.project(home)
            })
            .collect(),
        unreadable_teams,
    })
}

pub fn get_team(db: &Db, home: &NoEndingHome, id: &str) -> Result<Option<Team>> {
    let Some(mut team) = load(&directory(home), team_id(id)?)? else {
        return Ok(None);
    };
    resolve_project_links(
        &mut team.stored.project_ids,
        &project_merge_targets_conn(&db.read())?,
    );
    Ok(Some(team.project(home)))
}

/// This snapshot is joined against current task projects and agent registrations in storage.
pub(crate) fn team_project_members(
    home: &NoEndingHome,
    team: Option<&str>,
) -> Result<Vec<(String, Uuid)>> {
    let teams = match team {
        Some(id) => load(&directory(home), team_id(id)?)?.into_iter().collect(),
        None => documents(home)?.0,
    };
    let mut links = HashSet::new();
    for document in teams {
        let members: HashSet<_> = document
            .stored
            .positions
            .into_iter()
            .flat_map(|position| position.members)
            .collect();
        for project_id in document.stored.project_ids {
            links.extend(members.iter().map(|id| (project_id.clone(), *id)));
        }
    }
    Ok(links.into_iter().collect())
}

pub fn create_team(home: &NoEndingHome, input: TeamInput) -> Result<Team> {
    let _lock = lock(home)?;
    let root = directory(home);
    let stored = StoredTeam {
        schema_version: SCHEMA_VERSION,
        id: Uuid::new_v4(),
        project_ids: Vec::new(),
        positions: Vec::new(),
        team: input.normalize()?,
    };
    create_role_directory(&root)?;
    let revision = save(&root, &stored, None)?;
    Ok(TeamDocument { stored, revision }.project(home))
}

/// Seed the built-in team and its appointment while the caller holds the archive lock.
pub(super) fn prepare_workspace_steward_locked(
    home: &NoEndingHome,
    mora: Option<Uuid>,
) -> Result<()> {
    let root = directory(home);
    create_role_directory(&root)?;
    let marker = ".workspace-steward-initialized";
    if files::read_document(&root, marker)?.is_some() {
        return Ok(());
    }
    if load(&root, WORKSPACE_STEWARD_TEAM)?.is_none() {
        let preset = parse::<WorkspaceStewardPreset>(
            "预置工作区管家团队",
            include_str!("templates/teams/workspace-steward.toml"),
        )?;
        save(
            &root,
            &StoredTeam {
                schema_version: SCHEMA_VERSION,
                id: WORKSPACE_STEWARD_TEAM,
                project_ids: Vec::new(),
                positions: vec![StoredPosition {
                    role: StoredRole::new(
                        WORKSPACE_STEWARD_POSITION,
                        preset.position.normalize()?,
                        None,
                    ),
                    members: mora.into_iter().collect(),
                }],
                team: preset.team.normalize()?,
            },
            None,
        )?;
    }
    files::write_document(&root, marker, None, "1\n")
}

pub fn change_team(
    db: &Db,
    home: &NoEndingHome,
    version: RoleVersion,
    edit: TeamEdit,
) -> Result<Team> {
    let _lock = lock(home)?;
    let root = directory(home);
    let mut document = load_current(&root, &version)?;
    match edit {
        TeamEdit::Update { input } => document.stored.team = input.normalize()?,
        TeamEdit::SetProjects { mut project_ids } => {
            if project_ids.iter().collect::<HashSet<_>>().len() != project_ids.len() {
                return Err(other("同一团队内不能重复关联项目。"));
            }
            let conn = db.read();
            let read = conn.unchecked_transaction()?;
            resolve_project_links(&mut project_ids, &project_merge_targets_conn(&read)?);
            for id in &project_ids {
                if crate::storage::workspace::get_project_conn(&read, id)?.is_none()
                    || crate::storage::agent_profiles::registration_for_project(&read, id)?
                        .is_some()
                {
                    return Err(other("所选项目已移除或是智能体档案，请重新选择。"));
                }
            }
            read.commit()?;
            document.stored.project_ids = project_ids;
        }
        TeamEdit::CreatePosition { input, template } => {
            let source = template
                .as_ref()
                .map(|version| load_current_template(&template_directory(&home.root), version))
                .transpose()?;
            document.stored.positions.push(StoredPosition {
                members: Vec::new(),
                role: StoredRole::new(
                    Uuid::new_v4(),
                    input.normalize()?,
                    source.as_ref().map(|(template, _)| template),
                ),
            });
        }
        TeamEdit::UpdatePosition { position_id, input } => {
            let index = document.position_index(position_id)?;
            document.stored.positions[index]
                .role
                .update(input.normalize()?);
        }
        TeamEdit::RestorePosition {
            position_id,
            template,
        } => {
            let index = document.position_index(position_id)?;
            let (template, _) = load_current_template(&template_directory(&home.root), &template)?;
            document.stored.positions[index].role.restore(&template)?;
        }
        TeamEdit::DeletePosition { position_id } => {
            let index = document.position_index(position_id)?;
            document.stored.positions.remove(index);
        }
        TeamEdit::SetMembers {
            position_id,
            members,
        } => {
            let index = document.position_index(position_id)?;
            let position = &mut document.stored.positions[index];
            let mut selected = HashSet::new();
            for id in &members {
                if !selected.insert(id) {
                    return Err(other("同一职位内不能重复分配智能体。"));
                }
                // Permit retaining an existing assignment while an agent is archived.
                if !position.members.contains(id)
                    && !project_archive_by_id(db, home, *id)?
                        .is_some_and(|(project, _)| project.visibility == "normal")
                {
                    return Err(other("所选智能体已归档或移除，请重新选择。"));
                }
            }
            position.members = members;
        }
    }
    resolve_project_links(
        &mut document.stored.project_ids,
        &project_merge_targets_conn(&db.read())?,
    );
    document.revision = document.save(&root)?;
    Ok(document.project(home))
}

pub fn delete_team(home: &NoEndingHome, version: RoleVersion) -> Result<()> {
    let _lock = lock(home)?;
    let root = directory(home);
    let team = load_current(&root, &version)?;
    Ok(fs::remove_file(root.join(filename(team.stored.id)))?)
}

pub(super) fn template_applications(
    home: &NoEndingHome,
    template_id: Uuid,
    template: &RoleTemplate,
) -> (Vec<TeamRoleApplication>, Vec<String>) {
    let (teams, unreadable) = match documents(home) {
        Ok(result) => result,
        Err(error) => return (vec![], vec![error.to_string()]),
    };
    let mut applications = Vec::new();
    for team in teams {
        for position in team.stored.positions {
            if position.role.template_id == Some(template_id) {
                applications.push(TeamRoleApplication {
                    team_id: team.stored.id,
                    team_name: team.stored.team.name.clone(),
                    role: position.role.project(Some(template.clone())),
                });
            }
        }
    }
    (applications, unreadable)
}

pub(super) struct TeamTemplateChanges(BTreeMap<Uuid, TeamDocument>);

pub(super) fn prepare_template_changes(
    home: &NoEndingHome,
    template: &StoredTemplate,
    selections: Vec<TeamRoleApplicationVersion>,
) -> Result<TeamTemplateChanges> {
    let root = directory(home);
    let mut changes = BTreeMap::new();
    let mut seen = HashSet::new();
    for selection in selections {
        let role_id =
            Uuid::parse_str(&selection.role.id).map_err(|_| other("团队职位 ID 无效。"))?;
        if !seen.insert((selection.team_id, role_id)) {
            return Err(other("同一职位只能选择一次。"));
        }
        let team = match changes.entry(selection.team_id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(
                load(&root, selection.team_id)?.ok_or_else(|| other("团队已删除，请重新读取。"))?,
            ),
        };
        let index = team.position_index(role_id)?;
        let role = &mut team.stored.positions[index].role;
        if role.revision() != selection.role.revision {
            return Err(other("团队职位已修改，请重新读取。"));
        }
        role.restore(template)?;
    }
    Ok(TeamTemplateChanges(changes))
}

impl TeamTemplateChanges {
    pub(super) fn save(self, home: &NoEndingHome) -> Vec<String> {
        let root = directory(home);
        self.0
            .into_values()
            .filter_map(|team| {
                team.save(&root)
                    .err()
                    .map(|error| format!("{} · {error}", team.stored.team.name))
            })
            .collect()
    }
}
