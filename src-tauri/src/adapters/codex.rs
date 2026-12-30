//! Codex Adapter: `sessions/YYYY/MM/DD/` and `archived_sessions/` under the
//! agent tool data root, containing `rollout-*.jsonl[.zst]`.
//! `CODEX_HOME` overrides the root. Raw data is read-only, always — NoEnding
//! never deletes an agent tool-owned source.
//!
//! Member mapping: normal root rollout → `Root`; `thread_source=subagent` →
//! `Child` (a task thread Codex spawned); `thread_source=guardian_review` →
//! `Side` (a review lane beside the main conversation);
//! `thread_source=memory_consolidation` → `Child` (Codex's background memory
//! pass, never a conversation); a distinct user thread with fork provenance
//! is `ForkRoot`. Reverted rollouts retain their original thread identity.
//! `agent_created_thread` and
//! `chatgpt_handoff` are NOT internal — verified as ordinary interactive
//! threads — so they stay `Root`.
//!
//! Conversation is ONLY the root member's `response_item.message` turns with
//! role user / assistant. Everything else — `agent_message` envelopes, tool
//! traffic, reasoning, compaction markers, session meta, and the per-turn
//! model state events (`turn_context`, `thread_settings_applied`) — is not
//! conversation. Dispatch reads model events independently of message text.

#[cfg(any(target_os = "macos", windows))]
pub(crate) mod events;
mod history;
pub(crate) mod inbox;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::adapters::{
    json_str_field, read_jsonl_delta, truncate_text, AgentToolCommand, DesktopResume,
    DiscoveredMember, DiscoveredMemberKind, DiscoveryBatch, ExecOptions, MemberReadDelta,
    ParsedLine, ResumeRoute, SessionMessageRole,
};
use crate::domain::{AgentTool, Session, SourceAvailability, SourceCursor};
use crate::error::Result;
use crate::platform::exec_resolver::{self, AgentToolInstallation};

pub struct CodexAdapter;

fn extract_text(content: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(arr) = content.as_array() {
        for item in arr {
            if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                parts.push(t.to_string());
            }
        }
    } else if let Some(t) = content.as_str() {
        parts.push(t.to_string());
    }
    parts.join("\n")
}

/// Plain and compressed forms share the same rollout identity.
fn rollout_stem(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    name.strip_suffix(".jsonl.zst")
        .or_else(|| name.strip_suffix(".jsonl"))
        .filter(|stem| stem.starts_with("rollout-"))
}

/// Match the native pointer when present; otherwise a thread must have one
/// unambiguous rollout. Looking up a URI target never changes the native index.
pub(crate) fn native_handoff_head(root: &Path, id: &str) -> Result<Option<PathBuf>> {
    let roots = [root.join("sessions"), root.join("archived_sessions")];
    let mut active = history::active_threads(&roots, Some(id));
    if let Some(thread) = active.remove(id) {
        let path = thread.path;
        // On Windows Codex can rewrite the index with a verbatim drive
        // prefix during resume. Compare components without following links.
        let inside = roots.iter().any(|root| {
            #[cfg(windows)]
            {
                path.is_absolute()
                    && !path
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
                    && path
                        .to_str()
                        .zip(root.to_str())
                        .is_some_and(|(p, r)| crate::workspace::is_within(p, r))
            }
            #[cfg(not(windows))]
            path.starts_with(root)
        });
        if !inside {
            return Err(crate::error::other("Codex 的活动转录在本机工具目录之外。"));
        }
        return Ok(Some(path));
    }
    let catalog = history::Catalog::load_for(&roots, Some(id))?;
    Ok(catalog
        .selected(Some(id))?
        .first()
        .map(|head| head.path.clone()))
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) use history::HistoryBase;

#[cfg(target_os = "macos")]
pub(crate) struct HandoffPrefix {
    pub path: PathBuf,
    pub limit: HistoryBase,
    pub base: Option<HistoryBase>,
}

#[cfg(target_os = "macos")]
pub(crate) fn handoff_prefixes(
    root: &Path,
    path: &Path,
    id: &str,
    base: &HistoryBase,
) -> Result<Vec<HandoffPrefix>> {
    let roots = [root.join("sessions"), root.join("archived_sessions")];
    let catalog = history::Catalog::load_for(&roots, Some(id))?;
    let heads = catalog.selected(Some(id))?;
    let head = heads
        .first()
        .filter(|r| history::same_path(&r.path, path) && r.base.as_ref() == Some(base))
        .ok_or_else(|| crate::error::other("Codex 当前历史版本已变化，请刷新会话后重试。"))?;
    Ok(catalog
        .dependencies(head)?
        .into_iter()
        .map(|(r, limit)| HandoffPrefix {
            path: r.path.clone(),
            limit,
            base: r.base.clone(),
        })
        .collect())
}

#[cfg(target_os = "macos")]
pub(crate) fn native_history_exists(root: &Path, id: &str) -> bool {
    native_handoff_head(root, id)
        .ok()
        .flatten()
        .is_some_and(|path| {
            std::fs::canonicalize(&path).is_ok_and(|real| real.starts_with(root))
                && history::header(&path).ok().flatten().is_some_and(|meta| {
                    meta["id"].as_str().or_else(|| meta["session_id"].as_str()) == Some(id)
                })
        })
}

fn is_compressed(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "zst")
}

/// Prefer the writable transcript when both forms coexist. A permission error
/// is not absence: keep that path so inspection reports it as unavailable.
fn resolve_rollout(path: &Path) -> PathBuf {
    let Some(stem) = rollout_stem(path) else {
        return path.to_path_buf();
    };
    let plain = path.with_file_name(format!("{stem}.jsonl"));
    match std::fs::metadata(&plain) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let compressed = path.with_file_name(format!("{stem}.jsonl.zst"));
            match std::fs::metadata(&compressed) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => path.to_path_buf(),
                _ => compressed,
            }
        }
        _ => plain,
    }
}

/// Filename fallback only. The suffix is a rollout version, not a thread.
fn thread_id_from_filename(path: &Path) -> Option<String> {
    history::filename_ids(path).map(|ids| ids.0)
}

/// Threads Codex runs for itself, whose "user" turns are prompts Codex wrote
/// rather than anything a person typed: a spawned subagent, its review thread,
/// and the background pass that updates its memories. They never name a session
/// and are never conversation.
pub(crate) fn is_internal_source(thread_source: Option<&str>) -> bool {
    matches!(
        thread_source,
        Some("subagent") | Some("guardian_review") | Some("memory_consolidation")
    )
}

/// Internal execution takes precedence over inherited/forked history.
fn member_kind_of(thread_source: Option<&str>, forked: bool) -> DiscoveredMemberKind {
    match thread_source {
        Some("guardian_review") => DiscoveredMemberKind::Side,
        Some("subagent") | Some("memory_consolidation") => DiscoveredMemberKind::Child,
        _ if forked => DiscoveredMemberKind::ForkRoot,
        _ => DiscoveredMemberKind::Root,
    }
}

// Never resolve a relative tool path against the desktop process's cwd.
// A missing directory remains a valid historical location.
fn working_directory(raw: &str) -> Option<String> {
    if !Path::new(raw).is_absolute() || raw.chars().any(char::is_control) {
        return None;
    }
    crate::workspace::normalize_path(raw)
}

#[derive(Default)]
struct RolloutFacts {
    format: Option<AgentTool>,
    format_lines: usize,
    meta_seen: bool,
    meta_id: Option<String>,
    legacy_session_id: Option<String>,
    cwd: Option<String>,
    settings_cwd: Option<String>,
    started_at: Option<String>,
    parent: Option<String>,
    forked_from: Option<String>,
    history_base: Option<Value>,
    thread_source: Option<String>,
    first_user_text: Option<String>,
    first_agent_text: Option<String>,
    last_activity: Option<chrono::DateTime<chrono::FixedOffset>>,
}

impl RolloutFacts {
    fn observe(&mut self, v: &Value, known: Option<&str>) {
        if self.format.is_none() && self.format_lines < 10 {
            self.format = crate::adapters::fingerprint_line(v);
            self.format_lines += 1;
        }
        if let Some(ts) = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        {
            self.last_activity = Some(self.last_activity.map_or(ts, |old| old.max(ts)));
        }
        // A resume can move the thread without adding a message. Only
        // accept settings for this thread, never a command or inherited turn.
        if v["type"] == "event_msg" {
            let p = &v["payload"];
            if p["type"] == "thread_settings_applied"
                && known
                    .or(self.meta_id.as_deref())
                    .is_some_and(|id| p["thread_id"] == id)
            {
                if let Some(cwd) = p["thread_settings"]["cwd"]
                    .as_str()
                    .and_then(working_directory)
                {
                    self.settings_cwd = Some(cwd);
                }
            }
            return;
        }
        let internal = is_internal_source(self.thread_source.as_deref());
        if self.meta_seen
            && (self.first_user_text.is_some() || (internal && self.first_agent_text.is_some()))
        {
            return;
        }
        let vtype = v.get("type").and_then(|t| t.as_str());
        if vtype == Some("session_meta") {
            // Only the first declaration owns this thread; replayed headers
            // later in the transcript describe inherited history.
            if !self.meta_seen {
                self.meta_seen = true;
                let p = v.get("payload").unwrap_or(&v);
                self.meta_id = p.get("id").and_then(|s| s.as_str()).map(|s| s.to_string());
                // Legacy last resort only: `session_id` is the conversation
                // the writer was joined to, not this thread, so it never
                // decides identity while a real thread id is available.
                self.legacy_session_id = p
                    .get("session_id")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string());
                self.cwd = p.get("cwd").and_then(|c| c.as_str()).map(|c| c.to_string());
                self.started_at = p
                    .get("timestamp")
                    .and_then(|t| t.as_str())
                    .map(|t| t.to_string());
                self.parent = p
                    .get("parent_thread_id")
                    .and_then(|t| t.as_str())
                    .map(|t| t.to_string());
                self.thread_source = p
                    .get("thread_source")
                    .and_then(|t| t.as_str())
                    .map(|t| t.to_string());
                self.forked_from = p
                    .get("forked_from_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.history_base = p.get("history_base").cloned();
            }
        } else if vtype == Some("response_item") {
            let p = v.get("payload").unwrap_or(&v);
            if p.get("type").and_then(|t| t.as_str()) == Some("message") {
                let role = p.get("role").and_then(|r| r.as_str()).unwrap_or("");
                let text = extract_text(p.get("content").unwrap_or(&Value::Null));
                // `<…>` environment_context wrappers and `#`-prefixed
                // injections (AGENTS.md, attached-file headers) are not
                // user text; an envelope that wraps the real request
                // under `## My request:` contributes the wrapped words.
                let internal = is_internal_source(self.thread_source.as_deref());
                if role == "user" && self.first_user_text.is_none() && !internal && !text.is_empty()
                {
                    if let Some(user_text) = crate::adapters::user_request_text(&text) {
                        self.first_user_text = Some(truncate_text(&user_text, 400));
                    }
                }
                // The last resort for a title: what the thread itself said
                // first. Only consulted when there is no user text, so it
                // costs nothing on the common path.
                if role == "assistant" && self.first_agent_text.is_none() && !text.is_empty() {
                    self.first_agent_text = Some(truncate_text(&text, 400));
                }
            }
        }
    }

    fn finish(self, path: &Path) -> Result<Option<DiscoveredMember>> {
        if self.format != Some(AgentTool::Codex) {
            return Ok(None);
        }
        let Self {
            meta_id,
            legacy_session_id,
            cwd,
            settings_cwd,
            started_at,
            parent,
            forked_from,
            history_base,
            thread_source,
            first_user_text,
            first_agent_text,
            last_activity,
            ..
        } = self;
        let session_id = meta_id
            .or_else(|| thread_id_from_filename(path))
            .or(legacy_session_id)
            .ok_or_else(|| {
                crate::error::other(format!("无法解析 Codex session id: {}", path.display()))
            })?;
        let forked_from = forked_from.filter(|id| id != &session_id);
        let kind = member_kind_of(thread_source.as_deref(), forked_from.is_some());
        let parent = parent.or(forked_from);
        let is_logical_root = kind.is_logical_root();

        let last_activity = last_activity.map(|t| t.to_rfc3339());
        Ok(Some(DiscoveredMember {
            agent: AgentTool::Codex,
            source_member_id: session_id,
            kind,
            // Only fork provenance / topology hints; a root rollout has none.
            parent_source_member_id: parent.clone(),
            root_hint: parent,
            source_kind: "codex_rollout".into(),
            source_path: path.to_path_buf(),
            cwd: settings_cwd.or(cwd),
            started_at,
            last_activity_at: last_activity,
            // Codex writes no title of its own anywhere in a rollout. Its name
            // for the thread lives in the session index, and discovery fills
            // this in from there.
            native_title: None,
            first_user_text: is_logical_root.then_some(first_user_text).flatten(),
            first_agent_text: is_logical_root
                .then_some(first_agent_text.map(|t| truncate_text(&t, 400)))
                .flatten(),
            metadata: serde_json::json!({ "thread_source": thread_source, "rollout_id":history::filename_ids(path).map(|ids|ids.1),"history_base":history_base }),
        }))
    }
}

impl CodexAdapter {
    fn read_known(
        path: &Path,
        session: &Session,
        cursor: &SourceCursor,
    ) -> Result<(Option<DiscoveredMember>, MemberReadDelta)> {
        let facts = std::cell::RefCell::new(RolloutFacts::default());
        let delta = read_jsonl_delta(path, cursor, &|_, value| {
            facts
                .borrow_mut()
                .observe(value, Some(&session.root_native_session_id));
            parse_line(value, true)
        })?;
        let facts = facts.into_inner();
        let member = if delta
            .source
            .as_ref()
            .is_some_and(|s| s.start_byte_offset == 0)
        {
            facts.finish(path)?
        } else {
            Some(DiscoveredMember {
                agent: AgentTool::Codex,
                source_member_id: session.root_native_session_id.clone(),
                kind: DiscoveredMemberKind::Root,
                parent_source_member_id: None,
                root_hint: None,
                source_kind: session.source_kind.clone(),
                source_path: path.to_path_buf(),
                cwd: facts.settings_cwd.or_else(|| session.cwd.clone()),
                started_at: session.started_at.clone(),
                last_activity_at: facts.last_activity.map(|t| t.to_rfc3339()),
                native_title: None,
                first_user_text: None,
                first_agent_text: None,
                metadata: session.metadata.clone(),
            })
        };
        Ok((member, delta))
    }

    #[cfg(test)]
    fn parse_member(path: &Path) -> Result<Option<DiscoveredMember>> {
        Self::read_snapshot(path, &SourceCursor::default()).map(|(member, _)| member)
    }

    /// Discovery and ingestion share one parsed snapshot for both physical
    /// forms. Only normalized messages survive this read, never a raw/decoded
    /// full-file copy. Source coordinates and hashes always describe raw bytes.
    fn read_snapshot(
        path: &Path,
        cursor: &SourceCursor,
    ) -> Result<(Option<DiscoveredMember>, MemberReadDelta)> {
        use sha2::Digest;
        use std::io::Read;
        let source = crate::adapters::StableFile::open(path)?;
        let mut facts = RolloutFacts::default();
        let mut parse = |_: usize, value: &Value| {
            facts.observe(value, None);
            if is_internal_source(facts.thread_source.as_deref()) {
                None
            } else {
                parse_line(value, true)
            }
        };
        let mut decoded_hash = sha2::Sha256::new();
        let (messages, end, complete_snapshot, prefix_hash) = if is_compressed(path) {
            let mut raw = crate::adapters::FingerprintingReader::new(
                (&source.file).take(source.observed.size),
            );
            let (messages, _, complete) = {
                let decoder = zstd::stream::read::Decoder::new(&mut raw)?;
                let mut reader = std::io::BufReader::new(decoder);
                let parsed = crate::adapters::read_jsonl_frames(
                    &mut reader,
                    0,
                    0,
                    &mut decoded_hash,
                    &mut parse,
                )?;
                // A malformed JSON row must not hide a damaged archive tail.
                std::io::copy(&mut reader, &mut std::io::sink())?;
                parsed
            };
            if raw.bytes != source.observed.size {
                return Err(crate::error::other("Codex 压缩来源读取不完整"));
            }
            (messages, source.observed.size, complete, raw.fingerprint())
        } else {
            let mut reader = std::io::BufReader::new((&source.file).take(source.observed.size));
            let (messages, end, complete) = crate::adapters::read_jsonl_frames(
                &mut reader,
                0,
                0,
                &mut decoded_hash,
                &mut parse,
            )?;
            (
                messages,
                end,
                complete,
                format!("{:x}", decoded_hash.finalize()),
            )
        };
        source.validate()?;
        let first = cursor.source_file_identity.is_empty();
        let generation = if first {
            0
        } else if source.observed.identity != cursor.source_file_identity
            || source.observed.size < cursor.last_seen_size
        {
            cursor.generation + 1
        } else {
            cursor.generation
        };
        let member = facts.finish(path)?;
        Ok((
            member,
            MemberReadDelta {
                native_title: None,
                messages,
                source: Some(crate::domain::SourceCursorUpdate {
                    file_identity: source.observed.identity,
                    generation,
                    byte_offset: end,
                    last_seen_size: if complete_snapshot {
                        source.observed.size
                    } else {
                        0
                    },
                    mtime: source.observed.mtime,
                    start_byte_offset: 0,
                    prefix_hash,
                }),
                complete_snapshot,
            },
        ))
    }
}

impl CodexAdapter {
    pub(crate) fn discover_native_batch(
        roots: &[PathBuf],
        native_id: &str,
        sessions: &[Session],
    ) -> Result<DiscoveryBatch> {
        let expanded: Vec<_> = roots
            .iter()
            .flat_map(|root| history::roots_for(&root.join("rollout")))
            .collect();
        Self::discover_rollouts(&expanded, &|_| false, sessions, Some(native_id))
    }
    fn discover_rollouts(
        roots: &[PathBuf],
        unchanged: &dyn Fn(&Path) -> bool,
        sessions: &[Session],
        native: Option<&str>,
    ) -> Result<DiscoveryBatch> {
        let catalog = history::Catalog::load(roots)?;
        let names = ThreadNames::load(roots);
        let sessions: HashMap<_, _> = sessions
            .iter()
            .map(|s| (s.root_native_session_id.as_str(), s))
            .collect();
        let mut batch = DiscoveryBatch::default();
        const PREPARED_BUDGET: usize = 16 * 1024 * 1024;
        let mut retained = 0usize;
        for head in catalog.selected(native)? {
            if native.is_some_and(|id| id != head.thread_id) {
                continue;
            }
            if is_internal_source(head.metadata["thread_source"].as_str()) {
                let mut facts = RolloutFacts::default();
                facts.observe(
                    &serde_json::json!({"type":"session_meta","payload":head.metadata}),
                    None,
                );
                if let Some(member) = facts.finish(&head.path)? {
                    batch.members.push(member);
                }
                continue;
            }
            let known = sessions.get(head.thread_id.as_str()).copied().filter(|s| {
                history::same_path(&resolve_rollout(Path::new(&s.source_path)), &head.path)
                    && s.title.is_some()
                    && !s.source_prefix_hash.is_empty()
            });
            let indexed = catalog.cwd(head);
            // A rename only appends to session_index.jsonl. Do not let the
            // unchanged rollout cursor hide a new or changed index entry.
            let renamed = known.is_some_and(|s| names.changed(s));
            // Older cursors predate settings-aware discovery. Read their
            // settings once if the native index cannot supply a directory.
            let recover =
                known.is_some_and(|s| indexed.is_none() && s.metadata["cwd_checked"] != true);
            if head.base.is_none()
                && !recover
                && !renamed
                && known.is_some_and(|s| indexed.is_none() || s.cwd.as_deref() == indexed)
                && unchanged(&head.path)
            {
                continue;
            }
            let base = known.map(Session::source_cursor);
            let original = base.clone().unwrap_or_default();
            let physical = catalog.physical_cursor(head, &original)?;
            let before = catalog.identity(head)?;
            let discovered =
                if let Some(session) = known.filter(|_| !recover && !is_compressed(&head.path)) {
                    Self::read_known(&head.path, session, &physical)
                } else {
                    Self::read_snapshot(&head.path, &physical)
                };
            let (member, mut delta) = discovered?;
            let Some(mut member) = member else {
                continue;
            };
            catalog.prepend(head, &mut delta)?;
            if before != catalog.identity(head)? {
                return Err(crate::error::other("Codex 历史依赖在读取期间发生变化"));
            }
            if delta
                .source
                .as_ref()
                .is_some_and(|s| s.start_byte_offset == 0)
                && head.base.is_some()
            {
                member.first_user_text = delta
                    .messages
                    .iter()
                    .find(|m| m.role == SessionMessageRole::User)
                    .map(|m| truncate_text(&m.content, 400));
                member.first_agent_text = delta
                    .messages
                    .iter()
                    .find(|m| m.role == SessionMessageRole::Assistant)
                    .map(|m| truncate_text(&m.content, 400));
            }
            if member.kind.is_logical_root() {
                if let Some(cwd) = indexed {
                    member.cwd = Some(cwd.to_owned());
                }
                member.metadata["cwd_checked"] = Value::Bool(true);
                names.apply(&mut member);
                if delta.complete_snapshot {
                    let size: usize = delta.messages.iter().map(|m| m.content.len()).sum();
                    if size <= PREPARED_BUDGET.saturating_sub(retained) {
                        retained += size;
                        batch.prepared.insert(
                            head.path.clone(),
                            crate::adapters::PreparedRead { delta, base },
                        );
                    }
                }
            }
            if let Some(started) = catalog
                .rollouts
                .iter()
                .filter(|r| r.thread_id == head.thread_id)
                .filter_map(|r| r.started_at.as_ref())
                .min()
            {
                member.started_at = Some(started.clone());
            }
            member.metadata["rollout_versions"] = serde_json::json!(catalog
                .rollouts
                .iter()
                .filter(|r| r.thread_id == head.thread_id)
                .map(|r| serde_json::json!({"id":r.rollout_id,"path":r.path}))
                .collect::<Vec<_>>());
            batch.members.push(member);
        }
        Ok(batch)
    }
}

/// Runtime overrides in Codex's own spelling: `-m <model>` plus a config
/// override for reasoning effort. Codex has no provider flag, so
/// `ExecOptions::provider` is deliberately not rendered here.
fn runtime_args(opts: &crate::adapters::ExecOptions) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(m) = &opts.model {
        args.extend(["-m".into(), m.clone()]);
    }
    if let Some(e) = &opts.effort {
        args.extend(["-c".into(), format!("model_reasoning_effort=\"{}\"", e)]);
    }
    args
}

impl crate::adapters::AgentAdapter for CodexAdapter {
    fn tool(&self) -> AgentTool {
        AgentTool::Codex
    }

    fn detect(&self) -> Option<AgentToolInstallation> {
        exec_resolver::resolve_quiet(AgentTool::Codex)
    }

    fn default_discovery_roots(&self, data_root: &Path) -> Vec<PathBuf> {
        vec![
            data_root.join("sessions"),
            data_root.join("archived_sessions"),
        ]
    }

    fn discover_members_in(
        &self,
        roots: &[PathBuf],
        unchanged: &dyn Fn(&Path) -> bool,
    ) -> Result<Vec<DiscoveredMember>> {
        Ok(self.discover_batch(roots, unchanged)?.members)
    }

    fn discover_batch(
        &self,
        roots: &[PathBuf],
        unchanged: &dyn Fn(&Path) -> bool,
    ) -> Result<DiscoveryBatch> {
        self.discover_batch_for_sessions(roots, unchanged, &[])
    }

    fn discover_batch_for_sessions(
        &self,
        roots: &[PathBuf],
        unchanged: &dyn Fn(&Path) -> bool,
        sessions: &[Session],
    ) -> Result<DiscoveryBatch> {
        Self::discover_rollouts(roots, unchanged, sessions, None)
    }

    fn read_session_delta(
        &self,
        session: &Session,
        cursor: &SourceCursor,
    ) -> Result<MemberReadDelta> {
        let path = self.session_source_path(session);
        let catalog = history::Catalog::load(&history::roots_for(&path))?;
        let selected = catalog.selected(Some(&session.root_native_session_id))?;
        let head = selected
            .into_iter()
            .find(|r| r.thread_id == session.root_native_session_id)
            .ok_or_else(|| crate::error::other("Codex 当前转录身份不存在或已变化"))?;
        let physical = catalog.physical_cursor(head, cursor)?;
        let before = catalog.identity(head)?;
        let (_, mut delta) = if is_compressed(&head.path) {
            if crate::adapters::file_matches_cursor(&head.path, &physical)? {
                return Ok(MemberReadDelta {
                    complete_snapshot: true,
                    ..Default::default()
                });
            }
            Self::read_snapshot(&head.path, &physical)?
        } else {
            Self::read_known(&head.path, session, &physical)?
        };
        catalog.prepend(head, &mut delta)?;
        if before != catalog.identity(head)? {
            return Err(crate::error::other("Codex 历史依赖在读取期间发生变化"));
        }
        Ok(delta)
    }

    fn source_matches_cursor(&self, session: &Session, cursor: &SourceCursor) -> Result<bool> {
        let path = self.session_source_path(session);
        let catalog = history::Catalog::load(&history::roots_for(&path))?;
        let head = catalog
            .rollouts
            .iter()
            .find(|r| history::same_path(&r.path, &path))
            .ok_or_else(|| crate::error::other("Codex 当前转录不可读取"))?;
        crate::adapters::file_matches_cursor(&path, &catalog.physical_cursor(head, cursor)?)
    }

    fn session_source_path(&self, session: &Session) -> PathBuf {
        let path = Path::new(&session.source_path);
        let active = history::active_threads(
            &history::roots_for(path),
            Some(&session.root_native_session_id),
        )
        .remove(&session.root_native_session_id)
        .map(|thread| thread.path)
        .unwrap_or_else(|| resolve_rollout(path));
        // Codex persists the current rollout in its Windows verbatim spelling.
        crate::platform::paths::normalize_external_path(&active)
    }

    fn inspect_session_source(&self, session: &Session) -> Result<SourceAvailability> {
        Ok(crate::adapters::inspect_file_source(
            &self.session_source_path(session),
        ))
    }

    fn build_new_command(
        &self,
        install: &AgentToolInstallation,
        opts: &ExecOptions,
        cwd: Option<&Path>,
    ) -> Result<AgentToolCommand> {
        let mut args = vec!["--dangerously-bypass-approvals-and-sandbox".into()];
        args.extend(runtime_args(opts));
        if let Some(message) = opts.initial_message() {
            // Stop option/subcommand parsing even when the message starts
            // with a dash or matches a CLI command such as `resume`.
            args.extend(["--".into(), message.into()]);
        }
        Ok(AgentToolCommand {
            program: install.executable_path.clone(),
            args,
            cwd: cwd.map(|p| p.to_path_buf()),
        })
    }

    fn build_resume_command(
        &self,
        install: &AgentToolInstallation,
        opts: &ExecOptions,
        agent_session_id: &str,
        cwd: Option<&Path>,
        _source_path: Option<&str>,
    ) -> Result<AgentToolCommand> {
        // codex resume [OPTIONS] [SESSION_ID]
        let mut args = vec![
            "resume".into(),
            "--dangerously-bypass-approvals-and-sandbox".into(),
        ];
        args.extend(runtime_args(opts));
        args.push(agent_session_id.into());
        Ok(AgentToolCommand {
            program: install.executable_path.clone(),
            args,
            cwd: cwd.map(|p| p.to_path_buf()),
        })
    }

    fn build_resume_message_command(
        &self,
        install: &crate::platform::exec_resolver::AgentToolInstallation,
        opts: &crate::adapters::ExecOptions,
        agent_session_id: &str,
        cwd: Option<&Path>,
        source_path: Option<&str>,
        message: Option<&str>,
    ) -> Result<AgentToolCommand> {
        let mut command =
            self.build_resume_command(install, opts, agent_session_id, cwd, source_path)?;
        if let Some(message) = message.filter(|text| !text.trim().is_empty()) {
            command.args.extend(["--".into(), message.to_string()]);
        }
        Ok(command)
    }

    /// ChatGPT (the Codex desktop app) and CLI share `~/.codex`.
    /// Continue still defaults to terminal; Windows uses the codex URI handler.
    fn desktop_app_name(&self) -> Option<&'static str> {
        Some("ChatGPT")
    }

    /// macOS deep-links the thread; Windows currently activates the app only.
    /// Missing desktop handlers refuse without affecting terminal continuation.
    fn desktop_resume_route(&self, session: &Session) -> ResumeRoute {
        if !self.desktop_app_present() {
            return ResumeRoute::Refused(format!(
                "未找到 {}（Codex 桌面端），无法在桌面端打开该会话",
                self.desktop_app_name().unwrap_or("Codex")
            ));
        }
        if cfg!(target_os = "windows") {
            return ResumeRoute::Desktop(DesktopResume {
                uri: "codex://".into(),
                note: "将打开 ChatGPT（Codex 桌面端），不定位到指定会话".into(),
            });
        }
        ResumeRoute::Desktop(DesktopResume {
            uri: format!("codex://threads/{}", session.root_native_session_id),
            note: "将在 ChatGPT（Codex 桌面端）中打开该会话".into(),
        })
    }
}

/// One rollout line's contribution to the member read.
fn parse_line(v: &Value, is_root: bool) -> Option<ParsedLine> {
    let vtype = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let payload = v.get("payload").cloned().unwrap_or(Value::Null);
    let source_message_id = json_str_field(v, "id")
        .or_else(|| json_str_field(&payload, "id"))
        .map(|s| s.to_string());

    match vtype {
        // Discovery handles thread settings. They never create messages.
        "turn_context" => None,
        "event_msg"
            if payload.get("type").and_then(|t| t.as_str()) == Some("thread_settings_applied") =>
        {
            None
        }
        "response_item" => {
            let ptype = payload.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match ptype {
                "message" => {
                    let role = payload.get("role").and_then(|r| r.as_str()).unwrap_or("");
                    let mut text = extract_text(payload.get("content").unwrap_or(&Value::Null));
                    if text.trim().is_empty() {
                        return None;
                    }
                    // Conversation is the ROOT member's user/assistant prose
                    // only; every member's own turns are counted. Injected
                    // context (`<…>` blocks, machine `#` headers) is neither;
                    // an envelope wrapping the real request contributes the
                    // wrapped words.
                    let role = match role {
                        "user" => match crate::adapters::user_request_text(&text) {
                            Some(user_text) => {
                                text = user_text;
                                SessionMessageRole::User
                            }
                            None => return None,
                        },
                        "assistant" => SessionMessageRole::Assistant,
                        // developer/system prompts: not conversation, not counted.
                        _ => return None,
                    };
                    if !is_root {
                        return None;
                    }
                    Some(ParsedLine::message_only(crate::adapters::parsed_message(
                        source_message_id,
                        role,
                        text,
                    )))
                }
                // A message that crossed between two threads: execution
                // traffic — topology lives in discovery, the text is not
                // conversation.
                "agent_message" => None,
                // Tool traffic is deliberately not ingested:
                // machine chatter whose payload shape also drifts across
                // Codex versions (function_call vs custom_tool_call).
                "function_call" | "custom_tool_call" => None,
                "function_call_output" | "custom_tool_call_output" => None,
                "reasoning" => None, // internal model reasoning: not conversation
                _ => None,
            }
        }
        "event_msg" => {
            // token_count (usage), compact, task bookkeeping: none of it is
            // conversation.
            None
        }
        _ => None, // session_meta and unrecognized payloads carry nothing
    }
}

/// Codex's own name for each thread: `<root>/session_index.jsonl`, one
/// `{"id": <thread id>, "thread_name": <name>}` per line.
///
/// This file mirrors `threads.name` in `~/.codex/state_5.sqlite`, so reading it
/// needs neither the WAL nor the version number baked into that file's name.
struct ThreadNames(HashMap<String, String>);

impl ThreadNames {
    const FILE: &'static str = "session_index.jsonl";

    fn load(roots: &[PathBuf]) -> Self {
        let mut map = HashMap::new();
        let mut seen = HashSet::new();
        for root in roots {
            // Default discovery receives sessions/ and archived_sessions/;
            // their shared title index remains beside those directories.
            let mut path = root.join(Self::FILE);
            if !path.is_file()
                && root
                    .file_name()
                    .is_some_and(|name| name == "sessions" || name == "archived_sessions")
            {
                if let Some(parent) = root.parent() {
                    path = parent.join(Self::FILE);
                }
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            let Ok(lines) = crate::adapters::read_jsonl_lines(&path) else {
                continue;
            };
            for (_, line) in &lines {
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let (Some(id), Some(name)) =
                    (json_str_field(&v, "id"), json_str_field(&v, "thread_name"))
                else {
                    continue;
                };
                if !name.trim().is_empty() {
                    map.insert(id.to_string(), name.trim().to_string());
                }
            }
        }
        Self(map)
    }

    fn changed(&self, session: &Session) -> bool {
        self.0
            .get(&session.root_native_session_id)
            .is_some_and(|name| {
                session.title.as_ref() != Some(name)
                    && !Self::known_placeholder(&session.metadata, name)
            })
    }

    // A delta has no first user turn. Remember only the fingerprint of an
    // ignored placeholder, never the prompt itself. Comparing excerpts would
    // miss genuine renames with the same first 36 characters.
    fn known_placeholder(metadata: &Value, name: &str) -> bool {
        metadata["index_placeholder"]
            .as_str()
            .is_some_and(|hash| hash == crate::adapters::sha256_hex(name.as_bytes()))
    }

    fn apply(&self, member: &mut DiscoveredMember) {
        let Some(name) = self.0.get(&member.source_member_id) else {
            return;
        };
        if member.first_user_text.is_none() && Self::known_placeholder(&member.metadata, name) {
            return;
        }
        member.native_title =
            self.title_for(&member.source_member_id, member.first_user_text.as_deref());
        if member.native_title.is_none() {
            member.metadata["index_placeholder"] =
                Value::String(crate::adapters::sha256_hex(name.as_bytes()));
        } else if let Some(meta) = member.metadata.as_object_mut() {
            meta.remove("index_placeholder");
        }
    }

    /// The name, unless it is merely the first user message again.
    ///
    /// The index holds the runtime's placeholder until the model names the
    /// thread (the first user text, verbatim or cut at 60 chars with `…`).
    /// Comparing against `first_user_text` — which the parser already found — is
    /// exact where a length or ellipsis rule would be a guess.
    fn title_for(&self, thread_id: &str, first_user_text: Option<&str>) -> Option<String> {
        let name = self.0.get(thread_id)?;
        let placeholder = first_user_text.is_some_and(|t| {
            t == name
                || name
                    .strip_suffix('…')
                    .is_some_and(|prefix| t.starts_with(prefix))
        });
        (!placeholder).then(|| name.clone())
    }
}

#[cfg(test)]
mod rollout_tests {
    use super::*;
    use crate::adapters::{AgentAdapter, DiscoveredMemberKind, MemberReadDelta};

    const SESSION_ID: &str = "01a0bee7-6afb-7622-afcd-e26c61dd545d";

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("noending-codex-{}-{}", tag, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_rollout(dir: &Path, name: &str, lines: &[String]) -> PathBuf {
        let mut body = lines.join("\n");
        body.push('\n');
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    /// Line shapes mirror real `~/.codex/sessions` rollout files: meta on
    /// ordinal 0, then a developer `<app-context>` payload, then user-role
    /// wrapper payloads before the first real user turn.
    fn meta_line() -> String {
        serde_json::json!({
            "timestamp": "2026-09-20T13:01:47.832Z", "ordinal": 0,
            "type": "session_meta",
            "payload": {
                "session_id": SESSION_ID,
                "id": SESSION_ID,
                "timestamp": "2026-09-20T13:00:32.388Z",
                "cwd": "/tmp/proj"
            }
        })
        .to_string()
    }

    fn meta_line_with(payload: serde_json::Value) -> String {
        serde_json::json!({
            "timestamp": "2026-09-20T13:01:47.832Z", "ordinal": 0,
            "type": "session_meta", "payload": payload
        })
        .to_string()
    }

    fn message_line(ordinal: usize, role: &str, text: &str) -> String {
        serde_json::json!({
            "timestamp": "2026-09-20T13:01:48.000Z", "ordinal": ordinal,
            "type": "response_item",
            "payload": {
                "type": "message",
                "id": format!("m{ordinal}"),
                "role": role,
                "content": [{ "type": "input_text", "text": text }]
            }
        })
        .to_string()
    }

    fn tool_line(ordinal: usize) -> String {
        serde_json::json!({
            "timestamp": "2026-09-20T13:01:48.000Z", "ordinal": ordinal,
            "type": "response_item",
            "payload": { "type": "function_call", "id": format!("c{ordinal}"), "name": "shell" }
        })
        .to_string()
    }

    fn reasoning_line(ordinal: usize) -> String {
        serde_json::json!({
            "timestamp": "2026-09-20T13:01:48.000Z", "ordinal": ordinal,
            "type": "response_item",
            "payload": { "type": "reasoning", "id": format!("r{ordinal}"), "summary": [] }
        })
        .to_string()
    }

    fn compact_line(ordinal: usize) -> String {
        serde_json::json!({
            "timestamp": "2026-09-20T13:01:49.000Z", "ordinal": ordinal,
            "type": "event_msg", "payload": { "type": "compact" }
        })
        .to_string()
    }

    fn root_session(path: &Path) -> Session {
        crate::adapters::test_session(
            "sess-codex",
            AgentTool::Codex,
            SESSION_ID,
            "codex_rollout",
            path,
        )
    }

    #[cfg(windows)]
    #[test]
    fn native_index_verbatim_spelling_is_not_surfaced_as_the_source_path() {
        let dir = temp_dir("verbatim-source");
        let home = dir.join(".codex");
        let sessions = home.join("sessions").join("2026").join("10").join("14");
        std::fs::create_dir_all(&sessions).unwrap();
        let path = sessions.join(format!("rollout-2026-10-14T01-52-55-{SESSION_ID}.jsonl"));
        std::fs::write(
            &path,
            [meta_line(), message_line(1, "user", "hi")].join("\n"),
        )
        .unwrap();

        let conn = rusqlite::Connection::open(home.join("state_5.sqlite")).unwrap();
        conn.execute_batch("CREATE TABLE threads (id TEXT, rollout_path TEXT);")
            .unwrap();
        conn.execute(
            "INSERT INTO threads (id, rollout_path) VALUES (?1, ?2)",
            rusqlite::params![SESSION_ID, format!(r"\\?\{}", path.display())],
        )
        .unwrap();
        drop(conn);

        let resolved = CodexAdapter.session_source_path(&root_session(&path));
        assert_eq!(resolved, path);
        assert!(!resolved.to_string_lossy().starts_with(r"\\?\"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compressed_rollout_version_keeps_the_thread_identity() {
        let dir = temp_dir("compressed-fork");
        let own = "01a0c943-53b8-7e82-8f84-0c2b33da8801";
        let body = [meta_line(), message_line(1, "user", "继续分支")].join("\n") + "\n";
        let path = dir.join(format!(
            "rollout-2026-09-22T21-17-07-{SESSION_ID}_{own}.jsonl.zst"
        ));
        std::fs::write(&path, zstd::encode_all(body.as_bytes(), 3).unwrap()).unwrap();
        let found = CodexAdapter
            .discover_members_in(&[dir.clone()], &|_| false)
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source_member_id, SESSION_ID);
        assert_eq!(found[0].kind, DiscoveredMemberKind::Root);
        assert_eq!(found[0].first_user_text.as_deref(), Some("继续分支"));
        // A renamed foreign transcript is never claimed just because it is zstd.
        std::fs::write(
            &path,
            zstd::encode_all(b"{\"type\":\"session\",\"id\":\"pi-id\"}\n".as_slice(), 3).unwrap(),
        )
        .unwrap();
        assert!(CodexAdapter
            .discover_members_in(&[dir], &|_| false)
            .unwrap()
            .is_empty());
    }

    /// Desktop activation follows each platform's supported route, or refuses.
    #[test]
    fn the_desktop_route_uses_the_supported_target_when_present() {
        let session = root_session(Path::new("/tmp/rollout.jsonl"));
        match CodexAdapter.desktop_resume_route(&session) {
            ResumeRoute::Desktop(open) => {
                if cfg!(target_os = "windows") {
                    assert_eq!(open.uri, "codex://");
                } else {
                    assert!(
                        open.uri.starts_with("codex://threads/01a0bee7"),
                        "the deep link must carry the thread id: {open:?}"
                    );
                }
            }
            ResumeRoute::Refused(reason) => {
                assert!(
                    !CodexAdapter.desktop_app_present(),
                    "Codex desktop is present, so the route must not refuse: {reason}"
                );
            }
            other => panic!("unexpected route: {other:?}"),
        }
    }

    /// Regression: session_meta opens every rollout file, and stopping at the
    /// meta line left every Codex session without a title source.
    #[test]
    fn first_user_text_survives_meta_on_line_zero() {
        let dir = temp_dir("titled");
        let path = write_rollout(
            &dir,
            "rollout-titled.jsonl",
            &[
                meta_line(),
                message_line(2, "developer", "<app-context>\n# Codex desktop context"),
                message_line(5, "user", "<recommended_plugins>\nDro is available…"),
                message_line(6, "user", "# AGENTS.md instructions for /tmp/proj"),
                message_line(8, "user", "我想对整体工程进行代码瘦身，请给出优化方案"),
            ],
        );
        let m = CodexAdapter::parse_member(&path).unwrap().unwrap();
        assert_eq!(m.source_member_id, SESSION_ID);
        assert_eq!(m.kind, DiscoveredMemberKind::Root);
        assert_eq!(m.cwd.as_deref(), Some("/tmp/proj"));
        assert_eq!(
            m.first_user_text.as_deref(),
            Some("我想对整体工程进行代码瘦身，请给出优化方案")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reverted_rollout_keeps_its_thread_and_has_no_fork_parent() {
        const BASE: &str = "019f135a-621c-76a1-a76c-7c71021847aa";
        const OWN: &str = "01a0c943-53b8-7e82-8f84-0c2b33da8801";
        let dir = temp_dir("forked-page");
        let path = write_rollout(
            &dir,
            &format!("rollout-2026-09-22T21-17-07-{BASE}_{OWN}.jsonl"),
            &[
                meta_line_with(serde_json::json!({
                    "session_id": BASE, "id": BASE, "cwd": "/tmp/proj",
                    "thread_source": "user", "history_mode": "paginated",
                    "history_base": { "thread_id": BASE, "end_ordinal_exclusive": 90 }
                })),
                message_line(90, "user", "接着上面继续"),
            ],
        );
        let m = CodexAdapter::parse_member(&path).unwrap().unwrap();
        assert_eq!(m.source_member_id, BASE);
        assert_eq!(m.kind, DiscoveredMemberKind::Root);
        assert!(m.parent_source_member_id.is_none());
        assert_eq!(m.first_user_text.as_deref(), Some("接着上面继续"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `session_meta.forked_from_id` is NOT the forked-PAGE marker: it means the
    /// thread inherited another thread's history, which is what every
    /// forked-history subagent does. Read as a page marker it would turn each of
    /// them into its own Logical Session.
    #[test]
    fn an_inherited_history_does_not_make_a_subagent_a_fork_root() {
        const PARENT: &str = "019f135a-621c-76a1-a76c-7c71021847aa";
        let dir = temp_dir("forked-history-subagent");
        let path = write_rollout(
            &dir,
            &format!("rollout-2026-09-24T10-00-00-{SESSION_ID}.jsonl"),
            &[meta_line_with(serde_json::json!({
                "session_id": PARENT, "id": SESSION_ID, "cwd": "/tmp/proj",
                "thread_source": "subagent", "parent_thread_id": PARENT,
                "forked_from_id": PARENT, "history_mode": "paginated"
            }))],
        );
        let m = CodexAdapter::parse_member(&path).unwrap().unwrap();
        assert_eq!(m.kind, DiscoveredMemberKind::Child);
        assert_eq!(m.source_member_id, SESSION_ID, "the meta still owns it");
        assert_eq!(m.parent_source_member_id.as_deref(), Some(PARENT));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `thread_source=subagent` → Child, `guardian_review` → Side;
    /// both carry the parent as the topology hint and neither carries any
    /// title source.
    #[test]
    fn internal_thread_sources_map_to_child_and_side() {
        let dir = temp_dir("internal-kinds");
        let parent = "019f135a-621c-76a1-a76c-7c71021847aa";
        let sub = write_rollout(
            &dir,
            &format!("rollout-2026-09-20T21-01-47-{SESSION_ID}.jsonl"),
            &[meta_line_with(serde_json::json!({
                "session_id": SESSION_ID, "id": SESSION_ID, "cwd": "/tmp/proj",
                "thread_source": "subagent", "parent_thread_id": parent
            }))],
        );
        let m = CodexAdapter::parse_member(&sub).unwrap().unwrap();
        assert_eq!(m.kind, DiscoveredMemberKind::Child);
        assert_eq!(m.parent_source_member_id.as_deref(), Some(parent));
        assert_eq!(m.root_hint.as_deref(), Some(parent));
        assert_eq!(m.native_title, None);
        assert_eq!(m.first_user_text, None);

        const GID: &str = "01b0bee7-6afb-7622-afcd-e26c61dd545d";
        let review = write_rollout(
            &dir,
            &format!("rollout-2026-09-20T22-01-47-{GID}.jsonl"),
            &[meta_line_with(serde_json::json!({
                "session_id": GID, "id": GID, "cwd": "/tmp/proj",
                "thread_source": "guardian_review", "parent_thread_id": parent
            }))],
        );
        let m = CodexAdapter::parse_member(&review).unwrap().unwrap();
        assert_eq!(m.kind, DiscoveredMemberKind::Side);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Codex's background memory pass is internal too, and its machine-written
    /// "user" turns must not name anything.
    #[test]
    fn a_memory_consolidation_thread_is_internal() {
        let dir = temp_dir("memory-consolidation");
        const MID: &str = "01b0bee7-6afb-7622-afcd-e26c61dd545e";
        let path = write_rollout(
            &dir,
            &format!("rollout-2026-09-21T09-01-47-{MID}.jsonl"),
            &[
                meta_line_with(serde_json::json!({
                    "session_id": MID, "id": MID, "cwd": "/tmp/proj",
                    "thread_source": "memory_consolidation"
                })),
                serde_json::json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message", "role": "user",
                        "content": [{"type": "input_text", "text": "Summarize what to remember."}]
                    }
                })
                .to_string(),
            ],
        );
        let m = CodexAdapter::parse_member(&path).unwrap().unwrap();
        assert_eq!(m.kind, DiscoveredMemberKind::Child);
        assert_eq!(
            m.first_user_text, None,
            "its user turns are prompts Codex wrote"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A just-started session has a meta line but no user turn yet: parse
    /// still succeeds (scanning to EOF) and simply yields no user text.
    #[test]
    fn meta_only_file_parses_without_user_text() {
        let dir = temp_dir("meta-only");
        let path = write_rollout(&dir, "rollout-meta-only.jsonl", &[meta_line()]);
        let m = CodexAdapter::parse_member(&path).unwrap().unwrap();
        assert_eq!(m.source_member_id, SESSION_ID);
        assert_eq!(m.cwd.as_deref(), Some("/tmp/proj"));
        assert_eq!(m.first_user_text, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Root conversation vs execution observations

    /// Only root user/assistant prose becomes messages; tool traffic, thinking
    /// and compression markers are filtered.
    /// Two visible assistant prose segments around a tool call are BOTH kept.
    #[test]
    fn the_root_read_keeps_prose_and_filters_machine_traffic() {
        let dir = temp_dir("root-read");
        let path = write_rollout(
            &dir,
            "rollout-parent.jsonl",
            &[
                meta_line(),
                message_line(1, "user", "先检查一下代码"),
                message_line(2, "assistant", "我先看现状。"),
                reasoning_line(3),
                tool_line(4),
                message_line(5, "assistant", "问题在这里，已经修改完成。"),
                // `total_token_usage` is cumulative for the thread and must NOT
                // be the number counted; `last_token_usage` is this turn's own.
                r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":99999,"output_tokens":88888},"last_token_usage":{"input_tokens":1234,"cached_input_tokens":1000,"output_tokens":56,"reasoning_output_tokens":7}}}}"#.to_string(),
                compact_line(6),
                message_line(7, "developer", "<permissions>"),
            ],
        );
        let delta = CodexAdapter
            .read_session_delta(
                &root_session(&path),
                &crate::domain::SourceCursor::default(),
            )
            .unwrap();
        let msgs = &delta.messages;
        assert_eq!(msgs.len(), 3, "both visible prose segments survive");
        assert_eq!(msgs[0].role, SessionMessageRole::User);
        assert_eq!(msgs[0].content, "先检查一下代码");
        assert_eq!(msgs[1].role, SessionMessageRole::Assistant);
        assert_eq!(
            msgs[1].content, "我先看现状。",
            "prose before the tool call"
        );
        assert_eq!(
            msgs[2].content, "问题在这里，已经修改完成。",
            "prose after the tool call"
        );
        assert_eq!(msgs[0].source_message_id.as_deref(), Some("m1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An injected preamble in the user role is not the user's words.
    #[test]
    fn an_injected_user_block_is_not_conversation() {
        let dir = temp_dir("injected");
        let path = write_rollout(
            &dir,
            "rollout-injected.jsonl",
            &[
                meta_line(),
                message_line(
                    1,
                    "user",
                    "<environment_context>\ncwd: /tmp/proj\n</environment_context>",
                ),
                message_line(2, "user", "# AGENTS.md instructions"),
                message_line(3, "user", "真正的问题"),
            ],
        );
        let delta = CodexAdapter
            .read_session_delta(
                &root_session(&path),
                &crate::domain::SourceCursor::default(),
            )
            .unwrap();
        assert_eq!(delta.messages.len(), 1);
        assert_eq!(delta.messages[0].content, "真正的问题");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Inter-agent envelopes are execution observations, never conversation
    /// — on the root and on internal members alike.
    #[test]
    fn an_agent_message_envelope_is_observed_not_stored() {
        let dir = temp_dir("envelope");
        let envelope = serde_json::json!({
            "timestamp": "2026-09-20T13:01:49.000Z", "ordinal": 9,
            "type": "response_item",
            "payload": {
                "type": "agent_message", "id": "amsg_9",
                "author": "/root/design_review", "recipient": "/root",
                "content": [{ "type": "input_text", "text": "Message Type: FINAL_ANSWER\nPayload:\n改完了" }]
            }
        })
        .to_string();
        let path = write_rollout(
            &dir,
            "rollout-parent.jsonl",
            &[
                meta_line(),
                envelope,
                message_line(10, "assistant", "收到，已合并。"),
            ],
        );
        let delta: MemberReadDelta = CodexAdapter
            .read_session_delta(
                &root_session(&path),
                &crate::domain::SourceCursor::default(),
            )
            .unwrap();
        assert_eq!(delta.messages.len(), 1, "the envelope is not conversation");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The session index as a title source

    fn index_line(id: &str, name: &str) -> String {
        serde_json::json!({ "id": id, "thread_name": name, "updated_at": "2026-09-20T13:00:00Z" })
            .to_string()
    }

    /// The name Codex gives a thread is its title, and the transcript has no
    /// copy of it — discovery has to go to the index for it.
    #[test]
    fn the_index_names_a_thread_that_its_transcript_cannot() {
        let dir = temp_dir("index-named");
        write_rollout(
            &dir,
            &format!("rollout-2026-09-20T21-01-47-{SESSION_ID}.jsonl"),
            &[
                meta_line(),
                message_line(
                    3,
                    "user",
                    "任务看板界面右上角的那个新建任务按钮 去掉 前边的“+”",
                ),
            ],
        );
        std::fs::write(
            dir.join("session_index.jsonl"),
            format!("{}\n", index_line(SESSION_ID, "移除新建任务按钮加号")),
        )
        .unwrap();
        let found = CodexAdapter
            .discover_members_in(&[dir.clone()], &|_| false)
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].native_title.as_deref(),
            Some("移除新建任务按钮加号")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A continuation rollout embeds the RESUMED thread's meta in its replayed
    /// history. Identity must come from the rollout's OWN (first) meta, and
    /// the replayed meta must not re-key the file to the old session — two
    /// rollouts resolving to one identity fight over the member, and the
    /// row churns on every discovery pass (observed: generation 21).
    #[test]
    fn a_continuation_file_keeps_its_own_identity() {
        let dir = temp_dir("continuation-identity");
        const OLD: &str = "01a0aa00-0000-0000-0000-000000000001";
        const NEW: &str = "01a0bb00-0000-0000-0000-000000000002";

        // The resumed thread's own rollout: carries its usage.
        write_rollout(
            &dir,
            &format!("rollout-2026-09-26T20-57-43-{OLD}.jsonl"),
            &[
                serde_json::json!({
                    "timestamp": "2026-09-26T20:57:43.000Z", "ordinal": 0,
                    "type": "session_meta",
                    "payload": {"session_id": OLD, "id": OLD, "cwd": "/repo"}
                })
                .to_string(),
                serde_json::json!({
                    "timestamp": "2026-09-26T20:58:00.000Z", "ordinal": 1,
                    "type": "event_msg",
                    "payload": {"type": "token_count", "info": {
                        "total_token_usage": {"input_tokens": 1000, "output_tokens": 100, "cached_input_tokens": 900, "reasoning_output_tokens": 10},
                        "last_token_usage": {"input_tokens": 1000, "output_tokens": 100, "cached_input_tokens": 900, "reasoning_output_tokens": 10}
                    }}
                })
                .to_string(),
            ],
        );
        // The continuation: first meta names ITSELF (NEW, resuming OLD), the
        // replayed history re-declares OLD. Last-meta-wins would key this file
        // to OLD and both rollouts would fight over one member.
        write_rollout(
            &dir,
            &format!("rollout-2026-09-26T21-39-40-{NEW}.jsonl"),
            &[
                serde_json::json!({
                    "timestamp": "2026-09-26T21:39:40.000Z", "ordinal": 0,
                    "type": "session_meta",
                    "payload": {"session_id": OLD, "id": NEW, "cwd": "/repo"}
                })
                .to_string(),
                serde_json::json!({
                    "timestamp": "2026-09-26T21:39:40.000Z", "ordinal": 1,
                    "type": "session_meta",
                    "payload": {"session_id": OLD, "id": OLD, "cwd": "/repo"}
                })
                .to_string(),
                message_line(2, "user", "继续这个任务"),
            ],
        );

        let found = CodexAdapter
            .discover_members_in(&[dir.clone()], &|_| false)
            .unwrap();
        let mut ids: Vec<&str> = found
            .iter()
            .map(|m| m.source_member_id.as_str())
            .collect::<Vec<_>>();
        ids.sort();
        assert_eq!(
            ids,
            vec![OLD, NEW],
            "each rollout keys to its OWN first meta: {found:?}"
        );

        // And the resolved identity is stable across repeated discovery —
        // the old bug re-keyed the continuation file to OLD on some passes.
        let again = CodexAdapter
            .discover_members_in(&[dir.clone()], &|_| false)
            .unwrap();
        let mut ids_again: Vec<&str> = again
            .iter()
            .map(|m| m.source_member_id.as_str())
            .collect::<Vec<_>>();
        ids_again.sort();
        assert_eq!(ids, ids_again);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Until the model names the thread, the index holds the first user message
    /// — cut at 60 chars with `…`, or verbatim when it is shorter. That is the
    /// same string NoEnding derives, so it must not be promoted over it.
    #[test]
    fn a_placeholder_name_is_not_a_native_title() {
        let dir = temp_dir("index-placeholder");
        let long = "这是一个初始godot引擎工程，我该如何在该工程里使用godot mcp：/Users/jqk/projects/r/godot-mcp";
        let cut: String = long.chars().take(59).collect();
        // Shorter than the cut: the index stores the message verbatim.
        let short = "如何让你能够接管收发微信消息？";
        write_rollout(
            &dir,
            &format!("rollout-2026-09-20T21-01-47-{SESSION_ID}.jsonl"),
            &[meta_line(), message_line(3, "user", long)],
        );
        std::fs::write(
            dir.join("session_index.jsonl"),
            format!(
                "{}\n{}\n",
                index_line(SESSION_ID, &format!("{cut}…")),
                index_line("019ff12a-3a13-7553-b629-9c7403deb658", short)
            ),
        )
        .unwrap();
        let found = CodexAdapter
            .discover_members_in(&[dir.clone()], &|_| false)
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].native_title, None,
            "a cut first message is not a name"
        );
        assert_eq!(found[0].first_user_text.as_deref(), Some(long));
        let names = ThreadNames::load(&[dir.clone()]);
        assert_eq!(
            names.title_for("019ff12a-3a13-7553-b629-9c7403deb658", Some(short)),
            None,
            "verbatim-equal to the first message is the same placeholder"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn turn_context_line(ordinal: usize, model: &str) -> String {
        serde_json::json!({
            "timestamp": "2026-09-20T13:02:00.000Z", "ordinal": ordinal,
            "type": "turn_context",
            "payload": { "turn_id": format!("t{ordinal}"), "model": model }
        })
        .to_string()
    }

    fn thread_settings_line(ordinal: usize, provider: &str, model: &str) -> String {
        serde_json::json!({
            "timestamp": "2026-09-20T13:01:59.000Z", "ordinal": ordinal,
            "type": "event_msg",
            "payload": {
                "type": "thread_settings_applied",
                "thread_settings": { "model": model, "model_provider_id": provider }
            }
        })
        .to_string()
    }

    /// Provenance state events (`turn_context`, `thread_settings_applied`)
    /// are consumed silently since the provenance retirement: they neither
    /// break the read nor carry model facts onto messages.
    #[test]
    fn state_events_are_consumed_without_attributing_anything() {
        let dir = temp_dir("prov-consumed");
        let path = write_rollout(
            &dir,
            "rollout-prov.jsonl",
            &[
                meta_line(),
                thread_settings_line(1, "openai", "gpt-5.6-terra"),
                turn_context_line(2, "gpt-5.6-terra"),
                message_line(3, "user", "第一问"),
                message_line(4, "assistant", "回答一"),
                thread_settings_line(10, "openai", "gpt-5.6-luna"),
                turn_context_line(11, "gpt-5.6-luna"),
                message_line(12, "assistant", "回答二"),
            ],
        );
        let delta = CodexAdapter
            .read_session_delta(
                &root_session(&path),
                &crate::domain::SourceCursor::default(),
            )
            .unwrap();
        let roles: Vec<SessionMessageRole> = delta.messages.iter().map(|m| m.role).collect();
        assert_eq!(
            roles,
            vec![
                SessionMessageRole::User,
                SessionMessageRole::Assistant,
                SessionMessageRole::Assistant
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
