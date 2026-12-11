//! One revisioned workspace team, with fixed positions projected from current targets.
use super::{files, lock, profiles::project_archive_by_id, roles::*};
use crate::{
    error::{other, Result},
    storage::{workspace::project_merge_targets_conn, Db},
    workspace::home::NoEndingHome,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const SCHEMA_VERSION: u32 = 2;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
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
    pub(crate) delegated_session_id: Option<String>,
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
    DelegateAppointment {
        position_id: Uuid,
        session_id: Option<String>,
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
    positions: Vec<StoredPosition>,
    /// Keep predecessor entries when a merged project seat is explicitly edited.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    previous_project_positions: Vec<StoredPosition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_mora: Vec<Uuid>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPosition {
    kind: TeamPositionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_id: Option<String>,
    #[serde(default)]
    members: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delegated_session_id: Option<String>,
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
            delegated_session_id: None,
            role: StoredRole::new(id, content, None),
        }
    }

    fn valid(&self) -> bool {
        let target = self.target_id.as_deref();
        let correct_kind = match self.kind {
            TeamPositionKind::Chief => target.is_none() && self.role.id == CHIEF,
            TeamPositionKind::Office | TeamPositionKind::Specialist => {
                target.is_none() && self.role.id != CHIEF
            }
            TeamPositionKind::ProjectLead | TeamPositionKind::TaskLead => target
                .filter(|id| !id.trim().is_empty())
                .is_some_and(|id| self.role.id == target_position_id(self.kind, id)),
        };
        correct_kind
            && self.role.has_valid_name()
            && (self.kind.is_custom() || self.members.len() <= 1)
            && self.members.iter().collect::<HashSet<_>>().len() == self.members.len()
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
            delegated_session_id: self.delegated_session_id,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyTeam {
    schema_version: u32,
    id: Uuid,
    team: TeamInput,
    #[serde(default)]
    positions: Vec<LegacyPosition>,
    #[serde(default)]
    project_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyPosition {
    #[serde(default)]
    members: Vec<Uuid>,
    role: StoredRole,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceStewardPreset {
    team: TeamInput,
    position: RoleContent,
    chief: RoleContent,
    project_lead: RoleContent,
    task_lead: RoleContent,
}

struct TeamDocument {
    stored: StoredTeam,
    revision: String,
}

fn directory(home: &NoEndingHome) -> PathBuf {
    home.root.join("teams")
}

pub(crate) fn workspace_team_path(home: &NoEndingHome) -> PathBuf {
    directory(home).join(WORKSPACE_FILE)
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
    if stored.schema_version != SCHEMA_VERSION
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

fn legacy_teams(root: &Path) -> Result<Vec<LegacyTeam>> {
    let mut teams = Vec::new();
    for entry in fs::read_dir(root)? {
        let file = entry?.file_name();
        let Some(filename) = file.to_str() else {
            continue;
        };
        let Some(id) = filename
            .strip_suffix(".toml")
            .and_then(|stem| Uuid::parse_str(stem).ok())
        else {
            continue;
        };
        if filename != format!("{id}.toml") {
            continue;
        }
        let Some((text, _)) = files::read_document(root, filename)? else {
            continue;
        };
        let team: LegacyTeam = parse(filename, &text)?;
        let mut ids = HashSet::new();
        if team.schema_version != 1
            || team.id != id
            || name(&team.team.name, "团队名称").is_err()
            || team.team.name.contains(['\r', '\n'])
            || team.positions.iter().any(|position| {
                !position.role.has_valid_name()
                    || !ids.insert(position.role.id)
                    || position.members.iter().collect::<HashSet<_>>().len()
                        != position.members.len()
            })
        {
            return Err(other(format!("{filename} 的旧版团队数据无效。")));
        }
        teams.push(team);
    }
    teams.sort_by_key(|team| (team.id != WORKSPACE_TEAM, team.id));
    Ok(teams)
}

fn append_section(output: &mut String, heading: &str, body: &str) {
    if body.is_empty() {
        return;
    }
    if !output.is_empty() {
        output.push_str("\n\n");
    }
    output.push_str("## ");
    output.push_str(heading);
    output.push_str("\n\n");
    output.push_str(body);
}

fn workspace_preset() -> Result<WorkspaceStewardPreset> {
    parse(
        "预置工作区管家团队",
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
    if let Some(mut document) = load(&root)? {
        if !document.stored.pending_mora.is_empty() && (mora.is_some() || finish_preset) {
            for id in document.stored.pending_mora.drain(..) {
                if let Some(position) = document
                    .stored
                    .positions
                    .iter_mut()
                    .find(|p| p.role.id == id)
                {
                    if position.members.is_empty() {
                        position.members.extend(mora);
                    }
                }
            }
            document.revision = document.save(&root)?;
        }
        return Ok(document);
    }
    create_role_directory(&root)?;
    let legacy = legacy_teams(&root)?;
    let preset = workspace_preset()?;
    let primary = legacy
        .first()
        .filter(|team| team.id == WORKSPACE_TEAM || legacy.len() == 1);
    let mut settings = preset.team;
    if let Some(primary) = primary {
        if primary.id != WORKSPACE_TEAM || primary.team.name != "NoEnding 工作区管家" {
            settings.name.clone_from(&primary.team.name);
        }
        if !primary.team.description.is_empty() {
            settings.description.clone_from(&primary.team.description);
        }
    }
    let mut stored = StoredTeam {
        schema_version: SCHEMA_VERSION,
        id: WORKSPACE_TEAM,
        team: settings,
        positions: vec![StoredPosition::fixed(
            TeamPositionKind::Chief,
            CHIEF,
            None,
            preset.chief,
        )],
        previous_project_positions: Vec::new(),
        pending_mora: Vec::new(),
    };
    let primary = primary.map(|team| team.id);
    let mut used = HashSet::from([CHIEF, WORKSPACE_STEWARD]);
    let mut has_steward = false;
    let mut has_legacy_chief = false;
    if !legacy.is_empty() {
        let targets = TeamTargets::load(db)?;
        let mut available = targets
            .positions
            .iter()
            .filter(|p| p.kind == TeamPositionKind::ProjectLead)
            .map(|p| (p.role.id, p.clone()))
            .collect::<HashMap<_, _>>();
        let scoped: Vec<_> = legacy
            .into_iter()
            .map(|team| {
                let project = legacy_project_target(&team.project_ids, &targets, &available);
                (team, project)
            })
            .collect();
        let mut candidates = HashMap::new();
        for (team, project) in &scoped {
            for position in &team.positions {
                if let Some(seat) = legacy_fixed_seat(position, &team.project_ids, *project) {
                    *candidates.entry(seat).or_insert(0usize) += 1;
                }
            }
        }
        has_legacy_chief = candidates.contains_key(&CHIEF);
        for (team, project) in scoped {
            if Some(team.id) != primary {
                append_section(
                    &mut stored.team.description,
                    &team.team.name,
                    &team.team.description,
                );
            }
            append_section(
                &mut stored.team.guidelines,
                &format!("历史约定 · {}", team.team.name),
                &team.team.guidelines,
            );
            for mut position in team.positions {
                let original = position.role.id;
                let is_steward = team.id == WORKSPACE_TEAM && original == WORKSPACE_STEWARD;
                has_steward |= is_steward;
                let fixed_seat =
                    legacy_fixed_seat(&position, &team.project_ids, project).filter(|seat| {
                        !is_steward
                            && candidates.get(seat) == Some(&1)
                            && position.members.len() <= 1
                            && position
                                .members
                                .iter()
                                .all(|id| targets.agents.contains(id))
                            && !position.role.has_template_source()
                    });
                match fixed_seat {
                    Some(CHIEF) => migrate_fixed_position(&mut stored.positions[0], position)?,
                    Some(seat) => {
                        let mut target = available
                            .remove(&seat)
                            .ok_or_else(|| other("旧职位对应的项目已失效。"))?;
                        migrate_fixed_position(&mut target, position)?;
                        stored.positions.push(target);
                    }
                    None => {
                        if !is_steward && !used.insert(original) {
                            position.role.id =
                                stable_position_id(team.id.as_bytes(), original.as_bytes());
                            used.insert(position.role.id);
                        }
                        stored.positions.push(StoredPosition {
                            kind: TeamPositionKind::Specialist,
                            target_id: None,
                            members: position.members,
                            delegated_session_id: None,
                            role: position.role,
                        });
                    }
                }
            }
        }
    }
    if !has_steward {
        stored.positions.push(StoredPosition {
            kind: TeamPositionKind::Specialist,
            target_id: None,
            members: Vec::new(),
            delegated_session_id: None,
            role: StoredRole::new(WORKSPACE_STEWARD, preset.position.normalize()?, None),
        });
        seed_mora(&mut stored, WORKSPACE_STEWARD, mora, finish_preset);
    }
    if !has_legacy_chief {
        seed_mora(&mut stored, CHIEF, mora, finish_preset);
    }
    // Publish only after all input files are read successfully. The old TOMLs
    // stay byte-for-byte intact and are never consulted after the atomic publish.
    let revision = write_toml(&root, WORKSPACE_FILE, None, &stored)?;
    Ok(TeamDocument { stored, revision })
}

fn seed_mora(stored: &mut StoredTeam, role_id: Uuid, mora: Option<Uuid>, finish_preset: bool) {
    if let Some(mora) = mora {
        if let Some(position) = stored.positions.iter_mut().find(|p| p.role.id == role_id) {
            position.members.push(mora);
        }
    } else if !finish_preset {
        stored.pending_mora.push(role_id);
    }
}

fn legacy_project_target(
    project_ids: &[String],
    targets: &TeamTargets,
    available: &HashMap<Uuid, StoredPosition>,
) -> Option<Uuid> {
    let mut current_ids = project_ids
        .iter()
        .map(|id| targets.merged_projects.get(id).unwrap_or(id));
    let first = current_ids.next()?;
    if current_ids.any(|id| id != first) {
        return None;
    }
    let seat = target_position_id(TeamPositionKind::ProjectLead, first);
    available.contains_key(&seat).then_some(seat)
}

fn legacy_fixed_seat(
    position: &LegacyPosition,
    project_ids: &[String],
    project_seat: Option<Uuid>,
) -> Option<Uuid> {
    match position.role.name() {
        "总负责人" if project_ids.is_empty() => Some(CHIEF),
        "项目负责人" => project_seat,
        _ => None,
    }
}

fn migrate_fixed_position(position: &mut StoredPosition, source: LegacyPosition) -> Result<()> {
    let mut content = source.role.content();
    content.name = name(position.role.name(), "职位名称")?;
    position.role.update(content);
    position.members = source.members;
    Ok(())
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
    let document = load(&directory(home))?;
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
}

impl TeamTargets {
    fn load(db: &Db) -> Result<Self> {
        let preset = workspace_preset()?;
        let conn = db.read();
        let read = conn.unchecked_transaction()?;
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
        let agents = {
            let mut query = read.prepare("SELECT agent_id FROM project_agents")?;
            let rows = query.query_map([], |row| {
                crate::storage::agent_profiles::read_agent_id(row, 0)
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let merged_projects = project_merge_targets_conn(&read)?;
        read.commit()?;
        Ok(Self {
            positions,
            merged_projects,
            agents,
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
        for source in sources {
            if source.role.id == target.role.id {
                position
                    .delegated_session_id
                    .clone_from(&source.delegated_session_id);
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
        position
    }
}

fn keep_distinct_text(output: &mut Vec<String>, text: String) {
    if !text.is_empty() && !output.contains(&text) {
        output.push(text);
    }
}

impl TeamDocument {
    fn project(self, home: &NoEndingHome, targets: &TeamTargets) -> Team {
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
        let positions = self
            .stored
            .positions
            .iter()
            .filter(|position| {
                position.kind.is_custom() || position.kind == TeamPositionKind::Chief
            })
            .cloned()
            .map(|mut position| {
                position.members.retain(|id| targets.agents.contains(id));
                position.project(home)
            })
            .chain(targets.positions.iter().map(|target| {
                targets
                    .current_position(
                        target,
                        by_target.remove(&target.role.id).into_iter().flatten(),
                    )
                    .project(home)
            }))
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
                    let mut historical = position.clone();
                    historical.delegated_session_id = None;
                    self.stored.previous_project_positions.push(historical);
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
                delegated_session_id: None,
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
        TeamEdit::RestorePosition {
            position_id,
            template,
        } => {
            let position = document.edit_position(position_id, &targets)?;
            if !position.kind.is_custom() {
                return Err(other("固定职位只能修改职责或任命。"));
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
            document.stored.positions.remove(index);
            document.cancel_pending_mora(position_id);
        }
        TeamEdit::SetMembers {
            position_id,
            members,
        } => {
            set_members(
                db,
                home,
                document.edit_position(position_id, &targets)?,
                members,
            )?;
            document.cancel_pending_mora(position_id);
        }
        TeamEdit::DelegateAppointment {
            position_id,
            session_id,
        } => {
            let position = document.edit_position(position_id, &targets)?;
            if let Some(session) = &session_id {
                require_active_session(db, session)?;
            }
            position.delegated_session_id = session_id;
        }
    }
    document.revision = document.save(&directory(home))?;
    Ok(document.project(home, &targets))
}

fn require_active_session(db: &Db, id: &str) -> Result<()> {
    if !db
        .get_session(id)?
        .is_some_and(|session| !session.is_archived())
    {
        return Err(other("委托会话已归档或移除，请重新选择。"));
    }
    Ok(())
}

fn set_members(
    db: &Db,
    home: &NoEndingHome,
    position: &mut StoredPosition,
    members: Vec<Uuid>,
) -> Result<()> {
    if !position.kind.is_custom() && members.len() > 1 {
        return Err(other("固定职位只能任命一名智能体。"));
    }
    let mut selected = HashSet::new();
    for id in &members {
        if !selected.insert(id) {
            return Err(other("同一职位内不能重复分配智能体。"));
        }
        if !project_archive_by_id(db, home, *id)?.is_some_and(|(project, _)| {
            project.visibility == "normal" || position.members.contains(id)
        }) {
            return Err(other("所选智能体已归档或移除，请重新选择。"));
        }
    }
    position.members = members;
    position.delegated_session_id = None;
    Ok(())
}

/// The caller supplies a desktop-verified session, never a claimed session ID.
pub(crate) fn appoint_as_delegate(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    position_id: Uuid,
    members: Vec<Uuid>,
) -> Result<()> {
    let _lock = lock(home)?;
    let mut document = load(&directory(home))?.ok_or_else(|| other("工作区团队未初始化。"))?;
    let targets = TeamTargets::load(db)?;
    let position = document.edit_position(position_id, &targets)?;
    if position.delegated_session_id.as_deref() != Some(session) {
        return Err(other("当前会话没有此职位的一次性任命授权。"));
    }
    require_active_session(db, session)?;
    set_members(db, home, position, members)?;
    document.cancel_pending_mora(position_id);
    document.save(&directory(home))?;
    Ok(())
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
    use crate::{domain::AgentTool, lifecycle, workspace::workstream};

    #[test]
    fn appointment_delegation_binds_one_active_session_and_is_consumed_once() {
        let directory = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(directory.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let session = |native| {
            db.upsert_logical_session_unchecked(
                AgentTool::Codex,
                native,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .0
        };
        let delegate = session("delegate");
        let stranger = session("stranger");
        let task = workstream::create_workstream(&db, "交接", "", &[]).unwrap();
        let task_slot = target_position_id(TeamPositionKind::TaskLead, &task.id);
        let read = || list_teams(&db, &home).unwrap().teams.pop().unwrap();
        let grant = |session_id: Option<&str>| {
            change_team(
                &db,
                &home,
                read().version,
                TeamEdit::DelegateAppointment {
                    position_id: CHIEF,
                    session_id: session_id.map(str::to_owned),
                },
            )
        };
        let chief = || {
            read()
                .positions
                .into_iter()
                .find(|position| position.kind == TeamPositionKind::Chief)
                .unwrap()
        };
        assert!(grant(Some("missing")).is_err());
        grant(Some(&delegate)).unwrap();
        assert_eq!(
            chief().delegated_session_id.as_deref(),
            Some(delegate.as_str())
        );
        assert!(appoint_as_delegate(&db, &home, &stranger, CHIEF, vec![]).is_err());
        assert!(appoint_as_delegate(&db, &home, &delegate, task_slot, vec![]).is_err());
        assert!(appoint_as_delegate(&db, &home, &delegate, CHIEF, vec![Uuid::new_v4()]).is_err());
        let appoint = || appoint_as_delegate(&db, &home, &delegate, CHIEF, vec![]);
        std::thread::scope(|scope| {
            let simultaneous = scope.spawn(appoint);
            assert_ne!(appoint().is_ok(), simultaneous.join().unwrap().is_ok());
        });
        assert_eq!(chief().delegated_session_id, None);
        grant(Some(&delegate)).unwrap();
        change_team(
            &db,
            &home,
            read().version,
            TeamEdit::SetMembers {
                position_id: CHIEF,
                members: Vec::new(),
            },
        )
        .unwrap();
        assert!(appoint().is_err());
        grant(Some(&delegate)).unwrap();
        lifecycle::archive_session(&db, &delegate).unwrap();
        assert!(appoint().is_err());
        assert!(grant(Some(&delegate)).is_err());
        grant(None).unwrap();
        assert_eq!(chief().delegated_session_id, None);
    }
}
