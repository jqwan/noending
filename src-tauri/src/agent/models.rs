use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct AgentFile {
    pub content: String,
    pub revision: Option<String>,
    pub state: &'static str,
}

impl AgentFile {
    pub(super) fn unavailable() -> Self {
        Self {
            content: String::new(),
            revision: None,
            state: "unavailable",
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Agent {
    pub id: uuid::Uuid,
    pub name: String,
}

#[derive(Serialize)]
pub struct AgentBoardProfile {
    pub id: uuid::Uuid,
    pub project_id: String,
    pub warning: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct AgentCard {
    #[serde(flatten)]
    pub agent: Agent,
    pub contacts: Vec<super::contacts::CardContact>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectAgent {
    pub agents: AgentFile,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectAgentDetail {
    #[serde(flatten)]
    pub files: ProjectAgent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_error: Option<String>,
    pub id: uuid::Uuid,
    pub workspace_path_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCreate {
    pub name: String,
    pub agents: Option<String>,
}
