//! Track the last shipped value of each field in the same CAS as the team.
//! Missing positions with a known key were removed or superseded by the user.
//! Appointments, template bindings and file grants are never text defaults.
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

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Defaults(BTreeMap<String, Fields>);

impl Defaults {
    pub(super) fn valid(&self) -> bool {
        ["team", "chief", "position", "project_lead", "task_lead"]
            .iter()
            .all(|key| self.0.contains_key(*key))
            && self.0.values().all(|fields| {
                [&fields.name, &fields.description, &fields.body]
                    .iter()
                    .all(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            })
    }

    fn shipped(preset: &WorkspaceStewardPreset) -> Self {
        let team = &preset.team;
        let mut fields = BTreeMap::from([
            (
                "team".into(),
                Fields::new(&team.name, &team.description, &team.guidelines),
            ),
            ("project_lead".into(), Fields::role(&preset.project_lead)),
            ("task_lead".into(), Fields::role(&preset.task_lead)),
        ]);
        for spec in positions(preset) {
            fields.insert(spec.key.into(), Fields::role(spec.content));
        }
        Self(fields)
    }
}

struct Position<'a> {
    key: &'static str,
    id: Uuid,
    kind: TeamPositionKind,
    content: &'a RoleContent,
    vault: bool,
}

impl Position<'_> {
    fn build(&self) -> StoredPosition {
        let mut position = StoredPosition::fixed(self.kind, self.id, None, self.content.clone());
        position.file_permissions.vault = self.vault;
        position
    }

    fn equivalent(&self, position: &StoredPosition) -> bool {
        let name = |s: &str| {
            s.split_whitespace()
                .collect::<String>()
                .to_ascii_lowercase()
        };
        position.role.id == self.id
            || (position.kind == self.kind
                && name(&position.role.content().name) == name(&self.content.name))
    }
}

// Keys are persistent identities, independent of localized display names.
fn positions(preset: &WorkspaceStewardPreset) -> [Position<'_>; 5] {
    let office = |key: &'static str, content| Position {
        key,
        id: stable_position_id(b"office\0", key.as_bytes()),
        kind: TeamPositionKind::Office,
        content,
        vault: false,
    };
    [
        Position {
            key: "chief",
            id: CHIEF,
            kind: TeamPositionKind::Chief,
            content: &preset.chief,
            vault: false,
        },
        Position {
            key: "position",
            id: WORKSPACE_STEWARD,
            kind: TeamPositionKind::Specialist,
            content: &preset.position,
            vault: true,
        },
        office("development", &preset.development),
        office("ux", &preset.ux),
        office("testing", &preset.testing),
    ]
}

pub(super) fn new_team(preset: &WorkspaceStewardPreset) -> StoredTeam {
    StoredTeam {
        schema_version: SCHEMA_VERSION,
        id: WORKSPACE_TEAM,
        team: preset.team.clone(),
        preset: Some(Defaults::shipped(preset)),
        positions: positions(preset).iter().map(Position::build).collect(),
        previous_project_positions: Vec::new(),
        pending_mora: Vec::new(),
    }
}

fn refresh(stored: &mut StoredTeam, preset: &WorkspaceStewardPreset) -> Result<bool> {
    let shipped = Defaults::shipped(preset);
    let bootstrap = stored.schema_version == 3;
    let mut previous = match stored.preset.take() {
        Some(old) => old,
        None if bootstrap => parse("团队初始基线", include_str!("defaults-v3.toml"))?,
        None => return Err(other("工作区团队缺少预置基线。")),
    };
    if !bootstrap
        && shipped
            .0
            .iter()
            .all(|(key, value)| previous.0.get(key) == Some(value))
    {
        stored.preset = Some(previous);
        return Ok(false);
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

    let specs = positions(preset);
    for position in &mut stored.positions {
        if position.role.template_id.is_some() {
            continue;
        }
        let (key, content) = match position.kind {
            TeamPositionKind::ProjectLead => ("project_lead", &preset.project_lead),
            TeamPositionKind::TaskLead => ("task_lead", &preset.task_lead),
            _ => {
                let Some(spec) = specs
                    .iter()
                    .find(|s| s.id == position.role.id && s.kind == position.kind)
                else {
                    continue;
                };
                // A renamed seat may have been repurposed. Never infer a grant
                // from a matching title or apply it again after a revocation.
                if bootstrap
                    && spec.id == WORKSPACE_STEWARD
                    && matches(
                        &fingerprint(&position.role.content().name),
                        &previous.0[spec.key].name,
                    )
                {
                    position.file_permissions.vault = spec.vault;
                }
                (spec.key, spec.content)
            }
        };
        if let Some(fields) = previous.0.get(key) {
            fields.refresh(&mut position.role, content, position.target_id.is_some());
        }
    }
    for spec in specs {
        if !previous.0.contains_key(spec.key)
            && !stored.positions.iter().any(|p| spec.equivalent(p))
        {
            stored.positions.push(spec.build());
        }
    }

    // Keep keys even for temporarily retired presets and user-deleted seats.
    previous.0.extend(shipped.0);
    stored.preset = Some(previous);
    stored.schema_version = SCHEMA_VERSION;
    Ok(true)
}

fn backup_v3(root: &Path, expected: &str) -> Result<()> {
    let name = format!("workspace.v3-{expected}.toml");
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

pub(super) fn load_synced(root: &Path) -> Result<Option<TeamDocument>> {
    let Some(mut document) = load(root)? else {
        return Ok(None);
    };
    let backup = document.stored.schema_version == 3;
    if refresh(&mut document.stored, &workspace_preset()?)? {
        if backup {
            backup_v3(root, &document.revision)?;
        }
        document.revision = document.save(root)?;
    }
    Ok(Some(document))
}

#[cfg(test)]
mod tests;
