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
    path::{Path, PathBuf},
};
use uuid::Uuid;

mod presets;

const SCHEMA_VERSION: u32 = 5;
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
    #[serde(default)]
    pub labels: TeamLabels,
}

/// Presentation only. Membership, permissions and target IDs never depend on text.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct TeamLabels {
    pub user: String,
    pub chief: String,
    pub member: String,
    pub project_lead: String,
    pub task_lead: String,
}

impl Default for TeamLabels {
    fn default() -> Self {
        Self {
            user: "用户".into(),
            chief: "总负责人".into(),
            member: "成员".into(),
            project_lead: "项目负责人".into(),
            task_lead: "任务负责人".into(),
        }
    }
}
impl TeamLabels {
    fn normalize(&mut self) -> Result<()> {
        let mut seen = HashSet::new();
        for label in [
            &mut self.user,
            &mut self.chief,
            &mut self.member,
            &mut self.project_lead,
            &mut self.task_lead,
        ] {
            *label = label.trim().to_owned();
            if label.is_empty()
                || label.chars().count() > 24
                || label
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            {
                return Err(other("团队称呼需为 1 至 24 个字的单行文字。"));
            }
            if !seen.insert(label.to_lowercase()) {
                return Err(other("团队称呼不能重复。"));
            }
        }
        Ok(())
    }
    // Substitute in one pass so a user label containing another role's
    // default name is never expanded a second time.
    fn render(&self, mut text: &str) -> String {
        let defaults = Self::default();
        if *self == defaults {
            return text.to_owned();
        }
        let names = [
            (&defaults.user, &self.user),
            (&defaults.member, &self.member),
            (&defaults.chief, &self.chief),
            (&defaults.project_lead, &self.project_lead),
            (&defaults.task_lead, &self.task_lead),
        ];
        let mut display = String::with_capacity(text.len());
        while let Some((index, from, to)) = names
            .iter()
            .filter_map(|(from, to)| text.find(from.as_str()).map(|i| (i, *from, *to)))
            .min_by_key(|(i, _, _)| *i)
        {
            display.push_str(&text[..index]);
            display.push_str(to);
            text = &text[index + from.len()..];
        }
        display.push_str(text);
        display
    }

    fn preserve_default(&self, original: &str, preset: &str, submitted: &mut String) {
        if original == preset && *submitted == self.render(preset) {
            original.clone_into(submitted);
        }
    }

    pub(crate) fn position(&self, kind: TeamPositionKind) -> &str {
        match kind {
            TeamPositionKind::Chief => &self.chief,
            TeamPositionKind::ProjectLead => &self.project_lead,
            TeamPositionKind::TaskLead => &self.task_lead,
            _ => &self.member,
        }
    }
}

impl TeamInput {
    fn normalize(mut self) -> Result<Self> {
        self.labels.normalize()?;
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
    pub(crate) member_ids: Vec<Uuid>,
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
    AddMember {
        agent_id: Uuid,
    },
    RemoveMember {
        agent_id: Uuid,
    },
    UpdatePosition {
        position_id: Uuid,
        input: RoleContent,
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredTeam {
    schema_version: u32,
    id: Uuid,
    team: TeamInput,
    #[serde(default)]
    member_ids: Vec<Uuid>,
    #[serde(default)]
    preset_members_seeded: bool,
    // A legacy member can be explicitly removed between an early team
    // read and the first desktop startup. Consume these choices once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed_before_seed: Vec<Uuid>,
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
            role: StoredRole::new(id, content),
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

    fn project(self) -> TeamPosition {
        TeamPosition {
            role: self.role.project(),
            kind: self.kind,
            target_id: self.target_id,
            members: self.members,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceStewardPreset {
    team: TeamInput,
    chief: RoleContent,
    project_lead: RoleContent,
    task_lead: RoleContent,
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
#[cfg(test)]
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
    let mut stored: StoredTeam = parse(WORKSPACE_FILE, &text)?;
    stored.team.labels.normalize()?;
    let mut ids = HashSet::new();
    // Only v5 can specify independent members. Legacy positions are parsed
    // solely so their occupants can be retained when upgrading.
    let members: HashSet<_> = stored.member_ids.iter().copied().collect();
    let valid_version = match stored.schema_version {
        3 => stored.preset.is_none(),
        4 => stored
            .preset
            .as_ref()
            .is_some_and(presets::Defaults::valid_v4),
        SCHEMA_VERSION => {
            stored.preset.as_ref().is_some_and(presets::Defaults::valid)
                && members.len() == stored.member_ids.len()
                && stored
                    .positions
                    .iter()
                    .all(|p| !p.kind.is_custom() && p.members.iter().all(|id| members.contains(id)))
                && stored.pending_mora.iter().all(|seat| *seat == CHIEF)
        }
        _ => false,
    };
    if !valid_version
        || (stored.schema_version < SCHEMA_VERSION
            && (!members.is_empty()
                || stored.preset_members_seeded
                || !stored.removed_before_seed.is_empty()))
        || (stored.schema_version == SCHEMA_VERSION && stored.chief_conflict().is_some())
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
    if let Some(mut document) = presets::load_synced(db, &root)? {
        if document.stored.pending_mora.is_empty() || (mora.is_none() && !finish_preset) {
            return Ok(document);
        }
        document.stored.pending_mora.clear();
        if let Some(id) = mora {
            let targets = TeamTargets::load(db)?;
            let available = !document
                .effective_positions(&targets)
                .iter()
                .any(|p| p.members.contains(&id));
            if available && !document.stored.removed_before_seed.contains(&id) {
                document.retire_target_memberships(&targets, id)?;
                seed_mora(&mut document.stored, Some(id), true);
            }
        }
        document.revision = document.save(&root)?;
        return Ok(document);
    }
    create_storage_directory(&root)?;
    let mut stored = presets::new_team(&workspace_preset()?);
    seed_mora(&mut stored, mora, finish_preset);
    let mut document = TeamDocument {
        stored,
        revision: String::new(),
    };
    document.revision = write_toml(&root, WORKSPACE_FILE, None, &document.stored)?;
    Ok(document)
}

impl StoredTeam {
    fn chief_conflict(&self) -> Option<Uuid> {
        let chief = *self
            .positions
            .iter()
            .find(|p| p.kind == TeamPositionKind::Chief)?
            .members
            .first()?;
        self.positions
            .iter()
            .any(|p| p.target_id.is_some() && p.members.contains(&chief))
            .then_some(chief)
    }

    fn include_member(&mut self, id: Uuid) {
        self.removed_before_seed.retain(|removed| *removed != id);
        if !self.member_ids.contains(&id) {
            self.member_ids.push(id);
        }
    }
}

fn seed_mora(stored: &mut StoredTeam, mora: Option<Uuid>, finish_preset: bool) {
    if let Some(id) = mora {
        if let Some(chief) = stored.positions.iter_mut().find(|p| p.role.id == CHIEF) {
            if chief.members.is_empty() {
                chief.members.push(id);
                stored.include_member(id);
            }
        }
    } else if !finish_preset {
        stored.pending_mora.push(CHIEF);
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

/// Called with the agent lock held, after profile creation. Commit both
/// membership and the one-time marker in the same revision. An early CLI
/// read may already have created the team without any profiles.
pub(super) fn seed_team_members_locked(db: &Db, home: &NoEndingHome, ids: &[Uuid]) -> Result<()> {
    let mut document = workspace_document(db, home)?;
    if document.stored.preset_members_seeded || ids.is_empty() {
        return Ok(());
    }
    let targets = TeamTargets::load(db)?;
    for &id in ids {
        if !targets.agents.contains(&id) {
            return Err(other("预置成员没有已登记的智能体档案。"));
        }
        if !document.stored.removed_before_seed.contains(&id) {
            document.stored.include_member(id);
        }
    }
    document.stored.removed_before_seed.clear();
    document.stored.preset_members_seeded = true;
    document.save(&directory(home))?;
    Ok(())
}

fn workspace_document(db: &Db, home: &NoEndingHome) -> Result<TeamDocument> {
    let document = presets::load_synced(db, &directory(home))?;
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
    preset: WorkspaceStewardPreset,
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
                &preset.project_lead,
            ),
            (
                TeamPositionKind::TaskLead,
                "SELECT id, title FROM workstreams ORDER BY title, id",
                &preset.task_lead,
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
            preset,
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
        for source in sources {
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
            .filter(|position| position.kind == TeamPositionKind::Chief)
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

    fn project(mut self, targets: &TeamTargets) -> Team {
        // Only stock text follows display labels. Existing user prose is literal.
        let labels = &self.stored.team.labels;
        let preset = &targets.preset;
        let mut rendered = HashMap::new();
        if labels != &TeamLabels::default() {
            if self.stored.team.guidelines == preset.team.guidelines {
                self.stored.team.guidelines = labels.render(&preset.team.guidelines);
            }
            for role in [&preset.chief, &preset.project_lead, &preset.task_lead] {
                for field in [&role.description, &role.prompt] {
                    rendered.insert(field.as_str(), labels.render(field));
                }
            }
        }
        let positions = self
            .effective_positions(targets)
            .into_iter()
            .map(StoredPosition::project)
            .map(|mut p| {
                if p.kind == TeamPositionKind::Chief {
                    p.role.content.name = labels.chief.clone();
                }
                if !rendered.is_empty() {
                    for field in [&mut p.role.content.description, &mut p.role.content.prompt] {
                        if let Some(text) = rendered.get(field.as_str()) {
                            field.clone_from(text)
                        }
                    }
                }
                p
            })
            .collect();
        Team {
            version: RoleVersion {
                id: self.stored.id.to_string(),
                revision: self.revision,
            },
            content: self.stored.team,
            member_ids: self
                .stored
                .member_ids
                .into_iter()
                .filter(|id| targets.agents.contains(id))
                .collect(),
            positions,
        }
    }

    fn save(&self, root: &Path) -> Result<String> {
        if self.stored.chief_conflict().is_some() {
            return Err(other("总负责人不能兼任项目或任务负责人。"));
        }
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
            .find(|position| position.role.id == id && position.kind == TeamPositionKind::Chief)
            .ok_or_else(|| other("团队职位已移除，请重新读取。"))
    }

    // After checking live appointments, retire latent claims too. Materialize
    // merged vacancies before deleting a claimant: otherwise the other former
    // lead could silently gain the seat unintentionally.
    fn retire_target_memberships(&mut self, targets: &TeamTargets, agent: Uuid) -> Result<()> {
        let affected: HashSet<_> = self
            .stored
            .positions
            .iter()
            .filter(|p| p.target_id.is_some() && p.members.contains(&agent))
            .map(|p| targets.canonical_role_id(p))
            .collect();
        if affected.is_empty() {
            return Ok(());
        }
        for target in &targets.positions {
            if affected.contains(&target.role.id) {
                self.edit_position(target.role.id, targets)?;
            }
        }
        for seat in &mut self.stored.positions {
            if seat.target_id.is_some() && seat.members.contains(&agent) {
                seat.members.clear();
            }
        }
        Ok(())
    }

    fn cancel_pending_mora(&mut self, id: Uuid) {
        self.stored.pending_mora.retain(|pending| *pending != id);
    }
}

// Remote directory refreshes must not initialize, migrate or rewrite a team.
// Caller holds the profile lock and the same transaction as the session query.
pub(crate) fn contact_team_snapshot(
    conn: &rusqlite::Connection,
    home: &NoEndingHome,
) -> Result<Option<Team>> {
    let Some(doc) = load(&directory(home))? else {
        return Ok(None);
    };
    if doc.stored.schema_version != SCHEMA_VERSION {
        return Ok(None);
    }
    Ok(Some(doc.project(&TeamTargets::load_conn(conn)?)))
}

pub(crate) fn list_teams_locked(db: &Db, home: &NoEndingHome) -> Result<TeamCatalog> {
    let document = workspace_document(db, home)?;
    Ok(TeamCatalog {
        teams: vec![document.project(&TeamTargets::load(db)?)],
        unreadable_teams: Vec::new(),
    })
}

pub fn list_teams(db: &Db, home: &NoEndingHome) -> Result<TeamCatalog> {
    let _lock = lock(home)?;
    list_teams_locked(db, home)
}

/// Resolve a new member session from the registered ID only. Re-read both
/// sides under the same team lock. Never grant access to a previous session.
pub(crate) fn member_launch_target(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    target: Uuid,
) -> Result<Option<(Uuid, String, TeamLabels)>> {
    let _guard = lock(home)?;
    let Some(actor) = super::session_agent_id(db, session)? else {
        return Ok(None);
    };
    let Some(caller) = db.get_session(session)? else {
        return Ok(None);
    };
    if !position_authority_active(db, &caller, actor)? {
        return Ok(None);
    }
    let team = workspace_document(db, home)?.stored;
    if actor != target
        && (!team.member_ids.contains(&target)
            || !team
                .positions
                .iter()
                .any(|p| p.kind == TeamPositionKind::Chief && p.members.contains(&actor)))
    {
        return Ok(None);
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
    Ok(root
        .to_str()
        .map(|cwd| (actor, cwd.to_owned(), team.team.labels)))
}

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

pub(crate) fn active_agent(conn: &rusqlite::Connection, agent_id: Uuid) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM project_agents a JOIN projects p ON p.id=a.project_id
          WHERE a.agent_id=?1 AND p.visibility='normal')",
        [agent_id.to_string()],
        |row| row.get(0),
    )?)
}

/// Both the desktop permission card and the CLI/MCP policy use this identity.
/// A registered, active profile may read ordinary projects without a team seat.
#[derive(Default)]
pub(crate) struct SessionAuthority {
    pub agent_id: Option<Uuid>,
    pub active_agent: bool,
    pub labels: TeamLabels,
    pub member_guidelines: Option<String>,
    pub positions: Vec<TeamPosition>,
}

impl SessionAuthority {
    pub(crate) fn can_execute_tasks(&self, session: &crate::domain::Session) -> bool {
        !session.is_archived() && (self.agent_id.is_none() || self.active_agent)
    }
}

pub(crate) fn session_authority(
    db: &Db,
    home: &NoEndingHome,
    session: &crate::domain::Session,
) -> Result<SessionAuthority> {
    let Some(id) = super::session_agent_id(db, &session.id)? else {
        return Ok(SessionAuthority::default());
    };
    let mut authority = SessionAuthority {
        agent_id: Some(id),
        active_agent: position_authority_active(db, session, id)?,
        ..Default::default()
    };
    if authority.active_agent {
        let team = list_teams(db, home)?
            .teams
            .pop()
            .ok_or_else(|| other("工作区团队不存在"))?;
        authority.labels = team.content.labels;
        authority.member_guidelines = team
            .member_ids
            .contains(&id)
            .then_some(team.content.guidelines);
        authority.positions = team
            .positions
            .into_iter()
            .filter(|seat| seat.members.contains(&id))
            .collect();
    }
    Ok(authority)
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
    change_team_inner(db, home, version, edit, None)
}

pub(crate) fn change_team_inner(
    db: &Db,
    home: &NoEndingHome,
    version: RoleVersion,
    edit: TeamEdit,
    editor: Option<&str>,
) -> Result<Team> {
    let _lock = lock(home)?;
    let mut document = workspace_document(db, home)?;
    if team_id(&version.id)? != WORKSPACE_TEAM || document.revision != version.revision {
        return Err(other("团队已修改，请重新读取。"));
    }
    // Reserve the SQLite writer while authorized changes read object relationships
    // and publish their single file compare-and-swap.
    let mut writer = (editor.is_some()
        || matches!(
            &edit,
            TeamEdit::AddMember { .. }
                | TeamEdit::RemoveMember { .. }
                | TeamEdit::Appoint { .. }
                | TeamEdit::Dismiss { .. }
                | TeamEdit::Transfer { .. }
        ))
    .then(|| db.write());
    let _reserved = writer
        .as_mut()
        .map(|writer| writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate))
        .transpose()?;
    let targets = TeamTargets::load(db)?;
    if let Some(session) = editor {
        if !matches!(
            &edit,
            TeamEdit::Update { .. } | TeamEdit::UpdatePosition { .. }
        ) || !AppointmentAuthority::load(
            db,
            session,
            &targets,
            &document.effective_positions(&targets),
        )?
        .chief
        {
            return Err(other("只有现任总负责人能修改团队和职位文字。"));
        }
    }
    match edit {
        TeamEdit::Update { mut input } => {
            let old = &document.stored.team;
            old.labels.preserve_default(
                &old.guidelines,
                &targets.preset.team.guidelines,
                &mut input.guidelines,
            );
            document.stored.team = input.normalize()?;
        }
        TeamEdit::UpdatePosition {
            position_id,
            mut input,
        } => {
            let labels = document.stored.team.labels.clone();
            let position = document.edit_position(position_id, &targets)?;
            let preset = match position.kind {
                TeamPositionKind::Chief => &targets.preset.chief,
                TeamPositionKind::ProjectLead => &targets.preset.project_lead,
                TeamPositionKind::TaskLead => &targets.preset.task_lead,
                _ => return Err(other("无法修改此职位。")),
            };
            let old = position.role.content();
            labels.preserve_default(
                &old.description,
                &preset.description,
                &mut input.description,
            );
            labels.preserve_default(&old.prompt, &preset.prompt, &mut input.prompt);
            input.name = old.name;
            position.role.update(input.normalize()?);
        }
        change @ (TeamEdit::AddMember { .. }
        | TeamEdit::RemoveMember { .. }
        | TeamEdit::Appoint { .. }
        | TeamEdit::Dismiss { .. }
        | TeamEdit::Transfer { .. }) => {
            apply_personnel_change(&mut document, &targets, change, None)?;
        }
    }
    document.revision = document.save(&directory(home))?;
    Ok(document.project(&targets))
}

struct AppointmentAuthority {
    chief: bool,
    actor: Uuid,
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
        let chief = held.clone().any(|p| p.kind == TeamPositionKind::Chief);
        let project_ids: HashSet<_> = held
            .filter(|p| p.kind == TeamPositionKind::ProjectLead)
            .filter_map(|p| p.target_id.clone())
            .collect();
        let mut task_projects = HashMap::<String, Vec<String>>::new();
        if !chief && !project_ids.is_empty() {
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
            actor: agent,
            project_ids,
            task_projects,
        })
    }

    fn allows(&self, position: &StoredPosition) -> bool {
        if self.chief {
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

fn apply_personnel_change(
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
    // GUI callers represent the user. Verified sessions must still hold
    // the chief seat in this locked snapshot, including after CLI preflight.
    if matches!(
        &edit,
        TeamEdit::AddMember { .. } | TeamEdit::RemoveMember { .. }
    ) && authority.is_some_and(|current| !current.chief)
    {
        return Err(other("仅现任总负责人可管理团队成员。"));
    }
    let (agent, from, to) = match edit {
        TeamEdit::AddMember { agent_id } => {
            if !targets.active_agents.contains(&agent_id) {
                return Err(other("所选智能体已归档或移除，请重新选择。"));
            }
            if document.stored.member_ids.contains(&agent_id) {
                return Err(other("该智能体已是团队成员。"));
            }
            document.stored.include_member(agent_id);
            return Ok(());
        }
        TeamEdit::RemoveMember { agent_id } => {
            if !targets.agents.contains(&agent_id)
                || !document.stored.member_ids.contains(&agent_id)
            {
                return Err(other("所选智能体不是团队成员。"));
            }
            if positions.iter().any(|p| p.members.contains(&agent_id)) {
                return Err(other("请先免去该成员的全部职位。"));
            }
            document.retire_target_memberships(targets, agent_id)?;
            document.stored.member_ids.retain(|id| *id != agent_id);
            if !document.stored.preset_members_seeded {
                document.stored.removed_before_seed.push(agent_id);
            }
            return Ok(());
        }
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
        _ => return Err(other("当前入口仅支持成员管理和职位任免。")),
    };
    let target = get(to)?;
    if authority.is_some_and(|caller| caller.actor == agent) {
        return Err(other("不能通过当前会话为自己任命或调任。"));
    }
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
    if positions.iter().any(|p| {
        (p.kind == TeamPositionKind::Chief || target.kind == TeamPositionKind::Chief)
            && p.members.contains(&agent)
            && !from.contains(&p.role.id)
    }) {
        return Err(other(
            "总负责人不能兼任项目或任务负责人，请明确选择所有冲突的原职位后转任。",
        ));
    }
    for id in from {
        document.edit_position(id, targets)?.members.clear();
        document.cancel_pending_mora(id);
    }
    if to == CHIEF {
        document.retire_target_memberships(targets, agent)?;
    }
    let target = document.edit_position(to, targets)?;
    target.members = vec![agent];
    document.stored.include_member(agent);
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
    apply_personnel_change(&mut document, &targets, edit, Some(&authority))?;
    document.save(&directory(home))?;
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
        .map(StoredPosition::project)
        .collect())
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
        use TeamEdit::{Appoint, Dismiss, Transfer};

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
        let (private, _) = actor("private");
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
        let appoint = |agent_id, position_id| Appoint {
            agent_id,
            position_id,
        };
        let members = |id: Uuid| {
            read()
                .positions
                .into_iter()
                .find(|p| p.role.version.id == id.to_string())
                .unwrap()
                .members
        };
        gui(appoint(chief, CHIEF)).unwrap();
        assert_eq!(read().member_ids, [chief]);
        assert!(gui(appoint(chief, a)).is_err());
        call(&chief_session, appoint(leader, a)).unwrap();
        assert!(call(&leader_session, appoint(leader, solo)).is_err());
        assert!(call(&leader_session, appoint(member, cross)).is_err());
        assert!(call(&leader_session, appoint(member, independent)).is_err());
        call(&leader_session, appoint(member, solo)).unwrap();
        assert!(call(&member_session, appoint(private, b)).is_err());
        let transfer = || Transfer {
            agent_id: member,
            from_position_ids: vec![solo],
            to_position_id: cross,
        };
        let before = read().version.revision;
        assert!(call(&leader_session, transfer()).is_err());
        assert_eq!(members(solo), [member]);
        assert_eq!(read().version.revision, before);
        call(&chief_session, appoint(leader, b)).unwrap();
        assert!(
            change_appointment_as_session(&db, &home, &leader_session, &before, transfer())
                .is_err()
        );
        call(&leader_session, transfer()).unwrap();
        assert!(members(solo).is_empty());
        assert_eq!(members(cross), [member]);

        // A project lead can also deliver a task, but only another
        // authorized caller can grant it. Their project authority remains.
        call(&chief_session, appoint(leader, solo)).unwrap();
        let visible: HashSet<_> = appointment_positions_for_session(&db, &home, &leader_session)
            .unwrap()
            .into_iter()
            .map(|p| p.role.version.id)
            .collect();
        assert_eq!(
            visible,
            HashSet::from([solo.to_string(), cross.to_string()])
        );
        assert!(!read().member_ids.contains(&private));
        let dismiss = |agent_id, position_id| Dismiss {
            agent_id,
            position_id,
        };
        call(&leader_session, dismiss(member, cross)).unwrap();
        assert!(read().member_ids.contains(&member));
        assert!(call(&leader_session, dismiss(chief, CHIEF)).is_err());
        assert!(call(&chief_session, dismiss(chief, CHIEF)).is_err());
        gui(dismiss(chief, CHIEF)).unwrap();
        assert!(call(&leader_session, appoint(member, CHIEF)).is_err());
        assert!(gui(appoint(leader, CHIEF)).is_err());
        assert!(gui(Transfer {
            agent_id: leader,
            from_position_ids: vec![a, b],
            to_position_id: CHIEF
        })
        .is_err());
        assert_eq!(members(a), [leader]);
        assert!(call(&chief_session, appoint(member, independent)).is_err());
        crate::lifecycle::archive_session(&db, &leader_session).unwrap();
        assert!(call(&leader_session, appoint(member, cross)).is_err());
        gui(Transfer {
            agent_id: leader,
            from_position_ids: vec![a, b, solo],
            to_position_id: CHIEF,
        })
        .unwrap();
        assert_eq!(members(CHIEF), [leader]);
        assert!(members(a).is_empty() && members(b).is_empty() && members(solo).is_empty());
    }
}
