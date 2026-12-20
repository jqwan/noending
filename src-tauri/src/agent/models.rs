use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct AgentFile {
    pub content: String,
    pub revision: Option<String>,
    pub state: &'static str,
}

#[derive(Serialize)]
pub(crate) struct Agent {
    pub id: uuid::Uuid,
    pub name: String,
}

#[derive(Serialize)]
pub(crate) struct DirectoryEntry {
    #[serde(flatten)]
    pub agent: Agent,
    pub specialty: String,
}

#[derive(Serialize)]
pub(crate) struct TeamAgent {
    #[serde(flatten)]
    pub agent: Agent,
    pub project_id: String,
    pub archived: bool,
    pub specialty: String,
}

#[derive(Serialize)]
pub struct AgentBoardProfile {
    pub id: uuid::Uuid,
    pub project_id: String,
    pub specialty: String,
    pub warning: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct AgentCard {
    #[serde(flatten)]
    pub agent: Agent,
    pub specialty: String,
    pub revision: Option<String>,
    pub contacts: Vec<super::contacts::CardContact>,
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishCard {
    /// Current revision from agent_get.
    pub revision: String,
    /// One line, at most 80 characters. Send "" to clear.
    pub specialty: String,
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenameAgent {
    /// Your own stable ID, or another active agent's ID for the workspace chief.
    pub id: String,
    pub name: String,
    /// Public card revision from agent_get, not the team revision.
    pub revision: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CardStatus {
    pub revision: Option<String>,
    pub state: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectAgent {
    pub agents: AgentFile,
    pub soul: AgentFile,
    pub heartbeat: AgentFile,
    pub user: AgentFile,
    pub peers: AgentFile,
    pub card: CardStatus,
    pub specialty: String,
    pub positions: Vec<String>,
    pub identity: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectAgentDetail {
    #[serde(flatten)]
    pub files: ProjectAgent,
    pub id: uuid::Uuid,
    pub workspace_path_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCreate {
    pub name: String,
    pub soul_md: Option<String>,
    pub template: Option<super::AgentTemplateVersion>,
}

/// Initial content for a new identity. Archive paths and IDs are allocated by NoEnding.
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentProfileInput {
    /// Approved template from agent_templates. Only personality and public fields are copied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<SharedTemplateRef>,
    pub name: String,
    /// Optional free-form SOUL.md, maintained by the agent.
    pub soul_md: Option<String>,
    /// Optional public professional specialty in IDENTITY.md, one line, up to 80 characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub specialty: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "file", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentPatch {
    Agents { content: String },
    Soul { content: String },
    Heartbeat { content: String },
    User { content: String },
    Peers { content: String },
    Card { specialty: String },
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharedTemplateRef {
    pub id: String,
    pub revision: String,
}
