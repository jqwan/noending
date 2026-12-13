//! One revisioned workspace team, with fixed positions projected from current targets.
use super::{files, lock, profiles::project_archive_by_id, roles::*};
use crate::{
    error::{other, Result},
    storage::{workspace::project_merge_targets_conn, Db},
    workspace::{file_permissions::ProjectFilePermissions, home::NoEndingHome},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use uuid::Uuid;

mod presets;

const SCHEMA_VERSION: u32 = 4;
const WORKSPACE_FILE: &str = "workspace.toml";
const WORKSPACE_TEAM: Uuid = uuid::uuid!("bd83ff7c-43f1-4da7-bb26-788e47d9229d");
const WORKSPACE_STEWARD: Uuid = uuid::uuid!("8a3dba7a-32d5-4687-ad23-987c5cac81e3");
const CHIEF: Uuid = uuid::uuid!("4ab8fc28-8943-4c90-a2d0-346bffe17723");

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
    pub(crate) positions: Vec<TeamPosition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamPositionKind {
    Chief,
    Office,
    Specialist,
    ProjectLead,
    TaskLead,
}

impl TeamPositionKind {
    fn is_custom(self) -> bool {
        matches!(self, Self::Office | Self::Specialist)
    }
}

#[derive(Serialize)]
pub(crate) struct TeamPosition {
    #[serde(flatten)]
    pub(crate) role: TeamRole,
    pub(crate) kind: TeamPositionKind,
    pub(crate) target_id: Option<String>,
    pub(crate) members: Vec<Uuid>,
    pub(crate) file_permissions: ProjectFilePermissions,
}

#[derive(Serialize)]
pub struct TeamCatalog {
    pub(crate) teams: Vec<Team>,
    unreadable_teams: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TeamEdit {
    Update {
        input: TeamInput,
    },
    CreatePosition {
        kind: TeamPositionKind,
        input: RoleContent,
        template: Option<RoleVersion>,
    },
    UpdatePosition {
        position_id: Uuid,
        input: RoleContent,
    },
    SetPositionPermissions {
        position_id: Uuid,
        file_permissions: ProjectFilePermissions,
    },
    RestorePosition {
        position_id: Uuid,
        template: RoleVersion,
    },
    DeletePosition {
        position_id: Uuid,
    },
    Appoint {
        agent_id: Uuid,
        position_id: Uuid,
    },
    Dismiss {
        agent_id: Uuid,
        position_id: Uuid,
    },
    Transfer {
        agent_id: Uuid,
        from_position_ids: Vec<Uuid>,
        to_position_id: Uuid,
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
    team: TeamInput,
    #[serde(default)]
    preset: Option<presets::Defaults>,
    #[serde(default)]
    positions: Vec<StoredPosition>,
    /// Keep predecessor entries when a merged project seat is explicitly edited.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    previous_project_positions: Vec<StoredPosition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_mora: Vec<Uuid>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredPosition {
    kind: TeamPositionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_id: Option<String>,
    #[serde(default)]
    members: Vec<Uuid>,
    #[serde(default)]
    file_permissions: ProjectFilePermissions,
    role: StoredRole,
}

impl StoredPosition {
    fn fixed(
        kind: TeamPositionKind,
        id: Uuid,
        target_id: Option<String>,
        content: RoleContent,
    ) -> Self {
        Self {
            kind,
            target_id,
            members: Vec::new(),
            file_permissions: ProjectFilePermissions::default(),
            role: StoredRole::new(id, content, None),
        }
    }

    fn valid(&self) -> bool {
        let target = self.target_id.as_deref();
        let correct_kind = match self.kind {
            TeamPositionKind::Chief => target.is_none() && self.role.id == CHIEF,
            TeamPositionKind::Office | TeamPositionKind::Specialist => {
                target.is_none()
                    && self.role.id != CHIEF
                    && (self.role.id != WORKSPACE_STEWARD
                        || self.kind == TeamPositionKind::Specialist)
            }
            TeamPositionKind::ProjectLead | TeamPositionKind::TaskLead => target
                .filter(|id| !id.trim().is_empty())
                .is_some_and(|id| self.role.id == target_position_id(self.kind, id)),
        };
        correct_kind && self.role.has_valid_name() && self.members.len() <= 1
    }

    fn project(self, home: &NoEndingHome) -> TeamPosition {
        let template = self
            .role
            .template_id
            .and_then(|id| resolve_template(&home.root, id));
        TeamPosition {
            role: self.role.project(template),
            kind: self.kind,
            target_id: self.target_id,
            members: self.members,
            file_permissions: self.file_permissions,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceStewardPreset {
    team: TeamInput,
    position: RoleContent,
    chief: RoleContent,
    project_lead: RoleContent,
    task_lead: RoleContent,
    development: RoleContent,
    ux: RoleContent,
    testing: RoleContent,
}

struct TeamDocument {
    stored: StoredTeam,
    revision: String,
}

fn directory(home: &NoEndingHome) -> PathBuf {
    crate::workspace::vault::physical(&home.root, Path::new("teams"))
}

pub(crate) fn workspace_team_path(home: &NoEndingHome) -> PathBuf {
    directory(home).join(WORKSPACE_FILE)
}

/// Snapshot validation never initializes a missing team or consumes a pending appointment.
pub(crate) fn relocation_team_revision(home: &NoEndingHome) -> Result<Option<String>> {
    Ok(load(&directory(home))?.map(|doc| doc.revision))
}

fn team_id(id: &str) -> Result<Uuid> {
    Uuid::parse_str(id).map_err(|_| other("团队 ID 无效。"))
}

fn load(root: &Path) -> Result<Option<TeamDocument>> {
    let Some((text, revision)) = files::read_document(root, WORKSPACE_FILE)? else {
        return Ok(None);
    };
    let stored: StoredTeam = parse(WORKSPACE_FILE, &text)?;
    let mut ids = HashSet::new();
    // Older builds reject both the new schema number and the top-level
    // preset field. Never accept v4 grants smuggled into an older document.
    let valid_version = match stored.schema_version {
        3 => {
            stored.preset.is_none()
                && !stored
                    .positions
                    .iter()
                    .chain(&stored.previous_project_positions)
                    .any(|p| p.file_permissions.vault)
        }
        SCHEMA_VERSION => stored.preset.as_ref().is_some_and(presets::Defaults::valid),
        _ => false,
    };
    if !valid_version
        || stored.id != WORKSPACE_TEAM
        || stored.team.name.trim().is_empty()
        || stored.team.name.contains(['\r', '\n'])
        || !stored
            .positions
            .iter()
            .any(|position| position.kind == TeamPositionKind::Chief)
        || stored
            .positions
            .iter()
            .any(|position| !position.valid() || !ids.insert(position.role.id))
        || stored
            .previous_project_positions
            .iter()
            .any(|position| position.kind != TeamPositionKind::ProjectLead || !position.valid())
    {
        return Err(other("工作区团队的版本、名称、职位或成员无效。"));
    }
    Ok(Some(TeamDocument { stored, revision }))
}

fn stable_position_id(scope: &[u8], key: &[u8]) -> Uuid {
    let mut digest = Sha256::new();
    digest.update(WORKSPACE_TEAM.as_bytes());
    digest.update(scope);
    digest.update(key);
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest.finalize()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn target_position_id(kind: TeamPositionKind, target: &str) -> Uuid {
    let scope: &[u8] = match kind {
        TeamPositionKind::ProjectLead => b"project-lead\0",
        TeamPositionKind::TaskLead => b"task-lead\0",
        _ => unreachable!("only target positions have derived IDs"),
    };
    stable_position_id(scope, target.as_bytes())
}

fn workspace_preset() -> Result<WorkspaceStewardPreset> {
    parse(
        "预置工作区团队",
        include_str!("templates/teams/workspace-steward.toml"),
    )
}

fn initialize_locked(
    db: &Db,
    home: &NoEndingHome,
    mora: Option<Uuid>,
    finish_preset: bool,
) -> Result<TeamDocument> {
    let root = directory(home);
    if let Some(mut document) = presets::load_synced(&root)? {
        if document.stored.pending_mora.is_empty() || (mora.is_none() && !finish_preset) {
            return Ok(document);
        }
        let chief_available = match mora {
            Some(id) => !document
                .effective_positions(&TeamTargets::load(db)?)
                .iter()
                .any(|p| {
                    !matches!(
                        p.kind,
                        TeamPositionKind::Chief | TeamPositionKind::Specialist
                    ) && p.members.contains(&id)
                }),
            None => false,
        };
        for seat in std::mem::take(&mut document.stored.pending_mora) {
            if seat != CHIEF || chief_available {
                seed_mora(&mut document.stored, seat, mora, true);
            }
        }
        document.revision = document.save(&root)?;
        return Ok(document);
    }
    create_role_directory(&root)?;
    let mut stored = presets::new_team(&workspace_preset()?);
    for seat in [CHIEF, WORKSPACE_STEWARD] {
        seed_mora(&mut stored, seat, mora, finish_preset);
    }
    let mut document = TeamDocument {
        stored,
        revision: String::new(),
    };
    document.revision = write_toml(&root, WORKSPACE_FILE, None, &document.stored)?;
    Ok(document)
}

fn seed_mora(stored: &mut StoredTeam, role_id: Uuid, mora: Option<Uuid>, finish_preset: bool) {
    if let Some(mora) = mora {
        if let Some(position) = stored.positions.iter_mut().find(|p| p.role.id == role_id) {
            if position.members.is_empty() {
                position.members.push(mora);
            }
        }
    } else if !finish_preset {
        stored.pending_mora.push(role_id);
    }
}

pub(super) fn prepare_workspace_team_locked(
    db: &Db,
    home: &NoEndingHome,
    mora: Option<Uuid>,
) -> Result<()> {
    initialize_locked(db, home, mora, true)?;
    Ok(())
}

fn workspace_document(db: &Db, home: &NoEndingHome) -> Result<TeamDocument> {
    let document = presets::load_synced(&directory(home))?;
    if let Some(document) = document {
        if document.stored.pending_mora.is_empty() {
            return Ok(document);
        }
        let mora = resolve_mora(db, home)?;
        return if mora.is_some() {
            initialize_locked(db, home, mora, false)
        } else {
            Ok(document)
        };
    }
    initialize_locked(db, home, resolve_mora(db, home)?, false)
}

fn resolve_mora(db: &Db, home: &NoEndingHome) -> Result<Option<Uuid>> {
    let Some(id) = db.get_setting(super::MORA_PRESET_ID)? else {
        return Ok(None);
    };
    let id = team_id(&id)?;
    Ok(project_archive_by_id(db, home, id)?.map(|_| id))
}

struct TeamTargets {
    positions: Vec<StoredPosition>,
    merged_projects: HashMap<String, String>,
    agents: HashSet<Uuid>,
    active_agents: HashSet<Uuid>,
}

impl TeamTargets {
    fn load(db: &Db) -> Result<Self> {
        let conn = db.read();
        let read = conn.unchecked_transaction()?;
        let targets = Self::load_conn(&read)?;
        read.commit()?;
        Ok(targets)
    }

    fn load_conn(read: &rusqlite::Connection) -> Result<Self> {
        let preset = workspace_preset()?;
        let mut positions = Vec::new();
        for (kind, sql, defaults) in [
            (
                TeamPositionKind::ProjectLead,
                "SELECT id, name FROM projects p
                 WHERE NOT EXISTS (SELECT 1 FROM project_agents a WHERE a.project_id=p.id)
                 ORDER BY name, id",
                preset.project_lead,
            ),
            (
                TeamPositionKind::TaskLead,
                "SELECT id, title FROM workstreams ORDER BY title, id",
                preset.task_lead,
            ),
        ] {
            let mut query = read.prepare(sql)?;
            let rows = query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?;
            for row in rows {
                let (target, display_name) = row?;
                let id = target_position_id(kind, &target);
                let mut content = defaults.clone();
                content.name = display_name;
                positions.push(StoredPosition::fixed(kind, id, Some(target), content));
            }
        }
        let (agents, active_agents) = {
            let mut query = read.prepare(
                "SELECT a.agent_id, p.visibility = 'normal'
                 FROM project_agents a JOIN projects p ON p.id = a.project_id",
            )?;
            let rows = query.query_map([], |row| {
                Ok((
                    crate::storage::agent_profiles::read_agent_id(row, 0)?,
                    row.get::<_, bool>(1)?,
                ))
            })?;
            let mut agents = HashSet::new();
            let mut active = HashSet::new();
            for row in rows {
                let (id, assignable) = row?;
                agents.insert(id);
                if assignable {
                    active.insert(id);
                }
            }
            (agents, active)
        };
        let merged_projects = project_merge_targets_conn(read)?;
        Ok(Self {
            positions,
            merged_projects,
            agents,
            active_agents,
        })
    }

    fn canonical_role_id(&self, source: &StoredPosition) -> Uuid {
        if source.kind == TeamPositionKind::ProjectLead {
            if let Some(survivor) = source
                .target_id
                .as_ref()
                .and_then(|id| self.merged_projects.get(id))
            {
                return target_position_id(source.kind, survivor);
            }
        }
        source.role.id
    }

    fn previous_project_seat(&self, source: &StoredPosition, target: &StoredPosition) -> bool {
        source.role.id != target.role.id && self.canonical_role_id(source) == target.role.id
    }

    fn current_position<'a>(
        &self,
        target: &StoredPosition,
        sources: impl IntoIterator<Item = &'a StoredPosition>,
    ) -> StoredPosition {
        let mut position = target.clone();
        let mut sources = sources.into_iter().peekable();
        if sources.peek().is_none() {
            return position;
        }
        let mut members = HashSet::new();
        let mut content = position.role.content();
        let mut descriptions = Vec::new();
        let mut prompts = Vec::new();
        let mut direct = None;
        let mut merged = false;
        for source in sources {
            if source.role.id == target.role.id {
                direct = Some(source);
            } else {
                merged = true;
            }
            let previous = source.role.content();
            keep_distinct_text(&mut descriptions, previous.description);
            keep_distinct_text(&mut prompts, previous.prompt);
            members.extend(
                source
                    .members
                    .iter()
                    .copied()
                    .filter(|id| self.agents.contains(id)),
            );
        }
        content.description = descriptions.join(
            "

",
        );
        content.prompt = prompts.join(
            "

",
        );
        position.role.update(content);
        if members.len() == 1 {
            position.members.extend(members);
        }
        // Never carry permissions across project IDs or implicitly authorize
        // a different member when predecessor appointments are combined.
        if let Some(source) = direct {
            if !merged || source.members == position.members {
                position.file_permissions = source.file_permissions;
            }
        }
        position
    }
}

fn keep_distinct_text(output: &mut Vec<String>, text: String) {
    if !text.is_empty() && !output.contains(&text) {
        output.push(text);
    }
}

impl TeamDocument {
    fn effective_positions(&self, targets: &TeamTargets) -> Vec<StoredPosition> {
        let mut by_target: HashMap<_, Vec<_>> = HashMap::new();
        for position in self
            .stored
            .positions
            .iter()
            .filter(|p| p.target_id.is_some())
        {
            by_target
                .entry(targets.canonical_role_id(position))
                .or_default()
                .push(position);
        }
        self.stored
            .positions
            .iter()
            .filter(|position| {
                position.kind.is_custom() || position.kind == TeamPositionKind::Chief
            })
            .cloned()
            .map(|mut position| {
                position.members.retain(|id| targets.agents.contains(id));
                position
            })
            .chain(targets.positions.iter().map(|target| {
                targets.current_position(
                    target,
                    by_target.remove(&target.role.id).into_iter().flatten(),
                )
            }))
            .collect()
    }

    fn project(self, home: &NoEndingHome, targets: &TeamTargets) -> Team {
        let positions = self
            .effective_positions(targets)
            .into_iter()
            .map(|p| p.project(home))
            .collect();
        Team {
            version: RoleVersion {
                id: self.stored.id.to_string(),
                revision: self.revision,
            },
            content: self.stored.team,
            positions,
        }
    }

    fn save(&self, root: &Path) -> Result<String> {
        write_toml(root, WORKSPACE_FILE, Some(&self.revision), &self.stored)
    }

    fn edit_position(&mut self, id: Uuid, targets: &TeamTargets) -> Result<&mut StoredPosition> {
        let positions = &mut self.stored.positions;
        if let Some(target) = targets.positions.iter().find(|target| target.role.id == id) {
            let mut current = targets.current_position(
                target,
                positions
                    .iter()
                    .filter(|position| targets.canonical_role_id(position) == id),
            );
            let mut content = current.role.content();
            content.name = name(&content.name, "职位名称")?;
            current.role.update(content);

            let merged = positions
                .iter()
                .any(|position| targets.previous_project_seat(position, target));
            if merged {
                positions.retain(|position| {
                    if targets.canonical_role_id(position) != id {
                        return true;
                    }
                    self.stored
                        .previous_project_positions
                        .push(position.clone());
                    false
                });
            }
            if let Some(index) = positions.iter().position(|position| position.role.id == id) {
                // Preserve a deleted agent's stored appointment on duty-only edits.
                current.members.clone_from(&positions[index].members);
                positions[index] = current;
                return Ok(&mut positions[index]);
            }
            positions.push(current);
            return Ok(positions.last_mut().expect("fixed position was inserted"));
        }
        positions
            .iter_mut()
            .find(|position| {
                position.role.id == id
                    && (position.kind.is_custom() || position.kind == TeamPositionKind::Chief)
            })
            .ok_or_else(|| other("团队职位已移除，请重新读取。"))
    }

    fn cancel_pending_mora(&mut self, id: Uuid) {
        self.stored.pending_mora.retain(|pending| *pending != id);
    }
}

pub(crate) fn list_teams_locked(db: &Db, home: &NoEndingHome) -> Result<TeamCatalog> {
    let document = workspace_document(db, home)?;
    Ok(TeamCatalog {
        teams: vec![document.project(home, &TeamTargets::load(db)?)],
        unreadable_teams: Vec::new(),
    })
}

pub fn list_teams(db: &Db, home: &NoEndingHome) -> Result<TeamCatalog> {
    let _lock = lock(home)?;
    list_teams_locked(db, home)
}

/// File-scope resolution already holds a SQLite snapshot and has verified
/// the session's agent. Do not acquire the team lock, seed defaults, write
/// files, or open another connection here (including during lease renewal).
pub(crate) fn position_file_permissions_conn(
    conn: &rusqlite::Connection,
    home: &NoEndingHome,
    agent_id: Uuid,
) -> Result<ProjectFilePermissions> {
    let Some(document) = load(&directory(home))? else {
        return Ok(ProjectFilePermissions::default());
    };
    let grants = |p: &StoredPosition| p.file_permissions.vault && p.members.contains(&agent_id);
    if !document.stored.positions.iter().any(grants) || !active_agent(conn, agent_id)? {
        return Ok(ProjectFilePermissions::default());
    }
    if document
        .stored
        .positions
        .iter()
        .any(|p| p.target_id.is_none() && grants(p))
    {
        return Ok(ProjectFilePermissions { vault: true });
    }
    // Only project/task grants need live-target resolution. Use precisely the
    // projection used in the editor so a deleted or merged seat cannot grant.
    let targets = TeamTargets::load_conn(conn)?;
    Ok(ProjectFilePermissions {
        vault: document.effective_positions(&targets).iter().any(grants),
    })
}

/// Archiving a session or its agent suspends the authority it can exercise.
pub(crate) fn position_authority_active(
    db: &Db,
    session: &crate::domain::Session,
    agent_id: Uuid,
) -> Result<bool> {
    if session.is_archived() {
        return Ok(false);
    }
    active_agent(&db.read(), agent_id)
}

fn active_agent(conn: &rusqlite::Connection, agent_id: Uuid) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM project_agents a JOIN projects p ON p.id=a.project_id
          WHERE a.agent_id=?1 AND p.visibility='normal')",
        [agent_id.to_string()],
        |row| row.get(0),
    )?)
}

pub(crate) fn session_positions(
    db: &Db,
    home: &NoEndingHome,
    session: &crate::domain::Session,
    agent_id: Option<Uuid>,
) -> Result<Vec<TeamPosition>> {
    let Some(agent_id) = agent_id else {
        return Ok(Vec::new());
    };
    if !position_authority_active(db, session, agent_id)? {
        return Ok(Vec::new());
    }
    Ok(list_teams(db, home)?
        .teams
        .into_iter()
        .flat_map(|team| team.positions)
        .filter(|seat| seat.members.contains(&agent_id))
        .collect())
}

/// Project and task leads share a responsibility projection across the dashboard and heartbeat.
pub(crate) fn responsibility_tasks(
    db: &Db,
    home: &NoEndingHome,
    only_agent: Option<Uuid>,
) -> Result<HashMap<Uuid, Vec<crate::domain::Workstream>>> {
    let _lock = lock(home)?;
    // Looking up duties before team setup must not create a team or consume its migration.
    if !directory(home).try_exists()? {
        return Ok(HashMap::new());
    }
    let document = workspace_document(db, home)?;
    let targets = TeamTargets::load(db)?;
    let mut tasks = Vec::new();
    let mut projects = Vec::new();
    for position in document.effective_positions(&targets) {
        let (Some(member), Some(target)) = (position.members.first(), position.target_id) else {
            continue;
        };
        if !targets.active_agents.contains(member) || only_agent.is_some_and(|id| id != *member) {
            continue;
        }
        match position.kind {
            TeamPositionKind::ProjectLead => projects.push((*member, target)),
            TeamPositionKind::TaskLead => tasks.push((*member, target)),
            _ => {}
        }
    }
    let mut assigned = HashMap::new();
    if tasks.is_empty() && projects.is_empty() {
        return Ok(assigned);
    }
    let conn = db.read();
    let mut stmt = conn.prepare(
        "WITH assignments(agent_id,task_id) AS (
        SELECT json_extract(value,'$[0]'), json_extract(value,'$[1]') FROM json_each(?1)
        UNION
        SELECT json_extract(j.value,'$[0]'), p.workstream_id FROM json_each(?2) j
        JOIN workstream_projects p ON p.project_id=json_extract(j.value,'$[1]')
    ) SELECT a.agent_id,w.* FROM assignments a JOIN workstreams w ON w.id=a.task_id
    ORDER BY w.updated_at DESC,w.id",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![
            serde_json::to_string(&tasks)?,
            serde_json::to_string(&projects)?
        ],
        |r| {
            Ok((
                crate::storage::agent_profiles::read_agent_id(r, 0)?,
                crate::storage::row_workstream(r)?,
            ))
        },
    )?;
    for row in rows {
        let (agent, task) = row?;
        assigned.entry(agent).or_insert_with(Vec::new).push(task);
    }
    Ok(assigned)
}

pub(crate) fn responsibility_task_ids(
    db: &Db,
    home: &NoEndingHome,
    agent_id: Uuid,
) -> Result<Vec<String>> {
    Ok(responsibility_tasks(db, home, Some(agent_id))?
        .remove(&agent_id)
        .unwrap_or_default()
        .into_iter()
        .map(|task| task.id)
        .collect())
}

/// Current appointment for a target already authorized by the calling service.
pub(crate) fn target_lead(
    db: &Db,
    home: &NoEndingHome,
    kind: TeamPositionKind,
    target_id: &str,
) -> Result<Option<super::Agent>> {
    let _lock = lock(home)?;
    let document = workspace_document(db, home)?;
    let targets = TeamTargets::load(db)?;
    let member = document
        .effective_positions(&targets)
        .into_iter()
        .find(|seat| seat.kind == kind && seat.target_id.as_deref() == Some(target_id))
        .and_then(|seat| seat.members.into_iter().next());
    let Some(id) = member else { return Ok(None) };
    let name = db.read().query_row(
        "SELECT p.name FROM project_agents a JOIN projects p ON p.id=a.project_id WHERE a.agent_id=?1",
        [id.to_string()], |row| row.get(0),
    )?;
    Ok(Some(super::Agent { id, name }))
}

pub fn get_team(db: &Db, home: &NoEndingHome, id: &str) -> Result<Option<Team>> {
    if team_id(id)? != WORKSPACE_TEAM {
        return Ok(None);
    }
    Ok(list_teams(db, home)?.teams.pop())
}

pub fn change_team(
    db: &Db,
    home: &NoEndingHome,
    version: RoleVersion,
    edit: TeamEdit,
) -> Result<Team> {
    let _lock = lock(home)?;
    let mut document = workspace_document(db, home)?;
    if team_id(&version.id)? != WORKSPACE_TEAM || document.revision != version.revision {
        return Err(other("团队已修改，请重新读取。"));
    }
    // Reserve the SQLite writer while authorized changes read object relationships
    // and publish their single file compare-and-swap.
    let mut writer = matches!(
        &edit,
        TeamEdit::Appoint { .. }
            | TeamEdit::Dismiss { .. }
            | TeamEdit::Transfer { .. }
            | TeamEdit::SetPositionPermissions { .. }
    )
    .then(|| db.write());
    let _reserved = writer
        .as_mut()
        .map(|writer| writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate))
        .transpose()?;
    let targets = TeamTargets::load(db)?;
    match edit {
        TeamEdit::Update { input } => document.stored.team = input.normalize()?,
        TeamEdit::CreatePosition {
            kind,
            input,
            template,
        } => {
            if !kind.is_custom() {
                return Err(other("只能新增总务处或专项组职位。"));
            }
            let source = template
                .as_ref()
                .map(|version| load_current_template(&template_directory(&home.root), version))
                .transpose()?;
            document.stored.positions.push(StoredPosition {
                kind,
                target_id: None,
                members: Vec::new(),
                file_permissions: ProjectFilePermissions::default(),
                role: StoredRole::new(
                    Uuid::new_v4(),
                    input.normalize()?,
                    source.as_ref().map(|(template, _)| template),
                ),
            });
        }
        TeamEdit::UpdatePosition {
            position_id,
            mut input,
        } => {
            let position = document.edit_position(position_id, &targets)?;
            if !position.kind.is_custom() {
                input.name = position.role.content().name;
            }
            position.role.update(input.normalize()?);
        }
        TeamEdit::SetPositionPermissions {
            position_id,
            file_permissions,
        } => {
            document
                .edit_position(position_id, &targets)?
                .file_permissions = file_permissions;
        }
        TeamEdit::RestorePosition {
            position_id,
            template,
        } => {
            let position = document.edit_position(position_id, &targets)?;
            if !position.kind.is_custom() {
                return Err(other("固定职位不能从模板恢复。"));
            }
            let (template, _) = load_current_template(&template_directory(&home.root), &template)?;
            position.role.restore(&template)?;
        }
        TeamEdit::DeletePosition { position_id } => {
            let index = document
                .stored
                .positions
                .iter()
                .position(|position| position.role.id == position_id && position.kind.is_custom())
                .ok_or_else(|| other("只能删除现有自定义职位。"))?;
            let position = &document.stored.positions[index];
            if position
                .members
                .iter()
                .any(|id| targets.agents.contains(id))
            {
                return Err(other("请先免去该职位的现任成员。"));
            }
            document.stored.positions.remove(index);
            document.cancel_pending_mora(position_id);
        }
        appointment @ (TeamEdit::Appoint { .. }
        | TeamEdit::Dismiss { .. }
        | TeamEdit::Transfer { .. }) => {
            apply_appointment(&mut document, &targets, appointment, None)?;
        }
    }
    document.revision = document.save(&directory(home))?;
    let team = document.project(home, &targets);
    super::profiles::sync_team_cards_locked(db, home, &team);
    Ok(team)
}

struct AppointmentAuthority {
    chief: bool,
    office: bool,
    project_ids: HashSet<String>,
    task_projects: HashMap<String, Vec<String>>,
}

impl AppointmentAuthority {
    fn load(
        db: &Db,
        session: &str,
        targets: &TeamTargets,
        positions: &[StoredPosition],
    ) -> Result<Self> {
        let denied = || other("当前会话没有团队任免权限。");
        let agent = super::session_agent_id(db, session)?.ok_or_else(denied)?;
        if !targets.active_agents.contains(&agent)
            || !db
                .get_session(session)?
                .is_some_and(|session| !session.is_archived())
        {
            return Err(denied());
        }
        let held = positions.iter().filter(|p| p.members.contains(&agent));
        let levels: HashSet<_> = held
            .clone()
            .map(|p| p.kind)
            .filter(|kind| *kind != TeamPositionKind::Specialist)
            .collect();
        if levels.len() > 1 {
            return Err(denied());
        }
        let chief = levels.contains(&TeamPositionKind::Chief);
        let office = levels.contains(&TeamPositionKind::Office);
        let project_ids: HashSet<_> = held
            .filter(|p| p.kind == TeamPositionKind::ProjectLead)
            .filter_map(|p| p.target_id.clone())
            .collect();
        let mut task_projects = HashMap::<String, Vec<String>>::new();
        if !chief && !office && !project_ids.is_empty() {
            let conn = db.read();
            let mut query =
                conn.prepare("SELECT workstream_id, project_id FROM workstream_projects")?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            for row in rows {
                let (task, project) = row?;
                task_projects.entry(task).or_default().push(project);
            }
        }
        Ok(Self {
            chief,
            office,
            project_ids,
            task_projects,
        })
    }

    fn allows(&self, position: &StoredPosition) -> bool {
        if self.chief {
            return position.kind != TeamPositionKind::Chief;
        }
        if self.office {
            return matches!(
                position.kind,
                TeamPositionKind::ProjectLead | TeamPositionKind::TaskLead
            );
        }
        position.kind == TeamPositionKind::TaskLead
            && position
                .target_id
                .as_ref()
                .and_then(|id| self.task_projects.get(id))
                .is_some_and(|projects| {
                    !projects.is_empty() && projects.iter().all(|id| self.project_ids.contains(id))
                })
    }
}

fn apply_appointment(
    document: &mut TeamDocument,
    targets: &TeamTargets,
    edit: TeamEdit,
    authority: Option<&AppointmentAuthority>,
) -> Result<()> {
    let positions = document.effective_positions(targets);
    let get = |id| {
        let position = positions.iter().find(|p| p.role.id == id);
        if let Some(authority) = authority {
            return position
                .filter(|p| authority.allows(p))
                .ok_or_else(|| other("当前会话没有该职位的任免权限。"));
        }
        position.ok_or_else(|| other("团队职位已移除，请重新读取。"))
    };
    let (agent, from, to) = match edit {
        TeamEdit::Dismiss {
            agent_id,
            position_id,
        } => {
            let position = get(position_id)?;
            if !position.members.contains(&agent_id) {
                return Err(other("所选智能体不是该职位的现任成员。"));
            }
            let current = document.edit_position(position_id, targets)?;
            current.members.retain(|id| *id != agent_id);
            document.cancel_pending_mora(position_id);
            return Ok(());
        }
        TeamEdit::Appoint {
            agent_id,
            position_id,
        } => (agent_id, Vec::new(), position_id),
        TeamEdit::Transfer {
            agent_id,
            from_position_ids,
            to_position_id,
        } => {
            if from_position_ids.is_empty()
                || from_position_ids.iter().any(|id| *id == to_position_id)
                || from_position_ids.iter().collect::<HashSet<_>>().len() != from_position_ids.len()
            {
                return Err(other("请明确选择至少一个不同且不重复的原职位。"));
            }
            (agent_id, from_position_ids, to_position_id)
        }
        _ => return Err(other("当前入口仅支持任命、免任或转任。")),
    };
    let target = get(to)?;
    if !target.members.is_empty() {
        return Err(other("目标职位已有成员，请先免任。"));
    }
    if !targets.active_agents.contains(&agent) {
        return Err(other("所选智能体已归档或移除，请重新选择。"));
    }
    for &id in &from {
        if !get(id)?.members.contains(&agent) {
            return Err(other("所选智能体未担任该原职位。"));
        }
    }
    if target.kind != TeamPositionKind::Specialist
        && positions.iter().any(|p| {
            p.kind != TeamPositionKind::Specialist
                && p.kind != target.kind
                && p.members.contains(&agent)
                && !from.contains(&p.role.id)
        })
    {
        return Err(other(
            "该智能体已在其他层级任职，请明确选择所有冲突的原职位后转任。",
        ));
    }
    for id in from {
        document.edit_position(id, targets)?.members.clear();
        document.cancel_pending_mora(id);
    }
    let target = document.edit_position(to, targets)?;
    target.members = vec![agent];
    document.cancel_pending_mora(to);
    Ok(())
}

/// The session ID is supplied by the verified CLI or desktop transport.
pub(crate) fn change_appointment_as_session(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    expected_revision: &str,
    edit: TeamEdit,
) -> Result<()> {
    let _lock = lock(home)?;
    let mut document = workspace_document(db, home)?;
    if document.revision != expected_revision {
        return Err(other("团队已修改，请重新读取。"));
    }
    let mut writer = db.write();
    let _reserved = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let targets = TeamTargets::load(db)?;
    let authority = AppointmentAuthority::load(
        db,
        session,
        &targets,
        &document.effective_positions(&targets),
    )?;
    apply_appointment(&mut document, &targets, edit, Some(&authority))?;
    document.save(&directory(home))?;
    super::profiles::sync_team_cards_locked(db, home, &document.project(home, &targets));
    Ok(())
}

#[cfg(test)]
fn appointment_positions_for_session(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
) -> Result<Vec<TeamPosition>> {
    let _lock = lock(home)?;
    let document = workspace_document(db, home)?;
    let targets = TeamTargets::load(db)?;
    let positions = document.effective_positions(&targets);
    let authority = AppointmentAuthority::load(db, session, &targets, &positions)?;
    Ok(positions
        .into_iter()
        .filter(|p| authority.allows(p))
        .map(|p| p.project(home))
        .collect())
}

pub(super) fn template_applications(
    home: &NoEndingHome,
    template_id: Uuid,
    template: &RoleTemplate,
) -> (Vec<TeamRoleApplication>, Vec<String>) {
    let team = match load(&directory(home)) {
        Ok(Some(team)) => team,
        Ok(None) => return (vec![], vec![]),
        Err(error) => return (vec![], vec![error.to_string()]),
    };
    let applications = team
        .stored
        .positions
        .into_iter()
        .filter(|position| {
            position.kind.is_custom() && position.role.template_id == Some(template_id)
        })
        .map(|position| TeamRoleApplication {
            team_id: team.stored.id,
            team_name: team.stored.team.name.clone(),
            role: position.role.project(Some(template.clone())),
        })
        .collect();
    (applications, Vec::new())
}

pub(super) struct TeamTemplateChanges(Option<TeamDocument>);

pub(super) fn prepare_template_changes(
    home: &NoEndingHome,
    template: &StoredTemplate,
    selections: Vec<TeamRoleApplicationVersion>,
) -> Result<TeamTemplateChanges> {
    if selections.is_empty() {
        return Ok(TeamTemplateChanges(None));
    }
    let mut document = load(&directory(home))?.ok_or_else(|| other("工作区团队未初始化。"))?;
    if document.stored.schema_version != SCHEMA_VERSION {
        return Err(other("请先打开工作区团队以迁移旧版职位。"));
    }
    let mut seen = HashSet::new();
    for selection in selections {
        if selection.team_id != WORKSPACE_TEAM {
            return Err(other("团队已修改，请重新读取。"));
        }
        let role_id = team_id(&selection.role.id)?;
        if !seen.insert(role_id) {
            return Err(other("同一职位只能选择一次。"));
        }
        let role = &mut document
            .stored
            .positions
            .iter_mut()
            .find(|position| position.kind.is_custom() && position.role.id == role_id)
            .ok_or_else(|| other("自定义职位已移除，请重新读取。"))?
            .role;
        if role.revision() != selection.role.revision {
            return Err(other("团队职位已修改，请重新读取。"));
        }
        role.restore(template)?;
    }
    Ok(TeamTemplateChanges(Some(document)))
}

impl TeamTemplateChanges {
    pub(super) fn save(self, home: &NoEndingHome) -> Vec<String> {
        self.0
            .into_iter()
            .filter_map(|team| {
                team.save(&directory(home))
                    .err()
                    .map(|error| format!("{} · {error}", team.stored.team.name))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::AgentTool,
        workspace::{wiring::WorkspaceLayer, workstream},
    };

    #[test]
    fn appointment_authority_uses_current_seats_and_all_task_projects_for_an_atomic_transfer() {
        use TeamEdit::{Appoint, CreatePosition, Dismiss, Transfer};

        let root = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(root.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        let roots = crate::skills::Roots {
            home: root.path().into(),
            codex: root.path().join("codex"),
            claude: root.path().join("claude"),
            pi: root.path().join("pi"),
            dsh: root.path().join("dsh"),
        };
        let actor = |name: &str| {
            let profile = super::super::create_profile_with_roots(
                &db,
                &home,
                &layer,
                super::super::AgentCreate {
                    name: name.into(),
                    soul_md: None,
                    template: None,
                },
                &roots,
            )
            .unwrap();
            let path = db
                .list_workspace_paths_for_project(&profile.id)
                .unwrap()
                .remove(0);
            let session = db
                .upsert_logical_session_unchecked(
                    AgentTool::Codex,
                    name,
                    None,
                    Some(&path.canonical_path),
                    Some(&path.id),
                    None,
                    None,
                    None,
                )
                .unwrap()
                .0;
            (
                super::super::session_agent_id(&db, &session)
                    .unwrap()
                    .unwrap(),
                session,
            )
        };
        let (chief, chief_session) = actor("chief");
        let (office, office_session) = actor("office");
        let (leader, leader_session) = actor("lead");
        let (member, member_session) = actor("member");
        for id in ["project-a", "project-b"] {
            db.upsert_project(&crate::domain::Project {
                id: id.into(),
                name: id.into(),
                git_id: None,
                name_customized: true,
                visibility: "normal".into(),
                created_at: "2025-01-01".into(),
                updated_at: "2025-01-01".into(),
            })
            .unwrap();
        }
        let task = |name, projects: &[&str]| {
            let projects: Vec<_> = projects.iter().map(|id| (*id).into()).collect();
            let task = workstream::create_workstream(&db, name, "", &projects).unwrap();
            target_position_id(TeamPositionKind::TaskLead, &task.id)
        };
        let solo = task("one project", &["project-a"]);
        let cross = task("both projects", &["project-a", "project-b"]);
        let independent = task("no project", &[]);
        let a = target_position_id(TeamPositionKind::ProjectLead, "project-a");
        let b = target_position_id(TeamPositionKind::ProjectLead, "project-b");
        let read = || list_teams(&db, &home).unwrap().teams.pop().unwrap();
        let gui = |edit| change_team(&db, &home, read().version, edit);
        let call = |session, edit| {
            change_appointment_as_session(&db, &home, session, &read().version.revision, edit)
        };
        let role = |kind, name: &str| {
            let team = gui(CreatePosition {
                kind,
                input: RoleContent {
                    name: name.into(),
                    description: String::new(),
                    prompt: String::new(),
                },
                template: None,
            })
            .unwrap();
            let role = team
                .positions
                .into_iter()
                .find(|p| p.role.content.name == name)
                .unwrap();
            Uuid::parse_str(&role.role.version.id).unwrap()
        };
        let office_a = role(TeamPositionKind::Office, "Office A");
        let office_b = role(TeamPositionKind::Office, "Office B");
        let specialist = role(TeamPositionKind::Specialist, "Specialist A");
        let specialist_b = role(TeamPositionKind::Specialist, "Specialist B");
        let specialist_c = role(TeamPositionKind::Specialist, "Specialist C");
        let members = |id: Uuid| {
            read()
                .positions
                .into_iter()
                .find(|p| p.role.version.id == id.to_string())
                .unwrap()
                .members
        };
        let appoint = |agent_id, position_id| Appoint {
            agent_id,
            position_id,
        };

        gui(appoint(chief, CHIEF)).unwrap();
        assert!(call(
            &chief_session,
            TeamEdit::SetPositionPermissions {
                position_id: CHIEF,
                file_permissions: ProjectFilePermissions { vault: true },
            }
        )
        .is_err());
        assert!(
            !position_file_permissions_conn(&db.read(), &home, chief)
                .unwrap()
                .vault
        );
        let view = crate::cli::team::show(&db, &home, &chief_session).unwrap();
        let seats = view["positions"].as_array().unwrap();
        assert!(seats
            .iter()
            .all(|s| s["file_permissions"]["vault"].is_boolean()));
        assert_eq!(
            seats
                .iter()
                .filter(|s| s["file_permissions"]["vault"] == true)
                .count(),
            1
        );
        call(&chief_session, appoint(office, office_a)).unwrap();
        call(&chief_session, appoint(office, office_b)).unwrap();
        call(&chief_session, appoint(chief, specialist)).unwrap();
        call(&chief_session, appoint(chief, specialist_b)).unwrap();
        assert!(call(
            &chief_session,
            Dismiss {
                agent_id: chief,
                position_id: CHIEF
            }
        )
        .is_err());
        assert!(call(&office_session, appoint(member, specialist)).is_err());
        assert!(call(
            &office_session,
            Dismiss {
                agent_id: office,
                position_id: office_a
            }
        )
        .is_err());
        call(&chief_session, appoint(member, specialist_c)).unwrap();
        assert!(call(&member_session, appoint(member, solo)).is_err());
        assert!(call(
            &office_session,
            Transfer {
                agent_id: member,
                from_position_ids: vec![specialist_c],
                to_position_id: solo,
            }
        )
        .is_err());
        assert_eq!(members(specialist_c), vec![member]);
        assert!(members(solo).is_empty());

        call(&office_session, appoint(leader, a)).unwrap();
        assert!(call(&leader_session, appoint(member, cross)).is_err());
        assert!(call(&leader_session, appoint(member, independent)).is_err());
        call(&leader_session, appoint(member, solo)).unwrap();
        assert!(gui(appoint(leader, solo)).is_err());
        assert_eq!(members(solo), vec![member]);
        call(&office_session, appoint(leader, b)).unwrap();

        let visible: HashSet<_> = appointment_positions_for_session(&db, &home, &leader_session)
            .unwrap()
            .into_iter()
            .map(|p| p.role.version.id)
            .collect();
        assert_eq!(
            visible,
            HashSet::from([solo.to_string(), cross.to_string()])
        );
        let before = read().version.revision;
        assert!(call(
            &office_session,
            Transfer {
                agent_id: leader,
                from_position_ids: vec![a],
                to_position_id: cross
            }
        )
        .is_err());
        assert_eq!(read().version.revision, before);
        assert_eq!(members(a), vec![leader]);
        assert_eq!(members(b), vec![leader]);
        assert!(members(cross).is_empty());
        call(
            &office_session,
            Transfer {
                agent_id: leader,
                from_position_ids: vec![a, b],
                to_position_id: cross,
            },
        )
        .unwrap();
        assert!(members(a).is_empty());
        assert!(members(b).is_empty());
        assert_eq!(members(cross), vec![leader]);
        assert!(call(
            &leader_session,
            Dismiss {
                agent_id: member,
                position_id: solo
            }
        )
        .is_err());
        assert!(change_appointment_as_session(
            &db,
            &home,
            &office_session,
            &before,
            Dismiss {
                agent_id: leader,
                position_id: cross
            }
        )
        .is_err());
        crate::lifecycle::archive_session(&db, &office_session).unwrap();
        assert!(call(
            &office_session,
            Dismiss {
                agent_id: leader,
                position_id: cross
            }
        )
        .is_err());
        assert_eq!(members(cross), vec![leader]);
    }
}
