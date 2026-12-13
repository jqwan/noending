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
    pub warning: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct AgentCard {
    #[serde(flatten)]
    pub agent: Agent,
    pub intro: String,
    pub revision: Option<String>,
    pub contacts: Vec<CardContact>,
    pub positions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CardContact {
    /// A current NoEnding session in the owner's archive, never an external thread ID.
    pub session_id: String,
    /// Short public name, not the private conversation title.
    pub label: String,
    pub responsibility: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishCard {
    /// Current revision from agent_get. Send the full public introduction and contacts.
    pub revision: String,
    pub intro: String,
    pub contacts: Vec<CardContact>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectAgent {
    pub agents: AgentFile,
    pub soul: AgentFile,
    pub heartbeat: AgentFile,
    pub user: AgentFile,
    pub intro: AgentFile,
    pub contacts: Vec<CardContact>,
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
    pub name: String,
    /// Optional personality and communication style (SOUL.md).
    pub soul_md: Option<String>,
    /// Optional introduction in IDENTITY.md, the agent’s public profile for people and other agents. At most 200 characters.
    pub intro: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "file", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentPatch {
    Agents {
        content: String,
    },
    Soul {
        content: String,
    },
    Heartbeat {
        content: String,
    },
    User {
        content: String,
    },
    Intro {
        content: String,
    },
    Card {
        content: String,
        contacts: Vec<CardContact>,
    },
}
