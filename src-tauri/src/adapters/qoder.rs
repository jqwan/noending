//! Qoder Adapter (CN + international):
//! `~/.qoder-cn/projects/<encoded-cwd>/<session>.jsonl` and
//! `~/.qoder/projects/<encoded-cwd>/<session>.jsonl`.
//!
//! Qoder's transcript is **Claude Code's format plus Qoder-only lines**
//! (`workspace-directories`, `runtime-config`, `worktree-state`, `active-leaf`,
//! `last-prompt`). That shared shape is why `fingerprint_line` must claim Qoder
//! *before* the Claude branch: read as Claude, every line would still parse and
//! nothing would look wrong.
//!
//! Member mapping:
//! - `<encoded-cwd>/<main>.jsonl` → the ROOT member;
//! - `<encoded-cwd>/<main>/subagents/agent-*.jsonl` → CHILD members. Every line
//!   repeats the ROOT's `sessionId`, so identity is Adapter-derived and stable:
//!   `<root-session-id>:subagent:<file-stem>`. Their text never becomes
//!   conversation — they contribute execution observations only.
//!
//! Qoder is an IDE with no headless CLI, so this adapter **ingests history
//! only**: `detect()` never succeeds, and there is no new/resume/exec command to
//! build. The raw transcripts are opened read-only, always.
//!
//! **One fact comes from a second store.** The transcript carries no title, so
//! discovery reads the app's own `chat_sessions` for it — read-only, looked up
//! by the session id the transcript reports, and silent when that store is
//! absent. Nothing else is taken from there. The CN and international builds
//! share this schema under their own bundle ids, so both stores are consulted.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use crate::adapters::{
    detect_format, read_jsonl_delta, AgentToolCommand, DesktopResume, DiscoveredMember,
    DiscoveredMemberKind, ExecOptions, ParsedLine, ResumeRoute, SessionMessageRole,
};
use crate::domain::{AgentTool, Session, SourceAvailability, SourceCursor};
use crate::error::{other, Result};

pub struct QoderAdapter;

/// The bundle ids Qoder keeps its app data in: CN and international.
const QODER_CN_BUNDLE: &str = "com.qodercn.app.stable";
const QODER_INTL_BUNDLE: &str = "com.qoder.app.stable";
/// The app database inside either folder; `chat_sessions` is the table we read.
const QODER_DB: &str = "main.sqlite";
/// Desktop surfaces: macOS bundle name and registered URI scheme.
const QODER_CN_APP: &str = "Qoder CN";
const QODER_INTL_APP: &str = "Qoder";
const QODER_CN_SCHEME: &str = "qoder-cn";
const QODER_INTL_SCHEME: &str = "qoder";

/// The titles Qoder itself shows, read from the app's own database.
///
/// The transcript has none, which is why discovery reads a second source for
/// this one fact. `chat_sessions.session_id` is the id the transcript carries,
/// so the join is exact; `title` is the model's short name for the session —
/// except when `extra_json.titleSource` says otherwise.
struct SessionTitles(Vec<Connection>);

impl SessionTitles {
    /// No connection when either store is absent, locked, or shaped
    /// differently — a missing title source must cost nothing but the title.
    fn open() -> Self {
        Self::open_at([QODER_CN_BUNDLE, QODER_INTL_BUNDLE].map(|bundle| {
            crate::platform::paths::resolve_external_app_support(bundle)
                .map(|dir| dir.join(QODER_DB))
        }))
    }

    /// Split from [`Self::open`] so fixture databases can be read without the
    /// app's own folders existing.
    fn open_at(paths: impl IntoIterator<Item = Option<PathBuf>>) -> Self {
        Self(
            paths
                .into_iter()
                .flatten()
                .filter_map(|path| {
                    Connection::open_with_flags(
                        path,
                        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    )
                    .ok()
                })
                .collect(),
        )
    }

    fn title_for(&self, session_id: &str) -> Option<String> {
        self.0.iter().find_map(|conn| title_in(conn, session_id))
    }
}

fn title_in(conn: &Connection, session_id: &str) -> Option<String> {
    let mut stmt = conn
        .prepare("SELECT title, extra_json FROM chat_sessions WHERE session_id = ?1")
        .ok()?;
    let (title, extra): (String, Option<String>) = stmt
        .query_row([session_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .ok()?;
    let source = extra
        .as_deref()
        .and_then(|e| serde_json::from_str::<Value>(e).ok())
        .and_then(|v| {
            v.get("titleSource")
                .and_then(|s| s.as_str())
                .map(str::to_string)
        });
    is_resolved_title(source.as_deref())
        .then_some(title)
        .filter(|t| !t.trim().is_empty())
}

/// Whether Qoder's `title` is a name it settled on.
///
/// It writes `ai` or `provisional` (the first user message, shown until the
/// model answers). The rule is a deny-list, not an allow-list, so a future
/// `custom` (the user renaming the session) is a title too. An absent field
/// predates the field and is treated as provisional.
fn is_resolved_title(source: Option<&str>) -> bool {
    matches!(source, Some(s) if s != "provisional")
}

/// Text of a message's content blocks. Only `type:"text"` counts: Qoder folds
/// tool results into `user`-role lines (`toolUseResult` + a `tool_result`
/// block), and tool traffic is deliberately not ingested.
fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(arr) => {
            let mut parts = Vec::new();
            for item in arr {
                if item.get("type").and_then(|t| t.as_str()) == Some("text") {
                    if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                        parts.push(t.to_string());
                    }
                }
            }
            parts.join("\n")
        }
        _ => String::new(),
    }
}

impl QoderAdapter {
    /// `<encoded-cwd>/<main>/subagents/agent-*.jsonl` is a sub-agent
    /// transcript: the directory shape is the marker (the real files' head is
    /// plain Claude-shaped, so no content test can decide this).
    /// The stem and the enclosing session directory are the stable identity.
    fn subagent_member(path: &Path) -> Option<(String, String)> {
        let name = path.file_name()?.to_str()?;
        if !name.starts_with("agent-") || !name.ends_with(".jsonl") {
            return None;
        }
        let stem = path.file_stem()?.to_str()?;
        let subagents_dir = path.parent()?;
        if subagents_dir.file_name()?.to_str()? != "subagents" {
            return None;
        }
        let session_dir = subagents_dir.parent()?;
        Some((session_dir.to_string_lossy().to_string(), stem.to_string()))
    }

    /// The transcript's own `sessionId` — the ROOT's id, repeated on every
    /// line of a subagent transcript too.
    fn transcript_session_id(path: &Path) -> Option<String> {
        let lines = crate::adapters::read_jsonl_lines(path).ok()?;
        for (_, line) in &lines {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(id) = v.get("sessionId").and_then(|s| s.as_str()) {
                if !id.is_empty() {
                    return Some(id.to_string());
                }
            }
        }
        None
    }

    fn parse_root_member(path: &Path) -> Result<Option<DiscoveredMember>> {
        let file_name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .ok_or_else(|| other("无效的 session 文件名"))?;

        let lines = crate::adapters::read_jsonl_lines(path)?;
        let mut session_id: Option<String> = None;
        let mut cwd: Option<String> = None;
        let mut started_at = None;
        let mut last_ts = None;
        let mut first_user_text = None;
        let mut first_agent_text = None;

        for (_, line) in &lines {
            let v: Value = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if session_id.is_none() {
                session_id = v
                    .get("sessionId")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string());
            }
            if cwd.is_none() {
                // The line-level cwd is authoritative; the directory name is an
                // encoded (and therefore ambiguous) copy of it.
                cwd = v
                    .get("cwd")
                    .and_then(|c| c.as_str())
                    .filter(|c| !c.is_empty())
                    .map(|c| c.to_string());
            }
            // Only string timestamps: Qoder also writes `runtime-config` lines
            // whose `timestamp` is epoch millis, and mixing the two would make
            // started/last activity incomparable.
            if let Some(ts) = v.get("timestamp").and_then(|t| t.as_str()) {
                if started_at.is_none() {
                    started_at = Some(ts.to_string());
                }
                last_ts = Some(ts.to_string());
            }
            if first_user_text.is_none()
                && v.get("type").and_then(|t| t.as_str()) == Some("user")
                && v.get("isSidechain").and_then(|s| s.as_bool()) != Some(true)
            {
                // A user line carrying toolUseResult is a tool result, not a
                // prompt; its text blocks are dropped above, so it yields "".
                let text = v
                    .get("message")
                    .map(|m| content_text(m.get("content").unwrap_or(&Value::Null)))
                    .unwrap_or_default();
                // `<…>` environment blocks and `#`-prefixed injections
                // (AGENTS.md, attached-file headers) are not user text.
                if !text.is_empty() && !crate::adapters::is_injected_preamble(&text) {
                    first_user_text = Some(crate::adapters::truncate_text(&text, 400));
                }
            }
            // Last resort for a title.
            if first_agent_text.is_none()
                && v.get("type").and_then(|t| t.as_str()) == Some("assistant")
                && v.get("isSidechain").and_then(|s| s.as_bool()) != Some(true)
            {
                let text = v
                    .get("message")
                    .map(|m| content_text(m.get("content").unwrap_or(&Value::Null)))
                    .unwrap_or_default();
                if !text.is_empty() {
                    first_agent_text = Some(crate::adapters::truncate_text(&text, 400));
                }
            }
        }

        let meta = std::fs::metadata(path)?;
        let last_activity = meta
            .modified()
            .ok()
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());

        let agent_session_id = session_id.unwrap_or_else(|| file_name.clone());

        Ok(Some(DiscoveredMember {
            agent: AgentTool::Qoder,
            source_member_id: agent_session_id,
            kind: DiscoveredMemberKind::Root,
            parent_source_member_id: None,
            root_hint: None,
            source_kind: "qoder_transcript".into(),
            source_path: path.to_path_buf(),
            cwd,
            started_at,
            last_activity_at: last_activity.or(last_ts),
            // The transcript carries no title; discovery fills this in from the
            // app's own database.
            native_title: None,
            first_user_text,
            first_agent_text,
            metadata: serde_json::json!({}),
        }))
    }

    /// A sub-agent transcript as its own CHILD member: identity is the
    /// Adapter-derived `<root>:subagent:<stem>`, the parent is the root id the
    /// transcript itself repeats. No title sources — a child never names a
    /// Logical Session.
    fn parse_subagent_member(
        path: &Path,
        session_dir: &str,
        stem: &str,
    ) -> Result<Option<DiscoveredMember>> {
        let Some(root_id) = Self::transcript_session_id(path) else {
            return Ok(None);
        };
        let meta = std::fs::metadata(path)?;
        let last_activity = meta
            .modified()
            .ok()
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());
        Ok(Some(DiscoveredMember {
            agent: AgentTool::Qoder,
            source_member_id: format!("{root_id}:subagent:{stem}"),
            kind: DiscoveredMemberKind::Child,
            parent_source_member_id: Some(root_id.clone()),
            root_hint: Some(root_id),
            source_kind: "qoder_subagent_transcript".into(),
            source_path: path.to_path_buf(),
            // The subagent file carries the root's cwd on its lines, but a
            // child's cwd is execution fact only — reported for the member row.
            cwd: None,
            started_at: None,
            last_activity_at: last_activity,
            native_title: None,
            first_user_text: None,
            first_agent_text: None,
            metadata: serde_json::json!({ "session_dir": session_dir }),
        }))
    }
}

/// Which installed edition a session's source belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QoderSurface {
    Cn,
    International,
}

impl QoderSurface {
    fn app_name(self) -> &'static str {
        match self {
            Self::Cn => QODER_CN_APP,
            Self::International => QODER_INTL_APP,
        }
    }

    fn scheme(self) -> &'static str {
        match self {
            Self::Cn => QODER_CN_SCHEME,
            Self::International => QODER_INTL_SCHEME,
        }
    }

    fn desktop_resume(self, native_id: &str, is_macos: bool) -> DesktopResume {
        if is_macos && self == Self::Cn && uuid::Uuid::parse_str(native_id).is_ok() {
            let mut uri = url::Url::parse("qoder-cn://chat/open").expect("valid Qoder CN URI");
            uri.query_pairs_mut().append_pair("sessionId", native_id);
            return DesktopResume {
                uri: uri.into(),
                note: "将请求 Qoder CN 打开该会话".into(),
            };
        }
        DesktopResume {
            uri: format!("{}://", self.scheme()),
            note: format!(
                "将打开 {} 桌面应用（应用内不定位到该会话）",
                self.app_name()
            ),
        }
    }
}

fn cn_app_present() -> bool {
    crate::platform::desktop::app_present(QODER_CN_APP, QODER_CN_SCHEME)
}

fn intl_app_present() -> bool {
    crate::platform::desktop::app_present(QODER_INTL_APP, QODER_INTL_SCHEME)
}

/// Pick the edition matching the session's data root. A custom source outside
/// both roots falls back to whichever app is installed, preferring the
/// international build when both are present.
fn desktop_surface(
    source_path: &str,
    cn_present: bool,
    intl_present: bool,
) -> Option<QoderSurface> {
    let normalized = source_path.replace('\\', "/");
    let mut cn_source = false;
    let mut intl_source = false;
    for segment in normalized.split('/') {
        cn_source |= segment == ".qoder-cn";
        intl_source |= segment == ".qoder";
    }
    if cn_source {
        return cn_present.then_some(QoderSurface::Cn);
    }
    if intl_source {
        return intl_present.then_some(QoderSurface::International);
    }
    if intl_present {
        Some(QoderSurface::International)
    } else {
        cn_present.then_some(QoderSurface::Cn)
    }
}

impl crate::adapters::AgentAdapter for QoderAdapter {
    fn tool(&self) -> AgentTool {
        AgentTool::Qoder
    }

    /// Always `None`: Qoder ships no CLI, so there is nothing to detect and
    /// nothing to launch. Ingestion does not consult this.
    fn detect(&self) -> Option<crate::platform::exec_resolver::AgentToolInstallation> {
        None
    }

    fn default_discovery_roots(&self, data_root: &Path) -> Vec<PathBuf> {
        vec![data_root.join("projects")]
    }

    fn discover_members_in(
        &self,
        roots: &[PathBuf],
        unchanged: &dyn Fn(&Path) -> bool,
    ) -> Result<Vec<DiscoveredMember>> {
        let mut out = Vec::new();
        let titles = SessionTitles::open();
        let mut stack: Vec<PathBuf> = roots.to_vec();
        while let Some(dir) = stack.pop() {
            let rd = match std::fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(_) => continue,
            };
            for entry in rd.filter_map(|e| e.ok()) {
                let p = entry.path();
                if p.is_dir() {
                    // `<sessionId>/subagents/…` and the diagnostics segments
                    // under `~/.qoder-cn/logs` are walked too — the shape is
                    // what decides, not the path.
                    stack.push(p);
                    continue;
                }
                if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                if unchanged(&p) {
                    continue;
                }
                if let Some((session_dir, stem)) = Self::subagent_member(&p) {
                    match Self::parse_subagent_member(&p, &session_dir, &stem) {
                        Ok(Some(m)) => out.push(m),
                        Ok(None) => {}
                        Err(e) => eprintln!("[discover] skip {}: {}", p.display(), e),
                    }
                    continue;
                }
                if detect_format(&p) != Some(AgentTool::Qoder) {
                    continue;
                }
                match Self::parse_root_member(&p) {
                    Ok(Some(mut m)) => {
                        m.native_title = titles.title_for(&m.source_member_id);
                        out.push(m)
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("[discover] skip {}: {}", p.display(), e),
                }
            }
        }
        Ok(out)
    }

    fn read_session_delta(
        &self,
        session: &Session,
        cursor: &SourceCursor,
    ) -> Result<crate::adapters::MemberReadDelta> {
        let path = PathBuf::from(&session.source_path);
        let is_root = true; // every stored session is its root source
        read_jsonl_delta(&path, cursor, &|_idx, v| parse_line(v, is_root))
    }

    fn inspect_session_source(&self, session: &Session) -> Result<SourceAvailability> {
        Ok(crate::adapters::inspect_file_source(Path::new(
            &session.source_path,
        )))
    }

    fn build_new_command(
        &self,
        _install: &crate::platform::exec_resolver::AgentToolInstallation,
        _opts: &ExecOptions,
        _cwd: Option<&Path>,
    ) -> Result<AgentToolCommand> {
        Err(other("Qoder 没有可启动的 CLI，无法新建会话"))
    }

    fn build_resume_command(
        &self,
        _install: &crate::platform::exec_resolver::AgentToolInstallation,
        _opts: &ExecOptions,
        _agent_session_id: &str,
        _cwd: Option<&Path>,
        _source_path: Option<&str>,
    ) -> Result<AgentToolCommand> {
        Err(other("Qoder 没有可启动的 CLI，无法恢复会话"))
    }

    fn build_exec_command(
        &self,
        _install: &crate::platform::exec_resolver::AgentToolInstallation,
        _opts: &ExecOptions,
        _prompt: &str,
    ) -> Result<AgentToolCommand> {
        Err(other("Qoder 没有可启动的 CLI，无法一次性执行"))
    }

    /// Use the installed edition matching the native history.
    fn desktop_app_name(&self) -> Option<&'static str> {
        Some(if intl_app_present() {
            QODER_INTL_APP
        } else {
            QODER_CN_APP
        })
    }

    fn desktop_app_present(&self) -> bool {
        cn_app_present() || intl_app_present()
    }

    fn continue_route(&self, session: &Session) -> ResumeRoute {
        let Some(surface) =
            desktop_surface(&session.source_path, cn_app_present(), intl_app_present())
        else {
            return ResumeRoute::Refused(
                "未找到与来源匹配的 Qoder 桌面应用，无法继续该会话".into(),
            );
        };
        ResumeRoute::Desktop(
            surface.desktop_resume(&session.root_native_session_id, cfg!(target_os = "macos")),
        )
    }
}

/// One transcript line's contribution. Root members produce conversation.
fn parse_line(v: &Value, is_root: bool) -> Option<ParsedLine> {
    let vtype = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let sidechain = v
        .get("isSidechain")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    let source_message_id = v
        .get("uuid")
        .and_then(|s| s.as_str())
        .map(|s| s.to_string());

    match vtype {
        "user" | "assistant" => {
            // The compact-boundary summary row is the pruned context itself
            // (the source marks it `isCompactSummary`), never a turn.
            let compact_summary = v
                .get("isCompactSummary")
                .and_then(|s| s.as_bool())
                .unwrap_or(false);
            if compact_summary || sidechain {
                return None;
            }
            let msg = v.get("message").unwrap_or(&Value::Null);
            let text = content_text(msg.get("content").unwrap_or(&Value::Null));
            if text.trim().is_empty() {
                return None;
            }
            let role = if vtype == "user" {
                SessionMessageRole::User
            } else {
                SessionMessageRole::Assistant
            };
            // Injected context is never conversation.
            if role == SessionMessageRole::User && crate::adapters::is_injected_preamble(&text) {
                return None;
            }
            if !is_root {
                // A sub-agent's prose is never this Session's Conversation.
                return None;
            }
            Some(ParsedLine::message_only(crate::adapters::parsed_message(
                source_message_id,
                role,
                text,
            )))
        }
        // `attachment` lines are injected context (skill listings, system
        // reminders) — machine chatter, deliberately dropped.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::{AgentAdapter, MemberReadDelta};

    fn unique_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("noending-qoder-{}-{}", tag, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn main_lines() -> String {
        // Bookkeeping + a real prompt + an attachment + a tool result folded
        // into a user-role line, in the shapes the real files use.
        [
            r#"{"type":"workspace-directories","sessionId":"s-main","directories":["/repo"]}"#,
            r#"{"type":"runtime-config","sessionId":"s-main","model":"dfmodel","timestamp":1790089288825}"#,
            r#"{"type":"user","uuid":"u1","timestamp":"2026-09-22T15:01:29.551Z","cwd":"/repo","sessionId":"s-main","message":{"role":"user","content":[{"type":"text","text":"把详情页的消息改一下"}]}}"#,
            r#"{"type":"attachment","uuid":"a1","timestamp":"2026-09-22T15:01:29.552Z","sessionId":"s-main","attachment":{"type":"skill_listing"}}"#,
            r#"{"type":"assistant","uuid":"u2","timestamp":"2026-09-22T15:01:31.000Z","cwd":"/repo","sessionId":"s-main","message":{"role":"assistant","content":[{"type":"text","text":"好，我先看现状。"},{"type":"tool_use","name":"Read"}]}}"#,
            r#"{"type":"user","uuid":"u3","timestamp":"2026-09-22T15:01:32.000Z","cwd":"/repo","sessionId":"s-main","toolUseResult":{"ok":true},"message":{"role":"user","content":[{"type":"tool_result","content":"file contents"}]}}"#,
            r#"{"type":"assistant","uuid":"u4","timestamp":"2026-09-22T15:01:40.000Z","isSidechain":true,"cwd":"/repo","sessionId":"s-main","message":{"role":"assistant","content":[{"type":"text","text":"子 运行工具 的自述"}]}}"#,
        ]
        .join("\n")
            + "\n"
    }

    /// The compact-boundary summary row (`isCompactSummary`) is the pruned
    /// context itself — it must not surface as the user's voice.
    #[test]
    fn the_compact_summary_row_is_never_a_user_turn() {
        let dir = unique_dir("compact");
        let file = dir.join("s-main.jsonl");
        std::fs::write(
            &file,
            [
                r#"{"type":"user","uuid":"c1","timestamp":"2026-09-22T15:05:00.000Z","cwd":"/repo","sessionId":"s-main","isCompactSummary":true,"message":{"role":"user","content":"This session is being continued from a previous conversation…"}}"#,
                r#"{"type":"user","uuid":"u9","timestamp":"2026-09-22T15:06:00.000Z","cwd":"/repo","sessionId":"s-main","message":{"role":"user","content":[{"type":"text","text":"继续"}]}}"#,
            ]
            .join("\n")
                + "\n",
        )
        .unwrap();
        let delta: MemberReadDelta = QoderAdapter
            .read_session_delta(
                &root_session(&file),
                &crate::domain::SourceCursor::default(),
            )
            .unwrap();
        assert_eq!(delta.messages.len(), 1);
        assert_eq!(delta.messages[0].content, "继续");
    }

    fn root_session(path: &Path) -> Session {
        Session {
            id: "sess-qoder".into(),
            agent: AgentTool::Qoder,
            root_native_session_id: "s-main".into(),
            title: None,
            cwd: None,
            workspace_path_id: None,
            project_id: None,
            forked_from_session_id: None,
            started_at: None,
            last_activity_at: None,
            last_conversation_at: None,
            archived_at: None,
            source_kind: "qoder_transcript".into(),
            source_path: path.to_string_lossy().to_string(),
            metadata: serde_json::json!({}),
            source_file_identity: String::new(),
            source_generation: 0,
            source_byte_offset: 0,
            source_last_seen_size: 0,
            source_mtime: None,
            source_prefix_hash: String::new(),
            source_tail_hash: String::new(),
            fact_generation: 0,
            latest_message_seq: 0,
        }
    }

    /// Prose survives; attachments, tool results and bookkeeping lines
    /// never become messages.
    #[test]
    fn subagent_transcripts_are_child_members_with_derived_identity() {
        let dir = unique_dir("subagent");
        let parent = dir.join("-repo");
        let children = parent.join("s-main").join("subagents");
        std::fs::create_dir_all(&children).unwrap();
        std::fs::write(parent.join("s-main.jsonl"), main_lines()).unwrap();
        // No Qoder marker in the head, exactly like the real ones.
        std::fs::write(
            children.join("agent-aExplore-abc123.jsonl"),
            r#"{"type":"assistant","uuid":"c1","cwd":"/repo","sessionId":"s-main","message":{"role":"assistant","content":[{"type":"text","text":"子 运行工具 的结论"}]}}
"#,
        )
        .unwrap();

        let found = QoderAdapter
            .discover_members_in(&[dir], &|_| false)
            .unwrap();
        assert_eq!(found.len(), 2, "root + child: {found:#?}");
        let root = found
            .iter()
            .find(|m| m.kind == DiscoveredMemberKind::Root)
            .unwrap();
        assert_eq!(root.source_member_id, "s-main");
        let child = found
            .iter()
            .find(|m| m.kind == DiscoveredMemberKind::Child)
            .unwrap();
        assert_eq!(
            child.source_member_id,
            "s-main:subagent:agent-aExplore-abc123"
        );
        assert_eq!(child.parent_source_member_id.as_deref(), Some("s-main"));
        assert_eq!(
            child.first_user_text, None,
            "a child never carries a title source"
        );
    }

    /// The app database still names the root session.
    #[test]
    fn discovery_reads_session_facts() {
        let dir = unique_dir("discover");
        let file = dir.join("s-main.jsonl");
        std::fs::write(&file, main_lines()).unwrap();

        let found = QoderAdapter
            .discover_members_in(&[dir], &|_| false)
            .unwrap();
        assert_eq!(found.len(), 1);
        let m = &found[0];
        assert_eq!(m.kind, DiscoveredMemberKind::Root);
        assert_eq!(m.source_member_id, "s-main");
        assert_eq!(m.cwd.as_deref(), Some("/repo"));
        assert_eq!(
            m.started_at.as_deref(),
            Some("2026-09-22T15:01:29.551Z"),
            "epoch-millis bookkeeping timestamps must not win over ISO ones"
        );
        assert_eq!(m.first_user_text.as_deref(), Some("把详情页的消息改一下"));
    }

    /// An absent title source is provisional too, and a missing store costs
    /// nothing but the title.
    #[test]
    fn only_a_settled_title_is_a_native_title() {
        assert!(is_resolved_title(Some("ai")));
        assert!(is_resolved_title(Some("custom")));
        assert!(!is_resolved_title(Some("provisional")));
        assert!(!is_resolved_title(None));
    }

    /// The `runtime-config` line is runtime bookkeeping, not conversation.
    #[test]
    fn a_runtime_config_line_contributes_nothing() {
        let dir = unique_dir("runtime-config");
        let file = dir.join("s.jsonl");
        std::fs::write(
            &file,
            [
                r#"{"type":"runtime-config","sessionId":"s","model":"dfmodel","timestamp":1790089288825}"#.to_string(),
                r#"{"type":"user","uuid":"u1","timestamp":"2026-09-20T15:01:01.000Z","message":{"role":"user","content":[{"type":"text","text":"问"}]}}"#.to_string(),
                r#"{"type":"assistant","uuid":"u2","timestamp":"2026-09-20T15:01:02.000Z","message":{"role":"assistant","content":[{"type":"text","text":"答"}]}}"#.to_string(),
            ]
            .join("\n")
                + "\n",
        )
        .unwrap();
        let delta = QoderAdapter
            .read_session_delta(
                &root_session(&file),
                &crate::domain::SourceCursor::default(),
            )
            .unwrap();
        let roles: Vec<SessionMessageRole> = delta.messages.iter().map(|m| m.role).collect();
        assert_eq!(
            roles,
            vec![SessionMessageRole::User, SessionMessageRole::Assistant]
        );
    }

    /// Both editions expose the same `chat_sessions` shape; a provisional
    /// title in one store must not mask a settled one in the other.
    #[test]
    fn both_editions_contribute_titles_and_provisional_ones_are_skipped() {
        fn title_db(path: &Path, session_id: &str, title: &str, source: &str) {
            let conn = Connection::open(path).unwrap();
            conn.execute_batch(
                "CREATE TABLE chat_sessions (session_id TEXT, title TEXT, extra_json TEXT);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO chat_sessions (session_id, title, extra_json) VALUES (?1, ?2, ?3)",
                rusqlite::params![
                    session_id,
                    title,
                    serde_json::json!({ "titleSource": source }).to_string()
                ],
            )
            .unwrap();
        }

        let dir = unique_dir("titles");
        let cn = dir.join("cn.sqlite");
        let intl = dir.join("intl.sqlite");
        title_db(&cn, "s-cn", "CN 标题", "ai");
        title_db(&intl, "s-intl", "国际版标题", "ai");
        let titles = SessionTitles::open_at([Some(cn), Some(intl)]);
        assert_eq!(titles.title_for("s-cn").as_deref(), Some("CN 标题"));
        assert_eq!(titles.title_for("s-intl").as_deref(), Some("国际版标题"));

        let provisional = dir.join("provisional.sqlite");
        title_db(&provisional, "s-shared", "临时标题", "provisional");
        let settled = dir.join("settled.sqlite");
        title_db(&settled, "s-shared", "稳定标题", "ai");
        let titles = SessionTitles::open_at([Some(provisional), Some(settled)]);
        assert_eq!(titles.title_for("s-shared").as_deref(), Some("稳定标题"));
    }

    #[test]
    fn a_missing_title_store_costs_only_the_title() {
        let dir = unique_dir("titles-missing");
        let titles = SessionTitles::open_at([Some(dir.join("missing.sqlite")), None]);
        assert_eq!(titles.title_for("s-main"), None);
    }

    /// The Continue target follows the edition that wrote the transcript.
    /// Opening the other edition is not a substitute for a missing match;
    /// custom copies with no edition marker use whatever app is installed.
    #[test]
    fn continue_surface_follows_the_session_source_edition() {
        let cn = r"C:\Users\me\.qoder-cn\projects\p\s.jsonl";
        let intl = "/Users/me/.qoder/projects/p/s.jsonl";
        assert_eq!(desktop_surface(cn, true, true), Some(QoderSurface::Cn));
        assert_eq!(
            desktop_surface(intl, true, true),
            Some(QoderSurface::International)
        );
        assert_eq!(desktop_surface(cn, false, true), None);
        assert_eq!(desktop_surface(intl, true, false), None);

        let custom = r"C:\archive\qoder-sessions\s.jsonl";
        assert_eq!(desktop_surface(custom, true, false), Some(QoderSurface::Cn));
        assert_eq!(
            desktop_surface(custom, false, true),
            Some(QoderSurface::International)
        );
        assert_eq!(desktop_surface(custom, false, false), None);
        assert_eq!(QoderSurface::Cn.scheme(), "qoder-cn");
        assert_eq!(QoderSurface::International.scheme(), "qoder");
    }

    #[test]
    fn qoder_cn_on_macos_resumes_a_native_uuid_and_keeps_other_routes() {
        let id = "cf5001e3-ef85-4210-92df-529bdf437ba1";
        assert_eq!(
            QoderSurface::Cn.desktop_resume(id, true).uri,
            format!("qoder-cn://chat/open?sessionId={id}")
        );
        assert_eq!(
            QoderSurface::Cn
                .desktop_resume("unexpected?scope=other", true)
                .uri,
            "qoder-cn://"
        );
        assert_eq!(
            QoderSurface::Cn.desktop_resume(id, false).uri,
            "qoder-cn://"
        );
        assert_eq!(
            QoderSurface::International.desktop_resume(id, true).uri,
            "qoder://"
        );
    }
}
