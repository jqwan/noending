//! Track the last shipped value of each field in the same CAS as the team.
//! Membership, appointments and user-defined labels are never text defaults.
use super::*;
use crate::agent::preset::{fingerprint, matches};
use std::collections::BTreeMap;

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields {
    name: String,
    description: String,
    body: String,
}

impl Fields {
    fn new(name: &str, description: &str, body: &str) -> Self {
        Self {
            name: fingerprint(name),
            description: fingerprint(description),
            body: fingerprint(body),
        }
    }

    fn role(input: &RoleContent) -> Self {
        Self::new(&input.name, &input.description, &input.prompt)
    }

    fn refresh(&self, role: &mut StoredRole, content: &RoleContent, named_target: bool) {
        let mut local = role.content();
        if !named_target {
            follow(&mut local.name, &self.name, &content.name);
        }
        follow(
            &mut local.description,
            &self.description,
            &content.description,
        );
        follow(&mut local.prompt, &self.body, &content.prompt);
        role.update(local);
    }
}

fn follow(value: &mut String, previous: &str, desired: &str) {
    if matches(&fingerprint(value), previous) {
        desired.clone_into(value);
    }
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Defaults(BTreeMap<String, Fields>);

impl Defaults {
    pub(super) fn valid(&self) -> bool {
        ["team", "chief", "project_lead", "task_lead"]
            .iter()
            .all(|key| self.0.contains_key(*key))
            && self.0.values().all(|fields| {
                [&fields.name, &fields.description, &fields.body]
                    .iter()
                    .all(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            })
    }

    pub(super) fn valid_v4(&self) -> bool {
        self.valid() && self.0.contains_key("position")
    }

    fn shipped(preset: &WorkspaceStewardPreset) -> Self {
        let team = &preset.team;
        Self(BTreeMap::from([
            (
                "team".into(),
                Fields::new(&team.name, &team.description, &team.guidelines),
            ),
            ("project_lead".into(), Fields::role(&preset.project_lead)),
            ("task_lead".into(), Fields::role(&preset.task_lead)),
            ("chief".into(), Fields::role(&preset.chief)),
        ]))
    }
}

pub(super) fn new_team(preset: &WorkspaceStewardPreset) -> StoredTeam {
    StoredTeam {
        schema_version: SCHEMA_VERSION,
        id: WORKSPACE_TEAM,
        team: preset.team.clone(),
        preset: Some(Defaults::shipped(preset)),
        member_ids: Vec::new(),
        preset_members_seeded: false,
        removed_before_seed: Vec::new(),
        positions: vec![StoredPosition::fixed(
            TeamPositionKind::Chief,
            CHIEF,
            None,
            preset.chief.clone(),
        )],
        previous_project_positions: Vec::new(),
        pending_mora: Vec::new(),
    }
}

fn refresh(stored: &mut StoredTeam, preset: &WorkspaceStewardPreset) -> Result<bool> {
    let shipped = Defaults::shipped(preset);
    let previous = match stored.preset.take() {
        Some(old) => old,
        None if stored.schema_version == 3 => {
            parse("团队初始基线", include_str!("defaults-v3.toml"))?
        }
        None => return Err(other("工作区团队缺少预置基线。")),
    };
    if stored.schema_version == SCHEMA_VERSION && shipped == previous {
        stored.preset = Some(previous);
        return Ok(false);
    }

    if stored.schema_version < SCHEMA_VERSION {
        // Keep explicit appointments only. Names, templates, merged-seat
        // history and unrelated personal profiles do not confer membership.
        let mut seen = HashSet::new();
        stored.member_ids = stored
            .positions
            .iter()
            .flat_map(|p| p.members.iter().copied())
            .filter(|id| seen.insert(*id))
            .collect();
        stored.positions.retain(|p| !p.kind.is_custom());
        stored.pending_mora.retain(|id| *id == CHIEF);
    }
    let old = &previous.0["team"];
    follow(&mut stored.team.name, &old.name, &preset.team.name);
    follow(
        &mut stored.team.description,
        &old.description,
        &preset.team.description,
    );
    follow(
        &mut stored.team.guidelines,
        &old.body,
        &preset.team.guidelines,
    );

    for position in &mut stored.positions {
        if position.role.legacy_source.is_some() {
            continue;
        }
        let (key, content) = match position.kind {
            TeamPositionKind::ProjectLead => ("project_lead", &preset.project_lead),
            TeamPositionKind::TaskLead => ("task_lead", &preset.task_lead),
            TeamPositionKind::Chief => ("chief", &preset.chief),
            TeamPositionKind::Office | TeamPositionKind::Specialist => continue,
        };
        if let Some(fields) = previous.0.get(key) {
            fields.refresh(&mut position.role, content, position.target_id.is_some());
        }
    }
    stored.preset = Some(shipped);
    stored.schema_version = SCHEMA_VERSION;
    Ok(true)
}

fn backup(root: &Path, version: u32, expected: &str) -> Result<()> {
    let name = format!("workspace.v{version}-{expected}.toml");
    if let Some((_, revision)) = files::read_document(root, &name)? {
        return if revision == expected {
            Ok(())
        } else {
            Err(other("团队备份与原文不一致。"))
        };
    }
    let (text, _) = files::read_document(root, WORKSPACE_FILE)?
        .filter(|(_, revision)| revision == expected)
        .ok_or_else(|| other("团队已修改，请重新读取。"))?;
    files::write_document(root, &name, None, &text)
}

pub(super) fn load_synced(db: &Db, root: &Path) -> Result<Option<TeamDocument>> {
    let Some(mut document) = load(root)? else {
        return Ok(None);
    };
    let version = document.stored.schema_version;
    if refresh(&mut document.stored, &workspace_preset()?)? {
        if version < SCHEMA_VERSION {
            if let Some(chief) = document.stored.chief_conflict() {
                document.retire_target_memberships(&TeamTargets::load(db)?, chief)?;
            }
            backup(root, version, &document.revision)?;
        }
        document.revision = document.save(root)?;
    }
    Ok(Some(document))
}

#[cfg(test)]
mod tests;
