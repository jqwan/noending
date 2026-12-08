//! Reusable copies of user-editable archive documents.
use super::{files, lock, roles};
use crate::{
    error::{other, Result},
    workspace::home::NoEndingHome,
};
use serde::{Deserialize, Serialize};
use std::{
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
    let marker = ".mora-initialized";
    let initialized = files::read_document(&root, marker)?;
    if initialized
        .as_ref()
        .is_some_and(|(content, _)| content != "1\n")
    {
        return Ok(());
    }
    match load(&root, MORA_TEMPLATE_ID)? {
        Some(mut template) => {
            let documents = &mut template.input.documents;
            let add_guide = documents.agents.is_none();
            let update_heartbeat = documents
                .heartbeat
                .as_deref()
                .is_some_and(files::is_previous_heartbeat);
            if add_guide {
                documents.agents = Some(files::STANDARD_ENTRY.into());
            }
            if update_heartbeat {
                documents.heartbeat = Some(files::STANDARD_HEARTBEAT.into());
            }
            if add_guide || update_heartbeat {
                store(
                    &root,
                    MORA_TEMPLATE_ID,
                    template.input,
                    Some(&template.version.revision),
                )?;
            }
        }
        None if initialized.is_none() => {
            store(
                &root,
                MORA_TEMPLATE_ID,
                AgentTemplateInput {
                    name: "Mora".into(),
                    documents: AgentTemplateDocuments {
                        agents: Some(files::STANDARD_ENTRY.into()),
                        soul: Some(include_str!("templates/mora/SOUL.md").into()),
                        heartbeat: Some(files::STANDARD_HEARTBEAT.into()),
                        intro: Some(include_str!("templates/mora/INTRO.md").into()),
                        user: None,
                    },
                },
                None,
            )?;
        }
        _ => {}
    }
    files::write_document(
        &root,
        marker,
        initialized.as_ref().map(|(_, revision)| revision.as_str()),
        "2\n",
    )
}

pub fn delete_agent_template(home: &NoEndingHome, version: AgentTemplateVersion) -> Result<()> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    load_current(home, &version)?;
    fs::remove_file(directory(home).join(filename(version.id)))?;
    Ok(())
}
