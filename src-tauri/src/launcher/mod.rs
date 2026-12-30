//! Session Launcher — New / Resume flows (技术实现).
//!
//! Resume: starts the agent tool in the Session's own directory. Neither flow
//! synchronizes history. A launch carries only launch facts (agent tool,
//! cwd, runtime) and an optional first user turn for New.
//!
//! Working directory: every launch resolves
//! its directory through `resolve_new_cwd` / `resolve_resume_cwd`, which read
//! the selected or recorded directory. The
//! answer, including *which tier*
//! produced it, is carried on the PreparedLaunch and hashed into its state
//! fingerprint, so Preview-Launch Identity covers the directory as well as the
//! runtime intent.

pub mod availability;
pub(crate) mod external;
pub use external::*;
#[cfg(all(test, any(windows, target_os = "macos")))]
mod reconnect_tests;

use std::path::PathBuf;

pub mod message;

use serde::{Deserialize, Serialize};

use crate::adapters::{AgentToolCommand, DesktopResume};
use crate::agent_runtime::AgentRuntimeOverrides;
use crate::domain::AgentTool;
use crate::error::{other, Result};
use crate::storage::{new_id, Db};

/// Resolution source shown in the UI and checked before spawning the agent tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CwdSource {
    /// The caller (the New Session form) named a directory.
    Explicit,
    /// Resume: the Session's own recorded cwd, which stays authoritative
    /// whenever it is a real directory ("Sessions keep their own cwd").
    SessionCwd,
    /// Desktop continuation may have no working directory.
    #[default]
    Unresolved,
}

impl CwdSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::SessionCwd => "session_cwd",
            Self::Unresolved => "unresolved",
        }
    }
}

/// The resolved launch directory plus the reason it is that one.
///
/// Produced by resolution, stored on [`PreparedLaunch`] for the UI, and fed to
/// the fingerprint. Two resolutions are equal iff every hashed field is equal,
/// so `note` — prose for the user — is deliberately NOT hashed: it is derived
/// from the hashed fields and can be reworded without invalidating previews.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CwdResolution {
    pub source: CwdSource,
    pub cwd: Option<String>,
    /// True when the agent tool will not start where this flow normally starts:
    /// a resume that lost its Session directory.
    pub fallback: bool,
    /// Why a fallback happened, for the UI ("发生 fallback 必须在 UI 明确显示").
    pub note: Option<String>,
}

impl CwdResolution {
    fn explicit(cwd: String) -> Self {
        Self {
            source: CwdSource::Explicit,
            cwd: Some(cwd),
            ..Default::default()
        }
    }

    /// labelled, delimited hash bytes: `["/a","/b"]` can never
    /// collide with a concatenation of one field's value with another's.
    fn fingerprint_input(&self) -> Vec<u8> {
        let mut out = b"cwd:".to_vec();
        if let Some(cwd) = &self.cwd {
            out.extend_from_slice(cwd.as_bytes());
        }
        out.push(b'|');
        out.extend_from_slice(b"cwd_src:");
        out.extend_from_slice(self.source.as_str().as_bytes());
        out.push(b'|');
        out.extend_from_slice(if self.fallback {
            b"cwd_fb:1|"
        } else {
            b"cwd_fb:0|"
        });
        out
    }
}

/// Home used to prepare this launch. Changing it invalidates the preview.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchWorkspace {
    pub home_root: Option<String>,
}

impl LaunchWorkspace {
    pub fn from_home(home: &crate::workspace::home::NoEndingHome) -> Self {
        Self {
            home_root: Some(home.root_str()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PreparedLaunch {
    pub mode: String, // "new" | "resume"
    pub agent: AgentTool,
    pub session_id: Option<String>,
    /// Working directory passed to the spawn step.
    pub cwd: Option<String>,
    pub cwd_resolution: CwdResolution,
    /// Overrides for this launch. Empty fields defer to the agent tool.
    pub runtime: AgentRuntimeOverrides,
    /// None inherits saved settings; Some(empty) explicitly uses native defaults.
    pub runtime_override: Option<AgentRuntimeOverrides>,
    /// Desktop route selected for the root member's source format.
    pub desktop_open: Option<DesktopResume>,
    /// User-provided first message or follow-up.
    pub initial_message: Option<String>,
    pub(crate) work: Option<crate::workspace::dispatch::Delivery>,
    pub state_fingerprint: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LaunchResult {
    pub launched_via: String,
    pub command_line: String,
    pub note: String,
    /// Set when this launch opened the embedded terminal: the id the
    /// frontend attaches the terminal subpage to.
    #[serde(default)]
    pub terminal_id: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Reconnect<'a> {
    pub expected: &'a crate::terminal::TerminalSummary,
    pub idle: Option<crate::terminal::IdleReconnect>,
}

/// A terminal launch requires a registry. Desktop URI dispatch does not.
pub struct EmbeddedSpawn<'a> {
    pub registry: &'a crate::terminal::TerminalRegistry,
    pub reconnect: Option<Reconnect<'a>>,
    /// Set only by verified, direct users. Scheduled and agent requests leave it false.
    pub user_initiated: bool,
    pub spawn: &'a dyn Fn(
        &AgentToolCommand,
        &crate::terminal::EmbeddedTarget,
    ) -> Result<crate::platform::launcher::LaunchOutcome>,
}

pub struct SessionLauncher;

impl SessionLauncher {
    /// Prepare New Session:
    /// Resolves cwd, freezes the runtime intent, and captures a state
    /// fingerprint. NO Context is built or injected.
    ///
    /// INVARIANT: Zero premature side effects. Does NOT write launch history,
    /// does NOT write any file, and does NOT touch Context.
    ///
    /// `cwd` is the caller's explicit directory: when present it IS the launch
    /// directory. The launcher requires an existing project directory.
    pub fn prepare_new_in(
        &self,
        db: &Db,
        agent: AgentTool,
        cwd: Option<&str>,
        workspace: &LaunchWorkspace,
    ) -> Result<PreparedLaunch> {
        self.prepare_new_with_runtime_in(db, agent, cwd, workspace, None)
    }

    pub fn prepare_new_with_runtime_in(
        &self,
        db: &Db,
        agent: AgentTool,
        cwd: Option<&str>,
        workspace: &LaunchWorkspace,
        runtime_override: Option<&AgentRuntimeOverrides>,
    ) -> Result<PreparedLaunch> {
        if !crate::agent_runtime::store::launch_enabled(db, agent)? {
            return Err(crate::error::AppError::ToolUnavailable(
                "该运行工具已关闭用于新建会话".into(),
            ));
        }
        let resolution = resolve_new_cwd(cwd)?;
        let runtime = resolve_launch_runtime(db, agent, runtime_override)?;
        let (fingerprint, _) = compute_state_fingerprint_with_runtime(
            db,
            "new",
            None,
            agent,
            workspace,
            &resolution,
            runtime_override,
        )?;

        Ok(PreparedLaunch {
            work: None,
            mode: "new".into(),
            agent,
            session_id: None,
            cwd: resolution.cwd.clone(),
            cwd_resolution: resolution,
            runtime,
            runtime_override: runtime_override.map(AgentRuntimeOverrides::normalized),
            desktop_open: None,
            initial_message: None,
            state_fingerprint: fingerprint,
        })
    }

    /// Prepare a resume by capturing the launch fingerprint without side effects.
    ///
    /// The Session's own cwd wins while it is a real directory; when it is gone,
    /// resume is refused with an explicit error rather than falling back to an
    /// unrelated directory.
    pub fn prepare_resume_in(
        &self,
        db: &Db,
        session_id: &str,
        workspace: &LaunchWorkspace,
    ) -> Result<PreparedLaunch> {
        self.prepare_resume_with_runtime(db, session_id, workspace, None)
    }

    pub(crate) fn prepare_resume_with_runtime(
        &self,
        db: &Db,
        session_id: &str,
        workspace: &LaunchWorkspace,
        runtime_override: Option<&AgentRuntimeOverrides>,
    ) -> Result<PreparedLaunch> {
        let session = db
            .get_session(session_id)?
            .ok_or_else(|| other("Session 不存在"))?;
        availability::validate_resume_session(&session)?;
        self.prepare_resume_current(db, session_id, workspace, runtime_override)
    }

    /// The current-state half of Resume preparation, reading the Session row AS
    /// IT IS NOW. A Resume may not carry Context injection, so this only
    /// resolves the directory, freezes the runtime intent and hashes the launch
    /// state. Public so the ownership rule is directly testable.
    pub fn prepare_resume_from_current(
        &self,
        db: &Db,
        session_id: &str,
        workspace: &LaunchWorkspace,
    ) -> Result<PreparedLaunch> {
        self.prepare_resume_current(db, session_id, workspace, None)
    }

    fn prepare_resume_current(
        &self,
        db: &Db,
        session_id: &str,
        workspace: &LaunchWorkspace,
        runtime_override: Option<&AgentRuntimeOverrides>,
    ) -> Result<PreparedLaunch> {
        let session = db
            .get_session(session_id)?
            .ok_or_else(|| other("Session 不存在"))?;
        if session.is_archived() {
            return Err(other("会话已在已归档，无法继续；请先恢复会话"));
        }

        let resolution = resolve_resume_cwd(&session)?;
        // The Continue route rides on the session's SOURCE FORMAT: it tells
        // whether the agent tool's CLI can resume at all and how
        // (`AgentAdapter::continue_route`). A refusal is stated HERE, at
        // preview time — a launch that cannot resume must never look
        // preparable.
        let adapter = crate::adapters::adapter_for(session.agent);
        // The continue route is the format's own static fact. This prepare
        // feeds the embedded terminal launch, which forces the terminal route
        // anyway; desktop opens go through `continue_session_desktop`, which
        // asks `desktop_resume_route` directly.
        let route = adapter.continue_route(&session);
        let desktop_open = match route {
            crate::adapters::ResumeRoute::Terminal => None,
            crate::adapters::ResumeRoute::Desktop(open) => Some(open),
            crate::adapters::ResumeRoute::Refused(reason) => return Err(other(reason)),
        };
        let runtime = resolve_launch_runtime(db, session.agent, runtime_override)
            .map_err(|e| crate::error::AppError::ToolConfiguration(e.to_string()))?;
        let (fingerprint, _) = compute_state_fingerprint_with_runtime(
            db,
            "resume",
            Some(session_id),
            session.agent,
            workspace,
            &resolution,
            runtime_override,
        )?;

        Ok(PreparedLaunch {
            work: None,
            mode: "resume".into(),
            agent: session.agent,
            session_id: Some(session_id.to_string()),
            cwd: resolution.cwd.clone(),
            cwd_resolution: resolution,
            runtime,
            runtime_override: runtime_override.map(AgentRuntimeOverrides::normalized),
            desktop_open,
            // The embedded flag is a command-layer freeze (it needs the
            // terminal registry for the double-open refusal); a launcher-level
            // prepare resolves the route only, and embedded rides the same
            // terminal route as the default.
            initial_message: None,
            state_fingerprint: fingerprint,
        })
    }

    /// Launch a previously prepared launch.
    ///
    /// INVARIANT:
    /// 1. Verifies state fingerprint matches current DB state. If the working
    ///    directory inputs or the Runtime override intent changed since
    ///    preview, aborts with a stale error.
    /// 2. Identity preservation: passes the EXACT prepared runtime overrides
    ///    (NO re-reading Settings) and starts the agent tool in `prepared.cwd` (NO
    ///    re-resolving).
    /// 3. Launching does not write or inject Context or sync history.
    ///
    /// The data root is a Home fact the fingerprint has to re-read from
    /// *now*: if the Home moved after Preview, the prepared launch must abort,
    /// not start the agent tool in a directory the user never saw.
    pub fn launch_prepared_in(
        &self,
        db: &Db,
        prepared: &PreparedLaunch,
        workspace: &LaunchWorkspace,
        embedded: Option<&EmbeddedSpawn<'_>>,
    ) -> Result<LaunchResult> {
        self.launch_prepared_with_in(
            db,
            prepared,
            workspace,
            crate::platform::launcher::open_uri,
            embedded,
        )
    }

    /// Tests inject desktop URI handling alongside the embedded PTY.
    pub fn launch_prepared_with_in(
        &self,
        db: &Db,
        prepared: &PreparedLaunch,
        workspace: &LaunchWorkspace,
        open: fn(&str) -> Result<()>,
        embedded: Option<&EmbeddedSpawn<'_>>,
    ) -> Result<LaunchResult> {
        let resolution = recompute_launch_cwd(db, prepared)?;
        if prepared.desktop_open.is_none() && resolution.cwd.is_none() {
            return Err(other("该会话没有记录工作目录，无法在终端续接"));
        }
        let (current_fingerprint, launch_agent_id) = compute_state_fingerprint_with_runtime(
            db,
            &prepared.mode,
            prepared.session_id.as_deref(),
            prepared.agent,
            workspace,
            &resolution,
            prepared.runtime_override.as_ref(),
        )?;
        if current_fingerprint != prepared.state_fingerprint {
            return Err(other(
                "Prepared launch is stale: working directory or runtime state changed since preview. Please refresh preview.",
            ));
        }

        // Preview = Launch: the argv comes from the frozen intent, not from
        // whatever Settings holds right now.
        let mut runtime_opts = prepared.runtime.exec_options();

        let initial = prepared
            .initial_message
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .map(message::prepare)
            .transpose()?;
        if prepared.mode == "new" {
            let install = resolve_install(db, prepared.agent)?;
            let adapter = crate::adapters::adapter_for(prepared.agent);
            let cwd_path = prepared.cwd.as_deref().map(PathBuf::from);
            // A CLI that accepts a prespecified session id (claude / pi) gets
            // a UUID generated HERE, before spawn: the session file is born
            // with a known identity and the embedded terminal binds to the
            // discovered session by exact match. codex / agy generate their
            // own ids, so they remain unbound until a trustworthy native
            // identity is available; discovery never guesses from messages.
            let expected_root_session_id =
                adapter.supports_prespecified_session_id().then(|| new_id());
            runtime_opts.root_session_id = expected_root_session_id.clone();
            runtime_opts.initial_message = initial.as_ref().map(|m| m.text.clone());

            let embedded = embedded.ok_or_else(|| other("内嵌终端服务不可用，请刷新预览后重试"))?;
            let mut cmd =
                adapter.build_new_command(&install, &runtime_opts, cwd_path.as_deref())?;
            if !embedded.user_initiated {
                name_automated_launch(db, prepared.agent, &mut cmd);
            }
            // Each interactive adapter puts the first message in the final
            // argv element. Only redact that element in UI diagnostics: the
            // real command still carries the original message into the PTY.
            let public_command_line = runtime_opts.initial_message().map(|_| {
                let mut display_cmd = cmd.clone();
                if let Some(message_arg) = display_cmd.args.last_mut() {
                    *message_arg = "[首条消息]".into();
                }
                display_cmd.display()
            });
            // An embedded NEW launch spawns into NoEnding's own PTY with no
            // session identity yet: the registry entry starts unbound and
            // binds when discovery supplies the same native identity
            // (prespecified or reported by the agent tool).
            let outcome = (embedded.spawn)(
                &cmd,
                &crate::terminal::EmbeddedTarget {
                    registry: embedded.registry,
                    user_initiated: embedded.user_initiated,
                    session_id: None,
                    launch_agent_id,
                    require_cwd: true,
                    root_native_session_id: expected_root_session_id.as_deref(),
                    agent: prepared.agent,
                },
            )?;
            embedded
                .registry
                .remember_runtime(db, &outcome.terminal_id, &prepared.runtime);
            if let Some(file) = initial.and_then(|m| m.file) {
                embedded
                    .registry
                    .retain_runtime_file(&outcome.terminal_id, file)?;
            }
            Ok(LaunchResult {
                launched_via: outcome.launched_via,
                command_line: public_command_line.unwrap_or(outcome.command_line),
                note: "已启动会话。".into(),
                terminal_id: Some(outcome.terminal_id),
            })
        } else {
            let session_id = prepared
                .session_id
                .as_deref()
                .ok_or_else(|| other("Prepared resume launch missing session_id"))?;
            let session = db
                .get_session(session_id)?
                .ok_or_else(|| other("Session 不存在"))?;
            // belt and braces beside the fingerprint term: a trashed
            // session never launches, even if every other input managed to
            // match a stale-but-legal fingerprint.
            if session.is_archived() {
                return Err(other(
                    "Prepared launch is stale: 会话已归档，无法继续。请恢复会话后重新预览。",
                ));
            }

            // A desktop-open Continue never reaches the terminal: the frozen
            // URI is dispatched via the platform's open-uri, and the CLI-
            // specific steps below (installation resolution, argv building,
            // terminal spawn) do not apply: the session
            // already exists and was not launched anew.
            if let Some(desktop) = &prepared.desktop_open {
                open(&desktop.uri)?;
                return Ok(LaunchResult {
                    launched_via: "desktop app".into(),
                    command_line: desktop.uri.clone(),
                    note: desktop.note.clone(),
                    terminal_id: None,
                });
            }

            let install = resolve_install(db, session.agent)?;
            let adapter = crate::adapters::adapter_for(session.agent);
            let cwd_path = prepared.cwd.as_deref().map(PathBuf::from);

            // the resume identity is the ROOT's, never a member's
            // arbitrary external id.
            let cmd = adapter.build_resume_message_command(
                &install,
                &runtime_opts,
                &session.root_native_session_id,
                cwd_path.as_deref(),
                Some(&session.source_path),
                initial.as_ref().map(|m| m.text.as_str()),
            )?;
            let public_command_line = prepared
                .initial_message
                .as_deref()
                .filter(|message| !message.trim().is_empty())
                .map(|_| {
                    let mut display = cmd.clone();
                    if let Some(last) = display.args.last_mut() {
                        *last = "[启动消息]".into();
                    }
                    display.display()
                });
            let embedded = embedded.ok_or_else(|| other("内嵌终端服务不可用，请刷新预览后重试"))?;
            // Discovery may already have ingested a NEW terminal's
            // session. Resolve that binding before atomically reserving
            // this resume, and hold the reservation through spawn and
            // registry registration to exclude concurrent resumes.
            embedded.registry.bind_discovered(db);
            let reservation = if let Some(reconnect) = embedded.reconnect {
                embedded.registry.reserve_reconnect(
                    reconnect.expected,
                    session_id,
                    reconnect.idle,
                )?
            } else {
                embedded.registry.reserve_resume(session_id)?
            };
            // The embedded tool may use an isolated CODEX_HOME. Check
            // the native writer again after reserving a new terminal.
            if embedded.reconnect.is_none()
                && crate::adapters::codex::inbox::loaded(&session)?.is_some()
            {
                return Err(crate::error::AppError::SessionOccupied(
                    "该会话已在外部 Codex 中打开，请先在原处结束会话再续接",
                ));
            }
            #[cfg(target_os = "macos")]
            if embedded.reconnect.is_none() && crate::external_session::claude_loaded(&session) {
                return Err(crate::error::AppError::SessionOccupied(
                    "该会话已在外部 Claude Code 中打开，请先在原处结束会话再续接",
                ));
            }
            if embedded.reconnect.is_none()
                && crate::adapters::antigravity::cli_writer_active(&session)?
            {
                return Err(crate::error::AppError::SessionOccupied(
                    "该会话已在外部 Antigravity CLI 中打开，请先在原处结束会话再续接",
                ));
            }
            if let Some(work) = &prepared.work {
                if work.target_session_id != session_id
                    || work.native_id != session.root_native_session_id
                    || work.tool != session.agent.as_str()
                {
                    return Err(other("工作指令的目标已变化"));
                }
                if matches!(session.agent, AgentTool::ClaudeCode | AgentTool::Pi)
                    && !matches!(crate::platform::work_presence::Writers::inspect(embedded.registry), Ok(w) if !w.busy(&session))
                {
                    return Err(crate::error::AppError::SessionOccupied(
                        "无法排除外部工具占用原会话",
                    ));
                }
                // The durable claim is made after platform preparation.
                if !crate::workspace::dispatch::eligible(db, work)? {
                    return Err(other("用户已退出托管"));
                }
            }
            let outcome = (embedded.spawn)(
                &cmd,
                &crate::terminal::EmbeddedTarget {
                    registry: embedded.registry,
                    user_initiated: embedded.user_initiated,
                    session_id: Some(session_id),
                    launch_agent_id: None,
                    require_cwd: true,
                    root_native_session_id: Some(&session.root_native_session_id),
                    agent: session.agent,
                },
            )?;
            reservation.finish_reconnect();
            embedded
                .registry
                .remember_runtime(db, &outcome.terminal_id, &prepared.runtime);
            if let Some(file) = initial.and_then(|m| m.file) {
                embedded
                    .registry
                    .retain_runtime_file(&outcome.terminal_id, file)?;
            }
            Ok(LaunchResult {
                launched_via: outcome.launched_via,
                command_line: public_command_line.unwrap_or(outcome.command_line),
                note: "已在内嵌终端恢复该会话。".into(),
                terminal_id: Some(outcome.terminal_id),
            })
        }
    }
}

/// The full fingerprint. Everything that decides what the agent tool receives:
///
/// * the agent tool runtime override intent;
/// * the resolved launch directory and the tier that produced it;
/// * the active NoEnding Home;
/// * in resume mode: whether the Session still exists, its `last_activity_at`,
///   its source cursor, its **`workspace_path_id`**, its native identity and
///   its launch identity.
///
/// Every added input is labelled and terminated by `|`.
pub fn compute_state_fingerprint_in(
    db: &Db,
    mode: &str,
    session_id: Option<&str>,
    agent: AgentTool,
    workspace: &LaunchWorkspace,
    resolution: &CwdResolution,
) -> Result<String> {
    compute_state_fingerprint_with_runtime(db, mode, session_id, agent, workspace, resolution, None)
        .map(|(fingerprint, _)| fingerprint)
}

fn resolve_launch_runtime(
    db: &Db,
    agent: AgentTool,
    one_time: Option<&AgentRuntimeOverrides>,
) -> Result<AgentRuntimeOverrides> {
    match one_time {
        Some(overrides) => {
            crate::agent_runtime::validate_runtime_overrides(agent, overrides)?;
            Ok(overrides.normalized())
        }
        None => crate::agent_runtime::runtime_overrides_for_launch(db, agent),
    }
}

fn compute_state_fingerprint_with_runtime(
    db: &Db,
    mode: &str,
    session_id: Option<&str>,
    agent: AgentTool,
    workspace: &LaunchWorkspace,
    resolution: &CwdResolution,
    runtime_override: Option<&AgentRuntimeOverrides>,
) -> Result<(String, Option<uuid::Uuid>)> {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(mode.as_bytes());
    hasher.update(b":");

    // Preview-Launch Identity also covers what NoEnding will pass to the CLI:
    // an override edited after Preview must abort the launch, never be picked
    // up silently. Only the intent is hashed — NoEnding has no resolved
    // default to hash.
    if mode == "new" && !crate::agent_runtime::store::launch_enabled(db, agent)? {
        return Err(crate::error::AppError::ToolUnavailable(
            "该运行工具已关闭用于新建会话".into(),
        ));
    }
    let archive_project = if mode == "new" {
        archive_launch_identity(
            db,
            workspace.home_root.as_deref(),
            resolution.cwd.as_deref(),
        )?
    } else {
        None
    };
    if let Some((agent_id, id)) = &archive_project {
        hasher.update(agent_id.as_bytes());
        hasher.update(b"archive_project:");
        hasher.update(id.as_bytes());
        hasher.update(b"|");
    }
    let runtime = resolve_launch_runtime(db, agent, runtime_override)?;
    hasher.update(b"runtime:");
    hasher.update(agent.as_str().as_bytes());
    hasher.update(b"=");
    hasher.update(runtime.intent_summary().as_bytes());
    hasher.update(b"|");

    hasher.update(b"home:");
    if let Some(root) = &workspace.home_root {
        hasher.update(root.as_bytes());
    }
    hasher.update(b"|");

    // The directory the agent tool will actually start in, and why.
    hasher.update(resolution.fingerprint_input());

    if mode == "resume" {
        if let Some(sid) = session_id {
            hasher.update(sid.as_bytes());
            hasher.update(b":");
            if let Some(s) = db.get_session(sid)? {
                hasher.update(b"session_exists:1:");
                // the lifecycle state is part of the launch state: a
                // Prepare → Trash → launch_prepared sequence must fail as
                // stale even when nothing else about the row moved.
                if s.is_archived() {
                    hasher.update(b"session_archived:1:");
                } else {
                    hasher.update(b"session_archived:0:");
                }
                if let Some(la) = &s.last_activity_at {
                    hasher.update(la.as_bytes());
                    hasher.update(b"|");
                }
                // "Session workspace path": the identity of the directory
                // this Session was observed in. A cwd string that now resolves
                // to a different WorkspacePath row (or to none) is a different
                // launch, even when the string itself survived.
                hasher.update(b"session_path:");
                if let Some(path_id) = &s.workspace_path_id {
                    hasher.update(path_id.as_bytes());
                }
                hasher.update(b"|");
                // the read state is the session's cursor; the ingested
                // conversation frontier rides with it, so a preview made
                // before an ingest cannot silently launch against a
                // different conversation.
                hasher.update(&s.source_generation.to_le_bytes());
                hasher.update(&s.source_byte_offset.to_le_bytes());
                hasher.update(s.source_tail_hash.as_bytes());
                hasher.update(b"|");
                if let Ok(seq) = db.ingested_message_sequence(sid) {
                    hasher.update(&seq.to_le_bytes());
                    hasher.update(b"|");
                }
            } else {
                hasher.update(b"session_exists:0:");
                hasher.update(b"|");
            }
        }
    }

    let hash = hasher.finalize();
    Ok((
        format!("{:x}", hash),
        archive_project.map(|(agent_id, _)| agent_id),
    ))
}

fn archive_launch_identity(
    db: &Db,
    home_root: Option<&str>,
    cwd: Option<&str>,
) -> Result<Option<(uuid::Uuid, String)>> {
    let Some(cwd) = cwd else {
        return Ok(None);
    };
    let Some(path_id) = crate::workspace::path_identity_of(cwd) else {
        return Ok(None);
    };
    let conn = db.read();
    let Some(member) = crate::storage::workspace::get_workspace_path_conn(&conn, &path_id)? else {
        return Ok(None);
    };
    let id = member.project_id;
    let Some((agent_id, _)) = crate::storage::agent_profiles::registration_for_project(&conn, &id)?
    else {
        return Ok(None);
    };
    if !crate::storage::workspace::get_project_conn(&conn, &id)?
        .is_some_and(|p| p.visibility == "normal")
    {
        return Err(other("已归档智能体不能开始新会话"));
    }
    let home = home_root
        .and_then(|root| crate::workspace::home::NoEndingHome::new(root, None))
        .ok_or_else(|| other("无法核实智能体档案位置"))?;
    if !crate::agent::ContactProfile::load(&conn, &home, &path_id)?
        .is_some_and(|p| p.matches(Some(cwd)))
    {
        return Err(other("智能体工作目录不可用，请先在详情页核实"));
    }
    Ok(Some((agent_id, id)))
}

// Both tools accept a native display name on New. Insert it before the
// message separator, leaving the final argument and redaction untouched.
fn name_automated_launch(db: &Db, tool: AgentTool, cmd: &mut AgentToolCommand) {
    if matches!(tool, AgentTool::Pi | AgentTool::ClaudeCode) {
        match db.random_session_name(cmd.cwd.as_deref().and_then(std::path::Path::to_str)) {
            Ok(name) => {
                cmd.args.splice(0..0, ["--name".into(), name]);
            }
            Err(e) => eprintln!("[launcher] native name: {e}"),
        }
    }
}

pub(crate) fn resolve_install(
    db: &Db,
    agent: AgentTool,
) -> Result<crate::platform::exec_resolver::AgentToolInstallation> {
    match db.get_installation(agent)? {
        Some(i) if std::path::Path::new(&i.executable_path).exists() => Ok(i),
        _ => {
            let i = crate::platform::exec_resolver::resolve(agent)
                .map_err(|e| crate::error::AppError::ToolUnavailable(e.to_string()))?;
            let _ = db.save_installation(&i);
            Ok(i)
        }
    }
}

/// Expand a leading `~` / `~/` / `~\` to the user's home directory.
///
/// Users type `~/projects/x` into a working-directory field, and the rendered
/// terminal script must receive an absolute path — POSIX single quotes and
/// PowerShell `-LiteralPath` both treat `~` literally, so an unexpanded value
/// silently cds to $HOME. `~user` is intentionally unsupported.
///
/// A thin alias on purpose: the rules live in `workspace::identity`, which is
/// the only tilde expander in the crate. Two expanders means two
/// answers for one path.
pub fn expand_tilde(p: &str) -> String {
    crate::workspace::expand_tilde(p)
}

/// Is this recorded directory something an agent tool can actually be started in?
///
/// An *observation*, never an identity: the path's
/// WorkspacePath row and its `canonical_path` stay exactly as they are whether
/// or not the volume is mounted. It matters here because handing
/// the terminal a directory that is not there does not fail loudly everywhere:
/// macOS prints a hint and cds to `$HOME` instead, and `$HOME` is the one
/// place NoEnding refuses to treat as a workspace. So an unusable tier is
/// *skipped and reported*, not launched into.
pub fn is_usable_directory(path: &str) -> bool {
    !path.trim().is_empty() && std::path::Path::new(path).is_dir()
}

/// New terminal launches always name an existing absolute directory.
pub fn resolve_new_cwd(explicit: Option<&str>) -> Result<CwdResolution> {
    let raw = explicit
        .filter(|p| !p.trim().is_empty())
        .ok_or_else(|| other("请先选择项目的工作目录"))?;
    let cwd = expand_tilde(raw);
    if !std::path::Path::new(&cwd).is_absolute() || !is_usable_directory(&cwd) {
        return Err(crate::error::AppError::DirectoryUnavailable(format!(
            "指定的工作目录不存在或当前不可用（{cwd}）"
        )));
    }
    Ok(CwdResolution::explicit(cwd))
}

fn resolve_resume_cwd(session: &crate::domain::Session) -> Result<CwdResolution> {
    let Some(cwd) = session.cwd.as_deref().filter(|c| !c.trim().is_empty()) else {
        if matches!(
            crate::adapters::adapter_for(session.agent).continue_route(session),
            crate::adapters::ResumeRoute::Desktop(_) | crate::adapters::ResumeRoute::Refused(_)
        ) {
            return Ok(CwdResolution::default());
        }
        return Err(other("该会话没有记录工作目录，无法在终端续接"));
    };
    if !std::path::Path::new(cwd).is_absolute() || !is_usable_directory(cwd) {
        return Err(crate::error::AppError::DirectoryUnavailable(format!(
            "原工作目录不存在或当前不可用（{cwd}），无法继续该会话"
        )));
    }
    Ok(CwdResolution {
        source: CwdSource::SessionCwd,
        cwd: Some(cwd.to_owned()),
        ..Default::default()
    })
}

/// Re-resolve what a prepared launch resolved, from the state that exists at
/// launch time; the agent tool still starts in `prepared.cwd`, so a difference
/// here is a refusal, never a silent change.
fn recompute_launch_cwd(db: &Db, prepared: &PreparedLaunch) -> Result<CwdResolution> {
    if let Some(session) = prepared.session_id.as_deref() {
        let session = db
            .get_session(session)?
            .ok_or_else(|| other("会话不存在"))?;
        return resolve_resume_cwd(&session);
    }
    resolve_new_cwd(prepared.cwd.as_deref())
}

#[test]
fn automated_new_names_do_not_change_identity_or_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("fixture.db")).unwrap();
    for tool in [
        AgentTool::Pi,
        AgentTool::ClaudeCode,
        AgentTool::Antigravity,
        AgentTool::Codex,
    ] {
        let args = vec![
            "--session-id".into(),
            "id".into(),
            "--".into(),
            "--name".into(),
        ];
        let mut cmd = AgentToolCommand {
            program: "unused".into(),
            args: args.clone(),
            cwd: None,
        };
        name_automated_launch(&db, tool, &mut cmd);
        if matches!(tool, AgentTool::Pi | AgentTool::ClaudeCode) {
            assert_eq!(cmd.args[0], "--name");
            assert!(!cmd.args[1].is_empty());
            assert_eq!(cmd.args[2..], args);
        } else {
            assert_eq!(cmd.args, args);
        }
    }
}
