//! agent tool CLI invocation for explicit summary extraction. File and reply validation
//! live in context::summary; snapshot validation and commits live in context.
use crate::adapters::ExecOptions;
use crate::domain::AgentTool;
use crate::error::{other, Result};
use crate::storage::Db;
use rusqlite::{params, OptionalExtension};

const EXTRACTION_SETTING: &str = "context.extraction";

pub fn supports_extraction(agent: AgentTool) -> bool {
    matches!(
        agent,
        AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Pi | AgentTool::Antigravity
    )
}

/// Dedicated runtime for all summary extraction.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExtractionSettings {
    pub tool: String,
    pub runtime: crate::agent_runtime::AgentRuntimeOverrides,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<ExtractionSession>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExtractionSession {
    pub project_id: String,
    pub session_id: String,
}

impl ExtractionSession {
    pub(crate) fn resolve(&self, db: &Db) -> Result<(AgentTool, uuid::Uuid)> {
        let project = db
            .get_project(&self.project_id)?
            .filter(|project| project.visibility == "normal")
            .ok_or_else(|| other("所选项目或智能体已归档或不存在。"))?;
        let session = db
            .get_session(&self.session_id)?
            .filter(|session| !session.is_archived())
            .ok_or_else(|| other("所选会话已归档或不存在。"))?;
        if session.project_id.as_deref() != Some(project.id.as_str()) {
            return Err(other("所选会话不属于该项目或智能体。"));
        }
        if session.agent != AgentTool::Codex {
            return Err(other("指定会话提取目前仅支持 Codex。"));
        }
        let native_id = uuid::Uuid::parse_str(&session.root_native_session_id)
            .map_err(|_| other("所选会话的原生 ID 无效。"))?;
        if crate::lifecycle::root_source_status(&session)?
            != Some(crate::domain::SourceAvailability::Present)
        {
            return Err(other("所选会话的源记录不可用。"));
        }
        Ok((session.agent, native_id))
    }
}

impl Default for ExtractionSettings {
    fn default() -> Self {
        Self {
            tool: "codex".into(),
            runtime: Default::default(),
            agent_id: None,
            session: None,
        }
    }
}

impl ExtractionSettings {
    pub fn from_settings(db: &Db) -> Result<Self> {
        Self::from_connection(&db.read())
    }

    fn from_connection(conn: &rusqlite::Connection) -> Result<Self> {
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key=?1",
                [EXTRACTION_SETTING],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(raw) => {
                serde_json::from_str(&raw).map_err(|e| other(format!("摘要提取配置已损坏：{e}")))
            }
            None => Ok(Self::default()),
        }
    }

    pub fn exec_options(&self) -> Result<Option<(AgentTool, ExecOptions)>> {
        if self.tool == "none" {
            return Ok(None);
        }
        let agent = AgentTool::parse(&self.tool)
            .ok_or_else(|| other(format!("未知的 运行工具: {}", self.tool)))?;
        if !supports_extraction(agent) {
            return Err(other(format!("{} 不支持摘要提取", agent.as_str())));
        }
        crate::agent_runtime::validate_runtime_overrides(agent, &self.runtime)?;
        Ok(Some((agent, self.runtime.exec_options())))
    }

    pub fn save(&self, db: &Db) -> Result<Self> {
        let value = self.normalized()?;
        if let Some(session) = &value.session {
            session.resolve(db)?;
        }
        db.set_setting(
            EXTRACTION_SETTING,
            &serde_json::to_string(&value).map_err(|e| other(e.to_string()))?,
        )?;
        Ok(value)
    }

    /// Runtime-only edits must preserve the current desktop selection, even if it changed after the caller read its settings.
    pub(crate) fn save_runtime(&self, db: &Db) -> Result<Self> {
        let mut value = self.normalized()?;
        db.tx(|tx| {
            let current = Self::from_connection(tx)?;
            value.agent_id = current.agent_id;
            value.session = current.session;
            let json = serde_json::to_string(&value).map_err(|e| other(e.to_string()))?;
            tx.execute(
                "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![EXTRACTION_SETTING, json],
            )?;
            Ok(value)
        })
    }

    fn normalized(&self) -> Result<Self> {
        self.exec_options()?;
        Ok(Self {
            tool: self.tool.clone(),
            agent_id: self.agent_id,
            session: self.session.clone(),
            runtime: if self.tool == "none" {
                Default::default()
            } else {
                self.runtime.normalized()
            },
        })
    }
}

/// Runs the explicit Context update through the user's agent CLI (headless).
pub struct CliExtractor {
    pub agent: AgentTool,
    pub opts: ExecOptions,
    pub timeout_secs: u64,
    pub(crate) native_session_id: Option<uuid::Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextCallFailureKind {
    AgentUnavailable,
    UnsupportedAgent,
    CommandInvalid,
    Start,
    Wait,
    Exit,
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextCallFailure {
    pub kind: ContextCallFailureKind,
    pub spawned: bool,
    pub exit_code: Option<i32>,
    pub io_error_kind: Option<&'static str>,
}

impl CliExtractor {
    /// A missing CLI or invalid dedicated configuration remains a failure.
    pub fn try_from_settings(db: &Db) -> Result<Option<CliExtractor>> {
        Ok(ExtractionSettings::from_settings(db)?
            .exec_options()?
            .map(|(agent, opts)| Self::new(agent, opts)))
    }

    pub fn new(agent: AgentTool, opts: ExecOptions) -> CliExtractor {
        CliExtractor {
            agent,
            opts,
            timeout_secs: 120,
            native_session_id: None,
        }
    }

    /// Runtime label recorded on written revisions.
    pub fn name(&self) -> String {
        let agent = self.agent.as_str();
        if self.opts.is_default() {
            format!("cli:{agent}:agent-default")
        } else {
            format!("cli:{agent}:override:{}", self.opts.override_summary())
        }
    }

    /// Run ONE headless agent tool invocation and return cleaned stdout. Any failure
    /// (CLI missing, timeout, non-zero exit) is returned as Err — the caller
    /// must NOT fall back to a heuristic.
    pub fn run(&self, prompt: &str) -> Result<String> {
        let install = crate::platform::exec_resolver::resolve(self.agent)?;
        let adapter = crate::adapters::adapter_for(self.agent);
        let cmd = adapter.build_exec_command(&install, &self.opts, prompt)?;
        let out = crate::platform::exec_runner::run_headless(&cmd, self.timeout_secs)?;
        Ok(crate::platform::exec_runner::clean_exec_stdout(&out.stdout))
    }

    /// Run the extraction-only policy in an explicit app-owned working
    /// directory. Unlike `run`, this never calls the generic headless command
    /// builder and never permits an inherited cwd.
    pub fn run_context(
        &self,
        prompt: &str,
        runtime_dir: &std::path::Path,
    ) -> std::result::Result<(), ContextCallFailure> {
        if !supports_extraction(self.agent) {
            return Err(ContextCallFailure {
                kind: ContextCallFailureKind::UnsupportedAgent,
                spawned: false,
                exit_code: None,
                io_error_kind: None,
            });
        }
        let install = crate::platform::exec_resolver::resolve(self.agent).map_err(|_| {
            ContextCallFailure {
                kind: ContextCallFailureKind::AgentUnavailable,
                spawned: false,
                exit_code: None,
                io_error_kind: None,
            }
        })?;
        let adapter = crate::adapters::adapter_for(self.agent);
        let cmd = match self.native_session_id {
            Some(id) => adapter.build_session_extraction_command(
                &install,
                &self.opts,
                prompt,
                runtime_dir,
                id,
            ),
            None => {
                adapter.build_context_extraction_command(&install, &self.opts, prompt, runtime_dir)
            }
        }
        .map_err(|_| ContextCallFailure {
            kind: ContextCallFailureKind::UnsupportedAgent,
            spawned: false,
            exit_code: None,
            io_error_kind: None,
        })?;
        if cmd.cwd.as_deref() != Some(runtime_dir) {
            return Err(ContextCallFailure {
                kind: ContextCallFailureKind::CommandInvalid,
                spawned: false,
                exit_code: None,
                io_error_kind: None,
            });
        }
        crate::platform::exec_runner::run_context_extraction(&cmd, self.timeout_secs).map_err(
            |failure| ContextCallFailure {
                kind: match failure.kind {
                    crate::platform::exec_runner::ContextExecFailureKind::Start => {
                        ContextCallFailureKind::Start
                    }
                    crate::platform::exec_runner::ContextExecFailureKind::Cancelled => {
                        ContextCallFailureKind::Cancelled
                    }
                    crate::platform::exec_runner::ContextExecFailureKind::Wait => {
                        ContextCallFailureKind::Wait
                    }
                    crate::platform::exec_runner::ContextExecFailureKind::Exit => {
                        ContextCallFailureKind::Exit
                    }
                    crate::platform::exec_runner::ContextExecFailureKind::Timeout => {
                        ContextCallFailureKind::Timeout
                    }
                },
                spawned: failure.spawned,
                exit_code: failure.exit_code,
                io_error_kind: failure.io_error_kind,
            },
        )
    }
}
