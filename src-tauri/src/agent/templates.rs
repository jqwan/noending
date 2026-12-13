//! Reusable copies of user-editable archive documents.
use super::{files, lock, preset, roles};
use crate::{
    error::{other, Result},
    workspace::home::NoEndingHome,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const FORMAT_VERSION: u32 = 1;
const MORA_TEMPLATE_ID: Uuid = Uuid::from_u128(0xd1d885db_10e2_43f8_9763_755353ba767f);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentTemplateDocuments {
    pub agents: Option<String>,
    pub soul: Option<String>,
    pub heartbeat: Option<String>,
    pub user: Option<String>,
    pub intro: Option<String>,
}

impl AgentTemplateDocuments {
    fn validate(&self) -> Result<()> {
        if let Some(intro) = &self.intro {
            files::validate_intro(intro)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTemplateVersion {
    pub id: Uuid,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentTemplateInput {
    pub name: String,
    pub documents: AgentTemplateDocuments,
}

#[derive(Serialize)]
pub struct AgentTemplate {
    #[serde(flatten)]
    pub version: AgentTemplateVersion,
    #[serde(flatten)]
    pub input: AgentTemplateInput,
}

#[derive(Default, Serialize)]
pub struct AgentTemplateCatalog {
    pub templates: Vec<AgentTemplate>,
    pub unreadable_templates: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredTemplate {
    schema_version: u32,
    id: Uuid,
    template: AgentTemplateInput,
}

fn directory(home: &NoEndingHome) -> PathBuf {
    home.data_dir.join("agent-templates")
}

fn filename(id: Uuid) -> String {
    format!("{id}.toml")
}

fn load(root: &Path, id: Uuid) -> Result<Option<AgentTemplate>> {
    let file = filename(id);
    let Some((text, revision)) = files::read_document(root, &file)? else {
        return Ok(None);
    };
    let stored: StoredTemplate = roles::parse(&file, &text)?;
    if stored.schema_version != FORMAT_VERSION || stored.id != id {
        return Err(other(format!("{file} 的格式版本或模板 ID 无效。")));
    }
    roles::name(&stored.template.name, "模板名称")?;
    stored.template.documents.validate()?;
    Ok(Some(AgentTemplate {
        version: AgentTemplateVersion { id, revision },
        input: stored.template,
    }))
}

pub(super) fn load_current(
    home: &NoEndingHome,
    version: &AgentTemplateVersion,
) -> Result<AgentTemplate> {
    load(&directory(home), version.id)?
        .filter(|template| template.version.revision == version.revision)
        .ok_or_else(|| other("智能体模板已修改或删除，请重新选择。"))
}

pub fn list_agent_templates(home: &NoEndingHome) -> Result<AgentTemplateCatalog> {
    let root = directory(home);
    let mut catalog = AgentTemplateCatalog::default();
    match fs::symlink_metadata(&root) {
        Ok(metadata) if !metadata.is_dir() => return Err(other("智能体模板目录必须是普通目录。")),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(catalog),
        Err(error) => return Err(error.into()),
    }
    for entry in fs::read_dir(&root)? {
        let file = entry?.file_name();
        let Some(id) = file
            .to_str()
            .and_then(|name| name.strip_suffix(".toml"))
            .and_then(|stem| Uuid::parse_str(stem).ok())
        else {
            continue;
        };
        match load(&root, id) {
            Ok(Some(template)) => catalog.templates.push(template),
            Ok(None) => {}
            Err(error) => catalog
                .unreadable_templates
                .push(format!("{}：{error}", file.to_string_lossy())),
        }
    }
    catalog.templates.sort_by(|a, b| {
        a.input
            .name
            .cmp(&b.input.name)
            .then(a.version.id.cmp(&b.version.id))
    });
    catalog.unreadable_templates.sort();
    Ok(catalog)
}

pub fn save_agent_template(
    home: &NoEndingHome,
    mut input: AgentTemplateInput,
    version: Option<AgentTemplateVersion>,
) -> Result<AgentTemplate> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    input.name = roles::name(&input.name, "模板名称")?;
    let root = directory(home);
    roles::create_role_directory(&root)?;
    if let Some(version) = &version {
        load_current(home, version)?;
    }
    store(
        &root,
        version
            .as_ref()
            .map_or_else(Uuid::new_v4, |version| version.id),
        input,
        version.as_ref().map(|version| version.revision.as_str()),
    )
}

fn store(
    root: &Path,
    id: Uuid,
    input: AgentTemplateInput,
    revision: Option<&str>,
) -> Result<AgentTemplate> {
    input.documents.validate()?;
    let stored = StoredTemplate {
        schema_version: FORMAT_VERSION,
        id,
        template: input,
    };
    let revision = roles::write_toml(root, &filename(id), revision, &stored)?;
    Ok(AgentTemplate {
        version: AgentTemplateVersion { id, revision },
        input: stored.template,
    })
}

pub fn prepare_preset_agent_templates(home: &NoEndingHome) -> Result<()> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    let root = directory(home);
    roles::create_role_directory(&root)?;
    refresh_mora_template(&root)
}

const RECEIPT: &str = ".mora-initialized";

fn refresh_mora_template(root: &Path) -> Result<()> {
    let initialized = files::read_document(root, RECEIPT)?;
    let marker = initialized.as_ref().map(|(text, _)| text.trim());
    let mut installed: BTreeMap<String, String> = match marker {
        None | Some("1" | "2" | "3") => BTreeMap::new(),
        Some(text) => serde_json::from_str(text)?,
    };
    let (mut input, revision) = match load(root, MORA_TEMPLATE_ID)? {
        Some(template) => (template.input, Some(template.version.revision)),
        None if initialized.is_some() => return Ok(()), // Deleted by the user.
        None => (
            AgentTemplateInput {
                name: "Mora".into(),
                documents: AgentTemplateDocuments::default(),
            },
            None,
        ),
    };
    let mut changed = false;
    let documents = &mut input.documents;
    for (field, value, default) in [
        (preset::Guide, &mut documents.agents, files::STANDARD_ENTRY),
        (
            preset::Heartbeat,
            &mut documents.heartbeat,
            files::STANDARD_HEARTBEAT,
        ),
        (
            preset::MoraSoul,
            &mut documents.soul,
            include_str!("templates/mora/SOUL.md"),
        ),
        (
            preset::Intro,
            &mut documents.intro,
            super::profiles::MORA_INTRO,
        ),
    ] {
        let current = value.as_deref().map(preset::fingerprint);
        let desired = preset::fingerprint(default);
        if current.as_deref() != Some(&desired) {
            let follows = match current.as_deref() {
                Some(hash) => field.follows(hash, installed.get(field.name()).map(String::as_str)),
                // Version 1 did not have a guide. Later empty fields are intentional.
                None => revision.is_none() || (marker == Some("1") && field == preset::Guide),
            };
            if !follows {
                // An omitted or edited field must never be mistaken for a
                // legacy default after this initial adoption.
                installed.entry(field.name().into()).or_default();
                continue;
            }
            *value = Some(default.into());
            changed = true;
        }
        installed.insert(field.name().into(), desired);
    }
    if changed {
        store(root, MORA_TEMPLATE_ID, input, revision.as_deref())?;
    }
    // Publish the receipt only after the template CAS succeeds. If interrupted
    // after publication, the next start recognizes the new values in place.
    let receipt = serde_json::to_string(&installed)?;
    if marker != Some(&receipt) {
        files::write_document(
            root,
            RECEIPT,
            initialized.as_ref().map(|(_, rev)| rev.as_str()),
            &receipt,
        )?;
    }
    Ok(())
}

pub fn delete_agent_template(home: &NoEndingHome, version: AgentTemplateVersion) -> Result<()> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    load_current(home, &version)?;
    fs::remove_file(directory(home).join(filename(version.id)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_template_keeps_cleared_fields_and_only_advances_recorded_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let input = AgentTemplateInput {
            name: "已改名".into(),
            documents: AgentTemplateDocuments {
                agents: None,
                heartbeat: Some("old heartbeat\r\n".into()),
                soul: Some("自定义性格".into()),
                intro: Some(String::new()),
                user: Some("保留用户印象".into()),
            },
        };
        let initial = store(root, MORA_TEMPLATE_ID, input, None).unwrap();
        fs::write(root.join(RECEIPT), "2\n").unwrap();
        refresh_mora_template(root).unwrap();
        let current = || load(root, MORA_TEMPLATE_ID).unwrap().unwrap();
        assert_eq!(current().version.revision, initial.version.revision);

        let receipts = serde_json::json!({
            "HEARTBEAT.md": preset::fingerprint("old heartbeat\n"),
            "SOUL.md": preset::fingerprint("old soul"),
            "INTRO.md": preset::fingerprint("old intro"),
            "AGENTS.md": preset::fingerprint("old guide"),
        });
        fs::write(root.join(RECEIPT), receipts.to_string()).unwrap();
        refresh_mora_template(root).unwrap();
        let updated = current();
        let docs = &updated.input.documents;
        assert_eq!(updated.input.name, "已改名");
        assert_eq!(docs.heartbeat.as_deref(), Some(files::STANDARD_HEARTBEAT));
        assert_eq!(docs.soul.as_deref(), Some("自定义性格"));
        assert_eq!(docs.user.as_deref(), Some("保留用户印象"));
        assert!(docs.agents.is_none());
        assert_eq!(docs.intro.as_deref(), Some(""));
        refresh_mora_template(root).unwrap();
        assert_eq!(current().version.revision, updated.version.revision);
    }
}
