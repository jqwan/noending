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
pub(crate) struct TeamAgent {
    #[serde(flatten)]
    pub agent: Agent,
    pub project_id: String,
    pub archived: bool,
}

#[derive(Serialize)]
pub struct AgentBoardProfile {
    pub id: uuid::Uuid,
    pub project_id: String,
    pub intro: String,
    pub roles: Vec<String>,
    pub warning: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct AgentCard {
    #[serde(flatten)]
    pub agent: Agent,
    pub intro: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectAgent {
    pub guide_is_default: bool,
    pub claude_md_missing: bool,
    pub agents: AgentFile,
    pub soul: AgentFile,
    pub heartbeat: AgentFile,
    pub user: AgentFile,
    pub intro: AgentFile,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectAgentDetail {
    #[serde(flatten)]
    pub files: ProjectAgent,
    pub id: uuid::Uuid,
    pub workspace_path_id: String,
    pub roles: Vec<super::AgentRole>,
    pub role_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCreate {
    pub name: String,
    pub soul_md: Option<String>,
    pub role_md: Option<String>,
}

/// Initial content for a new identity. Archive paths and IDs are allocated by NoEnding.
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentProfileInput {
    pub name: String,
    /// Optional personality and communication style (SOUL.md).
    pub soul_md: Option<String>,
    /// Optional initial content for INTRO.md, the agent’s public profile for people and other agents.
    pub intro: Option<String>,
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddAgentRole {
    /// Public ID of the agent receiving this personal position.
    pub agent_id: String,
    #[serde(flatten)]
    pub role: super::AgentRoleInput,
}

#[derive(Deserialize)]
#[serde(tag = "file", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentPatch {
    Agents { content: String },
    Soul { content: String },
    Heartbeat { content: String },
    User { content: String },
}
