//! Position templates and the role content used by team positions.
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

const FORMAT_VERSION: u32 = 1;
const TEMPLATE_DIRECTORY: &str = "role-templates";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleContent {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub prompt: String,
}

impl RoleContent {
    pub(super) fn normalize(mut self) -> Result<Self> {
        self.name = name(&self.name, "职位名称")?;
        self.description = self.description.trim().into();
        Ok(self)
    }

    fn baseline(&self) -> String {
        files::document_hash(&serde_json::json!([self.description, self.prompt]).to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleVersion {
    pub id: String,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoleTemplate {
    #[serde(flatten)]
    pub version: RoleVersion,
    pub template_name: String,
    #[serde(flatten)]
    pub content: RoleContent,
}

#[derive(Deserialize)]
pub struct RoleTemplateInput {
    pub template_name: String,
    pub content: RoleContent,
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamRole {
    #[serde(flatten)]
    pub version: RoleVersion,
    #[serde(flatten)]
    pub content: RoleContent,
    pub template: Option<RoleTemplate>,
    pub customized: bool,
}

#[derive(Serialize)]
pub struct RoleTemplateApplications {
    pub team_applications: Vec<super::TeamRoleApplication>,
    pub unreadable_teams: Vec<String>,
}

#[derive(Serialize)]
pub struct RoleTemplateCatalog {
    pub templates: Vec<RoleTemplate>,
    pub unreadable_templates: Vec<String>,
}

#[derive(Serialize)]
pub struct RoleTemplateApplyResult {
    pub write_failures: Vec<String>,
}

pub(super) fn name(text: &str, label: &str) -> Result<String> {
    let value = text.trim().replace(['\r', '\n'], " ");
    crate::storage::ensure_not_empty(label, &value)?;
    Ok(value)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StoredRole {
    pub(super) id: Uuid,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) template_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    template_baseline: Option<String>,
}

impl StoredRole {
    pub(super) fn new(id: Uuid, input: RoleContent, template: Option<&StoredTemplate>) -> Self {
        Self {
            id,
            name: input.name,
            description: input.description,
            prompt: input.prompt,
            template_id: template.map(|t| t.id),
            template_baseline: template.map(|t| t.content().baseline()),
        }
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn has_template_source(&self) -> bool {
        self.template_id.is_some() || self.template_baseline.is_some()
    }

    pub(super) fn content(&self) -> RoleContent {
        RoleContent {
            name: self.name.clone(),
            description: self.description.clone(),
            prompt: self.prompt.clone(),
        }
    }

    pub(super) fn revision(&self) -> String {
        // Changes made in external editors participate in optimistic checks.
        files::document_hash(serde_json::to_vec(self).expect("plain role fields serialize"))
    }

    pub(super) fn project(&self, template: Option<RoleTemplate>) -> TeamRole {
        let content = self.content();
        let customized = template.is_some()
            && self.template_baseline.as_deref() != Some(content.baseline().as_str());
        TeamRole {
            version: RoleVersion {
                id: self.id.to_string(),
                revision: self.revision(),
            },
            content,
            template,
            customized,
        }
    }

    pub(super) fn restore(&mut self, template: &StoredTemplate) -> Result<()> {
        if self.template_id != Some(template.id) {
            return Err(other("职位的来源模板已变化，请重新读取。"));
        }
        self.description = template.description.clone();
        self.prompt = template.prompt.clone();
        self.template_baseline = Some(template.content().baseline());
        Ok(())
    }

    pub(super) fn update(&mut self, input: RoleContent) {
        self.name = input.name;
        self.description = input.description;
        self.prompt = input.prompt;
    }

    pub(super) fn has_valid_name(&self) -> bool {
        !self.name.trim().is_empty() && !self.name.contains(['\r', '\n'])
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StoredTemplate {
    schema_version: u32,
    pub(super) id: Uuid,
    template_name: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    prompt: String,
}

impl StoredTemplate {
    fn new(id: Uuid, template_name: String, input: RoleContent) -> Self {
        Self {
            schema_version: FORMAT_VERSION,
            id,
            template_name,
            name: input.name,
            description: input.description,
            prompt: input.prompt,
        }
    }

    fn content(&self) -> RoleContent {
        RoleContent {
            name: self.name.clone(),
            description: self.description.clone(),
            prompt: self.prompt.clone(),
        }
    }

    fn project(&self, revision: String) -> RoleTemplate {
        RoleTemplate {
            version: RoleVersion {
                id: self.id.to_string(),
                revision,
            },
            template_name: self.template_name.clone(),
            content: self.content(),
        }
    }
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

pub(super) fn template_directory(home: &Path) -> PathBuf {
    home.join(TEMPLATE_DIRECTORY)
}

fn template_filename(id: Uuid) -> String {
    format!("{id}.toml")
}

fn load_template(root: &Path, id: Uuid) -> Result<Option<(StoredTemplate, String)>> {
    let filename = template_filename(id);
    let Some((text, revision)) = files::read_document(root, &filename)? else {
        return Ok(None);
    };
    let stored: StoredTemplate = parse(&filename, &text)?;
    if stored.id != id
        || stored.schema_version != FORMAT_VERSION
        || name(&stored.name, "职位名称").is_err()
        || name(&stored.template_name, "模板名称").is_err()
        || stored.name.contains(['\r', '\n'])
        || stored.template_name.contains(['\r', '\n'])
    {
        return Err(other(format!(
            "{filename} 的格式版本、名称或模板 ID 无效。"
        )));
    }
    Ok(Some((stored, revision)))
}

fn template_id(id: &str) -> Result<Uuid> {
    Uuid::parse_str(id).map_err(|_| other("模板 ID 无效。"))
}

pub(super) fn load_current_template(
    root: &Path,
    version: &RoleVersion,
) -> Result<(StoredTemplate, String)> {
    load_template(root, template_id(&version.id)?)?
        .filter(|(_, revision)| *revision == version.revision)
        .ok_or_else(|| other("模板已修改或删除，请重新读取。"))
}

/// Retire the shipped copies from existing Homes. Edits and team positions
/// are owned by the workspace, so require the exact original content.
pub fn retire_builtin_role_templates(home: &NoEndingHome) -> Result<()> {
    const RETIRED: &[(&str, &str)] = &[
        (
            "3cf2a72b-9807-4001-a1d3-95b190878177",
            "923e66383180abdb2828512fda8f7b7c7fda196673bdb5d2032afadc5c3263ea",
        ),
        (
            "5bf32729-7325-48a5-8e95-004c8b33382b",
            "e029c18d12d3eff495c43e69a47585f7d9abc4335ec16bb3ed50eeaeedf00d3c",
        ),
        (
            "e21e922f-c6cd-4bd0-84a2-5419f80011ae",
            "80e1b1dbb2bcd4116e3d2659e8c88fa984f7da287145e440e8fca223aa478076",
        ),
        (
            "dc70a3fe-240d-4f9d-a855-572f115f270b",
            "b5813768a3e0001768c212ec857975a5d22f4c8a4e082df952b9b228d53b6b80",
        ),
        (
            "9134d60f-b7f7-41fc-98dd-bd31a63d5123",
            "06248069cbf41de80ce34b9abf94a55fb9e0d2cc3abf7d4199b9f573ffc31b19",
        ),
        (
            "e9e297eb-7aa3-43f3-920a-3c3b13b8c78b",
            "5b46bf110f2522a15dac2737a23abf0700750c36a8d99be43952895213b1c5c9",
        ),
    ];
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    remove_unchanged_templates(&template_directory(&home.root), RETIRED)
}

fn remove_unchanged_templates(root: &Path, retired: &[(&str, &str)]) -> Result<()> {
    for (id, previous) in retired {
        let filename = format!("{id}.toml");
        if let Ok(Some((text, _))) = files::read_document(root, &filename) {
            if files::document_hash(text.replace("\r\n", "\n")) == *previous {
                fs::remove_file(root.join(filename))?;
            }
        }
    }
    Ok(())
}

pub fn list_role_templates(home: &NoEndingHome) -> Result<RoleTemplateCatalog> {
    let root = template_directory(&home.root);
    let mut catalog = RoleTemplateCatalog {
        templates: Vec::new(),
        unreadable_templates: Vec::new(),
    };
    match fs::symlink_metadata(&root) {
        Ok(metadata) if !metadata.is_dir() => return Err(other("职位模板目录必须是普通目录。")),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(catalog),
        Err(error) => return Err(error.into()),
    }
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let filename = entry.file_name();
        let Some(id) = filename
            .to_str()
            .and_then(|name| name.strip_suffix(".toml"))
            .and_then(|stem| Uuid::parse_str(stem).ok())
        else {
            continue;
        };
        match load_template(&root, id) {
            Ok(Some((stored, revision))) => catalog.templates.push(stored.project(revision)),
            Ok(None) => {}
            Err(error) => catalog.unreadable_templates.push(error.to_string()),
        }
    }
    catalog.templates.sort_by(|a, b| {
        a.template_name
            .cmp(&b.template_name)
            .then(a.version.id.cmp(&b.version.id))
    });
    catalog.unreadable_templates.sort();
    Ok(catalog)
}

pub fn get_role_template(home: &NoEndingHome, id: &str) -> Result<Option<RoleTemplate>> {
    Ok(
        load_template(&template_directory(&home.root), template_id(id)?)?
            .map(|(template, revision)| template.project(revision)),
    )
}

pub(super) fn resolve_template(home: &Path, id: Uuid) -> Option<RoleTemplate> {
    load_template(&template_directory(home), id)
        .ok()
        .flatten()
        .map(|(stored, revision)| stored.project(revision))
}

pub(super) fn create_role_directory(root: &Path) -> Result<()> {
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

pub fn save_role_template(
    home: &NoEndingHome,
    input: RoleTemplateInput,
    version: Option<RoleVersion>,
) -> Result<RoleTemplate> {
    let _lock = lock(home)?;
    let root = template_directory(&home.root);
    create_role_directory(&root)?;
    let (id, revision) = match version {
        Some(version) => {
            let (stored, revision) = load_current_template(&root, &version)?;
            (stored.id, Some(revision))
        }
        None => (Uuid::new_v4(), None),
    };
    let stored = StoredTemplate::new(
        id,
        name(&input.template_name, "模板名称")?,
        input.content.normalize()?,
    );
    let filename = template_filename(id);
    let written = write_toml(&root, &filename, revision.as_deref(), &stored)?;
    Ok(stored.project(written))
}

pub fn delete_role_template(home: &NoEndingHome, version: RoleVersion) -> Result<()> {
    let _lock = lock(home)?;
    let root = template_directory(&home.root);
    let (stored, _) = load_current_template(&root, &version)?;
    // Team positions keep their local content after the source template is deleted.
    fs::remove_file(root.join(template_filename(stored.id)))?;
    Ok(())
}

pub fn role_template_applications(
    home: &NoEndingHome,
    version: &RoleVersion,
) -> Result<RoleTemplateApplications> {
    let (template, revision) = load_current_template(&template_directory(&home.root), version)?;
    let template_id = template.id;
    let (team_applications, unreadable_teams) =
        super::teams::template_applications(home, template_id, &template.project(revision));
    Ok(RoleTemplateApplications {
        team_applications,
        unreadable_teams,
    })
}

pub fn apply_role_template(
    home: &NoEndingHome,
    version: RoleVersion,
    team_roles: Vec<super::TeamRoleApplicationVersion>,
) -> Result<RoleTemplateApplyResult> {
    let _lock = lock(home)?;
    let (template, _) = load_current_template(&template_directory(&home.root), &version)?;
    let team_changes = super::teams::prepare_template_changes(home, &template, team_roles)?;
    Ok(RoleTemplateApplyResult {
        write_failures: team_changes.save(home),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDirectory(PathBuf);

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn retiring_templates_removes_only_unchanged_copies_and_is_repeatable() {
        let temp = TestDirectory(
            std::env::temp_dir().join(format!("noending-retired-roles-{}", Uuid::new_v4())),
        );
        let root = &temp.0;
        fs::create_dir(root).unwrap();
        fs::write(root.join("original.toml"), "name = \"协调员\"\r\n").unwrap();
        fs::write(root.join("edited.toml"), "name = \"我的协调员\"\n").unwrap();
        let revision = files::document_hash("name = \"协调员\"\n");
        let retired = [
            ("original", revision.as_str()),
            ("edited", revision.as_str()),
        ];

        remove_unchanged_templates(root, &retired).unwrap();
        remove_unchanged_templates(root, &retired).unwrap();

        assert!(!root.join("original.toml").exists());
        assert_eq!(
            fs::read_to_string(root.join("edited.toml")).unwrap(),
            "name = \"我的协调员\"\n"
        );
    }
}
