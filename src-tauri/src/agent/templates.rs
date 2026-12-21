//! Reusable copies of user-editable archive documents.
use super::{files, lock, preset};
use crate::{
    error::{other, Result},
    workspace::home::NoEndingHome,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::BTreeMap,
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
    pub soul: Option<String>,
    pub heartbeat: Option<String>,
    pub user: Option<String>,
    pub peers: Option<String>,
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
        docs.remove("intro");
        retired = docs.remove("specialty").is_some();
        // Older preset templates outlive their preset. Update only a known
        // shipped guide, never an edited copy or an intentionally empty field.
        if clean
            && retired
            && docs
                .get("agents")
                .and_then(|v| v.as_str())
                .is_some_and(|v| {
                    let digest = preset::fingerprint(v);
                    preset::Guide.follows(&digest, None)
                })
        {
            docs.insert("agents", toml_edit::value(files::STANDARD_ENTRY));
        }
    }
    let stored: StoredTemplate = parse(&file, &raw.to_string())?;
    if stored.schema_version != FORMAT_VERSION || stored.id != id {
        return Err(other(format!("{file} 的格式版本或模板 ID 无效。")));
    }
    name(&stored.template.name, "模板名称")?;
    // Only rewrite a verified, unchanged file during startup under the archive lock.
    // Preserve the rest of the TOML, including user notes and custom documents.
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

pub fn prepare_preset_agent_templates(home: &NoEndingHome) -> Result<()> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    let root = directory(home);
    create_storage_directory(&root)?;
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
    for member in preset::MEMBERS {
        refresh_template(&root, member)?;
    }
    Ok(())
}

fn refresh_template(root: &Path, member: &preset::Member) -> Result<()> {
    let receipt_name = format!(".{}-initialized", member.key);
    let initialized = files::read_document(root, &receipt_name)?;
    let marker = initialized.as_ref().map(|(text, _)| text.trim());
    let mut installed: BTreeMap<String, String> = match marker {
        None | Some("1" | "2" | "3") => BTreeMap::new(),
        Some(text) => serde_json::from_str(text)?,
    };
    let (mut input, revision) = match load(root, member.template_id)? {
        Some(template) => (template.input, Some(template.version.revision)),
        None if initialized.is_some() => return Ok(()), // Deleted by the user.
        None => (
            AgentTemplateInput {
                name: member.name.into(),
                documents: AgentTemplateDocuments::default(),
            },
            None,
        ),
    };
    installed.remove("IDENTITY.specialty");
    let mut changed = installed.remove("INTRO.md").is_some();
    let documents = &mut input.documents;
    if let Some(old) = installed.remove("SOUL.md") {
        if documents
            .soul
            .as_deref()
            .is_some_and(|s| preset::matches(&preset::fingerprint(s), &old))
        {
            documents.soul = None;
            changed = true;
        }
    }
    let heartbeat = member.heartbeat();
    for (field, value, default) in [
        (preset::Guide, &mut documents.agents, files::STANDARD_ENTRY),
        (
            preset::Heartbeat,
            &mut documents.heartbeat,
            heartbeat.as_str(),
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
        store(root, member.template_id, input, revision.as_deref())?;
    }
    // Publish the receipt only after the template CAS succeeds. If interrupted
    // after publication, the next start recognizes the new values in place.
    let receipt = serde_json::to_string(&installed)?;
    if marker != Some(&receipt) {
        files::write_document(
            root,
            &receipt_name,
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
    fn retired_template_field_is_removed_once_without_losing_user_documents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let id = Uuid::new_v4();
        let file = root.join(filename(id));
        let text=format!("# note\nschema_version = 1\nid = '{id}'\n[template]\nname = 'custom'\n[template.documents]\nspecialty = 'old'\nuser = 'keep'\n");
        fs::write(&file, &text).unwrap();
        let current = read_template(root, id, true).unwrap().unwrap();
        assert_eq!(current.input.documents.user.as_deref(), Some("keep"));
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            text.replace("specialty = 'old'\n", "")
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
    fn v2_template_keeps_cleared_fields_and_only_advances_recorded_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let member = &preset::MORA;
        let receipt = root.join(".mora-initialized");
        let input = AgentTemplateInput {
            name: "已改名".into(),
            documents: AgentTemplateDocuments {
                agents: None,
                heartbeat: Some("old heartbeat\r\n".into()),
                soul: Some("自定义性格".into()),
                user: Some("保留用户印象".into()),
                peers: Some("保留协作者印象".into()),
            },
        };
        let initial = store(root, member.template_id, input, None).unwrap();
        fs::write(&receipt, "2\n").unwrap();
        refresh_template(root, member).unwrap();
        let current = || load(root, member.template_id).unwrap().unwrap();
        assert_eq!(current().version.revision, initial.version.revision);

        let receipts = serde_json::json!({
            "HEARTBEAT.md": preset::fingerprint("old heartbeat\n"),
            "SOUL.md": preset::fingerprint("old soul"),
            "INTRO.md": preset::fingerprint("old intro"),
            "AGENTS.md": preset::fingerprint("old guide"),
        });
        fs::write(&receipt, receipts.to_string()).unwrap();
        refresh_template(root, member).unwrap();
        let updated = current();
        let docs = &updated.input.documents;
        assert_eq!(updated.input.name, "已改名");
        assert_eq!(docs.heartbeat, Some(member.heartbeat()));
        assert_eq!(docs.soul.as_deref(), Some("自定义性格"));
        assert_eq!(docs.user.as_deref(), Some("保留用户印象"));
        assert_eq!(docs.peers.as_deref(), Some("保留协作者印象"));
        assert!(docs.agents.is_none());
        refresh_template(root, member).unwrap();
        assert_eq!(current().version.revision, updated.version.revision);
    }
}
