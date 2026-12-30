//! Session settings are a hint for the next input, not an identity, activity
//! signal or a successful model request. The terminal binding owns their lifetime.
use super::{TerminalRegistry, TerminalSummary};
use crate::{domain::AgentTool, workspace::dispatch::automatic::availability};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Selection {
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

impl Selection {
    pub(super) fn valid(&self, agent: AgentTool) -> bool {
        let valid = |s: &str| {
            !s.starts_with('-')
                && !matches!(s, "unknown" | "synthetic")
                && super::chat::identifier(s.strip_suffix("[1m]").unwrap_or(s)).is_some()
        };
        valid(&self.model)
            && match agent {
                AgentTool::Pi => self.provider.as_deref().is_some_and(valid),
                AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Antigravity => {
                    self.provider.is_none()
                }
                _ => false,
            }
    }

    pub(super) fn key(&self, agent: AgentTool) -> String {
        availability::key(agent, self.provider.as_deref(), Some(&self.model))
    }
}

impl TerminalSummary {
    pub(crate) fn selected_model_key(&self) -> Option<String> {
        self.activity.selection.as_ref().map(|s| s.key(self.agent))
    }
}

impl super::TerminalRecord {
    pub(super) fn set_selection(&mut self, native: &str, value: Selection) -> bool {
        if !self.summary.live
            || self.session_access.is_empty()
            || self.root_native_session_id.as_deref() != Some(native)
            || !value.valid(self.summary.agent)
            || self.summary.activity.selection.as_ref() == Some(&value)
        {
            return false;
        }
        self.summary.activity.selection = Some(value);
        true
    }

    // Pin the selection at turn start. A switch while busy can already
    // describe the NEXT input when the original request finishes.
    pub(super) fn observed_key(&self) -> Option<String> {
        self.summary
            .turn_model()
            .map(|(m, p)| availability::key(self.summary.agent, p, Some(m)))
            .or_else(|| {
                self.summary
                    .activity
                    .turn_selection
                    .as_ref()
                    .map(|s| s.key(self.summary.agent))
            })
    }
}

impl TerminalRegistry {
    pub(super) fn select_model(&self, terminal: &str, native: &str, value: Selection) {
        let Some(record) = self
            .records
            .lock()
            .ok()
            .and_then(|r| r.get(terminal).cloned())
        else {
            return;
        };
        if record
            .lock()
            .is_ok_and(|mut r| r.set_selection(native, value))
        {
            self.emit_activity();
        }
    }
}
