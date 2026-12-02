//! Agent roles are independent records. Templates are copied on explicit user actions.
use super::{files, lock, profiles::validate_directory};
use crate::{
    error::{other, Result},
    storage::{workspace::get_workspace_path_conn, Db},
    workspace::home::NoEndingHome,
};
use rmcp::schemars;
use rusqlite::{Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) const ROLE_FILE: &str = "ROLE.toml";
const FORMAT_VERSION: u32 = 1;
const TEMPLATE_DIRECTORY: &str = "role-templates";

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentRoleInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub prompt: String,
}

impl AgentRoleInput {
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
pub struct AgentRoleVersion {
    pub id: String,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoleTemplate {
    #[serde(flatten)]
    pub version: AgentRoleVersion,
    pub template_name: String,
    #[serde(flatten)]
    pub content: AgentRoleInput,
}

#[derive(Deserialize)]
pub struct RoleTemplateInput {
    pub template_name: String,
    pub content: AgentRoleInput,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentRole {
    #[serde(flatten)]
    pub version: AgentRoleVersion,
    #[serde(flatten)]
    pub content: AgentRoleInput,
    pub template: Option<RoleTemplate>,
    pub customized: bool,
}

#[derive(Serialize)]
pub struct RoleTemplateApplication {
    pub project_id: String,
    pub agent_name: String,
    pub role: AgentRole,
}

#[derive(Serialize)]
pub struct RoleTemplateApplications {
    pub applications: Vec<RoleTemplateApplication>,
    pub unreadable_archives: Vec<String>,
    pub team_applications: Vec<super::TeamRoleApplication>,
    pub unreadable_teams: Vec<String>,
}

#[derive(Serialize)]
pub struct RoleTemplateCatalog {
    pub templates: Vec<RoleTemplate>,
    pub unreadable_templates: Vec<String>,
}

#[derive(Deserialize)]
pub struct RoleApplicationVersion {
    pub project_id: String,
    #[serde(flatten)]
    pub role: AgentRoleVersion,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AgentRoleEdit {
    Create {
        input: AgentRoleInput,
        template: Option<AgentRoleVersion>,
    },
    Update {
        version: AgentRoleVersion,
        input: AgentRoleInput,
    },
    Delete {
        version: AgentRoleVersion,
    },
    SaveAsTemplate {
        version: AgentRoleVersion,
        template_name: String,
    },
    Publish {
        version: AgentRoleVersion,
        template: AgentRoleVersion,
    },
    Restore {
        version: AgentRoleVersion,
        template: AgentRoleVersion,
    },
}

#[derive(Default, Serialize)]
pub struct AgentRoleChange {
    pub write_failures: Vec<String>,
}

pub(super) fn name(text: &str, label: &str) -> Result<String> {
    let value = text.trim().replace(['\r', '\n'], " ");
    crate::storage::ensure_not_empty(label, &value)?;
    Ok(value)
}

#[derive(Serialize, Deserialize)]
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
    pub(super) fn new(id: Uuid, input: AgentRoleInput, template: Option<&StoredTemplate>) -> Self {
        Self {
            id,
            name: input.name,
            description: input.description,
            prompt: input.prompt,
            template_id: template.map(|t| t.id),
            template_baseline: template.map(|t| t.content().baseline()),
        }
    }

    pub(super) fn content(&self) -> AgentRoleInput {
        AgentRoleInput {
            name: self.name.clone(),
            description: self.description.clone(),
            prompt: self.prompt.clone(),
        }
    }

    pub(super) fn revision(&self) -> String {
        // Changes made in external editors participate in optimistic checks.
        files::document_hash(serde_json::to_vec(self).expect("plain role fields serialize"))
    }

    pub(super) fn project(&self, template: Option<RoleTemplate>) -> AgentRole {
        let content = self.content();
        let customized = template.is_some()
            && self.template_baseline.as_deref() != Some(content.baseline().as_str());
        AgentRole {
            version: AgentRoleVersion {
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

    pub(super) fn update(&mut self, input: AgentRoleInput) {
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
struct RoleDocument {
    schema_version: u32,
    #[serde(default)]
    roles: Vec<StoredRole>,
}

impl RoleDocument {
    fn initial(id: Uuid, role: Option<AgentRoleInput>) -> Self {
        let roles = role
            .map(|input| StoredRole::new(id, input, None))
            .into_iter()
            .collect();
        Self {
            schema_version: FORMAT_VERSION,
            roles,
        }
    }

    fn find(&self, version: &AgentRoleVersion) -> Result<usize> {
        self.roles
            .iter()
            .position(|role| {
                role.id.to_string() == version.id && role.revision() == version.revision
            })
            .ok_or_else(|| other("职位已修改或删除，请重新读取。"))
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
    fn new(id: Uuid, template_name: String, input: AgentRoleInput) -> Self {
        Self {
            schema_version: FORMAT_VERSION,
            id,
            template_name,
            name: input.name,
            description: input.description,
            prompt: input.prompt,
        }
    }

    fn content(&self) -> AgentRoleInput {
        AgentRoleInput {
            name: self.name.clone(),
            description: self.description.clone(),
            prompt: self.prompt.clone(),
        }
    }

    fn project(&self, revision: String) -> RoleTemplate {
        RoleTemplate {
            version: AgentRoleVersion {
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

struct LoadedRoles {
    document: RoleDocument,
    revision: Option<String>,
}

fn load_roles(root: &Path) -> Result<LoadedRoles> {
    if let Some((text, revision)) = files::read_document(root, ROLE_FILE)? {
        let document: RoleDocument = parse(ROLE_FILE, &text)?;
        if document.schema_version != FORMAT_VERSION {
            return Err(other(format!("{ROLE_FILE} 的格式版本不受支持。")));
        }
        let mut ids = HashSet::new();
        for role in &document.roles {
            if !role.has_valid_name() || !ids.insert(role.id) {
                return Err(other(format!(
                    "{ROLE_FILE} 的职位 {} 需要非空单行名称和唯一 ID。",
                    role.id
                )));
            }
        }
        return Ok(LoadedRoles {
            document,
            revision: Some(revision),
        });
    }
    Ok(LoadedRoles {
        document: RoleDocument {
            schema_version: FORMAT_VERSION,
            roles: Vec::new(),
        },
        revision: None,
    })
}

fn save_roles(root: &Path, loaded: &LoadedRoles) -> Result<()> {
    write_toml(
        root,
        ROLE_FILE,
        loaded.revision.as_deref(),
        &loaded.document,
    )
    .map(drop)
}

pub(super) fn create_roles(root: &Path, id: Uuid, role: Option<AgentRoleInput>) -> Result<()> {
    write_toml(root, ROLE_FILE, None, &RoleDocument::initial(id, role)).map(drop)
}

pub(super) fn ensure_role_file(root: &Path) -> Result<()> {
    if fs::symlink_metadata(root.join(ROLE_FILE)).is_ok() {
        return Ok(());
    }
    let roles = load_roles(root)?;
    if roles.revision.is_none() {
        save_roles(root, &roles)?;
    }
    Ok(())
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
    version: &AgentRoleVersion,
) -> Result<(StoredTemplate, String)> {
    load_template(root, template_id(&version.id)?)?
        .filter(|(_, revision)| *revision == version.revision)
        .ok_or_else(|| other("模板已修改或删除，请重新读取。"))
}

/// Each Home receives editable copies once. On an interrupted first run,
/// resume by stable template ID, preserving any files already published.
pub fn prepare_role_templates(home: &NoEndingHome) -> Result<()> {
    let _access = home.acquire_access()?;
    let _lock = lock(home)?;
    let root = template_directory(&home.root);
    create_role_directory(&root)?;
    let marker = ".presets-initialized";
    if files::read_document(&root, marker)?.is_some() {
        return Ok(());
    }
    for text in [
        include_str!("templates/positions/project-coordination.toml"),
        include_str!("templates/positions/requirements.toml"),
        include_str!("templates/positions/implementation.toml"),
        include_str!("templates/positions/verification.toml"),
        include_str!("templates/positions/decision-records.toml"),
    ] {
        let preset: StoredTemplate = parse("预置职位模板", text)?;
        let filename = template_filename(preset.id);
        if !root.join(&filename).try_exists()? {
            files::write_document(&root, &filename, None, text)?;
        }
    }
    files::write_document(&root, marker, None, "1\n")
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

pub(super) fn role_names(root: &Path) -> Result<Vec<String>> {
    Ok(load_roles(root)?
        .document
        .roles
        .into_iter()
        .map(|role| role.name)
        .collect())
}

pub(super) fn archive_roles(root: &Path, home: &Path) -> Result<Vec<AgentRole>> {
    let loaded = load_roles(root)?;
    Ok(loaded
        .document
        .roles
        .iter()
        .map(|role| {
            let template = role.template_id.and_then(|id| resolve_template(home, id));
            role.project(template)
        })
        .collect())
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
    version: Option<AgentRoleVersion>,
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

pub fn delete_role_template(home: &NoEndingHome, version: AgentRoleVersion) -> Result<()> {
    let _lock = lock(home)?;
    let root = template_directory(&home.root);
    let (stored, _) = load_current_template(&root, &version)?;
    // A missing template ends the live association. Local role text and its
    // provenance stay in the archive, even if an archive is currently offline.
    fs::remove_file(root.join(template_filename(stored.id)))?;
    Ok(())
}

struct Archive {
    project_id: String,
    name: String,
    path: crate::domain::WorkspacePath,
}

fn archive_row(conn: &Connection, project_id: &str, active: bool) -> Result<Archive> {
    let (path_id, name): (String, String) = conn.query_row(
        "SELECT a.workspace_path_id,p.name FROM project_agents a JOIN projects p ON p.id=a.project_id
         WHERE p.id=?1 AND (NOT ?2 OR p.visibility='normal')",
        rusqlite::params![project_id, active], |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?.ok_or_else(|| other("智能体不可用。"))?;
    let path =
        get_workspace_path_conn(conn, &path_id)?.ok_or_else(|| other("智能体档案目录未登记。"))?;
    Ok(Archive {
        project_id: project_id.into(),
        name,
        path,
    })
}

fn registered_archives(db: &Db) -> Result<Vec<Archive>> {
    let conn = db.read();
    let mut statement = conn.prepare("SELECT a.project_id FROM project_agents a JOIN projects p ON p.id=a.project_id ORDER BY p.name,a.project_id")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    rows.map(|row| archive_row(&conn, &row?, false)).collect()
}

pub fn role_template_applications(
    db: &Db,
    home: &NoEndingHome,
    version: &AgentRoleVersion,
) -> Result<RoleTemplateApplications> {
    let (template, revision) = load_current_template(&template_directory(&home.root), version)?;
    let template_view = template.project(revision);
    let (team_applications, unreadable_teams) =
        super::teams::template_applications(home, template.id, &template_view);
    let mut result = RoleTemplateApplications {
        applications: Vec::new(),
        unreadable_archives: Vec::new(),
        team_applications,
        unreadable_teams,
    };
    for archive in registered_archives(db)? {
        match validate_directory(home, &archive.path).and_then(|root| load_roles(&root)) {
            Ok(loaded) => {
                result.applications.extend(
                    loaded
                        .document
                        .roles
                        .iter()
                        .filter(|role| role.template_id == Some(template.id))
                        .map(|role| RoleTemplateApplication {
                            project_id: archive.project_id.clone(),
                            agent_name: archive.name.clone(),
                            role: role.project(Some(template_view.clone())),
                        }),
                );
            }
            Err(error) => result
                .unreadable_archives
                .push(format!("{} · {error}", archive.name)),
        }
    }
    Ok(result)
}

fn append_role(
    root: &Path,
    loaded: &mut LoadedRoles,
    input: AgentRoleInput,
    template: Option<&StoredTemplate>,
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    loaded
        .document
        .roles
        .push(StoredRole::new(id, input.normalize()?, template));
    save_roles(root, loaded)?;
    Ok(id)
}

pub(crate) fn add_personal_role(
    db: &Db,
    home: &NoEndingHome,
    agent_id: Uuid,
    input: AgentRoleInput,
) -> Result<Option<Uuid>> {
    let _lock = lock(home)?;
    let Some((project, path)) = super::profiles::project_archive_by_id(db, home, agent_id)? else {
        return Ok(None);
    };
    if project.visibility != "normal" {
        return Err(other("已归档的智能体不能添加职位。"));
    }
    let root = validate_directory(home, &path)?;
    let mut loaded = load_roles(&root)?;
    append_role(&root, &mut loaded, input, None).map(Some)
}

pub fn change_agent_role(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
    edit: AgentRoleEdit,
) -> Result<AgentRoleChange> {
    let _lock = lock(home)?;
    let archive = archive_row(&db.read(), project_id, true)?;
    let root = validate_directory(home, &archive.path)?;
    let templates = template_directory(&home.root);
    let mut loaded = load_roles(&root)?;
    match edit {
        AgentRoleEdit::Create { input, template } => {
            let source = template
                .as_ref()
                .map(|version| load_current_template(&templates, version))
                .transpose()?;
            append_role(&root, &mut loaded, input, source.as_ref().map(|(t, _)| t))?;
            return Ok(AgentRoleChange::default());
        }
        AgentRoleEdit::Update { version, input } => {
            let i = loaded.document.find(&version)?;
            loaded.document.roles[i].update(input.normalize()?);
        }
        AgentRoleEdit::Delete { version } => {
            let i = loaded.document.find(&version)?;
            loaded.document.roles.remove(i);
        }
        AgentRoleEdit::Restore { version, template } => {
            let i = loaded.document.find(&version)?;
            let (template, _) = load_current_template(&templates, &template)?;
            loaded.document.roles[i].restore(&template)?;
        }
        AgentRoleEdit::SaveAsTemplate {
            version,
            template_name,
        } => {
            let i = loaded.document.find(&version)?;
            let role = &mut loaded.document.roles[i];
            let template = StoredTemplate::new(
                Uuid::new_v4(),
                name(&template_name, "模板名称")?,
                role.content(),
            );
            create_role_directory(&templates)?;
            let filename = template_filename(template.id);
            write_toml(&templates, &filename, None, &template)?;
            role.template_id = Some(template.id);
            role.template_baseline = Some(role.content().baseline());
            if let Err(error) = save_roles(&root, &loaded) {
                return match fs::remove_file(templates.join(filename)) {
                    Ok(()) => Err(error),
                    Err(cleanup) => {
                        Err(other(format!("{error}。新模板已保存，清理失败：{cleanup}")))
                    }
                };
            }
            return Ok(AgentRoleChange::default());
        }
        AgentRoleEdit::Publish { version, template } => {
            let i = loaded.document.find(&version)?;
            let role = &mut loaded.document.roles[i];
            let (mut template, revision) = load_current_template(&templates, &template)?;
            if role.template_id != Some(template.id) {
                return Err(other("职位的来源模板已变化，请重新读取。"));
            }
            template.description = role.description.clone();
            template.prompt = role.prompt.clone();
            write_toml(
                &templates,
                &template_filename(template.id),
                Some(&revision),
                &template,
            )?;
            role.template_baseline = Some(role.content().baseline());
            let write_failures = save_roles(&root, &loaded)
                .err()
                .map(|error| format!("模板已更新；{} 的应用版本未记录：{error}", archive.name))
                .into_iter()
                .collect();
            return Ok(AgentRoleChange { write_failures });
        }
    }
    save_roles(&root, &loaded)?;
    Ok(AgentRoleChange::default())
}

pub fn apply_role_template(
    db: &Db,
    home: &NoEndingHome,
    version: AgentRoleVersion,
    roles: Vec<RoleApplicationVersion>,
    team_roles: Vec<super::TeamRoleApplicationVersion>,
) -> Result<AgentRoleChange> {
    let _lock = lock(home)?;
    let (template, _) = load_current_template(&template_directory(&home.root), &version)?;
    let mut targets = BTreeMap::new();
    let mut selected = HashSet::new();
    for selection in roles {
        if !selected.insert((selection.project_id.clone(), selection.role.id.clone())) {
            return Err(other("同一职位只能选择一次。"));
        }
        let (_, _, loaded) = match targets.entry(selection.project_id.clone()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let archive = archive_row(&db.read(), &selection.project_id, false)?;
                let root = validate_directory(home, &archive.path)?;
                let loaded = load_roles(&root)?;
                entry.insert((archive.name, root, loaded))
            }
        };
        let i = loaded.document.find(&selection.role)?;
        loaded.document.roles[i].restore(&template)?;
    }
    // All versions and associations are checked before touching any file.
    let team_changes = super::teams::prepare_template_changes(home, &template, team_roles)?;
    let mut write_failures: Vec<_> = targets
        .into_values()
        .filter_map(|(name, root, loaded)| {
            save_roles(&root, &loaded)
                .err()
                .map(|error| format!("{name} · {error}"))
        })
        .collect();
    write_failures.extend(team_changes.save(home));
    Ok(AgentRoleChange { write_failures })
}
