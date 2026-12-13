//! Editable duties and versioned local storage for team positions.
use super::files;
use crate::error::{other, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{fs, io::ErrorKind, path::Path};
use uuid::Uuid;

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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleVersion {
    pub id: String,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamRole {
    #[serde(flatten)]
    pub version: RoleVersion,
    #[serde(flatten)]
    pub content: RoleContent,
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
    // Older team files already store the complete local text. Accept the
    // former reference on import only, never open the referenced file.
    #[serde(default, skip_serializing, rename = "template_id")]
    pub(super) legacy_source: Option<Uuid>,
    #[serde(default, skip_serializing, rename = "template_baseline")]
    _legacy_baseline: Option<String>,
}

impl StoredRole {
    pub(super) fn new(id: Uuid, input: RoleContent) -> Self {
        Self {
            id,
            name: input.name,
            description: input.description,
            prompt: input.prompt,
            legacy_source: None,
            _legacy_baseline: None,
        }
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

    pub(super) fn project(&self) -> TeamRole {
        TeamRole {
            version: RoleVersion {
                id: self.id.to_string(),
                revision: self.revision(),
            },
            content: self.content(),
        }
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
