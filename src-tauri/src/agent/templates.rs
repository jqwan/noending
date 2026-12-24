//! Reusable agent guides.
use super::{files, lock};
use crate::{
    error::{other, Result},
    workspace::home::NoEndingHome,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) fn name(text: &str, label: &str) -> Result<String> {
    let value = text.trim().replace(['\r', '\n'], " ");
    crate::storage::ensure_not_empty(label, &value)?;
    Ok(value)
}

pub(super) fn parse<T: DeserializeOwned>(file: &str, text: &str) -> Result<T> {
    toml_edit::de::from_str(text).map_err(|error| other(format!("{file}：{error}")))
}

pub(super) fn write_toml(
    root: &Path,
    name: &str,
    revision: Option<&str>,
    data: &impl Serialize,
) -> Result<String> {
    let text = toml_edit::ser::to_string_pretty(data)
        .map_err(|error| other(format!("无法保存 {name}：{error}")))?;
    files::write_document(root, name, revision, &text)?;
    Ok(files::document_hash(text))
}

pub(super) fn create_storage_directory(root: &Path) -> Result<()> {
    match fs::create_dir(root) {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == ErrorKind::AlreadyExists && fs::symlink_metadata(root)?.is_dir() =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentTemplateDocuments {
    pub agents: Option<String>,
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
    read_template(root, id, false)
}

fn read_template(root: &Path, id: Uuid, clean: bool) -> Result<Option<AgentTemplate>> {
    let file = filename(id);
    let Some((text, revision)) = files::read_document(root, &file)? else {
        return Ok(None);
    };
    // Only the on-disk reader accepts retired fields. Keep API inputs strict.
    let mut raw = text
        .parse::<toml_edit::Document>()
        .map_err(|e| other(format!("{file}：{e}")))?;
    if let Some(tbl) = raw.get_mut("template").and_then(|t| t.as_table_like_mut()) {
        tbl.remove("allow_team_create");
    }
    let mut retired = false;
    if let Some(docs) = raw
        .get_mut("template")
        .and_then(|t| t.get_mut("documents"))
        .and_then(|d| d.as_table_like_mut())
    {
        for field in ["intro", "heartbeat", "specialty", "soul", "user", "peers"] {
            retired |= docs.remove(field).is_some();
        }
    }
    let stored: StoredTemplate = parse(&file, &raw.to_string())?;
    if stored.schema_version != FORMAT_VERSION || stored.id != id {
        return Err(other(format!("{file} 的格式版本或模板 ID 无效。")));
    }
    name(&stored.template.name, "模板名称")?;
    // Only rewrite a verified, unchanged file during startup under the archive lock.
    // Preserve comments and customized guide text outside the retired fields.
    let revision = if clean && retired {
        let text = raw.to_string();
        files::write_document(root, &file, Some(&revision), &text)?;
        files::document_hash(&text)
    } else {
        revision
    };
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
    input.name = name(&input.name, "模板名称")?;
    let root = directory(home);
    create_storage_directory(&root)?;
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
    let stored = StoredTemplate {
        schema_version: FORMAT_VERSION,
        id,
        template: input,
    };
    let revision = write_toml(root, &filename(id), revision, &stored)?;
    Ok(AgentTemplate {
        version: AgentTemplateVersion { id, revision },
        input: stored.template,
    })
}

pub(crate) fn retire_template_fields(home: &NoEndingHome) -> Result<()> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    let root = directory(home);
    match fs::symlink_metadata(&root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
        Ok(meta) if !meta.is_dir() => return Err(other("运行指南模板目录不可用")),
        Ok(_) => {}
    }
    for entry in fs::read_dir(&root)? {
        let file = entry?.file_name();
        let Some(id) = file
            .to_str()
            .and_then(|n| n.strip_suffix(".toml"))
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if let Err(error) = read_template(&root, id, true) {
            eprintln!("[noending] preserving unreadable agent template {id}: {error}");
        }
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
    fn retired_template_field_is_removed_once_without_losing_user_documents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let id = Uuid::new_v4();
        let file = root.join(filename(id));
        let text=format!("# note\nschema_version = 1\nid = '{id}'\n[template]\nname = 'custom'\n[template.documents]\nspecialty = 'old'\nuser = 'old'\nsoul = 'old'\npeers = 'old'\nheartbeat = 'old'\nagents = 'keep'\n");
        fs::write(&file, &text).unwrap();
        let current = read_template(root, id, true).unwrap().unwrap();
        assert_eq!(current.input.documents.agents.as_deref(), Some("keep"));
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            text.lines()
                .filter(|line| !line.ends_with("'old'"))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n"
        );
        assert_eq!(
            read_template(root, id, true)
                .unwrap()
                .unwrap()
                .version
                .revision,
            current.version.revision
        );
    }

    #[test]
    fn startup_never_seeds_templates_or_replaces_a_users_namesake() {
        let dir = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        retire_template_fields(&home).unwrap();
        assert!(list_agent_templates(&home).unwrap().templates.is_empty());
        let input = AgentTemplateInput {
            name: "Mora".into(),
            documents: AgentTemplateDocuments {
                agents: Some("personal".into()),
            },
        };
        let saved = save_agent_template(&home, input, None).unwrap();
        retire_template_fields(&home).unwrap();
        assert_eq!(
            load_current(&home, &saved.version)
                .unwrap()
                .input
                .documents
                .agents
                .as_deref(),
            Some("personal")
        );
        delete_agent_template(&home, saved.version).unwrap();
        retire_template_fields(&home).unwrap();
        assert!(list_agent_templates(&home).unwrap().templates.is_empty());
    }
}
