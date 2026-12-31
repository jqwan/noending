//! Embedded terminal backend — one real PTY per embedded session.
//!
//! The four TUI agents (codex / claude / pi / agy) expect a terminal, not
//! pipes: raw mode, alternate screen, `isatty`, window-size ioctls. This
//! module owns that terminal for as long as the app runs. The frontend
//! terminal view is an attach/detach client — the scrollback ring buffer
//! here is the source of truth, so switching session subpages (a React
//! remount) never touches the running agent tool.
//!
//! Closing a WebView detaches output. Full service shutdown ends embedded agents.

pub(crate) mod activity;
mod chat;
pub(crate) mod chat_queue;
#[cfg(any(windows, test))]
mod codex_startup;
mod selection;
#[cfg(windows)]
mod windows_launch;
#[cfg(windows)]
pub use windows_launch::TerminalHarness;
#[cfg(any(windows, test))]
mod flow;
pub mod images;
#[cfg(any(windows, all(target_os = "macos", test)))]
mod windows_native;
pub use activity::TerminalActivity;
#[cfg(any(target_os = "macos", windows))]
pub(crate) mod directory_confirmation;
pub mod identity;
mod initial_binding;
#[cfg(any(target_os = "macos", windows))]
mod launch;
#[cfg(all(target_os = "macos", test))]
pub(crate) use launch::macos::TranscriptAdmission;
#[cfg(target_os = "macos")]
pub(crate) use launch::{
    clean_stale_credentials, isolated_transcript, native_source_is_physical,
    native_sqlite_is_physical,
};
pub mod messaging;
#[cfg(target_os = "macos")]
pub(crate) mod native_history;
pub mod notifications;
pub mod spawn;
#[cfg(any(target_os = "macos", windows))]
mod transcript;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use transcript::rename_idle_transcript;

/// Codex can expand its own compressed head when resuming a thread.
/// Only a prefilter: the platform must still pin and validate the chosen file.
pub(crate) fn codex_work_source(path: &std::path::Path, id: &str) -> bool {
    #[cfg(any(target_os = "macos", windows))]
    {
        if !path.is_absolute()
            || !uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
        {
            return false;
        }
        // sessions/YYYY/MM/DD/file or archived_sessions/file. The native
        // store can also be inside an older isolated terminal directory.
        [2, 5].into_iter().any(|depth| {
            path.ancestors()
                .nth(depth)
                .and_then(|root| path.strip_prefix(root).ok())
                .is_some_and(|relative| transcript::is_layout(relative, AgentTool::Codex, id))
        }) && path.is_file()
            && (!transcript::compressed_head(path)
                || transcript::CodexArchive::check_candidate(path, id).is_ok())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (path, id);
        false
    }
}

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Read;
use std::sync::Mutex;

use base64::Engine;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::adapters::AgentToolCommand;
use crate::domain::AgentTool;
use crate::error::{other, Result};
use crate::storage::{new_id, now};

/// Scrollback kept per terminal. Bounded by design — an agent redrawing a
/// fullscreen TUI can emit megabytes per minute, and the buffer exists so a
/// subpage switch can repaint, not to archive the whole conversation (the
/// ingested Session is the archive).
const SCROLLBACK_CAP: usize = 256 * 1024;

/// Initial PTY size. The frontend resizes on attach as soon as it knows the
/// real cell geometry; TUIs handle the early SIGWINCH fine.
const INITIAL_COLS: u16 = 80;
const INITIAL_ROWS: u16 = 24;

pub const EVENT_OUTPUT_PREFIX: &str = "terminal-output://";
pub const EVENT_EXIT_PREFIX: &str = "terminal-exit://";
/// List-level fact: terminal records or their state changed (spawn / exit / bind / close).
/// Sidebar and any terminal-list consumer refetch once per event — no polling.
pub const EVENT_CHANGED: &str = "terminals-changed";
/// Lightweight state refresh; does not invalidate session/project discovery.
pub const EVENT_ACTIVITY: &str = "terminal-activity";
/// Identity fact: a terminal acquired, changed or cleared its Session binding.
/// The revision orders events against attach snapshots and delayed DB reads.
pub const EVENT_BOUND: &str = "terminal-bound";

/// The payload of `terminal-bound`.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalBound {
    pub terminal_id: String,
    pub session_id: Option<String>,
    pub identity_revision: u64,
    pub cwd: Option<String>,
}

/// The facts a terminal subpage needs to decide what it is looking at.
/// `session_id` is None for a NEW-session terminal: the agent tool has been
/// launched but its identity is unknown or its source has not been ingested.
/// Only a prespecified or agent tool-reported native ID establishes identity.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalSummary {
    pub terminal_id: String,
    pub session_id: Option<String>,
    pub identity_revision: u64,
    pub activity: TerminalActivity,
    pub agent: AgentTool,
    pub cwd: Option<String>,
    pub created_at: String,
    pub live: bool,
    pub exit_code: Option<i32>,
    /// The bound Session's display title; list and attach refresh it from DB.
    /// None for unbound terminals.
    #[serde(default)]
    pub session_title: Option<String>,
}

/// Attach snapshot and its output byte boundary. Events subscribed before
/// attach may overlap this snapshot; the boundary lets clients replay once.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalSnapshot {
    #[serde(flatten)]
    pub summary: TerminalSummary,
    /// base64 of the buffered raw PTY bytes.
    pub scrollback: String,
    /// Total PTY bytes observed, including bytes evicted from scrollback.
    pub output_offset: u64,
    pub cols: u16,
    pub rows: u16,
}

/// The output payload of `terminal-output://{id}`.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalOutput {
    /// Offset of the first byte in `data` in this terminal's output stream.
    pub offset: u64,
    /// Base64-encoded raw PTY bytes.
    pub data: String,
}

/// The exit payload of `terminal-exit://{id}`.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalExit {
    pub exit_code: Option<i32>,
}

/// Bounded raw-byte scrollback. A struct of its own so the eviction rule is
/// unit-testable without a real PTY on every platform.
#[derive(Default)]
struct Scrollback {
    data: VecDeque<u8>,
    output_offset: u64,
}

impl Scrollback {
    fn push(&mut self, bytes: &[u8]) {
        self.output_offset += bytes.len() as u64;
        if bytes.len() >= SCROLLBACK_CAP {
            self.data.clear();
            let keep = &bytes[bytes.len() - SCROLLBACK_CAP..];
            self.data.extend(keep.iter().copied());
            return;
        }
        self.data.extend(bytes.iter().copied());
        if self.data.len() > SCROLLBACK_CAP {
            let excess = self.data.len() - SCROLLBACK_CAP;
            self.data.drain(..excess);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.data.len()
    }

    fn bytes(&self) -> Vec<u8> {
        self.data.iter().copied().collect()
    }
}

// Only an initial New binding consumes this reservation. A resume never
// receives one and native identity switches invalidate it.
struct PendingSession {
    id: String,
    random_title: bool,
}

/// One embedded terminal. Fields are behind one per-record mutex because the
/// reader thread (PTY output), the wait thread (exit), and the frontend
/// commands (input / resize / attach) all touch it — each holds the lock only
/// across its own field update, never across a Db call and never across an
/// emit, so contention is bounded to microseconds.
struct TerminalRecord {
    // Launch intent, never inferred from screen text or later settings.
    launch_runtime: Option<String>,
    // Private until both the native source and first input are verified.
    pending_session: Option<PendingSession>,
    child_pid: Option<u32>,
    summary: TerminalSummary,
    session_access: String,
    launch_agent_id: Option<uuid::Uuid>,
    /// Current native root identity, supplied by the launch or an agent tool event.
    /// It also retains a switched-to identity while its source is not ingested.
    root_native_session_id: Option<String>,
    identity_bridge: Option<std::sync::Arc<identity::IdentityBridge>>,
    #[cfg(target_os = "macos")]
    launch_identity: Option<launch::macos::LaunchIdentity>,
    #[cfg(windows)]
    windows_binding: Option<std::sync::Weak<windows_launch::Binding>>,
    scrollback: Scrollback,
    cols: u16,
    rows: u16,
    writer: Option<std::sync::Arc<Mutex<Box<dyn std::io::Write + Send>>>>,
    notification: notifications::NotificationState,
    observed_inputs: HashSet<String>,
    runtime_files: Vec<crate::platform::runtime_file::RuntimeFile>,
    started_turns: u64,
    master: Box<dyn portable_pty::MasterPty + Send>,
    killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
}

pub struct VerifiedTerminalAccess {
    pub(crate) tool: AgentTool,
    pub(crate) pi_native_id: Option<String>,
    pub session_id: Option<String>,
    pub identity_revision: u64,
    pub launch_agent_id: Option<uuid::Uuid>,
}

/// The backend's set of embedded terminals, keyed by `terminal_id`.
/// Managed app state; `app` is `Some` in production (events flow to the
/// webview) and `None` in tests (emits are skipped, everything else runs).
pub struct TerminalRegistry {
    records: Mutex<HashMap<String, std::sync::Arc<Mutex<TerminalRecord>>>>,
    #[cfg(windows)]
    output_flows: Mutex<HashMap<String, std::sync::Arc<flow::OutputFlow>>>,
    /// Serialize identity changes with terminal close and switch.
    /// Database work happens without holding a terminal record or PTY lock.
    identity_mutations: Mutex<()>,
    /// Serializes Session startup and excludes conflicting native bindings.
    /// Always acquired before `records`; never held across a process spawn.
    resume_reservations: Mutex<HashSet<String>>,
    delivery: Mutex<notifications::Delivery>,
    mailbox_pass: Mutex<()>,
    waking_sessions: Mutex<HashSet<String>>,
    notification_actions: Mutex<()>,
    notification_worker: std::sync::atomic::AtomicBool,
    notification_dirty: std::sync::atomic::AtomicBool,
    notification_retry: std::sync::atomic::AtomicBool,
    app: Option<AppHandle>,
}
/// A pending Resume claim. Every return path, including a failed spawn,
/// releases it; a successful spawn has registered its live record by then.
pub struct ResumeReservation<'a> {
    registry: &'a TerminalRegistry,
    session_id: String,
    stopped_terminals: Vec<String>,
}

impl ResumeReservation<'_> {
    pub(crate) fn finish_reconnect(&self) {
        for id in &self.stopped_terminals {
            self.registry.close(id);
        }
    }
}

impl Drop for ResumeReservation<'_> {
    fn drop(&mut self) {
        if let Ok(mut reservations) = self.registry.resume_reservations.lock() {
            reservations.remove(&self.session_id);
        }
    }
}

impl Drop for TerminalRegistry {
    fn drop(&mut self) {
        self.kill_all();
    }
}

/// Chat model changes never inherit the terminal page's force-restart
/// semantics. Check the user's idle snapshot under the lock used for stopping.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdleReconnect {
    identity_revision: u64,
    activity_revision: u64,
    input_revision: u64,
}

impl IdleReconnect {
    fn matches(self, record: &TerminalRecord) -> bool {
        let summary = &record.summary;
        let input = &record.notification;
        summary.live
            && summary.identity_revision == self.identity_revision
            && summary.activity.revision == self.activity_revision
            && matches!(
                summary.activity.state,
                activity::ActivityState::Idle | activity::ActivityState::Completed
            )
            && input.input_revision == self.input_revision
            && !input.pending_handoff()
            && input.managed
            && !input.manual_input
    }
}

impl TerminalRegistry {
    pub(crate) fn remember_runtime(
        &self,
        db: &crate::storage::Db,
        id: &str,
        options: &crate::agent_runtime::AgentRuntimeOverrides,
    ) {
        let Some(record) = self.records.lock().unwrap().get(id).cloned() else {
            return;
        };
        let mut r = record.lock().unwrap();
        let tool = r.summary.agent;
        let key = crate::workspace::dispatch::automatic::models::key(tool, options);
        r.launch_runtime = Some(key.clone());
        let binding = r
            .summary
            .session_id
            .clone()
            .zip(r.root_native_session_id.clone());
        drop(r);
        if let Some((session, native)) = binding {
            crate::agent_runtime::store::remember_launch(db, &session, &native, tool, &key);
        }
    }

    pub(crate) fn launch_runtime(&self, id: &str) -> Option<String> {
        let record = self.records.lock().ok()?.get(id)?.clone();
        let r = record.lock().ok()?;
        r.launch_runtime.clone()
    }
    pub fn retain_runtime_file(
        &self,
        id: &str,
        file: crate::platform::runtime_file::RuntimeFile,
    ) -> Result<()> {
        let records = self.records.lock().unwrap();
        let mut r = records
            .get(id)
            .ok_or_else(|| other("终端不存在"))?
            .lock()
            .unwrap();
        r.runtime_files.push(file);
        Ok(())
    }
    pub fn new(app: Option<AppHandle>) -> Self {
        Self {
            records: Mutex::new(HashMap::new()),
            #[cfg(windows)]
            output_flows: Mutex::new(HashMap::new()),
            identity_mutations: Mutex::new(()),
            resume_reservations: Mutex::new(HashSet::new()),
            delivery: Default::default(),
            mailbox_pass: Mutex::new(()),
            waking_sessions: Default::default(),
            notification_actions: Mutex::new(()),
            notification_worker: std::sync::atomic::AtomicBool::new(false),
            notification_dirty: std::sync::atomic::AtomicBool::new(false),
            notification_retry: std::sync::atomic::AtomicBool::new(false),
            app,
        }
    }

    /// A Session's Continue entry only reuses live terminals. Exited terminals
    /// remain attachable by id for scrollback and explicit reconnection.
    pub fn for_session(&self, session_id: &str) -> Option<TerminalSummary> {
        let records = self.records.lock().ok()?;
        records
            .values()
            .filter_map(|record| {
                let record = record.lock().ok()?;
                (record.summary.live && record.summary.session_id.as_deref() == Some(session_id))
                    .then(|| record.summary.clone())
            })
            .max_by(|a, b| a.created_at.cmp(&b.created_at))
    }

    /// Whether `session_id` has a terminal whose agent tool is still running.
    /// NoEnding's Resume entry can reuse it; an agent tool's internal Resume may
    /// independently associate another terminal with the same Session.
    pub fn has_live(&self, session_id: &str) -> bool {
        self.records
            .lock()
            .map(|records| {
                records.values().any(|record| {
                    let Ok(record) = record.lock() else {
                        return false;
                    };
                    record.summary.session_id.as_deref() == Some(session_id) && record.summary.live
                })
            })
            .unwrap_or(false)
    }

    /// Lifecycle operations must fail closed if the live set cannot be read.
    pub(crate) fn terminal_snapshot(&self) -> Result<(BTreeSet<String>, usize)> {
        let unavailable = || other("无法确认内嵌终端状态，已保留当前后台。");
        let records = self.records.lock().map_err(|_| unavailable())?;
        let mut live = BTreeSet::new();
        let mut busy = 0;
        for (id, record) in records.iter() {
            let terminal = record.lock().map_err(|_| unavailable())?;
            if terminal.summary.live {
                live.insert(id.clone());
                // Active turns are captured for recovery. Only a PTY write
                // in progress needs to finish before the snapshot.
                if terminal.notification.writing {
                    busy += 1;
                }
            }
        }
        Ok((live, busy))
    }

    /// Every retained terminal, newest first. Exited terminals stay visible
    /// until the user removes or reconnects them.
    pub fn list(&self) -> Vec<TerminalSummary> {
        self.summaries(false)
    }

    pub(crate) fn desktop_list(&self) -> Vec<TerminalSummary> {
        self.summaries(true)
    }

    fn summaries(&self, desktop: bool) -> Vec<TerminalSummary> {
        let Ok(records) = self.records.lock() else {
            return Vec::new();
        };
        let mut summaries: Vec<TerminalSummary> = records
            .values()
            .filter_map(|record| {
                let record = record.lock().ok()?;
                Some(if desktop {
                    record.chat_summary()
                } else {
                    record.summary.clone()
                })
            })
            .collect();
        summaries.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        summaries
    }

    // A recognized embedded writer is excluded from the external check only
    // while it remains bound to another session. Startup is still ambiguous.
    pub(crate) fn bound_children(&self) -> Vec<(u32, AgentTool, String)> {
        self.records
            .lock()
            .unwrap()
            .values()
            .filter_map(|record| {
                let r = record.lock().ok()?;
                if !r.summary.live || r.summary.session_id.is_none() {
                    return None;
                }
                Some((
                    r.child_pid?,
                    r.summary.agent,
                    r.root_native_session_id.clone()?,
                ))
            })
            .collect()
    }

    /// Atomically reject both a live Resume and another pending spawn.
    pub fn reserve_resume(&self, session_id: &str) -> Result<ResumeReservation<'_>> {
        let mut reservations = self
            .resume_reservations
            .lock()
            .map_err(|_| other("terminal reservation lock poisoned"))?;
        let records = self
            .records
            .lock()
            .map_err(|_| other("terminal registry lock poisoned"))?;
        let mut live = false;
        for record in records.values() {
            let record = record
                .lock()
                .map_err(|_| other("terminal record lock poisoned"))?;
            live |= record.summary.live && record.summary.session_id.as_deref() == Some(session_id);
        }
        if reservations.contains(session_id) || live {
            return Err(crate::error::AppError::SessionOccupied(
                "该会话已有运行中或正在启动的内嵌终端；等它退出后可以再次启动",
            ));
        }
        reservations.insert(session_id.to_string());
        Ok(ResumeReservation {
            registry: self,
            session_id: session_id.to_string(),
            stopped_terminals: Vec::new(),
        })
    }

    /// Stop all terminals of the verified Session before starting its replacement.
    /// Keep stopped records on failure for inspection and retry.
    pub fn reserve_reconnect(
        &self,
        expected: &TerminalSummary,
        session_id: &str,
        idle: Option<IdleReconnect>,
    ) -> Result<ResumeReservation<'_>> {
        let _identity = self
            .identity_mutations
            .lock()
            .map_err(|_| other("终端状态不可用"))?;
        let mut reservations = self
            .resume_reservations
            .lock()
            .map_err(|_| other("terminal reservation lock poisoned"))?;
        if reservations.contains(session_id) {
            return Err(other("该会话正在连接，请稍后重试"));
        }
        let records = self
            .records
            .lock()
            .map_err(|_| other("terminal registry lock poisoned"))?;
        {
            let record = records
                .get(&expected.terminal_id)
                .ok_or_else(|| other("终端已关闭，无法重新连接"))?;
            let record = record
                .lock()
                .map_err(|_| other("terminal record lock poisoned"))?;
            if record.summary.session_id.as_deref() != Some(session_id)
                || record.summary.identity_revision != expected.identity_revision
            {
                return Err(other("终端会话已切换，请重试重新连接"));
            }
        }
        if idle.is_some() {
            for (id, record) in records.iter() {
                if id == &expected.terminal_id {
                    continue;
                }
                let r = record.lock().map_err(|_| other("终端状态不可用"))?;
                if r.summary.live && r.summary.session_id.as_deref() == Some(session_id) {
                    return Err(other("另一个终端也在使用此会话，请先核对"));
                }
            }
        }
        let mut stopped_terminals = Vec::new();
        for record in records.values() {
            let mut record = record
                .lock()
                .map_err(|_| other("terminal record lock poisoned"))?;
            if record.summary.session_id.as_deref() != Some(session_id) {
                continue;
            }
            if let Some(snapshot) = idle {
                if record.summary.terminal_id != expected.terminal_id {
                    continue;
                }
                let queue = self
                    .app
                    .as_ref()
                    .and_then(|app| app.try_state::<chat_queue::ChatQueue>());
                if !snapshot.matches(&record) || queue.is_some_and(|q| q.has_pending(session_id)) {
                    return Err(other("终端已有新活动或待发消息，请在空闲时重新选择模型"));
                }
            }
            if record.summary.live {
                record
                    .killer
                    .kill()
                    .map_err(|e| other(format!("无法停止旧终端：{e}")))?;
            }
            record.pending_session = None;
            record.summary.live = false;
            record.writer = None;
            record.notification.reset();
            record.identity_bridge.take();
            stopped_terminals.push(record.summary.terminal_id.clone());
            if let Some(app) = &self.app {
                let _ = app.emit(
                    &format!("{EVENT_EXIT_PREFIX}{}", record.summary.terminal_id),
                    TerminalExit {
                        exit_code: record.summary.exit_code,
                    },
                );
            }
        }
        reservations.insert(session_id.to_owned());
        if let Some(app) = &self.app {
            let _ = app.emit(EVENT_CHANGED, ());
        }
        Ok(ResumeReservation {
            registry: self,
            session_id: session_id.to_owned(),
            stopped_terminals,
        })
    }

    fn emit_activity(&self) {
        if let Some(app) = &self.app {
            let _ = app.emit(EVENT_ACTIVITY, ());
        }
    }

    /// A read receipt only clears the exact state rendered by the caller.
    pub fn mark_activity_seen(&self, terminal_id: &str, revision: u64) {
        let changed = self
            .records
            .lock()
            .ok()
            .and_then(|records| {
                let mut record = records.get(terminal_id)?.lock().ok()?;
                Some(record.summary.activity.mark_seen(revision))
            })
            .unwrap_or(false);
        if changed {
            self.emit_activity();
            self.kick_notifications(terminal_id);
        }
    }

    pub(crate) fn update_session_title(&self, id: &str, name: &str) {
        if let Ok(records) = self.records.lock() {
            for slot in records.values() {
                if let Ok(mut record) = slot.lock() {
                    if record.summary.session_id.as_deref() == Some(id) {
                        record.summary.session_title = Some(name.to_owned());
                    }
                }
            }
        }
        if let Some(app) = &self.app {
            let _ = app.emit(EVENT_CHANGED, ());
        }
    }

    fn emit_identity(&self, summary: &TerminalSummary) {
        self.kick_notifications(&summary.terminal_id);
        if let Some(app) = &self.app {
            let _ = app.emit(
                EVENT_BOUND,
                TerminalBound {
                    terminal_id: summary.terminal_id.clone(),
                    session_id: summary.session_id.clone(),
                    identity_revision: summary.identity_revision,
                    cwd: summary.cwd.clone(),
                },
            );
            let _ = app.emit(EVENT_CHANGED, ());
        }
    }

    fn stop_conflicting_terminal(&self, record: &mut TerminalRecord, owner: &str) {
        if record.summary.live {
            let _ = record.killer.kill();
        }
        record.pending_session = None;
        record.summary.live = false;
        record.writer = None;
        record.notification.reset();
        let text = format!("\r\n[NoEnding] 目标会话已在终端 {owner} 中运行，已停止当前终端。\r\n");
        let offset = record.scrollback.output_offset;
        record.scrollback.push(text.as_bytes());
        if let Some(app) = &self.app {
            let _ = app.emit(
                &format!("{EVENT_OUTPUT_PREFIX}{}", record.summary.terminal_id),
                TerminalOutput {
                    offset,
                    data: base64::engine::general_purpose::STANDARD.encode(text),
                },
            );
            let _ = app.emit(
                &format!("{EVENT_EXIT_PREFIX}{}", record.summary.terminal_id),
                TerminalExit {
                    exit_code: record.summary.exit_code,
                },
            );
            let _ = app.emit(EVENT_CHANGED, ());
        }
    }

    /// A native fact may rebind a terminal only if its target is unoccupied.
    /// Clear the old Session immediately; resolving the new ID is a separate,
    /// version-checked step so slow ingestion cannot resurrect an old identity.
    pub fn report_native_identity(
        &self,
        db: &crate::storage::Db,
        terminal_id: &str,
        event: &identity::NativeIdentityEvent,
    ) -> Option<TerminalSummary> {
        self.apply_native_identity(db, terminal_id, event)
            .map(|(summary, _, _)| summary)
    }

    /// Hooks can bind the verified identity. Only ingestion imports message history.
    #[cfg(test)]
    fn native_ingest_request(
        &self,
        db: &crate::storage::Db,
        terminal_id: &str,
        event: &identity::NativeIdentityEvent,
    ) -> Option<crate::commands::ingestion::IngestScope> {
        self.native_hook(db, terminal_id, event, &mut false)
    }

    fn native_hook(
        &self,
        db: &crate::storage::Db,
        terminal_id: &str,
        event: &identity::NativeIdentityEvent,
        hint: &mut bool,
    ) -> Option<crate::commands::ingestion::IngestScope> {
        let (current, new_input, needs_initial_scan) =
            self.apply_native_identity(db, terminal_id, event)?;
        *hint = self.hook_mail_hint(db, &current, event);
        // Initial binding has no member/cursor yet. Always reconcile the native
        // source on that hook, even if the ID is already usable by MCP.
        let has_history = current.session_id.is_some() && !needs_initial_scan;
        // Pi can publish its first user message after message_start. Its
        // first context callback is then our first chance to ingest the
        // transcript and bind the terminal before it invokes a tool.
        if matches!(
            event.source.as_deref(),
            Some("mailbox_context" | "mailbox_context_continue")
        ) && has_history
        {
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            let records = self.records.lock().ok()?;
            let record = records.get(terminal_id)?.lock().ok()?;
            if let Some(restricted) = &record.launch_identity {
                // Never let the generic fallback search the desktop's global stores
                // for an ID supplied by an isolated process.
                let path = restricted.source()?;
                if has_history
                    && !new_input
                    && event
                        .activity
                        .as_ref()
                        .is_some_and(|activity| activity.starts_turn)
                {
                    return None;
                }
                return Some(crate::commands::ingestion::IngestScope::ReconcileNative {
                    agent: current.agent,
                    native_id: event.native_id.clone(),
                    source_path: Some(path.to_str()?.to_string()),
                });
            }
        }
        if let Some(session) = current
            .session_id
            .as_ref()
            .filter(|_| new_input && has_history)
        {
            // Reuse the cursor-based member refresh. Claude/Pi must not discover
            // every neighboring transcript whenever a new input starts.
            return Some(crate::commands::ingestion::IngestScope::RefreshSession(
                session.clone(),
            ));
        }
        // A user input can start while the agent tool is already Working. Conversely,
        // a new model invocation alone is not a new input (notably Antigravity).
        if has_history
            && !new_input
            && (event.input.is_some()
                || event.activity.as_ref().is_some_and(|signal| {
                    matches!(
                        signal.state,
                        activity::ActivityState::Working | activity::ActivityState::Waiting
                    )
                }))
        {
            return None;
        }
        Some(crate::commands::ingestion::IngestScope::ReconcileNative {
            agent: current.agent,
            native_id: event.native_id.clone(),
            source_path: event.source_path.clone(),
        })
    }

    fn apply_native_identity(
        &self,
        db: &crate::storage::Db,
        terminal_id: &str,
        event: &identity::NativeIdentityEvent,
    ) -> Option<(TerminalSummary, bool, bool)> {
        if event.native_id.trim().is_empty() {
            return None;
        }
        let (summary, changed, new_input, observation) = {
            let _identity = self.identity_mutations.lock().ok()?;
            let records = self.records.lock().ok()?;
            let mut record = records.get(terminal_id)?.lock().ok()?;
            // Turn completion only refreshes the current conversation. It
            // must not restore an old identity after a lifecycle switch.
            if !record.summary.live {
                return None;
            }
            #[cfg(target_os = "macos")]
            {
                let agent = record.summary.agent;
                let expected = record.root_native_session_id.clone();
                // Each isolated Pi terminal owns one transcript and one mailbox
                // credential. A native /new, /fork or /resume ends that grant.
                if agent == AgentTool::Pi
                    && record.launch_identity.is_some()
                    && matches!(event.source.as_deref(), Some("new" | "fork" | "resume"))
                    && expected.as_deref().is_some_and(|id| id != event.native_id)
                {
                    drop(record);
                    drop(records);
                    self.close_locked(terminal_id);
                    return None;
                }
                if record.launch_identity.as_mut().is_some_and(|restricted| {
                    !restricted
                        .admit(db, agent, expected.as_deref(), event)
                        .unwrap_or(false)
                }) {
                    return None;
                }
            }
            if (matches!(
                event.source.as_deref(),
                Some(
                    "Stop"
                        | "agent_end"
                        | "agent_settled"
                        | "message_start"
                        | "user_message"
                        | "mailbox_context"
                        | "mailbox_context_continue"
                )
            ) || event
                .activity
                .as_ref()
                .is_some_and(|signal| !signal.starts_turn))
                && record
                    .root_native_session_id
                    .as_deref()
                    .is_some_and(|id| id != event.native_id)
            {
                return None;
            }
            let conflict = records
                .iter()
                .filter(|(id, _)| id.as_str() != terminal_id)
                .find_map(|(id, peer)| {
                    let peer = peer.lock().ok()?;
                    (peer.summary.live
                        && peer.summary.agent == record.summary.agent
                        && peer.root_native_session_id.as_deref() == Some(&event.native_id))
                    .then(|| id.clone())
                });
            if let Some(owner) = conflict {
                self.stop_conflicting_terminal(&mut record, &owner);
                return None;
            }
            let identity_changed =
                record.root_native_session_id.as_deref() != Some(event.native_id.as_str());
            let cwd_changed = event.cwd.as_ref().is_some_and(|cwd| {
                if let Some(previous) = record.summary.cwd.as_deref() {
                    if previous == cwd {
                        return false;
                    }
                }
                true
            });
            if record.launch_agent_id.is_some()
                && (identity_changed && record.root_native_session_id.is_some()
                    || cwd_changed
                        && event
                            .cwd
                            .as_deref()
                            .and_then(crate::workspace::path_identity_of)
                            != record
                                .summary
                                .cwd
                                .as_deref()
                                .and_then(crate::workspace::path_identity_of))
            {
                record.launch_agent_id = None;
            }
            // The first native ID completes startup. Preserve the initial
            // owner (including a takeover during login) across that binding.
            let first_binding =
                record.root_native_session_id.is_none() && record.summary.session_id.is_none();
            if identity_changed {
                record.summary.activity.reset();
                record.root_native_session_id = Some(event.native_id.clone());
                record.summary.session_id = None;
                record.summary.session_title = None;
            }
            if cwd_changed {
                record.summary.cwd.clone_from(&event.cwd);
            }
            if identity_changed || cwd_changed {
                record.summary.identity_revision += 1;
            }
            if identity_changed {
                record.observed_inputs.clear();
                if !first_binding {
                    record.launch_runtime = None;
                    record.pending_session = None;
                    record.notification.reset();
                }
                record.started_turns = 0;
            }
            if event
                .activity
                .as_ref()
                .is_some_and(|signal| signal.starts_turn)
            {
                record.started_turns += 1;
            }
            // Completion can change availability only for a turn already
            // observed on this binding. apply() also rejects stale turn IDs.
            let running = !identity_changed
                && !cwd_changed
                && record.started_turns > 0
                && matches!(
                    record.summary.activity.state,
                    activity::ActivityState::Working | activity::ActivityState::Waiting
                );
            // A delayed Pi startup callback must not overwrite a live turn,
            // a prompt, or a later session binding.
            let activity_changed = event.activity.as_ref().is_some_and(|signal| {
                if record.summary.agent == AgentTool::Pi
                    && signal.state == activity::ActivityState::Idle
                    && (event.source.as_deref() != Some("startup")
                        || record.started_turns != 0
                        || record.summary.activity.state != activity::ActivityState::Unknown
                        || !record.observed_inputs.is_empty())
                {
                    return false;
                }
                record.summary.activity.apply(signal)
            });
            if activity_changed
                && event
                    .activity
                    .as_ref()
                    .is_some_and(|signal| signal.starts_turn)
            {
                record.notification.turn_started();
            }
            let new_input = event.input.as_ref().is_some_and(|input| {
                let key = input
                    .id
                    .clone()
                    .unwrap_or_else(|| record.summary.activity.revision.to_string());
                if record.observed_inputs.len() >= 256 {
                    record.observed_inputs.clear();
                }
                record.observed_inputs.insert(key)
            });
            if new_input
                && !identity_changed
                && record.notification.awaiting_input_hook == Some(record.summary.identity_revision)
                && event
                    .activity
                    .as_ref()
                    .is_none_or(|s| record.summary.activity.matches_turn(s))
            {
                record.notification.manual_input = false;
                record.notification.awaiting_input_hook = None;
            }
            record.observe_input_ownership();
            (
                record.summary.clone(),
                (identity_changed || cwd_changed, activity_changed),
                new_input,
                event
                    .observation(record.summary.agent)
                    .filter(|_| running && activity_changed)
                    .map(|signal| (signal, record.launch_runtime.clone(), record.observed_key())),
            )
        };
        // No registry/record lock is held across database work.
        if let (Some(session), Some((signal, launch, observed))) =
            (summary.session_id.as_deref(), observation)
        {
            match crate::workspace::dispatch::automatic::observe_runtime(
                db,
                session,
                terminal_id,
                signal
                    .with_launch(Some(&event.native_id), launch.as_deref())
                    .for_turn(observed.as_deref()),
            ) {
                Ok(Some(agent)) => {
                    if let Some(app) = &self.app {
                        crate::workspace::dispatch::automatic::models::notify(app, agent);
                    }
                }
                Ok(None) => {}
                Err(err) => eprintln!("[dispatch] runtime observation: {err}"),
            }
        }
        if changed.0 {
            self.emit_identity(&summary);
            #[cfg(any(target_os = "macos", windows))]
            self.watch_codex_selection(&summary);
        } else if changed.1 {
            self.emit_activity();
        }
        let needs_initial_scan = summary.session_id.is_none()
            && self.resolve_native_identity(db, &summary, &event.native_id);
        #[cfg(any(target_os = "macos", windows))]
        if changed.1
            && summary.agent == AgentTool::Codex
            && event.source.as_deref() == Some("UserPromptSubmit")
        {
            if let Some(app) = &self.app {
                let record = self.records.lock().ok()?.get(terminal_id)?.clone();
                notifications::watch_prompt(app, &record, event);
            }
        }
        self.kick_notifications(terminal_id);
        self.attach(terminal_id)
            .ok()
            .map(|snapshot| (snapshot.summary, new_input, needs_initial_scan))
    }

    /// Only a reservation promoted here needs an initial scan. Discovery
    /// may already have ingested the session before this hook arrived.
    fn resolve_native_identity(
        &self,
        db: &crate::storage::Db,
        summary: &TerminalSummary,
        native_id: &str,
    ) -> bool {
        let (session, initial) = match db.find_session_by_root_native_id(summary.agent, native_id) {
            Ok(Some(session)) => (session, false),
            Ok(None) => {
                let Some(result) = self.register_first_input(db, summary, native_id) else {
                    return false;
                };
                result
            }
            Err(_) => return false,
        };
        self.finish_native_binding(db, summary, native_id, &session);
        initial
    }

    /// Apply a lookup only to the exact identity version that requested it.
    /// Comparing both version and native ID also protects A -> B -> A switches.
    fn finish_native_binding(
        &self,
        db: &crate::storage::Db,
        expected: &TerminalSummary,
        native_id: &str,
        session: &crate::domain::Session,
    ) {
        let Ok(identity_guard) = self.identity_mutations.lock() else {
            return;
        };
        let Ok(reservations) = self.resume_reservations.lock() else {
            return;
        };
        let Ok(Some(current)) = db.get_session(&session.id) else {
            return;
        };
        if current.is_archived()
            || current.agent != session.agent
            || current.root_native_session_id != native_id
        {
            return;
        }
        #[cfg(windows)]
        {
            // Serialize admission with close and identity changes, but never
            // hold a PTY or records lock across file and database checks.
            let binding = self.records.lock().ok().and_then(|records| {
                let record = records.get(&expected.terminal_id)?.lock().ok()?;
                if !record.summary.live || !record.awaiting_identity(expected, native_id) {
                    return None;
                }
                Some(record.windows_binding.clone())
            });
            match binding {
                Some(Some(weak)) if weak.upgrade().is_none_or(|b| !b.admit(&current)) => return,
                None => return,
                _ => {}
            }
        }
        let (bound, runtime, name_codex) = {
            let Ok(records) = self.records.lock() else {
                return;
            };
            let Some(slot) = records.get(&expected.terminal_id) else {
                return;
            };
            let Ok(mut record) = slot.lock() else {
                return;
            };
            if !record.awaiting_identity(expected, native_id)
                || record.summary.agent != session.agent
                || session.root_native_session_id != native_id
            {
                return;
            }
            #[cfg(target_os = "macos")]
            if record
                .launch_identity
                .as_ref()
                .is_some_and(|restricted| !restricted.permits_binding(&current))
            {
                return;
            }
            let conflict = records
                .iter()
                .filter(|(id, _)| id.as_str() != expected.terminal_id)
                .find_map(|(id, peer)| {
                    let peer = peer.lock().ok()?;
                    (peer.summary.live && peer.summary.session_id.as_deref() == Some(&session.id))
                        .then(|| id.clone())
                });
            if conflict.is_some() || reservations.contains(&session.id) {
                drop(record);
                let mut record = records[&expected.terminal_id].lock().unwrap();
                self.stop_conflicting_terminal(
                    &mut record,
                    conflict.as_deref().unwrap_or("正在启动的新终端"),
                );
                return;
            }
            // Both first-input registration and a scan that won the insert
            // race arrive here, after platform admission and conflict checks.
            let name_codex = record
                .pending_session
                .take()
                .is_some_and(|p| p.random_title);
            if let Some(takeover) = &record.notification.takeover {
                takeover.bind(&session.id);
            }
            record.summary.session_id = Some(session.id.clone());
            record.summary.session_title = current.title;
            record.summary.identity_revision += 1;
            record.observe_input_ownership();
            (
                record.summary.clone(),
                record.launch_runtime.clone(),
                name_codex,
            )
        };
        drop(reservations);
        if let Some(key) = runtime {
            crate::agent_runtime::store::remember_launch(
                db,
                &session.id,
                native_id,
                session.agent,
                &key,
            );
        }
        drop(identity_guard);
        self.emit_identity(&bound);
        #[cfg(any(target_os = "macos", windows))]
        self.watch_codex_selection(&bound);
        // Naming is independent of admission and must not delay a work order.
        if let (true, Some(app)) = (name_codex, self.app.clone()) {
            let id = session.id.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let state = app.state::<crate::commands::AppState>();
                let registry = app.state::<TerminalRegistry>();
                if let Err(e) = crate::agent_runtime::rename::apply(&state.db, &registry, &id, None)
                {
                    eprintln!("[terminal] Codex native name: {e}");
                }
                crate::commands::ingestion::enqueue(
                    &app,
                    crate::commands::ingestion::IngestScope::RefreshSession(id),
                );
            });
        }
    }

    /// Ingestion resolves pending native IDs. There is deliberately no message,
    /// cwd, timestamp or exclusive-occupancy inference here.
    pub fn bind_discovered(&self, db: &crate::storage::Db) {
        self.bind_pending(db, None);
    }

    pub(crate) fn bind_pending(&self, db: &crate::storage::Db, terminal: Option<&str>) {
        let waiting: Vec<_> = {
            let Ok(records) = self.records.lock() else {
                return;
            };
            records
                .iter()
                .filter(|(id, _)| terminal.is_none_or(|target| target == id.as_str()))
                .filter_map(|(_, record)| {
                    let record = record.lock().ok()?;
                    if record.summary.session_id.is_some() {
                        return None;
                    }
                    Some((
                        record.summary.clone(),
                        record.root_native_session_id.clone()?,
                    ))
                })
                .collect()
        };
        for (summary, native_id) in waiting {
            self.resolve_native_identity(db, &summary, &native_id);
        }
    }

    /// Stop the child and remove its terminal record. The wait thread
    /// still reaps the child and publishes the exit events.
    pub fn close(&self, terminal_id: &str) -> Option<TerminalSummary> {
        let _identity = self.identity_mutations.lock().ok()?;
        self.close_locked(terminal_id)
    }

    /// Keep native bindings stable across deletion; only a successful commit
    /// removes its terminals. Other sessions and their processes are untouched.
    pub fn with_session_removal<T>(
        &self,
        session_id: &str,
        remove: impl FnOnce() -> Result<T>,
    ) -> Result<(T, Vec<String>)> {
        let _identity = self
            .identity_mutations
            .lock()
            .map_err(|_| other("终端状态不可用"))?;
        let result = remove()?;
        let ids: Vec<_> = self
            .list()
            .into_iter()
            .filter(|t| t.session_id.as_deref() == Some(session_id))
            .map(|t| t.terminal_id)
            .collect();
        for id in &ids {
            self.close_locked(id);
        }

        if let Some(app) = &self.app {
            if let Some(home) = crate::commands::noending_home(app) {
                let state = app.state::<crate::commands::AppState>();
                images::cleanup(&home, &state.db, session_id, None);
            }
        }
        Ok((result, ids))
    }

    fn close_locked(&self, terminal_id: &str) -> Option<TerminalSummary> {
        let removed = {
            let Ok(mut records) = self.records.lock() else {
                return None;
            };
            records.remove(terminal_id)
        }?;
        #[cfg(windows)]
        if let Some(flow) = self.output_flows.lock().ok()?.remove(terminal_id) {
            flow.close();
        }
        let (summary, bridge) = {
            let Ok(mut record) = removed.lock() else {
                return None;
            };
            if record.summary.live {
                let _ = record.killer.kill();
                record.pending_session = None;
                record.summary.live = false;
            }
            record.notification.reset();
            (record.summary.clone(), record.identity_bridge.take())
        };
        drop(bridge);
        // The retained set shrank (the record is gone outright).
        if let Some(app) = &self.app {
            let _ = app.emit(EVENT_CHANGED, ());
        }
        Some(summary)
    }

    pub fn attach(&self, terminal_id: &str) -> Result<TerminalSnapshot> {
        self.snapshot(terminal_id, None)
    }

    pub(crate) fn verify_session_access(
        &self,
        terminal: &str,
        access: &str,
    ) -> crate::cli::CliResult<VerifiedTerminalAccess> {
        let denied = || crate::cli::CliError::new("session_access_denied", "会话凭证无效或已撤销");
        let _identity = self.identity_mutations.lock().map_err(|_| denied())?;
        let records = self.records.lock().map_err(|_| denied())?;
        let record = records
            .get(terminal)
            .ok_or_else(denied)?
            .lock()
            .map_err(|_| denied())?;
        if !record.summary.live || record.session_access != access {
            return Err(denied());
        }
        let verified = VerifiedTerminalAccess {
            tool: record.summary.agent,
            pi_native_id: if record.summary.agent == AgentTool::Pi {
                record.root_native_session_id.clone()
            } else {
                None
            },
            session_id: record.summary.session_id.clone(),
            identity_revision: record.summary.identity_revision,
            launch_agent_id: record.launch_agent_id,
        };
        #[cfg(windows)]
        if let Some(binding) = &record.windows_binding {
            let binding = binding
                .upgrade()
                .filter(|b| b.matches(&record))
                .ok_or_else(denied)?;
            drop(record);
            drop(records);
            if !binding.authorized() {
                if binding.awaiting_native_binding() {
                    return Err(crate::session_control::sender_unbound());
                }
                return Err(denied());
            }
        }
        Ok(verified)
    }

    fn snapshot(&self, terminal_id: &str, consumer: Option<&str>) -> Result<TerminalSnapshot> {
        let records = self
            .records
            .lock()
            .map_err(|_| other("terminal registry lock poisoned"))?;
        let record = records
            .get(terminal_id)
            .ok_or_else(|| other("终端不存在或已随应用重启失效"))?
            .clone();
        drop(records);
        let record = record
            .lock()
            .map_err(|_| other("terminal record lock poisoned"))?;
        #[cfg(windows)]
        if let Some(consumer) = consumer {
            if let Some(flow) = self.output_flows.lock().unwrap().get(terminal_id) {
                flow.attach(
                    consumer,
                    record.scrollback.output_offset - record.scrollback.data.len() as u64,
                );
            }
        }
        #[cfg(not(windows))]
        let _ = consumer;
        Ok(TerminalSnapshot {
            summary: record.chat_summary(),
            scrollback: base64::engine::general_purpose::STANDARD.encode(record.scrollback.bytes()),
            output_offset: record.scrollback.output_offset,
            cols: record.cols,
            rows: record.rows,
        })
    }

    /// Only a subscribed frontend may acquire output credit. Identity lookups
    /// and other snapshot reads deliberately remain side-effect free.
    pub fn attach_output(&self, terminal_id: &str, consumer: &str) -> Result<TerminalSnapshot> {
        self.snapshot(terminal_id, Some(consumer))
    }

    // WebView destruction need not run React cleanup. Do not leave the PTY
    // waiting for an ACK from a renderer that has gone away.
    #[cfg(windows)]
    pub(crate) fn detach_window(&self) {
        for flow in self.output_flows.lock().unwrap().values() {
            flow.detach_window();
        }
    }

    pub fn release_output(&self, terminal_id: &str, consumer: &str) {
        #[cfg(windows)]
        if let Some(flow) = self.output_flows.lock().unwrap().get(terminal_id) {
            flow.release(consumer);
        }
        #[cfg(not(windows))]
        let _ = (terminal_id, consumer);
    }

    /// Absolute raw-byte position parsed by xterm, not merely received by JS.
    pub fn acknowledge_output(&self, terminal_id: &str, consumer: &str, offset: u64) {
        #[cfg(windows)]
        if let Some(flow) = self.output_flows.lock().unwrap().get(terminal_id) {
            flow.acknowledge(consumer, offset);
        }
        #[cfg(not(windows))]
        let _ = (terminal_id, consumer, offset);
    }

    /// Frontend keystrokes → PTY master. `data` is the xterm-encoded string
    /// (xterm.js owns key encoding); an exited terminal refuses input with a
    /// stated reason instead of dropping bytes silently.
    pub fn write(&self, terminal_id: &str, data: &str) -> Result<()> {
        self.write_bytes(terminal_id, data.as_bytes(), None)
    }

    /// xterm onBinary uses one Unicode codepoint per raw byte, not UTF-8.
    pub fn write_binary(&self, terminal_id: &str, data: &str) -> Result<()> {
        let bytes = data
            .chars()
            .map(|ch| u8::try_from(ch as u32).map_err(|_| other("无效的终端字节输入")))
            .collect::<Result<Vec<_>>>()?;
        self.write_bytes(terminal_id, &bytes, None)
    }

    pub fn write_guarded(
        &self,
        terminal_id: &str,
        data: &str,
        binary: bool,
        revision: u64,
    ) -> Result<()> {
        let bytes = if binary {
            data.chars()
                .map(|ch| u8::try_from(ch as u32).map_err(|_| other("无效的终端字节输入")))
                .collect::<Result<Vec<_>>>()?
        } else {
            data.as_bytes().to_vec()
        };
        self.write_bytes(terminal_id, &bytes, Some(revision))
    }

    fn write_bytes(
        &self,
        terminal_id: &str,
        data: &[u8],
        input_revision: Option<u64>,
    ) -> Result<()> {
        let _permit = crate::background::begin_terminal(self.app.as_ref())?;
        let records = self
            .records
            .lock()
            .map_err(|_| other("terminal registry lock poisoned"))?;
        let record = records
            .get(terminal_id)
            .ok_or_else(|| other("终端不存在"))?
            .clone();
        drop(records);
        let writer = {
            let record = record.lock().map_err(|_| other("终端不可用"))?;
            if !record.summary.live {
                return Err(other("该终端中的 运行工具 已退出"));
            }
            record
                .writer
                .clone()
                .ok_or_else(|| other("终端输入流不可用"))?
        };
        let mut writer = writer.lock().map_err(|_| other("终端输入流不可用"))?;
        let mut record = record
            .lock()
            .map_err(|_| other("terminal record lock poisoned"))?;
        if !record.summary.live {
            return Err(other("该终端中的 运行工具 已退出"));
        }
        let reply = messaging::terminal_reply(data);
        // Scrolling can reach mouse-aware TUIs during management, but still
        // belongs to the current input generation and cannot interrupt a write.
        let wheel = input_revision.is_some() && messaging::terminal_wheel(data);
        if !reply
            && ((record.notification.managed && !wheel)
                || record.notification.writing
                || input_revision.is_some_and(|epoch| epoch != record.notification.input_revision))
        {
            return Err(other("终端处于自动托管或输入状态已变化，请使用信箱"));
        }
        if !reply && !wheel && !data.is_empty() {
            // PTY bytes cannot tell us whether the editor still has a draft.
            // A submit key alone is not evidence: require the subsequent
            // native user-input event, with no intervening manual bytes.
            let awaiting_input_hook =
                matches!(data, b"\r" | b"\n").then_some(record.summary.identity_revision);
            record.notification.mark_manual_input(awaiting_input_hook);
        }
        drop(record);
        // Never hold a record lock across blocking PTY I/O.
        writer
            .write_all(data)
            .and_then(|_| writer.flush())
            .map_err(|e| other(format!("写入终端失败: {e}")))
    }

    pub fn resize(&self, terminal_id: &str, cols: u16, rows: u16) -> Result<()> {
        let records = self
            .records
            .lock()
            .map_err(|_| other("terminal registry lock poisoned"))?;
        let record = records
            .get(terminal_id)
            .ok_or_else(|| other("终端不存在"))?
            .clone();
        drop(records);
        let mut record = record
            .lock()
            .map_err(|_| other("terminal record lock poisoned"))?;
        let cols = cols.clamp(1, i16::MAX as u16);
        let rows = rows.clamp(1, i16::MAX as u16);
        if record.cols == cols && record.rows == rows {
            return Ok(());
        }
        record
            .master
            .resize(portable_pty::PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| other(format!("调整终端尺寸失败: {e}")))?;
        record.cols = cols;
        record.rows = rows;
        Ok(())
    }

    /// Called after draining launches and saving the original activity. Send
    /// one interrupt to working tools only, then give hooks time to flush.
    pub(crate) fn interrupt_before_exit(&self) {
        let Ok(records) = self.records.lock() else {
            return;
        };
        let writers: Vec<_> = records
            .values()
            .filter_map(|record| {
                let r = record.lock().ok()?;
                (r.summary.live
                    && r.summary.activity.state == activity::ActivityState::Working
                    && !r.notification.writing)
                    .then(|| r.writer.clone())
                    .flatten()
            })
            .collect();
        drop(records);
        if writers.is_empty() {
            return;
        }
        for writer in writers {
            if let Ok(mut w) = writer.try_lock() {
                let _ = w.write_all(&[3]).and_then(|_| w.flush());
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }

    /// App exit: end every embedded agent tool. Children die with the PTY master
    /// on Unix anyway; killing explicitly makes it true on ConPTY too.
    pub fn kill_all(&self) {
        #[cfg(windows)]
        for flow in self.output_flows.lock().unwrap().values() {
            flow.close();
        }
        let Ok(records) = self.records.lock() else {
            return;
        };
        for record in records.values() {
            let Ok(mut record) = record.lock() else {
                continue;
            };
            record.notification.reset();
            if record.summary.live {
                let _ = record.killer.kill();
                record.pending_session = None;
                record.summary.live = false;
            }
        }
        drop(records);
    }

    /// Insert a freshly spawned terminal and start its reader/wait threads.
    /// The reader and wait threads get `Arc` clones so the
    /// registry lock is never held across a thread's work.
    fn register(
        &self,
        identity: std::sync::MutexGuard<'_, ()>,
        summary: TerminalSummary,
        pending_session: Option<PendingSession>,
        root_native_session_id: Option<String>,
        identity_bridge: Option<std::sync::Arc<identity::IdentityBridge>>,
        session_access: String,
        launch_agent_id: Option<uuid::Uuid>,
        scrollback: Scrollback,
        master: Box<dyn portable_pty::MasterPty + Send>,
        writer: Box<dyn std::io::Write + Send>,
        killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
        reader: Box<dyn Read + Send>,
        child: Box<dyn portable_pty::Child + Send + Sync>,
        #[cfg(windows)] binding: Option<windows_launch::Binding>,
        #[cfg(target_os = "macos")] group: Option<launch::macos::ProcessGroup>,
        #[cfg(target_os = "macos")] native_state: Option<launch::macos::NativeState>,
        #[cfg(target_os = "macos")] launch_identity: Option<launch::macos::LaunchIdentity>,
    ) -> Result<TerminalSummary> {
        let terminal_id = summary.terminal_id.clone();
        #[cfg(windows)]
        let output_flow = {
            let flow = std::sync::Arc::new(flow::OutputFlow::default());
            self.output_flows
                .lock()
                .unwrap()
                .insert(terminal_id.clone(), flow.clone());
            flow
        };
        // The wake owner handles its initial batch. agy receives the
        // startup message through the same PTY once it accepts paste.
        let mut notification = notifications::NotificationState::default();
        notification.managed = self
            .app
            .as_ref()
            .and_then(|app| {
                crate::background::recovery::managed(app, summary.session_id.as_deref()?)
            })
            .unwrap_or(true);
        if self.app.is_some()
            && summary.agent == AgentTool::Antigravity
            && summary.session_id.is_some()
        {
            notification.agy_paste_prefix = Some(0);
        }
        #[cfg(windows)]
        let binding = binding.map(std::sync::Arc::new);
        let record = std::sync::Arc::new(Mutex::new(TerminalRecord {
            launch_runtime: None,
            pending_session,
            child_pid: child.process_id(),
            summary: summary.clone(),
            session_access,
            launch_agent_id,
            root_native_session_id,
            identity_bridge,
            #[cfg(target_os = "macos")]
            launch_identity,
            #[cfg(windows)]
            windows_binding: binding.as_ref().map(std::sync::Arc::downgrade),
            scrollback,
            cols: INITIAL_COLS,
            rows: INITIAL_ROWS,
            writer: Some(std::sync::Arc::new(Mutex::new(writer))),
            notification,
            observed_inputs: HashSet::new(),
            runtime_files: Vec::new(),
            started_turns: 0,
            master,
            killer,
        }));
        let conflict = {
            let mut records = self.records.lock().unwrap();
            let incoming = record.lock().unwrap();
            let conflict = records.iter().find_map(|(id, peer)| {
                let peer = peer.lock().ok()?;
                (peer.summary.live
                    && (summary.session_id.is_some()
                        && peer.summary.session_id == summary.session_id
                        || incoming.root_native_session_id.is_some()
                            && peer.summary.agent == summary.agent
                            && peer.root_native_session_id == incoming.root_native_session_id))
                    .then(|| id.clone())
            });
            drop(incoming);
            if let Some(owner) = &conflict {
                self.stop_conflicting_terminal(&mut record.lock().unwrap(), owner);
            } else {
                records.insert(terminal_id.clone(), record.clone());
            }
            conflict
        };
        drop(identity);
        #[cfg(windows)]
        if conflict.is_some() {
            if let Some(flow) = self.output_flows.lock().unwrap().remove(&terminal_id) {
                flow.close();
            }
        }
        // The live set grew: sidebar and other list consumers refetch once.
        if let Some(app) = &self.app {
            let _ = app.emit(EVENT_CHANGED, ());
        }

        // Reader: PTY master → scrollback → webview event. The lock is taken
        // per chunk and dropped BEFORE the emit. On Windows parser ACKs bound
        // unread output; a slow WebView2 applies pressure only to its own PTY.
        let reader_record = record.clone();
        let reader_app = self.app.clone();
        let reader_id = terminal_id.clone();
        std::thread::spawn(move || {
            let mut reader = reader;
            let mut chunk = [0u8; 4096];
            #[cfg(windows)]
            let mut startup_query = spawn::StartupQuery::default();
            loop {
                #[cfg(windows)]
                if !output_flow.wait() {
                    break;
                }
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        let data = &chunk[..n];
                        #[cfg(windows)]
                        let data = {
                            let (output, reply) = startup_query.feed(data);
                            if !reply.is_empty() {
                                let writer = reader_record
                                    .lock()
                                    .ok()
                                    .and_then(|record| record.writer.clone());
                                if let Some(writer) = writer {
                                    let Ok(mut writer) = writer.lock() else {
                                        break;
                                    };
                                    use std::io::Write;
                                    if writer
                                        .write_all(&reply)
                                        .and_then(|_| writer.flush())
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                            }
                            output
                        };
                        if data.is_empty() {
                            continue;
                        }
                        let retry_mail;
                        let encoded = {
                            let Ok(mut record) = reader_record.lock() else {
                                break;
                            };
                            let offset = record.scrollback.output_offset;
                            retry_mail = record.notification.startup_releases_mail(&data);
                            record.scrollback.push(&data);
                            #[cfg(windows)]
                            output_flow.produced(record.scrollback.output_offset);
                            TerminalOutput {
                                offset,
                                data: base64::engine::general_purpose::STANDARD.encode(&data),
                            }
                        };
                        if let Some(app) = &reader_app {
                            if retry_mail {
                                app.state::<TerminalRegistry>()
                                    .kick_notifications(&reader_id);
                            }
                            let _ = app.emit(&format!("{EVENT_OUTPUT_PREFIX}{reader_id}"), encoded);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });

        // Wait: reap the child so it never lingers as a zombie, then publish
        // the exit as a fact.
        let wait_record = record;
        let wait_app = self.app.clone();
        let wait_id = terminal_id;
        #[cfg(windows)]
        let watch = binding.map(|binding| {
            if conflict.is_none() {
                binding.activate();
            }
            // Revoke the entire job even when no RPC is in flight.
            let mut killer = wait_record.lock().unwrap().killer.clone_killer();
            let (done, stopped) = std::sync::mpsc::channel::<()>();
            let startup_id = wait_id.clone();
            let thread = std::thread::spawn(move || {
                let mut report = codex_startup::Report::default();
                loop {
                    let status = stopped.recv_timeout(std::time::Duration::from_millis(500));
                    // Also drain on exit: a failed service can exit before our first tick.
                    binding.poll_startup(&mut report, &startup_id);
                    if !matches!(status, Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
                        // A shell can exit while a descendant still owns a PTY handle.
                        let _ = killer.kill();
                        break;
                    }
                    binding.retry_native();
                    if !binding.valid() && killer.kill().is_ok() {
                        break;
                    }
                }
            });
            (done, thread)
        });
        std::thread::spawn(move || {
            let mut child = child;
            #[cfg(target_os = "macos")]
            if let Some(group) = group {
                group.wait_before_reap();
            }
            let exit_code = child.wait().ok().map(|status| status.exit_code() as i32);
            #[cfg(windows)]
            if let Some((done, thread)) = watch {
                drop(done);
                let _ = thread.join();
            }
            #[cfg(target_os = "macos")]
            drop(native_state);
            let bridge = if let Ok(mut record) = wait_record.lock() {
                record.pending_session = None;
                record.summary.live = false;
                record.summary.exit_code = exit_code;
                record.writer = None;
                record.notification.reset();
                record.identity_bridge.take()
            } else {
                None
            };
            drop(bridge);
            if let Some(app) = &wait_app {
                app.state::<TerminalRegistry>().kick_notifications(&wait_id);
                let _ = app.emit(
                    &format!("{EVENT_EXIT_PREFIX}{wait_id}"),
                    TerminalExit { exit_code },
                );
                let _ = app.emit(EVENT_CHANGED, ());
            }
        });

        if conflict.is_some() {
            Err(other("该会话已有运行终端，已停止重复启动的终端"))
        } else {
            Ok(summary)
        }
    }
}

/// What an embedded New / Resume spawn needs beyond the `AgentToolCommand`. The
/// launcher builds this; [`spawn_embedded`] consumes it. Kept in this module
/// so the dependency direction stays launcher → terminal.
pub struct EmbeddedTarget<'a> {
    pub user_initiated: bool,
    pub registry: &'a TerminalRegistry,
    /// None for a NEW-session launch: the session does not exist yet; the
    /// registry entry starts unbound and binds when its native identity is
    /// available in the ingested Session store.
    pub session_id: Option<&'a str>,
    /// The exact registered archive chosen by a new launch, if any.
    pub launch_agent_id: Option<uuid::Uuid>,
    pub require_cwd: bool,
    /// Prespecified ID for NEW, or the known native ID for Resume. Future
    /// agent tool events replace this identity when its TUI switches conversations.
    pub root_native_session_id: Option<&'a str>,
    pub agent: AgentTool,
}

impl EmbeddedTarget<'_> {
    fn pending_session(&self) -> Option<PendingSession> {
        self.session_id.is_none().then(|| PendingSession {
            id: new_id(),
            // Both local and received automatic orders use the same New
            // launcher as MCP session_start. Desktop New is user initiated.
            random_title: !self.user_initiated && self.agent == AgentTool::Codex,
        })
    }
}

/// Start the tool in a backend PTY and register it for attachment.
pub fn spawn_embedded(
    cmd: &AgentToolCommand,
    target: &EmbeddedTarget,
) -> Result<crate::platform::launcher::LaunchOutcome> {
    spawn_guarded(cmd, target, || Ok(()))
}

pub(crate) fn spawn_guarded(
    cmd: &AgentToolCommand,
    target: &EmbeddedTarget,
    before_spawn: impl FnOnce() -> Result<()>,
) -> Result<crate::platform::launcher::LaunchOutcome> {
    spawn_prepared(
        cmd,
        target,
        before_spawn,
        #[cfg(windows)]
        None,
    )
}

fn spawn_prepared(
    cmd: &AgentToolCommand,
    target: &EmbeddedTarget,
    before_spawn: impl FnOnce() -> Result<()>,
    #[cfg(windows)] isolated: Option<windows_launch::Prepared>,
) -> Result<crate::platform::launcher::LaunchOutcome> {
    let _permit = crate::background::begin_terminal(target.registry.app.as_ref())?;
    // Capture before spawning: a fast CLI can write its source before register.
    let started_at = now();
    #[cfg(windows)]
    let isolated = match (target.registry.app.as_ref(), isolated) {
        (Some(app), None) => Some(windows_launch::desktop(app, cmd, target)?),
        (Some(_), Some(_)) => return Err(other("桌面不能接收外部构造的终端权限。")),
        (None, value) => value,
    };
    #[cfg(windows)]
    let terminal_id = isolated
        .as_ref()
        .map(|launch| launch.terminal_id.clone())
        .unwrap_or_else(new_id);
    #[cfg(not(windows))]
    let terminal_id = new_id();
    #[cfg(windows)]
    let session_access = isolated
        .as_ref()
        .map(|launch| launch.session_access.clone())
        .unwrap_or_else(new_id);
    #[cfg(not(windows))]
    let session_access = new_id();
    let app = target.registry.app.as_ref();
    #[cfg(windows)]
    let unsupported = isolated.is_none();
    #[cfg(not(any(windows, target_os = "macos")))]
    let unsupported = true;
    #[cfg(not(target_os = "macos"))]
    if unsupported && (app.is_some() || !cfg!(test)) {
        return Err(other(format!(
            "此平台暂不支持 {} 的内嵌终端身份核验。",
            target.agent.display_name()
        )));
    }
    #[cfg(target_os = "macos")]
    let secured = if cfg!(test) && app.is_none() {
        None
    } else {
        let app = app.ok_or_else(|| other("内嵌终端缺少应用状态，已拒绝启动。"))?;
        let home = crate::commands::noending_home(app)
            .ok_or_else(|| other("内嵌终端缺少 NoEnding Home，已拒绝启动。"))?;
        let db = app.state::<crate::commands::AppState>().db.clone();
        let cwd = cmd
            .cwd
            .as_deref()
            .ok_or_else(|| other("内嵌终端没有工作目录。"))?;
        let scope = launch::LaunchScope::resolve(
            &db,
            &home,
            cwd,
            target.session_id,
            target.user_initiated,
        )?;
        if target.session_id.is_none() && target.launch_agent_id != scope.agent {
            return Err(other("启动目录的智能体身份已变化，请重新选择工作目录。"));
        }
        let state = launch::macos::NativeState::prepare(
            &db,
            &home,
            target.agent,
            target.session_id,
            &terminal_id,
            &scope,
        )?;
        Some((db, home, scope, state))
    };
    #[cfg(target_os = "macos")]
    let prepared_identity = match &secured {
        Some((db, _, _, state)) => {
            let mut prepared =
                identity::prepare_isolated(cmd, target.agent, &terminal_id, state.home())?;
            if matches!(target.agent, AgentTool::Pi | AgentTool::ClaudeCode)
                && crate::packages::official::enabled(db, target.agent)
            {
                if let Some(bridge) = &mut prepared {
                    bridge.attach_mcp(target.agent, &crate::cli::executable()?)?;
                }
            }
            prepared
        }
        None if app.is_some() => identity::prepare(cmd, target.agent, &terminal_id)?,
        None => None,
    };
    #[cfg(windows)]
    let prepared_identity: Option<identity::PreparedIdentityBridge> = None;
    #[cfg(not(any(windows, target_os = "macos")))]
    let prepared_identity = if app.is_some() {
        identity::prepare(cmd, target.agent, &terminal_id)?
    } else {
        None
    };
    let runtime_cmd = prepared_identity
        .as_ref()
        .map(|prepared| &prepared.command)
        .unwrap_or(cmd);
    let rpc_socket = if let Some(app) = app {
        let host = app.state::<crate::session_control::DesktopHost>();
        Some(
            host.terminal_rpc_socket()
                .ok_or_else(|| other("当前平台无法为内嵌终端提供经认证的会话工具"))?
                .to_path_buf(),
        )
    } else {
        None
    };
    let pty = spawn::PtyPair::open()?;
    #[cfg(target_os = "macos")]
    let mut wrapped = if let Some((db, home, scope, state)) = secured.as_ref() {
        let files = crate::packages::official::terminal_files(db, home, target.agent)?;
        let cli_bin = files
            .iter()
            .find(|path| path.ends_with("bin/ne"))
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let mut prepared = launch::macos::Prepared::for_cli(
            runtime_cmd,
            scope,
            state,
            prepared_identity.is_some(),
        )?;
        if let Some(cli_bin) = cli_bin {
            let existing = prepared
                .command
                .get_env("PATH")
                .into_iter()
                .flat_map(std::env::split_paths);
            let path =
                std::env::join_paths(std::iter::once(cli_bin).chain(existing)).map_err(other)?;
            prepared.command.env("PATH", path);
        }
        // Tool preparation may take seconds. Recheck the launch identity before starting the CLI.
        scope.revalidate(
            db,
            home,
            cmd.cwd.as_deref().expect("secure scope required cwd"),
            target.session_id,
            target.user_initiated,
        )?;
        prepared.command
    } else {
        spawn::wrapped_command(runtime_cmd, target.require_cwd)
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut wrapped = spawn::wrapped_command(runtime_cmd, target.require_cwd);
    #[cfg(windows)]
    let (mut wrapped, rpc_socket, binding) = match isolated {
        Some(launch) => (launch.command, Some(launch.endpoint), Some(launch.binding)),
        None => (
            spawn::wrapped_command(runtime_cmd, target.require_cwd),
            rpc_socket,
            None,
        ),
    };
    if let Some(prepared) = &prepared_identity {
        for (name, value) in &prepared.environment {
            wrapped.env(name, value);
        }
    }
    wrapped.env(crate::session_control::CALLER_TERMINAL_ENV, &terminal_id);
    wrapped.env(crate::session_control::SESSION_ACCESS_ENV, &session_access);
    wrapped.env_remove(crate::session_control::TERMINAL_RPC_SOCKET_ENV);
    if let Some(socket) = rpc_socket {
        wrapped.env(crate::session_control::TERMINAL_RPC_SOCKET_ENV, socket);
    }
    if target.agent == AgentTool::Pi {
        wrapped.env("PI_SKIP_VERSION_CHECK", "1");
    }
    spawn::configure_display(&mut wrapped);
    // Credential verification waits until the just-started child is registered.
    let identity = target
        .registry
        .identity_mutations
        .lock()
        .map_err(|_| other("terminal identity lock poisoned"))?;
    let reader = pty.take_reader()?;
    let writer = pty.take_writer()?;
    // No argv or launch script can reach a process until this point.
    // Once inside spawn_command even a failed launch may have consumed it.
    let pending_session = target.pending_session();
    before_spawn()?;
    let child = pty.spawn_command(&wrapped)?;
    let pid = child.process_id();
    #[cfg(windows)]
    if let Some(server) = binding.as_ref().and_then(|b| b.events.as_ref()) {
        if let Some(owner) =
            pid.and_then(crate::platform::connector_process::ProcessIdentity::for_pid)
        {
            let _ = server.worker.set(owner);
        }
    }
    #[cfg(target_os = "macos")]
    let (child, group) = {
        let mut child = child;
        let group = if secured.is_some() {
            match launch::macos::ProcessGroup::start(pid) {
                Ok(group) => Some(group),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(crate::error::AppError::AgentLaunchUncertain(
                        error.to_string(),
                    ));
                }
            }
        } else {
            None
        };
        (child, group)
    };
    #[cfg(windows)]
    let killer = match spawn::process_tree_killer(child.as_ref()).and_then(|killer| {
        if let Some(binding) = &binding {
            binding.release_shell()?;
        }
        Ok(killer)
    }) {
        Ok(killer) => killer,
        Err(error) => {
            let mut child = child;
            let _ = child.kill();
            return Err(crate::error::AppError::AgentLaunchUncertain(
                error.to_string(),
            ));
        }
    };
    #[cfg(target_os = "macos")]
    let killer = group.as_ref().map_or_else(
        || child.clone_killer(),
        |group| Box::new(group.clone()) as Box<dyn portable_pty::ChildKiller + Send + Sync>,
    );
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let killer = child.clone_killer();

    let summary = TerminalSummary {
        terminal_id: terminal_id.clone(),
        session_id: target.session_id.map(str::to_string),
        identity_revision: 0,
        activity: TerminalActivity::default(),
        agent: target.agent,
        cwd: cmd.cwd.as_ref().map(|p| p.to_string_lossy().to_string()),
        created_at: started_at,
        live: true,
        exit_code: None,
        session_title: None,
    };

    #[cfg(target_os = "macos")]
    let (policy_watch, native_state, launch_identity) =
        secured.map_or((None, None, None), |(db, home, scope, state)| {
            let restricted = launch::macos::LaunchIdentity::new(&state, &scope, target.session_id);
            (Some((db, home, scope)), Some(state), Some(restricted))
        });
    let bridge = prepared_identity.map(|prepared| std::sync::Arc::new(prepared.bridge));
    let summary = target
        .registry
        .register(
            identity,
            summary,
            pending_session,
            target.root_native_session_id.map(str::to_string),
            bridge.clone(),
            session_access,
            target.launch_agent_id,
            Scrollback::default(),
            pty.into_master(),
            writer,
            killer,
            reader,
            child,
            #[cfg(windows)]
            binding,
            #[cfg(target_os = "macos")]
            group,
            #[cfg(target_os = "macos")]
            native_state,
            #[cfg(target_os = "macos")]
            launch_identity,
        )
        .map_err(|e| crate::error::AppError::AgentLaunchUncertain(e.to_string()))?;

    #[cfg(target_os = "macos")]
    if let Some((db, home, scope)) = policy_watch {
        if let Some(app) = app {
            let app = app.clone();
            let id = terminal_id.clone();
            let cwd = cmd.cwd.clone().expect("secure scope required cwd");
            let initial_binding = target.session_id.map(str::to_owned);
            std::thread::spawn(move || {
                scope.watch(
                    &app.state::<TerminalRegistry>(),
                    &id,
                    &db,
                    &home,
                    &cwd,
                    initial_binding,
                );
            });
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    target.registry.watch_codex_selection(&summary);
    if let (Some(bridge), Some(app)) = (bridge, target.registry.app.clone()) {
        let terminal_id = summary.terminal_id.clone();
        bridge.activate_runtime(app.clone(), terminal_id.clone());
        bridge.activate_with_mail(std::sync::Arc::new(move |event, hint| {
            let registry = app.state::<TerminalRegistry>();
            let state = app.state::<crate::commands::AppState>();
            if let Some(scope) = registry.native_hook(&state.db, &terminal_id, &event, hint) {
                crate::commands::ingestion::enqueue(&app, scope);
            }
        }));
    }

    Ok(crate::platform::launcher::LaunchOutcome {
        launched_via: "内嵌终端".into(),
        command_line: cmd.display(),
        pid,
        terminal_id: summary.terminal_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Poll until `f` answers, with a generous deadline — PTY output is
    /// async, tests must not sleep-and-hope.
    fn until<T>(desc: &str, f: impl FnMut() -> Option<T>) -> T {
        until_for(desc, Duration::from_secs(10), f)
    }

    fn until_for<T>(desc: &str, timeout: Duration, mut f: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {desc}");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn registry() -> TerminalRegistry {
        TerminalRegistry::new(None)
    }

    // Cold PowerShell + Node startup under concurrent Windows CI load can
    // exceed ten seconds. Keep the shorter deadlines for input and exit.
    #[cfg(any(target_os = "macos", windows))]
    const PROCESS_STARTUP: Duration = Duration::from_secs(30);

    // The bridge owns the temporary extension. Keep it alive until Node has
    // actually loaded the module, then use the normal per-event deadlines.
    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn start_pi_fixture(
        script: &str,
        extension: &str,
        events: &std::sync::mpsc::Receiver<identity::NativeIdentityEvent>,
    ) -> std::process::Child {
        use std::process::{Command, Stdio};
        let mut child = Command::new("node")
            .args(["--input-type=module", "--eval", script, extension])
            .stdin(Stdio::piped())
            .spawn()
            .expect("Node is required to run the Pi extension");
        match events
            .recv_timeout(PROCESS_STARTUP)
            .map(|event| event.source)
        {
            Ok(Some(source)) if source == "startup" => child,
            result => {
                let _ = child.kill();
                let status = child.wait();
                panic!("Pi fixture did not report startup: {result:?}, child: {status:?}");
            }
        }
    }

    #[cfg(windows)]
    struct ConptyCleanup<'a>(&'a TerminalRegistry);
    #[cfg(windows)]
    impl Drop for ConptyCleanup<'_> {
        fn drop(&mut self) {
            self.0.kill_all();
        }
    }

    /// Real Windows ConPTY and built-in PowerShell are prerequisites, and
    /// startup cursor queries must be answered just as xterm does in the app.
    #[test]
    #[cfg(windows)]
    fn windows_conpty_preserves_mouse_modes_before_agent_raw_input() {
        use std::os::windows::process::CommandExt;
        assert!(std::process::Command::new("node")
            .arg("--version")
            .creation_flags(0x08000000)
            .output()
            .expect("protocol regression requires installed Node.js")
            .status
            .success());
        let registry = registry();
        let _cleanup = ConptyCleanup(&registry);
        // Pi's exact order: enter alternate screen and enable mouse, THEN
        // initialize Node raw input. Cooked ConPTY otherwise eats DECSET.
        let cmd = AgentToolCommand { program: "node".into(), args: vec!["-e".into(),
            "process.stdout.write('\\x1b[?1049h\\x1b[?1000h\\x1b[?1006h'); process.stdin.setRawMode(true); process.stdout.write('MOUSE-READY\\x1b[4;3H\\x1b[?25l'); process.stdin.on('data',d=>process.stdout.write('HEX='+d.toString('hex'))); setInterval(()=>{},1000);".into()], cwd: None };
        let id = spawn_embedded(&cmd, &target(&registry, "windows-mouse"))
            .unwrap()
            .terminal_id;
        let mut replied_through = 0;
        let mut focus_reported = false;
        let mut wait_for = |marker: &str, timeout: Duration| {
            let deadline = Instant::now() + timeout;
            loop {
                let snapshot = registry.attach(&id).unwrap();
                registry.acknowledge_output(&id, "test", snapshot.output_offset);
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(snapshot.scrollback)
                    .unwrap();
                let text = String::from_utf8_lossy(&bytes);
                if snapshot.summary.live {
                    const CURSOR_QUERY: &[u8] = b"\x1b[6n";
                    let start = snapshot.output_offset - bytes.len() as u64;
                    for (index, query) in bytes.windows(CURSOR_QUERY.len()).enumerate() {
                        let end = start + (index + query.len()) as u64;
                        if query == CURSOR_QUERY && end > replied_through {
                            registry.write(&id, "\x1b[1;1R").unwrap();
                            replied_through = end;
                        }
                    }
                    if !focus_reported && text.contains("\x1b[?1004h") {
                        registry.write(&id, "\x1b[I").unwrap();
                        focus_reported = true;
                    }
                }
                if text.contains(marker) {
                    return text.into_owned();
                }
                assert!(
                    Instant::now() < deadline,
                    "waiting for {marker}: live={}, exit={:?}, output={text:?}",
                    snapshot.summary.live,
                    snapshot.summary.exit_code,
                );
                std::thread::sleep(Duration::from_millis(25));
            }
        };
        let output = wait_for("MOUSE-READY", PROCESS_STARTUP);
        assert!(
            output.contains("\x1b[?1000h"),
            "ConPTY dropped mouse tracking: {output:?}"
        );
        assert!(
            output.contains("\x1b[?1006h"),
            "ConPTY dropped SGR encoding: {output:?}"
        );
        let status = registry.notification_state(&id).unwrap();
        registry
            .set_managed(&binding_db(), &id, status.identity_revision, false)
            .unwrap();
        registry.write(&id, "\x1b[<64;3;4M").unwrap();
        wait_for("1b5b3c36343b333b344d", Duration::from_secs(10));
    }

    #[test]
    #[cfg(windows)]
    fn windows_conpty_resize_input_exit_and_process_tree_close() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        let registry = registry();
        let _cleanup = ConptyCleanup(&registry);
        let cmd = AgentToolCommand {
            program: "powershell".into(),
            args: vec!["-NoProfile".into(), "-Command".into(),
                "$OutputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); Write-Output ('CHILD=' + $PID); Write-Output 'READY'; $line = [Console]::ReadLine(); Write-Output ('ECHO=' + $line); Write-Output ('SIZE=' + [Console]::WindowWidth + 'x' + [Console]::WindowHeight); Start-Sleep -Seconds 120".into()],
            cwd: None,
        };
        let launched = spawn_embedded(&cmd, &target(&registry, "windows-probe")).unwrap();
        let id = launched.terminal_id;
        let output = until_for("ConPTY child ready", PROCESS_STARTUP, || {
            let snapshot = registry.attach(&id).unwrap();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .unwrap();
            registry.acknowledge_output(&id, "test", snapshot.output_offset);
            let text = String::from_utf8_lossy(&bytes).to_string();
            if text.contains("\x1b[6n") && !text.contains("READY") {
                registry.write(&id, "\x1b[1;1R").unwrap();
            }
            text.contains("READY").then_some(text)
        });
        let child_pid: u32 = output
            .split("CHILD=")
            .nth(1)
            .unwrap()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap();
        // Hold the exact child process, so PID reuse and tasklist.exe access
        // cannot turn a leaked descendant into a false success.
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, child_pid) };
        assert!(
            !process.is_null(),
            "cannot inspect ConPTY child {child_pid}: {}",
            std::io::Error::last_os_error()
        );
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        assert_eq!(
            unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
            WAIT_TIMEOUT,
            "ConPTY child must still be running before close"
        );
        registry.resize(&id, 101, 31).unwrap();
        let size = registry.attach(&id).unwrap();
        assert_eq!((size.cols, size.rows), (101, 31));
        let status = registry.notification_state(&id).unwrap();
        registry
            .set_managed(&binding_db(), &id, status.identity_revision, false)
            .unwrap();
        registry.write(&id, "中文 input\r").unwrap();
        until("Unicode PTY input echoed by child", || {
            let snapshot = registry.attach(&id).unwrap();
            registry.acknowledge_output(&id, "test", snapshot.output_offset);
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .unwrap();
            let text = String::from_utf8_lossy(&bytes);
            (text.contains("ECHO=中文 input") && text.contains("SIZE=101x31")).then_some(())
        });
        registry.close(&id).unwrap();
        assert!(registry.attach(&id).is_err());
        until("AgentTool descendant terminated", || {
            match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => Some(()),
                WAIT_TIMEOUT => None,
                other => panic!("waiting for ConPTY child {child_pid} failed: {other}"),
            }
        });
    }

    #[test]
    #[cfg(windows)]
    fn windows_snapshot_lookup_keeps_unviewed_output_running() {
        let registry = registry();
        let _cleanup = ConptyCleanup(&registry);
        let cmd = AgentToolCommand {
            program: "powershell".into(),
            args: vec!["-NoProfile".into(), "-Command".into(),
                "[Console]::Write('READY'); [Console]::ReadLine() | Out-Null; [Console]::Write(('x' * 600000)); [Console]::Write('UNVIEWED-END')".into()],
            cwd: None,
        };
        let id = spawn_embedded(&cmd, &target(&registry, "unviewed-probe"))
            .unwrap()
            .terminal_id;
        let mut answered = false;
        until_for("unviewed child ready", PROCESS_STARTUP, || {
            let snapshot = registry.attach(&id).unwrap();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .unwrap();
            let text = String::from_utf8_lossy(&bytes);
            if !answered && text.contains("\x1b[6n") {
                registry.write(&id, "\x1b[1;1R").unwrap();
                answered = true;
            }
            text.contains("READY").then_some(())
        });
        let status = registry.notification_state(&id).unwrap();
        registry
            .set_managed(&binding_db(), &id, status.identity_revision, false)
            .unwrap();
        registry.write(&id, "\r").unwrap();
        until("unviewed process finishes without parser ACK", || {
            registry
                .list()
                .iter()
                .find(|t| t.terminal_id == id && !t.live)
                .map(|_| ())
        });
        until("unviewed output tail drains", || {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(registry.attach(&id).unwrap().scrollback)
                .unwrap();
            String::from_utf8_lossy(&bytes)
                .contains("UNVIEWED-END")
                .then_some(())
        });
    }

    #[test]
    #[cfg(windows)]
    fn windows_conpty_output_backpressure_resumes_and_drains_tail() {
        let registry = registry();
        struct Cleanup<'a>(&'a TerminalRegistry);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                self.0.kill_all();
            }
        }
        let _cleanup = Cleanup(&registry);
        let cmd = AgentToolCommand {
            program: "powershell".into(),
            args: vec![
                "-NoProfile".into(),
                "-Command".into(),
                "[Console]::Write(('x' * 600000)); [Console]::Write('DRAINED-END')".into(),
            ],
            cwd: None,
        };
        let id = spawn_embedded(&cmd, &target(&registry, "flow-probe"))
            .unwrap()
            .terminal_id;
        registry.attach_output(&id, "test").unwrap();
        let mut answered = false;
        let stalled = until("high output watermark", || {
            let snapshot = registry.attach(&id).unwrap();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&snapshot.scrollback)
                .unwrap();
            if !answered && bytes.windows(4).any(|bytes| bytes == b"\x1b[6n") {
                registry.write(&id, "\x1b[1;1R").unwrap();
                answered = true;
            }
            (snapshot.output_offset >= 256 * 1024).then_some(snapshot.output_offset)
        });
        assert!(
            stalled <= 256 * 1024 + 4096,
            "reader exceeded its bounded credit: {stalled}"
        );
        // Observe progress without acquiring a new output receiver or granting
        // replay credit. Read-only snapshot lookups must not alter the flow.
        std::thread::sleep(Duration::from_millis(50));
        let offset = registry
            .records
            .lock()
            .unwrap()
            .get(&id)
            .unwrap()
            .lock()
            .unwrap()
            .scrollback
            .output_offset;
        assert_eq!(offset, stalled);
        registry.acknowledge_output(&id, "test", stalled);
        until("final bytes after backpressure resumes", || {
            let snapshot = registry.attach(&id).unwrap();
            registry.acknowledge_output(&id, "test", snapshot.output_offset);
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .unwrap();
            String::from_utf8_lossy(&bytes)
                .contains("DRAINED-END")
                .then_some(())
        });
    }

    /// `sh` exists on every CI this suite runs on (macOS; the spawn tests are
    /// unix-gated below — ConPTY coverage rides on the same code paths).
    #[cfg(unix)]
    fn sh(script: &str) -> AgentToolCommand {
        AgentToolCommand {
            program: "/bin/sh".into(),
            args: ["-c".to_string(), script.to_string()].to_vec(),
            cwd: None,
        }
    }

    fn target<'a>(registry: &'a TerminalRegistry, session: &'a str) -> EmbeddedTarget<'a> {
        EmbeddedTarget {
            user_initiated: false,
            registry,
            session_id: Some(session),
            launch_agent_id: None,
            require_cwd: false,
            root_native_session_id: None,
            agent: AgentTool::Codex,
        }
    }

    #[derive(Debug)]
    struct NoopChildKiller;

    impl portable_pty::ChildKiller for NoopChildKiller {
        fn kill(&mut self) -> std::io::Result<()> {
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            Box::new(Self)
        }
    }

    fn binding_db() -> crate::storage::Db {
        let dir = std::env::temp_dir().join(format!("noending-term-binding-{}", new_id()));
        let db = crate::storage::Db::open(&dir.join("db.sqlite")).unwrap();
        db.write()
            .execute("DELETE FROM ingest_sources", [])
            .unwrap();
        let p = crate::domain::Project {
            id: "native-project".into(),
            name: "Native".into(),
            git_id: None,
            name_customized: false,
            visibility: "normal".into(),
            created_at: now(),
            updated_at: now(),
        };
        db.upsert_project(&p).unwrap();
        crate::storage::workspace::insert_workspace_path_conn(&db.write(), &fixture_cwd(), &p.id)
            .unwrap();
        db
    }

    fn fixture_cwd() -> String {
        if cfg!(windows) { r"C:\repo" } else { "/repo" }.into()
    }

    /// Identity tests need a terminal record, not a running CLI. An empty
    /// native PTY supplies the platform handle without spawning a child.
    pub(super) fn identity_terminal(
        registry: &TerminalRegistry,
        agent: AgentTool,
        native_id: Option<&str>,
        session_id: Option<&str>,
    ) -> String {
        let pty = spawn::PtyPair::open().unwrap();
        let writer = pty.take_writer().unwrap();
        let terminal_id = new_id();
        let record = TerminalRecord {
            launch_runtime: None,
            pending_session: None,
            child_pid: None,
            summary: TerminalSummary {
                terminal_id: terminal_id.clone(),
                session_id: session_id.map(str::to_string),
                identity_revision: 0,
                activity: TerminalActivity::default(),
                agent,
                cwd: Some(fixture_cwd()),
                created_at: now(),
                live: true,
                exit_code: None,
                session_title: None,
            },
            root_native_session_id: native_id.map(str::to_string),
            launch_agent_id: None,
            session_access: new_id(),
            identity_bridge: None,
            #[cfg(target_os = "macos")]
            launch_identity: None,
            #[cfg(windows)]
            windows_binding: None,
            scrollback: Scrollback::default(),
            cols: INITIAL_COLS,
            rows: INITIAL_ROWS,
            writer: Some(std::sync::Arc::new(Mutex::new(writer))),
            notification: notifications::NotificationState::default(),
            observed_inputs: HashSet::new(),
            runtime_files: Vec::new(),
            started_turns: 0,
            master: pty.into_master(),
            killer: Box::new(NoopChildKiller),
        };
        registry
            .records
            .lock()
            .unwrap()
            .insert(terminal_id.clone(), std::sync::Arc::new(Mutex::new(record)));
        terminal_id
    }

    #[test]
    fn agent_credential_is_bound_to_one_live_terminal() {
        let registry = registry();
        let terminal = identity_terminal(&registry, AgentTool::Codex, None, Some("session"));
        let record = registry
            .records
            .lock()
            .unwrap()
            .get(&terminal)
            .unwrap()
            .clone();
        let credential = record.lock().unwrap().session_access.clone();
        assert_eq!(
            registry
                .verify_session_access(&terminal, &credential)
                .unwrap()
                .session_id
                .as_deref(),
            Some("session")
        );
        assert!(registry
            .verify_session_access(&terminal, &terminal)
            .is_err());
        record.lock().unwrap().summary.live = false;
        assert!(registry
            .verify_session_access(&terminal, &credential)
            .is_err());

        let replacement = identity_terminal(&registry, AgentTool::Codex, None, Some("session"));
        let replacement_credential = registry.records.lock().unwrap()[&replacement]
            .lock()
            .unwrap()
            .session_access
            .clone();
        assert!(registry
            .verify_session_access(&replacement, &credential)
            .is_err());
        assert_eq!(
            registry
                .verify_session_access(&replacement, &replacement_credential)
                .unwrap()
                .session_id
                .as_deref(),
            Some("session")
        );
        registry.close(&replacement).unwrap();
        assert!(registry
            .verify_session_access(&replacement, &replacement_credential)
            .is_err());
    }

    #[test]
    fn a_new_archive_terminal_verifies_its_profile_until_the_native_conversation_switches() {
        let db = binding_db();
        let registry = registry();
        let terminal = identity_terminal(&registry, AgentTool::Codex, None, None);
        let record = registry.records.lock().unwrap()[&terminal].clone();
        let agent_id = uuid::Uuid::new_v4();
        let credential = {
            let mut record = record.lock().unwrap();
            record.launch_agent_id = Some(agent_id);
            record.session_access.clone()
        };
        let verify = || {
            registry
                .verify_session_access(&terminal, &credential)
                .unwrap()
        };
        assert_eq!(verify().launch_agent_id, Some(agent_id));
        assert!(verify().session_id.is_none());
        registry.report_native_identity(&db, &terminal, &native_event("initial-native"));
        assert_eq!(verify().launch_agent_id, Some(agent_id));
        registry.report_native_identity(&db, &terminal, &native_event("other-native"));
        assert!(verify().launch_agent_id.is_none());
        assert!(verify().session_id.is_none());
        assert!(registry
            .verify_session_access(&terminal, &terminal)
            .is_err());
    }

    #[test]
    fn current_terminal_identity_waits_for_its_exact_binding_and_rejects_exited_or_stale_context() {
        let db = binding_db();
        let registry = TerminalRegistry::new(None);
        let terminal = identity_terminal(&registry, AgentTool::Codex, Some("current-native"), None);
        let other = ingested_native(&db, AgentTool::Codex, "other-native");
        assert_eq!(
            crate::session_control::sender_session(&registry, &db, Some(&terminal), None)
                .unwrap_err()
                .code,
            "sender_unbound"
        );
        let current = ingested_native(&db, AgentTool::Codex, "current-native");
        assert_eq!(
            crate::session_control::sender_session(&registry, &db, Some(&terminal), None).unwrap(),
            Some(current.id)
        );
        assert_eq!(
            crate::session_control::sender_session(
                &registry,
                &db,
                Some(&terminal),
                Some(&other.id),
            )
            .unwrap_err()
            .code,
            "sender_identity_changed"
        );
        registry.records.lock().unwrap()[&terminal]
            .lock()
            .unwrap()
            .summary
            .live = false;
        assert_eq!(
            crate::session_control::sender_session(&registry, &db, Some(&terminal), None)
                .unwrap_err()
                .code,
            "sender_unavailable"
        );
        registry.close(&terminal);
        assert_eq!(
            crate::session_control::sender_session(&registry, &db, Some(&terminal), None)
                .unwrap_err()
                .code,
            "sender_unavailable"
        );
    }

    fn native_event(native_id: &str) -> identity::NativeIdentityEvent {
        identity::NativeIdentityEvent {
            runtime: None,
            native_id: native_id.into(),
            cwd: None,
            source_path: None,
            source: None,
            activity: None,
            input: None,
        }
    }

    #[test]
    fn selection_is_scoped_to_the_binding_and_does_not_change_the_active_turn() {
        use crate::workspace::dispatch::automatic::models;
        let registry = registry();
        let db = binding_db();
        let id = identity_terminal(&registry, AgentTool::Pi, Some("native"), Some("session"));
        let record = registry.records.lock().unwrap()[&id].clone();
        let select = |native: &str, p: Option<&str>| {
            registry.select_model(
                &id,
                native,
                selection::Selection {
                    model: "same".into(),
                    provider: p.map(str::to_owned),
                },
            )
        };
        select("other", Some("wrong"));
        select("native", None);
        assert!(registry.list()[0].selected_model_key().is_none());
        select("native", Some("first"));
        let mut r = record.lock().unwrap();
        r.summary.activity.apply(&activity::ActivitySignal {
            state: activity::ActivityState::Working,
            turn_id: Some("turn".into()),
            starts_turn: true,
        });
        let revision = r.summary.activity.revision;
        drop(r);
        select("native", Some("second"));
        let t = registry.for_session("session").unwrap();
        assert_eq!(
            models::live_key(&db, &registry, &t).unwrap().as_deref(),
            Some("pi:second:same")
        );
        assert_eq!(t.activity.revision, revision);
        assert_eq!(
            record.lock().unwrap().observed_key().as_deref(),
            Some("pi:first:same")
        );
        assert_eq!(
            serde_json::to_value(registry.desktop_list()).unwrap()[0]["activity"]["selection"]
                ["provider"],
            "second"
        );
        assert!(serde_json::to_value(&t).unwrap()["activity"]
            .get("selection")
            .is_none());
        record.lock().unwrap().summary.activity.reset();
        assert!(registry.list()[0].selected_model_key().is_none());
    }

    #[test]
    fn native_runtime_observations_require_live_matching_turns_and_verified_binding() {
        use crate::workspace::dispatch::{
            self,
            automatic::availability::{self, Fault, Observation},
        };
        use activity::{ActivitySignal, ActivityState::*};
        let registry = registry();
        let (_dir, db, args) = dispatch::tests::fixture();
        db.write()
            .execute("UPDATE sessions SET agent_tool='pi' WHERE id='x'", [])
            .unwrap();
        let terminal = identity_terminal(&registry, AgentTool::Pi, Some("nx"), Some("x"));
        let key = "pi:provider:model";
        let send = |native, turn: &str, state, runtime| {
            let mut event = native_event(native);
            event.source = Some(
                if state == Working {
                    "agent_start"
                } else {
                    "agent_settled"
                }
                .into(),
            );
            event.activity = Some(ActivitySignal {
                state,
                turn_id: Some(turn.to_owned()),
                starts_turn: state == Working,
            });
            event.runtime = runtime;
            registry.report_native_identity(&db, &terminal, &event);
        };
        let blocked = || availability::blocked(&db.read(), key).unwrap();
        let failure = Some(Observation::Failure(Fault::Limit));
        // Outside a dispatch we need a trusted launch identity. A pending
        // order cannot fall back to this path before its actual submission.
        send("nx", "unknown", Working, None);
        send("nx", "unknown", Failed, failure);
        assert_eq!(blocked(), None);
        registry.remember_runtime(
            &db,
            &terminal,
            &crate::agent_runtime::AgentRuntimeOverrides {
                provider: Some("provider".into()),
                model: Some("model".into()),
                ..Default::default()
            },
        );
        send("nx", "manual", Working, None);
        send("nx", "manual", Failed, failure);
        assert_eq!(blocked(), Some(Fault::Limit));
        send("nx", "again", Working, None);
        send("nx", "manual", Completed, Some(Observation::Success));
        assert_eq!(blocked(), Some(Fault::Limit));
        send("nx", "again", Completed, Some(Observation::Success));
        assert_eq!(blocked(), None);

        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        send("nx", "pending", Working, None);
        send("nx", "pending", Failed, failure);
        assert_eq!(blocked(), None);
        db.write()
            .execute(
                "UPDATE dispatches SET terminal_id=?,model=?,attempted_at='now'",
                [terminal.as_str(), key],
            )
            .unwrap();
        send("nx", "1", Working, None);
        send("nx", "old", Failed, failure);
        send("other", "1", Failed, failure);
        assert_eq!(blocked(), None);
        send("nx", "1", Failed, failure);
        assert_eq!(blocked(), Some(Fault::Limit));
        send("nx", "2", Working, None);
        send("nx", "1", Completed, Some(Observation::Success));
        assert_eq!(blocked(), Some(Fault::Limit));
        send("nx", "2", Completed, Some(Observation::Success));
        assert_eq!(blocked(), None);
        let switch = |provider: &str| {
            registry.select_model(
                &terminal,
                "nx",
                selection::Selection {
                    model: "model".into(),
                    provider: Some(provider.into()),
                },
            )
        };
        switch("new");
        send("nx", "3", Working, None);
        switch("next");
        send("nx", "3", Failed, failure);
        assert_eq!(blocked(), None);
        assert_eq!(
            availability::blocked(&db.read(), "pi:new:model").unwrap(),
            Some(Fault::Limit)
        );
        assert_eq!(
            availability::blocked(&db.read(), "pi:next:model").unwrap(),
            None
        );
    }

    fn ingested_native(
        db: &crate::storage::Db,
        agent: AgentTool,
        native_id: &str,
    ) -> crate::domain::Session {
        let ts = now();
        let id = db
            .upsert_logical_session(
                agent,
                native_id,
                Some(native_id),
                None,
                Some(&fixture_cwd()),
                None,
                None,
                Some(&ts),
                Some(&ts),
                "test_root",
                "/tmp/source.jsonl",
                &serde_json::json!({}),
            )
            .unwrap()
            .0;
        let path = db
            .list_workspace_paths()
            .unwrap()
            .into_iter()
            .find(|p| p.canonical_path == fixture_cwd())
            .unwrap();
        crate::storage::session_paths::attach_session_workspace_path_conn(
            &db.write(),
            &id,
            Some(&path.id),
        )
        .unwrap();
        db.get_session(&id).unwrap().unwrap()
    }

    #[test]
    fn activity_is_per_terminal_and_rejects_stale_turns_identities_and_read_receipts() {
        use activity::{ActivitySignal, ActivityState::*};
        let db = binding_db();
        let registry = registry();
        let first = identity_terminal(&registry, AgentTool::Codex, Some("a"), None);
        let peer = identity_terminal(&registry, AgentTool::Codex, Some("peer-native"), None);
        let notify = |id: &str, native: &str, turn: &str, state, starts_turn| {
            let mut event = native_event(native);
            event.activity = Some(ActivitySignal {
                state,
                turn_id: Some(turn.into()),
                starts_turn,
            });
            registry.report_native_identity(&db, id, &event);
        };
        notify(&first, "a", "1", Working, true);
        notify(&peer, "peer-native", "peer", Working, true);
        notify(&first, "a", "1", Waiting, false);
        assert_eq!(
            registry.attach(&first).unwrap().summary.activity.state,
            Waiting
        );
        notify(&first, "a", "1", Completed, false);
        let completed = registry.attach(&first).unwrap().summary.activity;
        assert!(completed.unread);
        assert_eq!(
            registry.attach(&peer).unwrap().summary.activity.state,
            Working
        );
        registry.mark_activity_seen(&first, completed.revision);
        assert!(!registry.attach(&first).unwrap().summary.activity.unread);
        notify(&first, "a", "1", Completed, false);
        assert_eq!(
            registry.attach(&first).unwrap().summary.activity.state,
            Idle
        );
        assert!(!registry.attach(&first).unwrap().summary.activity.unread);
        notify(&first, "a", "2", Working, true);
        notify(&first, "a", "1", Completed, false);
        assert_eq!(
            registry.attach(&first).unwrap().summary.activity.state,
            Working
        );
        notify(&first, "a", "2", Completed, false);
        registry.mark_activity_seen(&first, completed.revision);
        assert!(registry.attach(&first).unwrap().summary.activity.unread);
        // Even the correct old receipt cannot clear a different native session.
        let receipt = registry.attach(&first).unwrap().summary.activity.revision;
        registry.report_native_identity(&db, &first, &native_event("b"));
        notify(&first, "a", "2", Completed, false);
        assert_eq!(
            registry.attach(&first).unwrap().summary.activity.state,
            Unknown
        );
        notify(&first, "b", "3", Working, true);
        notify(&first, "b", "3", Completed, false);
        registry.mark_activity_seen(&first, receipt);
        assert!(registry.attach(&first).unwrap().summary.activity.unread);
        registry.close(&first);
        notify(&first, "b", "3", Completed, false);
        assert!(registry.attach(&first).is_err());
        assert_eq!(
            registry.attach(&peer).unwrap().summary.activity.state,
            Working
        );
    }

    #[test]
    fn native_notice_binds_after_an_unchanged_source_scan() {
        let registry = registry();
        let db = binding_db();
        let native = new_id();
        let terminal = identity_terminal(&registry, AgentTool::Codex, None, None);
        let root = std::env::temp_dir().join(format!("noending-owner-rollout-{}", new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let source = db
            .add_ingest_source(AgentTool::Codex, &root.to_string_lossy())
            .unwrap();
        let meta = serde_json::json!({"ordinal": 0, "type": "session_meta", "timestamp": now(), "payload": {
            "id": native, "timestamp": now(), "cwd": fixture_cwd(),
        }});
        let message = serde_json::json!({"ordinal": 1, "type": "response_item", "timestamp": now(), "payload": {
            "type": "message", "id": "first", "role": "user", "content": [{"type": "input_text", "text": "真实首条消息"}],
        }});
        std::fs::write(
            root.join(format!("rollout-2026-10-10T12-00-00-{native}.jsonl")),
            format!("{meta}\n{message}\n"),
        )
        .unwrap();
        let (discovered, messages) =
            crate::ingestion::reconcile_source(&db, &source, &|_| {}).unwrap();
        assert_eq!((discovered, messages), (1, 1));
        let session = db
            .find_session_by_root_native_id(AgentTool::Codex, &native)
            .unwrap()
            .unwrap();
        attach_fixture_paths(&db);
        registry.bind_discovered(&db);
        assert!(registry
            .attach(&terminal)
            .unwrap()
            .summary
            .session_id
            .is_none());
        assert_eq!(
            crate::ingestion::reconcile_source(&db, &source, &|_| {}).unwrap(),
            (0, 0)
        );
        let bound = registry
            .report_native_identity(&db, &terminal, &native_event(&native))
            .unwrap();
        assert_eq!(bound.session_id.as_deref(), Some(session.id.as_str()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn native_sync_binds_without_importing_neighbors() {
        let registry = registry();
        let db = binding_db();
        let native = new_id();
        let unrelated = new_id();
        let terminal = identity_terminal(&registry, AgentTool::Codex, None, None);
        let root = std::env::temp_dir().join(format!("noending-native-sync-{}", new_id()));
        std::fs::create_dir_all(&root).unwrap();
        db.add_ingest_source(AgentTool::Codex, &root.to_string_lossy())
            .unwrap();
        let write_rollout = |id: &str, text: Option<&str>| {
            let path = root.join(format!("rollout-2026-10-10T12-00-00-{id}.jsonl"));
            let meta = serde_json::json!({"ordinal":0,"type":"session_meta","timestamp":now(),"payload":{"id":id,"timestamp":now(),"cwd":fixture_cwd()}});
            let message = text.map(|text| serde_json::json!({"ordinal":1,"type":"response_item","timestamp":now(),"payload":{"type":"message","id":"first","role":"user","content":[{"type":"input_text","text":text}]}}).to_string()).unwrap_or_default();
            std::fs::write(&path, format!("{meta}\n{message}\n")).unwrap();
            path
        };
        let path = write_rollout(&native, None);
        write_rollout(&unrelated, Some("unrelated history"));
        let event = native_event(&native);
        registry
            .report_native_identity(&db, &terminal, &event)
            .unwrap();
        crate::ingestion::reconcile_native(
            &db,
            AgentTool::Codex,
            &native,
            Some(&path.to_string_lossy()),
            &|_| {},
        )
        .unwrap();
        attach_fixture_paths(&db);
        registry.bind_discovered(&db);
        assert!(
            db.find_session_by_root_native_id(AgentTool::Codex, &native)
                .unwrap()
                .is_none(),
            "metadata alone must wait for a real message"
        );
        write_rollout(&native, Some("first real user message"));
        assert_eq!(
            crate::ingestion::reconcile_native(
                &db,
                AgentTool::Codex,
                &native,
                Some(&path.to_string_lossy()),
                &|_| {}
            )
            .unwrap(),
            (1, 1)
        );
        attach_fixture_paths(&db);
        registry.bind_discovered(&db);
        let session = db
            .find_session_by_root_native_id(AgentTool::Codex, &native)
            .unwrap()
            .unwrap();
        assert_eq!(
            registry
                .attach(&terminal)
                .unwrap()
                .summary
                .session_id
                .as_deref(),
            Some(session.id.as_str())
        );
        assert!(db
            .find_session_by_root_native_id(AgentTool::Codex, &unrelated)
            .unwrap()
            .is_none());
        assert_eq!(
            crate::ingestion::reconcile_native(&db, AgentTool::Codex, &native, None, &|_| {})
                .unwrap(),
            (1, 0)
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn spawned_new_terminal_binds_after_agent_exits() {
        let registry = registry();
        let db = binding_db();
        let outcome = spawn_embedded(
            &sh("exit 0"),
            &EmbeddedTarget {
                user_initiated: false,
                registry: &registry,
                session_id: None,
                launch_agent_id: None,
                require_cwd: false,
                root_native_session_id: Some("spawned-native"),
                agent: AgentTool::Pi,
            },
        )
        .unwrap();
        let id = outcome.terminal_id;
        let initial = registry.attach(&id).unwrap().summary;
        assert!(initial.session_id.is_none());
        until("spawned terminal to exit", || {
            registry
                .attach(&id)
                .ok()
                .filter(|snapshot| !snapshot.summary.live)
        });
        let session = ingested_native(&db, AgentTool::Pi, "spawned-native");
        attach_fixture_paths(&db);
        registry.bind_discovered(&db);
        assert_eq!(
            registry.attach(&id).unwrap().summary.session_id.as_deref(),
            Some(session.id.as_str())
        );
        registry.close(&id).unwrap();
    }

    #[test]
    fn only_automated_new_codex_waits_for_native_id_to_name() {
        let registry = registry();
        let resume = target(&registry, "bound");
        assert!(resume.pending_session().is_none());
        for agent in [
            AgentTool::Codex,
            AgentTool::Pi,
            AgentTool::ClaudeCode,
            AgentTool::Antigravity,
        ] {
            for user_initiated in [true, false] {
                let launch = EmbeddedTarget {
                    session_id: None,
                    user_initiated,
                    agent,
                    ..resume
                };
                assert_eq!(
                    launch.pending_session().unwrap().random_title,
                    !user_initiated && agent == AgentTool::Codex
                );
            }
        }
    }

    #[test]
    fn native_discovery_respects_pending_startup_then_allows_one_binding() {
        let registry = registry();
        let db = binding_db();
        let session = ingested_native(&db, AgentTool::Codex, "shared-native");
        let pending = registry.reserve_resume(&session.id).unwrap();
        let conflicting =
            identity_terminal(&registry, AgentTool::Codex, Some("shared-native"), None);
        let record = registry.records.lock().unwrap()[&conflicting].clone();
        record.lock().unwrap().pending_session = Some(PendingSession {
            id: new_id(),
            random_title: true,
        });
        registry.bind_discovered(&db);
        let stopped = registry.attach(&conflicting).unwrap().summary;
        assert!(!stopped.live);
        assert!(stopped.session_id.is_none());
        drop(pending);
        let owner = identity_terminal(&registry, AgentTool::Codex, Some("shared-native"), None);
        registry.bind_discovered(&db);
        assert_eq!(
            registry.for_session(&session.id).unwrap().terminal_id,
            owner
        );
        let duplicate = identity_terminal(&registry, AgentTool::Codex, Some("shared-native"), None);
        registry.bind_discovered(&db);
        assert!(!registry.attach(&duplicate).unwrap().summary.live);
        assert!(registry
            .attach(&duplicate)
            .unwrap()
            .summary
            .session_id
            .is_none());
        assert!(registry.attach(&owner).unwrap().summary.live);
    }

    #[test]
    fn pi_first_tool_waits_for_its_own_ingestion_and_rejects_a_switch() {
        for switch in [false, true] {
            let registry = registry();
            let db = binding_db();
            let terminal = identity_terminal(&registry, AgentTool::Pi, Some("slow"), None);
            let record = registry.records.lock().unwrap()[&terminal].clone();
            let credential = record.lock().unwrap().session_access.clone();
            assert!(crate::session_control::verify_terminal_identity(
                &registry,
                &db,
                Some(&terminal),
                "incorrect"
            )
            .is_err());
            std::thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(60));
                    if switch {
                        registry.report_native_identity(&db, &terminal, &native_event("other"));
                    }
                    ingested_native(&db, AgentTool::Pi, if switch { "other" } else { "slow" })
                });
                let result = crate::session_control::verify_terminal_identity(
                    &registry,
                    &db,
                    Some(&terminal),
                    &credential,
                );
                let session = worker.join().unwrap();
                if switch {
                    assert_eq!(result.unwrap_err().code, "identity_mismatch");
                } else {
                    assert_eq!(result.unwrap()["session_id"], session.id);
                }
            });
        }
    }

    #[test]
    fn pi_context_reconciles_a_late_first_transcript_only_until_bound() {
        let registry = registry();
        let db = binding_db();
        let id = identity_terminal(&registry, AgentTool::Pi, Some("late-pi"), None);
        let mut event = native_event("late-pi");
        event.source = Some("mailbox_context".into());
        event.source_path = Some("/project/late-pi.jsonl".into());
        assert!(matches!(
            registry.native_ingest_request(&db, &id, &event),
            Some(crate::commands::ingestion::IngestScope::ReconcileNative {
                agent: AgentTool::Pi,
                native_id,
                source_path
            }) if native_id == "late-pi" && source_path == event.source_path
        ));
        let session = ingested_native(&db, AgentTool::Pi, "late-pi");
        assert!(registry.native_ingest_request(&db, &id, &event).is_none());
        assert_eq!(registry.for_session(&session.id).unwrap().terminal_id, id);
        event.native_id = "other".into();
        assert!(registry.native_ingest_request(&db, &id, &event).is_none());
        assert_eq!(registry.for_session(&session.id).unwrap().terminal_id, id);
    }

    #[test]
    fn native_switch_to_an_occupied_session_stops_incoming_terminal_and_preserves_owner() {
        let registry = registry();
        let db = binding_db();
        let a = ingested_native(&db, AgentTool::Pi, "native-a");
        let b = ingested_native(&db, AgentTool::Pi, "native-b");
        let incoming = identity_terminal(&registry, AgentTool::Pi, Some("native-a"), Some(&a.id));
        let owner = identity_terminal(&registry, AgentTool::Pi, Some("native-b"), Some(&b.id));
        assert!(registry
            .report_native_identity(&db, &incoming, &native_event("native-b"))
            .is_none());
        assert!(!registry.attach(&incoming).unwrap().summary.live);
        assert_eq!(registry.for_session(&b.id).unwrap().terminal_id, owner);
        assert!(registry.attach(&owner).unwrap().summary.live);
        registry.close(&owner).unwrap();
        let free = identity_terminal(&registry, AgentTool::Pi, None, None);
        assert_eq!(
            registry
                .report_native_identity(&db, &free, &native_event("native-b"))
                .unwrap()
                .session_id
                .as_deref(),
            Some(b.id.as_str())
        );
    }

    #[test]
    fn native_switch_to_uningested_b_clears_a_and_waits_only_for_b() {
        let registry = registry();
        let db = binding_db();
        for agent in [AgentTool::ClaudeCode, AgentTool::Antigravity] {
            let a = ingested_native(&db, agent, "native-a");
            let terminal = identity_terminal(&registry, agent, Some("native-a"), Some(&a.id));
            let waiting = registry
                .report_native_identity(&db, &terminal, &native_event("native-b"))
                .unwrap();
            assert!(waiting.session_id.is_none());
            assert!(waiting.session_title.is_none());
            assert!(registry.for_session(&a.id).is_none());

            attach_fixture_paths(&db);
            registry.bind_discovered(&db);
            let still_waiting = registry.attach(&terminal).unwrap().summary;
            assert!(still_waiting.session_id.is_none());
            assert_eq!(still_waiting.identity_revision, waiting.identity_revision);
            let b = ingested_native(&db, agent, "native-b");
            attach_fixture_paths(&db);
            registry.bind_discovered(&db);
            let bound = registry.attach(&terminal).unwrap().summary;
            assert_eq!(bound.session_id.as_deref(), Some(b.id.as_str()));
            assert!(bound.identity_revision > waiting.identity_revision);
            assert!(registry.for_session(&a.id).is_none());
        }
    }

    #[test]
    fn late_turn_completion_cannot_restore_a_previous_native_identity() {
        let registry = registry();
        let db = binding_db();
        for (agent, completion_source) in [
            (AgentTool::ClaudeCode, "Stop"),
            (AgentTool::Codex, "Stop"),
            (AgentTool::Pi, "agent_end"),
            (AgentTool::Antigravity, "Stop"),
        ] {
            let a = ingested_native(&db, agent, "native-a");
            let b = ingested_native(&db, agent, "native-b");
            let terminal = identity_terminal(&registry, agent, Some("native-a"), Some(&a.id));
            let current = registry
                .report_native_identity(&db, &terminal, &native_event("native-b"))
                .unwrap();
            assert_eq!(current.session_id.as_deref(), Some(b.id.as_str()));

            let mut stale_completion = native_event("native-a");
            stale_completion.source = Some(completion_source.into());
            stale_completion.cwd = Some(format!("{}/old-cwd", fixture_cwd()));
            assert!(registry
                .report_native_identity(&db, &terminal, &stale_completion)
                .is_none());
            let after_stale = registry.attach(&terminal).unwrap().summary;
            assert_eq!(after_stale.session_id, current.session_id);
            assert_eq!(after_stale.identity_revision, current.identity_revision);
            assert_eq!(after_stale.cwd, current.cwd);

            let mut current_completion = native_event("native-b");
            current_completion.source = Some(completion_source.into());
            let refreshed = registry
                .report_native_identity(&db, &terminal, &current_completion)
                .expect("completion for the current native ID still refreshes ingestion");
            assert_eq!(refreshed.session_id, current.session_id);
            assert_eq!(refreshed.identity_revision, current.identity_revision);
        }
    }

    #[test]
    fn repeating_the_same_native_identity_does_not_advance_revision() {
        let registry = registry();
        let db = binding_db();
        let a = ingested_native(&db, AgentTool::Codex, "native-a");
        let terminal =
            identity_terminal(&registry, AgentTool::Codex, Some("native-a"), Some(&a.id));
        let initial = registry.attach(&terminal).unwrap().summary;
        let repeated = registry
            .report_native_identity(&db, &terminal, &native_event("native-a"))
            .unwrap();
        assert_eq!(repeated.identity_revision, initial.identity_revision);
        assert_eq!(repeated.session_id, initial.session_id);

        let waiting = registry
            .report_native_identity(&db, &terminal, &native_event("not-ingested"))
            .unwrap();
        let repeated_waiting = registry
            .report_native_identity(&db, &terminal, &native_event("not-ingested"))
            .unwrap();
        assert!(repeated_waiting.session_id.is_none());
        assert_eq!(
            repeated_waiting.identity_revision,
            waiting.identity_revision
        );
    }

    #[test]
    fn delayed_native_lookup_cannot_overwrite_a_newer_identity() {
        let registry = registry();
        let db = binding_db();
        let a = ingested_native(&db, AgentTool::Codex, "native-a");
        let terminal = identity_terminal(&registry, AgentTool::Codex, Some("native-a"), None);
        let old_lookup = registry.attach(&terminal).unwrap().summary;
        let current = registry
            .report_native_identity(&db, &terminal, &native_event("native-b"))
            .unwrap();
        assert!(current.session_id.is_none());

        registry.finish_native_binding(&db, &old_lookup, "native-a", &a);
        let after_old_lookup = registry.attach(&terminal).unwrap().summary;
        assert!(after_old_lookup.session_id.is_none());
        assert_eq!(
            after_old_lookup.identity_revision,
            current.identity_revision
        );
        let b = ingested_native(&db, AgentTool::Codex, "native-b");
        attach_fixture_paths(&db);
        registry.bind_discovered(&db);
        assert_eq!(
            registry
                .attach(&terminal)
                .unwrap()
                .summary
                .session_id
                .as_deref(),
            Some(b.id.as_str())
        );
    }

    #[test]
    fn delayed_native_lookup_is_rejected_after_a_b_a_identity_changes() {
        let registry = registry();
        let db = binding_db();
        let a = ingested_native(&db, AgentTool::Codex, "native-a");
        let terminal = identity_terminal(&registry, AgentTool::Codex, Some("native-a"), None);
        let old_lookup = registry.attach(&terminal).unwrap().summary;
        // The old read finished before a purge; its callback is delivered after
        // A -> B -> A, while the latest A still has no current source row.
        db.write()
            .execute(
                "DELETE FROM sessions WHERE id = ?1",
                rusqlite::params![a.id],
            )
            .unwrap();
        registry
            .report_native_identity(&db, &terminal, &native_event("native-b"))
            .unwrap();
        let current = registry
            .report_native_identity(&db, &terminal, &native_event("native-a"))
            .unwrap();
        assert!(current.session_id.is_none());
        assert!(current.identity_revision > old_lookup.identity_revision);

        registry.finish_native_binding(&db, &old_lookup, "native-a", &a);
        let after_old_lookup = registry.attach(&terminal).unwrap().summary;
        assert!(
            after_old_lookup.session_id.is_none(),
            "matching native IDs do not bypass the revision check"
        );
        assert_eq!(
            after_old_lookup.identity_revision,
            current.identity_revision
        );
        let new_a = ingested_native(&db, AgentTool::Codex, "native-a");
        attach_fixture_paths(&db);
        registry.bind_discovered(&db);
        assert_eq!(
            registry
                .attach(&terminal)
                .unwrap()
                .summary
                .session_id
                .as_deref(),
            Some(new_a.id.as_str())
        );
    }

    #[test]
    fn unknown_native_identity_does_not_infer_from_prompt_cwd_or_time() {
        let registry = registry();
        let db = binding_db();
        let source = ingested_native(&db, AgentTool::Codex, "external-native");
        let prompt = format!("{}\n完整首条消息", "long prompt".repeat(100));
        db.commit_ingest(
            &source.id,
            &[crate::domain::ParsedSessionMessage {
                source_message_id: Some("first".into()),
                ts: source.started_at.clone(),
                role: crate::domain::SessionMessageRole::User,
                content: prompt.clone(),
            }],
            &crate::domain::SourceCursorUpdate {
                file_identity: "external-native".into(),
                generation: 0,
                byte_offset: 100,
                last_seen_size: 100,
                mtime: None,
                start_byte_offset: 0,
                prefix_hash: String::new(),
            },
        )
        .unwrap();
        let ts = source.started_at.as_ref().unwrap();
        for native_id in [None, Some("not-in-the-store")] {
            let terminal = identity_terminal(&registry, AgentTool::Codex, native_id, None);
            {
                let records = registry.records.lock().unwrap();
                let mut record = records.get(&terminal).unwrap().lock().unwrap();
                record.summary.created_at = ts.clone();
                record.scrollback.push(prompt.as_bytes());
            }
            attach_fixture_paths(&db);
            registry.bind_discovered(&db);
            let summary = registry.attach(&terminal).unwrap().summary;
            assert!(summary.session_id.is_none());
            assert_eq!(summary.identity_revision, 0);
        }
        assert!(registry.for_session(&source.id).is_none());
    }

    #[test]
    fn native_identity_lookups_are_scoped_to_the_terminal_agent() {
        let registry = registry();
        let db = binding_db();
        let codex = ingested_native(&db, AgentTool::Codex, "same-native");
        let claude = ingested_native(&db, AgentTool::ClaudeCode, "same-native");
        let codex_terminal =
            identity_terminal(&registry, AgentTool::Codex, Some("same-native"), None);
        let claude_terminal =
            identity_terminal(&registry, AgentTool::ClaudeCode, Some("same-native"), None);
        let pi_terminal = identity_terminal(&registry, AgentTool::Pi, Some("same-native"), None);
        attach_fixture_paths(&db);
        registry.bind_discovered(&db);
        assert_eq!(
            registry
                .attach(&codex_terminal)
                .unwrap()
                .summary
                .session_id
                .as_deref(),
            Some(codex.id.as_str())
        );
        assert_eq!(
            registry
                .attach(&claude_terminal)
                .unwrap()
                .summary
                .session_id
                .as_deref(),
            Some(claude.id.as_str())
        );
        let expected_pi = registry.attach(&pi_terminal).unwrap().summary;
        registry.finish_native_binding(&db, &expected_pi, "same-native", &codex);
        assert!(registry
            .attach(&pi_terminal)
            .unwrap()
            .summary
            .session_id
            .is_none());
    }

    #[test]
    fn native_notifications_and_delayed_lookups_cannot_resurrect_a_closed_terminal() {
        let registry = registry();
        let db = binding_db();
        let session = ingested_native(&db, AgentTool::Pi, "native-a");
        let terminal = identity_terminal(&registry, AgentTool::Pi, Some("native-a"), None);
        let pending_lookup = registry.attach(&terminal).unwrap().summary;
        assert!(registry.close(&terminal).is_some());
        registry.finish_native_binding(&db, &pending_lookup, "native-a", &session);
        assert!(registry
            .report_native_identity(&db, &terminal, &native_event("native-a"))
            .is_none());
        attach_fixture_paths(&db);
        registry.bind_discovered(&db);
        assert!(registry.attach(&terminal).is_err());
        assert!(registry.list().is_empty());
        assert!(registry.for_session(&session.id).is_none());
    }

    #[test]
    fn resume_reservation_is_exclusive_and_released_on_drop() {
        let registry = registry();
        let start = std::sync::Barrier::new(8);
        let claimed = std::sync::Barrier::new(8);
        let results = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    let registry = &registry;
                    let start = &start;
                    let claimed = &claimed;
                    scope.spawn(move || {
                        start.wait();
                        let reservation = registry.reserve_resume("same-session");
                        claimed.wait();
                        reservation.is_ok()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(results.into_iter().filter(|claimed| *claimed).count(), 1);
        let claim = registry.reserve_resume("same-session").unwrap();
        assert!(registry.reserve_resume("another-session").is_ok());
        assert!(registry.reserve_resume("same-session").is_err());
        drop(claim);
        assert!(registry.reserve_resume("same-session").is_ok());
    }

    #[test]
    fn retained_terminals_are_ordered_but_only_live_ones_can_continue() {
        let registry = registry();
        let older = identity_terminal(&registry, AgentTool::Codex, Some("native"), Some("session"));
        let newer = identity_terminal(&registry, AgentTool::Codex, Some("native"), Some("session"));
        {
            let records = registry.records.lock().unwrap();
            records[&older].lock().unwrap().summary.created_at = "2026-10-08T00:00:00Z".into();
            let mut record = records[&newer].lock().unwrap();
            record.summary.created_at = "2026-10-08T01:00:00Z".into();
            record.summary.live = false;
            record.scrollback.push(b"retained output");
        }
        let listed = registry.list();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].terminal_id, newer);
        assert!(!listed[0].live);
        assert_eq!(listed[1].terminal_id, older);
        assert!(listed[1].live);
        assert_eq!(registry.for_session("session").unwrap().terminal_id, older);
        assert!(registry.has_live("session"));
        let snapshot = registry.attach(&newer).unwrap();
        assert!(!snapshot.summary.live);
        assert!(!snapshot.scrollback.is_empty());
        registry.records.lock().unwrap()[&older]
            .lock()
            .unwrap()
            .summary
            .live = false;
        assert!(registry.for_session("session").is_none());
        assert!(registry.reserve_resume("session").is_ok());
    }

    #[test]
    fn session_deletion_removes_only_its_terminals_after_successful_commit() {
        let db = binding_db();
        let registry = TerminalRegistry::new(None);
        let a = ingested_native(&db, AgentTool::Codex, "delete-a");
        let b = ingested_native(&db, AgentTool::Codex, "keep-b");
        let live = identity_terminal(&registry, AgentTool::Codex, Some("delete-a"), Some(&a.id));
        let exited = identity_terminal(&registry, AgentTool::Codex, Some("delete-a"), Some(&a.id));
        registry.records.lock().unwrap()[&exited]
            .lock()
            .unwrap()
            .summary
            .live = false;
        let keep = identity_terminal(&registry, AgentTool::Codex, Some("keep-b"), Some(&b.id));
        let mail = db
            .mailbox_send(&a.id, None, "retained until deletion commits")
            .unwrap();
        // Unarchived deletion fails without dropping a terminal or its output.
        assert!(registry
            .with_session_removal(&a.id, || crate::lifecycle::permanently_delete_session(
                &db, &a.id
            ))
            .is_err());
        assert_eq!(registry.list().len(), 3);
        assert_eq!(
            db.mailbox_read(&a.id, &mail.id).unwrap().body,
            "retained until deletion commits"
        );
        crate::lifecycle::archive_session(&db, &a.id).unwrap();
        let (outcome, removed) = registry
            .with_session_removal(&a.id, || {
                crate::lifecycle::permanently_delete_session(&db, &a.id)
            })
            .unwrap();
        assert!(outcome.purged);
        assert_eq!(removed.len(), 2);
        assert!(removed.contains(&live) && removed.contains(&exited));
        assert!(db.get_session(&a.id).unwrap().is_none());
        assert!(registry.attach(&live).is_err() && registry.attach(&exited).is_err());
        assert!(registry.attach(&keep).unwrap().summary.live);
        assert!(db.get_session(&b.id).unwrap().is_some());
        assert!(db.mailbox_read(&a.id, &mail.id).is_err());
        // Rediscovering the same native identity cannot resurrect deleted work.
    }

    #[test]
    fn chat_switch_requires_the_reviewed_idle_turn_and_empty_managed_input() {
        use activity::ActivityState::*;
        let registry = registry();
        let terminal =
            identity_terminal(&registry, AgentTool::Codex, Some("native"), Some("session"));
        let record = registry.records.lock().unwrap()[&terminal].clone();
        let (expected, guard) = {
            let mut r = record.lock().unwrap();
            r.summary.activity.state = Idle;
            r.notification.managed = true;
            (
                r.summary.clone(),
                IdleReconnect {
                    identity_revision: r.summary.identity_revision,
                    activity_revision: r.summary.activity.revision,
                    input_revision: r.notification.input_revision,
                },
            )
        };
        let restart = |check| registry.reserve_reconnect(&expected, "session", Some(check));
        for state in [Unknown, Waiting, Working, Interrupted, Failed] {
            record.lock().unwrap().summary.activity.state = state;
            assert!(restart(guard).is_err());
        }
        record.lock().unwrap().summary.activity.state = Idle;
        for stale in [
            IdleReconnect {
                identity_revision: guard.identity_revision + 1,
                ..guard
            },
            IdleReconnect {
                activity_revision: guard.activity_revision + 1,
                ..guard
            },
            IdleReconnect {
                input_revision: guard.input_revision + 1,
                ..guard
            },
        ] {
            assert!(restart(stale).is_err());
        }
        record.lock().unwrap().notification.manual_input = true;
        assert!(restart(guard).is_err());
        record.lock().unwrap().notification.manual_input = false;
        record.lock().unwrap().notification.managed = false;
        assert!(restart(guard).is_err());
        record.lock().unwrap().notification.managed = true;
        let other = identity_terminal(&registry, AgentTool::Codex, Some("native"), Some("session"));
        assert!(restart(guard).is_err());
        assert!(registry.attach(&terminal).unwrap().summary.live);
        assert!(registry.attach(&other).unwrap().summary.live);
        registry.records.lock().unwrap().remove(&other);
        let _claim = restart(guard).unwrap();
        assert!(!registry.attach(&terminal).unwrap().summary.live);
    }

    #[test]
    fn reconnect_stops_all_bound_terminals_preserves_other_sessions_and_can_be_retried() {
        let registry = registry();
        let old = identity_terminal(&registry, AgentTool::Codex, Some("native"), Some("session"));
        let other = identity_terminal(&registry, AgentTool::Codex, Some("native"), Some("session"));
        let unrelated = identity_terminal(
            &registry,
            AgentTool::Codex,
            Some("other-native"),
            Some("other-session"),
        );
        let expected = registry.attach(&old).unwrap().summary;
        let claim = registry
            .reserve_reconnect(&expected, "session", None)
            .unwrap();
        assert!(!registry.attach(&old).unwrap().summary.live);
        assert!(!registry.attach(&other).unwrap().summary.live);
        assert!(registry.attach(&unrelated).unwrap().summary.live);
        assert!(registry.for_session("session").is_none());
        assert!(registry
            .reserve_reconnect(&expected, "session", None)
            .is_err());
        assert!(registry.reserve_resume("session").is_err());
        drop(claim);
        // Failed spawn drops the claim, retaining the exited terminal for retry.
        let retry = registry
            .reserve_reconnect(&expected, "session", None)
            .unwrap();
        drop(retry);
        assert!(registry.attach(&old).is_ok());
    }

    #[test]
    fn reconnect_refuses_a_stale_identity_without_stopping_the_new_session() {
        let registry = registry();
        let db = binding_db();
        let a = ingested_native(&db, AgentTool::Codex, "native-a");
        let b = ingested_native(&db, AgentTool::Codex, "native-b");
        let id = identity_terminal(&registry, AgentTool::Codex, Some("native-a"), Some(&a.id));
        let expected = registry.attach(&id).unwrap().summary;
        registry.report_native_identity(&db, &id, &native_event("native-b"));
        assert!(registry.reserve_reconnect(&expected, &a.id, None).is_err());
        let current = registry.attach(&id).unwrap().summary;
        assert!(current.live);
        assert_eq!(current.session_id.as_deref(), Some(b.id.as_str()));
        assert!(registry.reserve_resume(&a.id).is_ok());
    }

    #[test]
    fn scrollback_push_evicts_oldest_beyond_cap() {
        let mut sb = Scrollback::default();
        sb.push(&[1, 2, 3]);
        assert_eq!(sb.bytes(), vec![1, 2, 3]);
        assert_eq!(sb.output_offset, 3);
        // A single chunk larger than the cap keeps only its tail.
        let big: Vec<u8> = (0..SCROLLBACK_CAP + 10).map(|i| i as u8).collect();
        sb.push(&big);
        assert_eq!(sb.len(), SCROLLBACK_CAP);
        assert_eq!(sb.bytes()[0], 10_u8);
        assert_eq!(sb.output_offset, (SCROLLBACK_CAP + 13) as u64);
        // Eviction across multiple chunks must not reset the stream boundary.
        sb.push(&[42, 43]);
        assert_eq!(sb.output_offset, (SCROLLBACK_CAP + 15) as u64);
        assert_eq!(sb.len(), SCROLLBACK_CAP);
        assert_eq!(sb.bytes()[SCROLLBACK_CAP - 2..], [42, 43]);
    }

    #[cfg(windows)]
    #[test]
    fn terminal_conpty_launch_runs_without_opening_the_terminal_page() {
        let registry = registry();
        let cmd = AgentToolCommand {
            program: "cmd.exe".into(),
            args: vec!["/c".into(), "echo NOENDING_CONPTY_READY".into()],
            cwd: None,
        };
        let outcome = spawn_embedded(&cmd, &target(&registry, "s-conpty")).unwrap();
        let id = outcome.terminal_id;
        struct Cleanup<'a>(&'a TerminalRegistry);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                self.0.kill_all();
            }
        }
        let _cleanup = Cleanup(&registry);
        until("command output and exit without frontend replies", || {
            let snapshot = registry.attach(&id).ok()?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .ok()?;
            (snapshot.summary.exit_code == Some(0)
                && String::from_utf8_lossy(&bytes).contains("NOENDING_CONPTY_READY"))
            .then_some(())
        });
    }

    #[cfg(unix)]
    #[test]
    fn terminal_exit_preserves_scrollback_and_refuses_writes() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("worker-started");
        let mut cmd = sh("touch worker-started; printf 'hello-pty'; exit 7");
        cmd.cwd = Some(dir.path().to_owned());
        let target = target(&registry, "s-exit");
        let refused = spawn_guarded(&cmd, &target, || Err(other("dispatch cancelled")));
        assert!(
            matches!(refused, Err(crate::error::AppError::Other(e)) if e=="dispatch cancelled")
        );
        assert!(!marker.exists());
        assert!(registry.list().is_empty());
        let mut claimed = false;
        let outcome = spawn_guarded(&cmd, &target, || {
            assert!(!marker.exists());
            claimed = true;
            Ok(())
        })
        .unwrap();
        let id = outcome.terminal_id.clone();

        until("terminal to report exit", || {
            registry.attach(&id).ok().filter(|s| !s.summary.live)
        });
        let snap = registry.attach(&id).unwrap();
        assert!(claimed && marker.exists());
        assert_eq!(snap.summary.exit_code, Some(7));
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&snap.scrollback)
            .unwrap();
        let replayed = String::from_utf8_lossy(&decoded);
        assert!(
            replayed.contains("hello-pty"),
            "scrollback must replay after exit, got: {replayed:?}"
        );
        let err = registry.write(&id, "x").unwrap_err();
        assert!(err.to_string().contains("已退出"));
    }

    #[cfg(unix)]
    #[test]
    fn terminal_input_preserves_binary_mouse_bytes_and_utf8_text() {
        let registry = registry();
        let outcome = spawn_embedded(
            &sh("stty raw -echo; printf 'INPUT_READY'; dd bs=1 count=9 2>/dev/null | od -An -tx1"),
            &target(&registry, "s-bytes"),
        )
        .unwrap();
        let id = outcome.terminal_id;
        let output = || {
            let snapshot = registry.attach(&id).ok()?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .ok()?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        };
        until("raw-mode PTY", || {
            output().filter(|s| s.contains("INPUT_READY"))
        });
        let status = registry.notification_state(&id).unwrap();
        let db = binding_db();
        registry
            .set_managed(&db, &id, status.identity_revision, false)
            .unwrap();
        assert!(crate::workspace::dispatch::unmanaged(&db.read(), "s-bytes"));
        assert!(registry.write_binary(&id, "你").is_err());
        registry
            .write_binary(&id, "\u{1b}[M\u{80}\u{c8}\u{ff}")
            .unwrap();
        registry.write(&id, "你").unwrap();
        let dump = until("PTY byte dump", || output().filter(|s| s.contains("a0")));
        until("PTY exit", || {
            registry.attach(&id).ok().filter(|s| !s.summary.live)
        });
        assert!(!crate::workspace::dispatch::unmanaged(
            &db.read(),
            "s-bytes"
        ));
        let hex: Vec<_> = dump
            .strip_prefix("INPUT_READY")
            .unwrap()
            .split_whitespace()
            .collect();
        assert_eq!(hex, ["1b", "5b", "4d", "80", "c8", "ff", "e4", "bd", "a0"]);
    }

    #[cfg(unix)]
    #[test]
    fn terminal_exports_xterm_colors_and_its_own_id_to_agent_child_processes() {
        let registry = registry();
        let outcome = spawn_embedded(
            &sh(r#"sh -c 'printf "term=%s;color=%s;disabled=%s;caller=%s" "$TERM" "$COLORTERM" "${NO_COLOR-unset}" "$NOENDING_TERMINAL_ID"'"#),
            &target(&registry, "s-term"),
        )
        .unwrap();
        let id = outcome.terminal_id;
        until("terminal environment output", || {
            let snapshot = registry.attach(&id).ok()?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot.scrollback)
                .ok()?;
            String::from_utf8_lossy(&bytes)
                .contains(&format!(
                    "term=xterm-256color;color=truecolor;disabled=unset;caller={id}"
                ))
                .then_some(())
        });
    }

    #[cfg(unix)]
    #[test]
    fn embedded_pi_skips_its_startup_version_probe() {
        let registry = registry();
        let mut launch = target(&registry, "s-pi-update");
        launch.agent = AgentTool::Pi;
        let id = spawn_embedded(
            &sh(r#"printf "pi-version-check=%s" "$PI_SKIP_VERSION_CHECK""#),
            &launch,
        )
        .unwrap()
        .terminal_id;
        until("Pi version check override", || {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(registry.attach(&id).ok()?.scrollback)
                .ok()?;
            String::from_utf8_lossy(&bytes)
                .contains("pi-version-check=1")
                .then_some(())
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_managed_spawn_preserves_a_live_terminal_and_manages_its_replacement() {
        let registry = registry();
        let live = spawn_embedded(&sh("sleep 30"), &target(&registry, "s-two")).unwrap();
        let live_id = live.terminal_id.as_str();
        let current = registry.notification_state(live_id).unwrap();
        assert!(current.managed);
        registry
            .set_managed(&binding_db(), live_id, current.identity_revision, false)
            .unwrap();
        assert!(spawn_embedded(&sh("sleep 30"), &target(&registry, "s-two")).is_err());
        assert_eq!(registry.for_session("s-two").unwrap().terminal_id, live_id);
        assert!(!registry.notification_state(live_id).unwrap().managed);
        assert_eq!(registry.list().len(), 1);
        registry.close(live_id).unwrap();
        let replacement = spawn_embedded(&sh("sleep 30"), &target(&registry, "s-two")).unwrap();
        let replacement_id = replacement.terminal_id.as_str();
        assert_eq!(
            registry.for_session("s-two").unwrap().terminal_id,
            replacement_id
        );
        assert!(registry.notification_state(replacement_id).unwrap().managed);
        assert!(registry.write(replacement_id, "人工输入").is_err());
        registry.close(replacement_id).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_prespecified_id_binds_at_discovery() {
        let registry = registry();
        let mut cmd = sh("sleep 30");
        cmd.cwd = Some(std::path::PathBuf::from("/tmp"));
        let outcome = spawn_embedded(
            &cmd,
            &EmbeddedTarget {
                user_initiated: false,
                registry: &registry,
                session_id: None,
                launch_agent_id: None,
                require_cwd: false,
                root_native_session_id: Some("root-born-identity"),
                agent: AgentTool::Pi,
            },
        )
        .unwrap();
        let id = outcome.terminal_id.clone();

        let root = std::env::temp_dir().join(format!(
            "noending-term-prespec-{}",
            crate::storage::new_id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let db = crate::storage::Db::open(&root.join("db.sqlite")).unwrap();
        let (session_id, _) = db
            .upsert_logical_session(
                AgentTool::Pi,
                "root-born-identity",
                None,
                Some("出生即有身份"),
                Some("/tmp"),
                None,
                None,
                None,
                None,
                "pi",
                "/tmp/fake-session.jsonl",
                &serde_json::json!({}),
            )
            .unwrap();

        attach_fixture_paths(&db);
        registry.bind_discovered(&db);

        let bound = registry
            .for_session(&session_id)
            .expect("bound by exact id");
        assert_eq!(bound.terminal_id, id);
        assert!(registry.has_live(&session_id));
        registry.kill_all();
    }

    #[cfg(unix)]
    #[test]
    fn a_running_terminal_can_be_resized_then_closed() {
        let registry = registry();
        let outcome = spawn_embedded(
            &sh("sleep 30"),
            &EmbeddedTarget {
                user_initiated: false,
                registry: &registry,
                session_id: Some("s-live"),
                launch_agent_id: None,
                require_cwd: false,
                root_native_session_id: None,
                agent: AgentTool::Codex,
            },
        )
        .unwrap();
        let id = outcome.terminal_id.clone();
        assert!(registry.has_live("s-live"));

        registry.resize(&id, 120, 40).unwrap();
        let snap = registry.attach(&id).unwrap();
        assert_eq!((snap.cols, snap.rows), (120, 40));
        registry.close(&id).expect("closed");

        assert!(!registry.has_live("s-live"));
        assert!(registry.list().iter().all(|t| t.terminal_id != id));
        assert!(registry.for_session("s-live").is_none());
        assert!(registry.attach(&id).is_err());
        assert!(registry.close(&id).is_none(), "closing twice is a no-op");
    }
    struct ReminderWriter(std::sync::Arc<Mutex<Vec<u8>>>, bool);
    impl std::io::Write for ReminderWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.1 {
                return Err(std::io::Error::other("fixture disconnected"));
            }
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    pub(super) fn mailbox_terminal(
        agent: AgentTool,
    ) -> (
        TerminalRegistry,
        crate::storage::Db,
        String,
        String,
        std::sync::Arc<Mutex<Vec<u8>>>,
    ) {
        let registry = registry();
        let db = binding_db();
        let session = ingested_native(&db, agent, "mailbox-native");
        let terminal =
            identity_terminal(&registry, agent, Some("mailbox-native"), Some(&session.id));
        let bytes = std::sync::Arc::new(Mutex::new(Vec::new()));
        registry.records.lock().unwrap()[&terminal]
            .lock()
            .unwrap()
            .writer = Some(std::sync::Arc::new(Mutex::new(Box::new(ReminderWriter(
            bytes.clone(),
            false,
        )))));
        let mut event = native_event("mailbox-native");
        event.source = Some("startup".into());
        event.activity = Some(activity::ActivitySignal {
            state: activity::ActivityState::Idle,
            turn_id: None,
            starts_turn: false,
        });
        registry.report_native_identity(&db, &terminal, &event);
        registry.initialize_mailboxes(&db).unwrap();
        (registry, db, terminal, session.id, bytes)
    }

    #[test]
    fn service_changes_allow_active_turns_but_preserve_in_flight_writes() {
        use activity::{ActivitySignal, ActivityState::*};
        let (registry, db, id, _, _) = mailbox_terminal(AgentTool::Codex);
        let counts = || {
            let (live, busy) = registry.terminal_snapshot().unwrap();
            (live.len(), busy)
        };
        let notify = |state, turn: &str| {
            let mut event = native_event("mailbox-native");
            event.activity = Some(ActivitySignal {
                state,
                turn_id: Some(turn.into()),
                starts_turn: state == Working,
            });
            registry.report_native_identity(&db, &id, &event);
        };
        assert_eq!(counts(), (1, 0));
        let peer = identity_terminal(&registry, AgentTool::Codex, None, None);
        assert_eq!(
            registry.terminal_snapshot().unwrap(),
            (BTreeSet::from([id.clone(), peer.clone()]), 0)
        );
        registry.close(&peer).unwrap();
        assert_eq!(
            registry.terminal_snapshot().unwrap().0,
            BTreeSet::from([id.clone()])
        );
        let record = registry.records.lock().unwrap()[&id].clone();
        record.lock().unwrap().notification.writing = true;
        assert_eq!(counts(), (1, 1));
        record.lock().unwrap().notification.writing = false;
        registry.request_reminder(&id).unwrap();
        assert_eq!(counts(), (1, 0));
        notify(Working, "1");
        assert_eq!(counts(), (1, 0));
        notify(Waiting, "1");
        assert_eq!(counts(), (1, 0));
        notify(Completed, "1");
        assert_eq!(counts(), (1, 0));
        // Exercise the PTY's own queue while working. A send to an idle
        // Codex requires a verified native worker and its turn receipt.
        notify(Working, "busy");
        let identity = registry.notification_state(&id).unwrap().identity_revision;
        for _ in 0..2 {
            registry
                .send_terminal_message(
                    &db,
                    &id,
                    identity,
                    "queued",
                    messaging::MessageDelivery::Queue,
                )
                .unwrap();
        }
        // Neither queued inputs nor active turns block a restart.
        assert_eq!(counts(), (1, 0));
        notify(Working, "2");
        assert_eq!(counts(), (1, 0));
        notify(Completed, "2");
        assert_eq!(counts(), (1, 0));
        notify(Working, "3");
        notify(Completed, "3");
        assert_eq!(counts(), (1, 0));
        // Possible draft bytes must not turn a completed terminal into a
        // busy one. Checking for shutdown must not grant managed input.
        registry.write(&id, "draft").unwrap();
        let draft = registry.notification_state(&id).unwrap();
        assert!(!draft.managed && draft.draft_revision.is_some());
        assert_eq!(counts(), (1, 0));
        assert!(registry.set_managed(&db, &id, identity, true).is_err());
        assert_eq!(
            registry.notification_state(&id).unwrap().draft_revision,
            draft.draft_revision
        );
        notify(Working, "4");
        assert_eq!(counts(), (1, 0));
        notify(Waiting, "4");
        assert_eq!(counts(), (1, 0));
        for state in [Failed, Interrupted, Unknown, Idle, Completed] {
            notify(state, "4");
            assert_eq!(record.lock().unwrap().summary.activity.state, state);
            assert_eq!(counts(), (1, 0));
        }
        registry.close(&id).unwrap();
        assert_eq!(counts(), (0, 0));
    }

    #[cfg(unix)]
    #[test]
    fn initial_identity_preserves_default_management_and_early_takeover() {
        for takeover in [true, false] {
            let registry = registry();
            let db = binding_db();
            let mut target = target(&registry, "start");
            target.session_id = None;
            target.root_native_session_id = None;
            let id = spawn_embedded(&sh("sleep 30"), &target)
                .unwrap()
                .terminal_id;
            let initial = registry.notification_state(&id).unwrap();
            assert!(initial.managed);
            if takeover {
                registry
                    .set_managed(&db, &id, initial.identity_revision, false)
                    .unwrap();
            }
            ingested_native(&db, target.agent, "fresh");
            registry.report_native_identity(&db, &id, &native_event("fresh"));
            let bound = registry.notification_state(&id).unwrap();
            let session = bound.session_id.as_deref().unwrap();
            assert_eq!(bound.managed, !takeover);
            assert_eq!(
                crate::workspace::dispatch::unmanaged(&db.read(), session),
                takeover
            );
            registry.close(&id).unwrap();
            assert!(!crate::workspace::dispatch::unmanaged(&db.read(), session));
        }
    }

    #[test]
    fn automatic_mail_and_schedules_share_managed_queue_rules() {
        use activity::ActivityState::*;
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
        let terminal = registry.for_session(&session).unwrap();
        let schedule = || {
            db.tx(|c| {
                crate::storage::mailbox::insert_notice(
                    c,
                    &session,
                    &crate::storage::new_id(),
                    "核对任务",
                )
            })
            .unwrap()
        };
        registry
            .set_managed(&db, &id, terminal.identity_revision, true)
            .unwrap();
        assert!(registry.write(&id, "人工输入").is_err());

        let mut event = native_event("mailbox-native");
        for state in [Working, Waiting, Unknown, Idle, Completed] {
            event.activity = Some(activity::ActivitySignal {
                state,
                turn_id: None,
                starts_turn: state == Working,
            });
            registry.report_native_identity(&db, &id, &event);
            db.mailbox_send(&session, None, "来信").unwrap();
            schedule();
            bytes.lock().unwrap().clear();
            registry.check_mailboxes(&db).unwrap();
            registry.check_mailboxes(&db).unwrap();
            let eligible = matches!(state, Idle | Completed);
            let expected = if eligible {
                format!("\x1b[200~{EXPECTED_INCOMING_MAIL_REMINDER}\x1b[201~\t")
            } else {
                String::new()
            };
            assert_eq!(&*bytes.lock().unwrap(), expected.as_bytes(), "{state:?}");
        }
        registry
            .set_managed(&db, &id, terminal.identity_revision, false)
            .unwrap();
        assert!(registry.write(&id, "人工输入").is_ok());
        bytes.lock().unwrap().clear();
        schedule();
        registry.check_mailboxes(&db).unwrap();
        assert!(bytes.lock().unwrap().is_empty());
    }

    const EXPECTED_INCOMING_MAIL_REMINDER: &str = "📩";

    /// Observe the input at the child end of ConPTY, including control keys
    /// which a successful write to the master alone cannot verify.
    #[cfg(windows)]
    #[test]
    fn managed_conpty_delivers_mail_and_schedules_without_a_viewer() {
        for (agent, submit) in [
            (AgentTool::Codex, "\t"),
            (AgentTool::ClaudeCode, "\x18\r"),
            (AgentTool::Pi, "\x11"),
        ] {
            let db = binding_db();
            let session = ingested_native(&db, agent, "managed");
            let registry = registry();
            let _cleanup = ConptyCleanup(&registry);
            registry.initialize_mailboxes(&db).unwrap();
            let mut target = target(&registry, &session.id);
            target.agent = agent;
            target.root_native_session_id = Some("managed");
            let expected = format!("\x1b[200~{EXPECTED_INCOMING_MAIL_REMINDER}\x1b[201~{submit}");
            let cmd = AgentToolCommand {
                program: "node".into(),
                args: vec![
                    "-e".into(),
                    r#"const expected = Buffer.from(process.argv[1], 'base64');
                       let input = Buffer.alloc(0);
                       process.stdin.setRawMode(true);
                       process.stdin.on('data', chunk => {
                         input = Buffer.concat([input, chunk]);
                         if (!input.equals(expected.subarray(0, input.length))) process.exit(2);
                         if (input.equals(expected)) process.exit(0);
                       });
                       process.stdout.write('\x1b[?2004hREADY-' + process.env.NOENDING_TERMINAL_ID);"#.into(),
                    base64::engine::general_purpose::STANDARD.encode(expected),
                ],
                cwd: None,
            };
            let id = spawn_embedded(&cmd, &target).unwrap().terminal_id;
            until_for("managed child ready", PROCESS_STARTUP, || {
                let snapshot = registry.attach(&id).unwrap();
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(snapshot.scrollback)
                    .unwrap();
                let output = String::from_utf8_lossy(&bytes);
                assert!(
                    snapshot.summary.live,
                    "{agent:?} exited before READY, exit={:?}, output={output:?}",
                    snapshot.summary.exit_code
                );
                output.contains(&format!("READY-{id}")).then_some(())
            });
            // READY only confirms raw input. A managed session needs an idle
            // hook before the registry may type a reminder on its behalf.
            let mut event = native_event("managed");
            event.activity = Some(activity::ActivitySignal {
                state: activity::ActivityState::Idle,
                turn_id: None,
                starts_turn: false,
            });
            if agent == AgentTool::Pi {
                event.source = Some("startup".into());
            }
            registry.report_native_identity(&db, &id, &event);
            assert!(registry.write(&id, "人工输入").is_err());
            db.mailbox_send(&session.id, None, "来信").unwrap();
            db.tx(|c| {
                crate::storage::mailbox::insert_notice(c, &session.id, "schedule:1", "核对任务")
            })
            .unwrap();
            registry.check_mailboxes(&db).unwrap();
            let exit = until("managed child exit", || {
                registry.attach(&id).ok()?.summary.exit_code
            });
            assert_eq!(exit, 0, "{agent:?}");
        }
    }

    const EXPECTED_MANUAL_MAIL_REMINDER: &str = "用 NoEnding 查收未读信件，核对来源并处理。";

    #[test]
    fn pi_late_startup_cannot_clear_a_live_turn_or_rebind() {
        use activity::{ActivitySignal, ActivityState::*};
        let registry = registry();
        let db = binding_db();
        let session = ingested_native(&db, AgentTool::Pi, "original");
        let id = identity_terminal(
            &registry,
            AgentTool::Pi,
            Some("original"),
            Some(&session.id),
        );
        let mut event = native_event("original");
        event.source = Some("agent_start".into());
        event.activity = Some(ActivitySignal {
            state: Working,
            starts_turn: true,
            turn_id: None,
        });
        registry.report_native_identity(&db, &id, &event);
        event.source = Some("startup".into());
        event.activity = Some(ActivitySignal {
            state: Idle,
            starts_turn: false,
            turn_id: None,
        });
        registry.report_native_identity(&db, &id, &event);
        event.native_id = "late".into();
        registry.report_native_identity(&db, &id, &event);
        assert_eq!(
            registry.for_session(&session.id).unwrap().activity.state,
            Working
        );
    }

    #[test]
    fn manual_takeover_blocks_dispatch_only_until_the_terminal_closes() {
        use crate::workspace::{dispatch, task_space};
        let (_dir, db, _) = dispatch::tests::fixture();
        let registry = registry();
        let native = new_id();
        db.write()
            .execute(
                "UPDATE sessions SET root_native_session_id=? WHERE id='x'",
                [&native],
            )
            .unwrap();
        let id = identity_terminal(&registry, AgentTool::Codex, Some(&native), Some("x"));
        let revision = registry.for_session("x").unwrap().identity_revision;
        registry.set_managed(&db, &id, revision, true).unwrap();
        registry.set_managed(&db, &id, revision, false).unwrap();
        let result = task_space::write(
            &db,
            Some("s"),
            "task_assign",
            &serde_json::json!({
                "task_id":"t","assignments":[{"item_id":"i","project_id":"p","instruction":"check"}]
            }),
            &new_id(),
        )
        .unwrap();
        let mid = result["assignments"][0]["message_id"].as_str().unwrap();
        assert!(!dispatch::tests::peer_visible(&db, "x"));
        assert!(dispatch::automatic::test_bind(&db, mid, "x").is_err());

        registry.close(&id).unwrap();
        assert!(dispatch::tests::peer_visible(&db, "x"));
        dispatch::automatic::test_bind(&db, mid, "x").unwrap();
        let order = dispatch::next(&db).unwrap().unwrap();
        assert_eq!(order.target_session_id, "x");
        assert_eq!(order.native_id, native);
        dispatch::claim(&db, &order, true).unwrap();
    }

    #[test]
    fn dispatch_requires_verified_idle_and_no_draft_and_only_submits_once() {
        use crate::workspace::dispatch;
        use activity::ActivityState::*;
        let (_dir, db, args) = dispatch::tests::fixture();
        // Exercise the keyboard path with a tool that actually uses it.
        db.write()
            .execute(
                "UPDATE sessions SET agent_tool='claude_code' WHERE id='x'",
                [],
            )
            .unwrap();
        let mut inbox = notifications::Delivery::open(&db).unwrap();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        let registry = registry();
        let session = d.target_session_id.clone();
        let id = identity_terminal(
            &registry,
            AgentTool::ClaudeCode,
            Some(&d.native_id),
            Some(&session),
        );
        let terminal = registry.for_session(&session).unwrap();
        let record = registry.records.lock().unwrap()[&id].clone();
        let bytes = std::sync::Arc::new(Mutex::new(Vec::new()));
        record.lock().unwrap().writer = Some(std::sync::Arc::new(Mutex::new(Box::new(
            ReminderWriter(bytes.clone(), false),
        ))));
        let denied = || {
            assert!(registry
                .submit_work(&db, &terminal, &d, || panic!("unsafe claim"))
                .unwrap()
                .is_none())
        };
        registry
            .set_managed(&db, &id, terminal.identity_revision, true)
            .unwrap();
        for state in [Unknown, Working, Waiting, Interrupted, Failed] {
            record.lock().unwrap().summary.activity.state = state;
            denied();
        }
        record.lock().unwrap().summary.activity.state = Idle;
        record.lock().unwrap().notification.mark_manual_input(None);
        denied();
        registry
            .set_managed(&db, &id, terminal.identity_revision, false)
            .unwrap();
        assert!(dispatch::unmanaged(&db.read(), &session));
        denied();
        assert!(bytes.lock().unwrap().is_empty());
        let draft = registry.notification_state(&id).unwrap().draft_revision;
        registry
            .set_managed_with_confirmation(&db, &id, terminal.identity_revision, true, draft)
            .unwrap();
        assert!(!dispatch::unmanaged(&db.read(), &session));
        assert!(registry
            .submit_work(&db, &terminal, &d, || dispatch::claim(&db, &d, false))
            .unwrap()
            .is_some());
        denied();
        let expected =
            messaging::paste_frame(AgentTool::ClaudeCode, &d.instruction, cfg!(windows)) + "\x18\r";
        dispatch::finish(&db, &d.id, "delivered", "test").unwrap();
        assert!(db
            .mailbox_read(&session, &d.message_id)
            .unwrap()
            .body
            .contains("核对"));
        assert!(inbox.collect(&db).unwrap().is_empty());
        assert!(notifications::hint_candidates(&db, &session)
            .unwrap()
            .is_empty());
        registry.check_mailboxes(&db).unwrap();
        let mut reopened = notifications::Delivery::open(&db).unwrap();
        assert!(reopened.collect(&db).unwrap().is_empty());
        let ordinary = db.mailbox_send(&session, None, "普通来信").unwrap();
        let reply = db
            .report_for_test(
                &session,
                &d.message_id,
                "已核实",
                crate::mailbox::Feedback::Review,
            )
            .unwrap();
        let batches = reopened.collect(&db).unwrap();
        assert_eq!(batches[&session], [ordinary.id]);
        assert_eq!(batches["s"], [reply.id]);
        assert_eq!(&*bytes.lock().unwrap(), expected.as_bytes());
    }

    #[test]
    fn simultaneous_order_and_mail_share_one_reminder_with_a_bounded_hold() {
        use crate::workspace::dispatch;
        let (_dir, db, args) = dispatch::tests::fixture();
        let registry = registry();
        registry.initialize_mailboxes(&db).unwrap();
        db.tx(|tx| dispatch::change(tx, "s", "dispatch_create", &args))
            .unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        let session = &d.target_session_id;
        dispatch::claim(&db, &d, false).unwrap();
        db.mailbox_send(session, None, "during dispatch").unwrap();
        db.tx(|tx| crate::storage::mailbox::insert_notice(tx, session, "schedule:test", "timer"))
            .unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert!(notifications::hint_candidates(&db, session)
            .unwrap()
            .is_empty());
        db.write()
            .execute(
                "UPDATE dispatches SET attempted_at=datetime('now','-61 seconds') WHERE id=?",
                [&d.id],
            )
            .unwrap();
        assert_eq!(
            notifications::hint_candidates(&db, session).unwrap().len(),
            2
        );
        let result = crate::mailbox::receive::batch(&db, session, "one").unwrap();
        assert_eq!(result["items"].as_array().unwrap().len(), 3);
        registry.check_mailboxes(&db).unwrap();
        assert!(notifications::hint_candidates(&db, session)
            .unwrap()
            .is_empty());
        assert_eq!(
            crate::mailbox::receive::batch(&db, session, "next").unwrap()["items"],
            serde_json::json!([])
        );
    }

    #[test]
    fn agy_resume_keeps_early_mail_until_bracketed_paste_is_ready() {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Antigravity);
        let revision = registry.attach(&id).unwrap().summary.identity_revision;
        registry.set_managed(&db, &id, revision, true).unwrap();
        let record = registry.records.lock().unwrap()[&id].clone();
        record.lock().unwrap().notification.agy_paste_prefix = Some(0);
        let letter = db.mailbox_send(&session, None, "private body").unwrap();
        for chunk in [b"".as_slice(), b"\x1b[?9001h\x1b[?2004l", b"\x1b[?20"] {
            assert!(!record
                .lock()
                .unwrap()
                .notification
                .startup_releases_mail(chunk));
            registry.check_mailboxes(&db).unwrap();
            assert!(bytes.lock().unwrap().is_empty());
        }
        let release = |chunk: &[u8]| {
            record
                .lock()
                .unwrap()
                .notification
                .startup_releases_mail(chunk)
        };
        // An undelivered reminder remains queued but does not block service changes.
        assert_eq!(registry.terminal_snapshot().unwrap().1, 0);
        assert!(release(b"04h\x1b[?25h"));
        assert!(!release(b"\x1b[?2004h"));
        // Mail read elsewhere before the retry must not start a new turn.
        db.mailbox_mark(&session, &letter.id, letter.revision, true)
            .unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert!(bytes.lock().unwrap().is_empty());
    }

    #[test]
    fn automatic_reminders_merge_new_mail_and_do_not_wait_for_agent_receipts_or_repeat_old_unread()
    {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
        let identity = registry.attach(&id).unwrap().summary.identity_revision;
        registry.set_managed(&db, &id, identity, true).unwrap();
        let first = db.mailbox_send(&session, None, "private body one").unwrap();
        db.mailbox_send(&session, None, "private body two").unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(
            &*bytes.lock().unwrap(),
            format!("\x1b[200~{EXPECTED_INCOMING_MAIL_REMINDER}\x1b[201~\t").as_bytes()
        );
        assert!(db
            .mailbox_read(&session, &first.id)
            .unwrap()
            .read_at
            .is_none());
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(
            String::from_utf8(bytes.lock().unwrap().clone())
                .unwrap()
                .matches(EXPECTED_INCOMING_MAIL_REMINDER)
                .count(),
            1
        );
        db.mailbox_send(&session, None, "three").unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(
            String::from_utf8(bytes.lock().unwrap().clone())
                .unwrap()
                .matches(EXPECTED_INCOMING_MAIL_REMINDER)
                .count(),
            2
        );
    }
    #[test]
    fn managed_hook_mail_uses_active_identity_and_only_unhandled_arrivals_fall_back() {
        use crate::storage::mailbox::{insert_handoff, LetterFields};
        use activity::{ActivitySignal, ActivityState::*};
        for (agent, source) in [
            (AgentTool::Codex, "PostToolUse"),
            (AgentTool::ClaudeCode, "PostToolUse"),
            (AgentTool::Pi, "mailbox_context"),
            (AgentTool::Antigravity, "PreInvocation"),
        ] {
            let (registry, db, id, session, bytes) = mailbox_terminal(agent);
            let revision = registry.attach(&id).unwrap().summary.identity_revision;
            registry.set_managed(&db, &id, revision, true).unwrap();
            let sender = ingested_native(&db, AgentTool::Codex, "lead").id;
            // A session-originated letter can need attention without requiring a reply.
            let send_notice = |body: &str| {
                let id = new_id();
                let fields = LetterFields::titled("工作提示");
                db.tx(|tx| insert_handoff(tx, &id, &session, Some(&sender), body, &fields))
                    .unwrap();
                id
            };
            let hook = |source: &str, state, starts_turn| {
                let mut event = native_event("mailbox-native");
                event.source = Some(source.into());
                event.activity = Some(ActivitySignal {
                    state,
                    starts_turn,
                    turn_id: Some("current".into()),
                });
                let mut hint = false;
                registry.native_hook(&db, &id, &event, &mut hint);
                hint
            };
            let receive = |request| crate::mailbox::receive::batch(&db, &session, request).unwrap();
            let idle = send_notice("idle notice");
            registry.check_mailboxes(&db).unwrap();
            registry.check_mailboxes(&db).unwrap();
            let wake = std::mem::take(&mut *bytes.lock().unwrap());
            assert_eq!(
                String::from_utf8_lossy(&wake)
                    .matches(EXPECTED_INCOMING_MAIL_REMINDER)
                    .count(),
                1,
                "{agent:?}"
            );
            assert_eq!(receive("idle")["items"][0]["id"], idle);

            assert!(!hook(source, Working, true));
            let first = send_notice("must stay private");
            registry.check_mailboxes(&db).unwrap();
            assert!(!hook("PermissionRequest", Waiting, false));
            for other in ["PostToolUse", "mailbox_context", "PreInvocation"] {
                if other != source {
                    assert!(!hook(other, Working, false), "{agent:?} {other}");
                }
            }
            assert!(hook(source, Working, false), "{agent:?}");
            assert!(!hook(source, Working, false));
            if agent == AgentTool::Pi {
                assert!(hook("mailbox_context_continue", Working, false));
            }
            assert_eq!(db.mailbox_unread(&session).unwrap(), 1);
            registry.check_mailboxes(&db).unwrap();
            assert!(bytes.lock().unwrap().is_empty());
            let mail = receive("hook");
            let item = &mail["items"][0];
            assert_eq!(item["id"], first);
            assert_eq!(item["from"], sender);
            assert_eq!(item["reply_required"], false);
            assert!(item.get("dispatch_id").is_none());
            assert_eq!(item["body"], "must stay private");
            assert_eq!(mail, receive("hook"));
            assert_eq!(db.mailbox_unread(&session).unwrap(), 0);
            assert!(!hook("Stop", Completed, false));
            registry.check_mailboxes(&db).unwrap();
            assert!(bytes.lock().unwrap().is_empty());
            assert!(!hook(source, Working, true));
            if agent == AgentTool::Pi {
                assert!(!hook("mailbox_context_continue", Working, false));
            }
            // A new message replaces the old one without changing the count.
            let second = send_notice("remaining");
            assert!(hook(source, Working, false));
            assert!(!hook(source, Working, false));
            assert!(!hook("Stop", Completed, false));
            registry.check_mailboxes(&db).unwrap();
            let once = bytes.lock().unwrap().clone();
            assert_eq!(once, wake, "{agent:?}");
            assert!(!String::from_utf8_lossy(&once).contains("remaining"));
            registry.check_mailboxes(&db).unwrap();
            assert_eq!(*bytes.lock().unwrap(), once, "{agent:?}");
            assert!(db
                .mailbox_read(&session, &second)
                .unwrap()
                .read_at
                .is_none());

            // A previous, already reminded unread message must not revive a
            // batch that was completely handled while the agent was working.
            assert!(!hook(source, Working, true));
            let third = db.mailbox_send(&session, None, "handled").unwrap();
            assert!(hook(source, Working, false));
            db.mailbox_mark(&session, &third.id, third.revision, true)
                .unwrap();
            assert!(!hook("Stop", Completed, false));
            registry.check_mailboxes(&db).unwrap();
            assert_eq!(*bytes.lock().unwrap(), once);

            db.mailbox_send(&session, None, "take over").unwrap();
            registry.set_managed(&db, &id, revision, false).unwrap();
            assert!(!hook(source, Working, true));
            registry.check_mailboxes(&db).unwrap();
            assert_eq!(*bytes.lock().unwrap(), once);
        }
    }

    #[test]
    fn hook_mail_rejects_a_stale_or_uncredentialed_binding_and_a_closed_terminal() {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
        let revision = registry.attach(&id).unwrap().summary.identity_revision;
        registry.set_managed(&db, &id, revision, true).unwrap();
        let mut event = native_event("mailbox-native");
        event.activity = Some(activity::ActivitySignal {
            state: activity::ActivityState::Working,
            starts_turn: true,
            turn_id: Some("current".into()),
        });
        event.source = Some("PostToolUse".into());
        let current = registry.report_native_identity(&db, &id, &event).unwrap();
        db.mailbox_send(&session, None, "test").unwrap();
        let mut late = event.clone();
        late.activity = Some(activity::ActivitySignal {
            state: activity::ActivityState::Working,
            starts_turn: false,
            turn_id: Some("old".into()),
        });
        let mut hint = false;
        registry.native_hook(&db, &id, &late, &mut hint);
        assert!(!hint);
        let mut other = event.clone();
        other.native_id = "another".into();
        assert!(!registry.hook_mail_hint(&db, &current, &other));
        let mut stale = current.clone();
        stale.identity_revision += 1;
        assert!(!registry.hook_mail_hint(&db, &stale, &event));
        let record = registry.records.lock().unwrap()[&id].clone();
        let token = std::mem::take(&mut record.lock().unwrap().session_access);
        assert!(!registry.hook_mail_hint(&db, &current, &event));
        record.lock().unwrap().session_access = token;
        assert!(registry.hook_mail_hint(&db, &current, &event));
        record.lock().unwrap().session_access.clear();
        event.activity = Some(activity::ActivitySignal {
            state: activity::ActivityState::Completed,
            starts_turn: false,
            turn_id: Some("current".into()),
        });
        registry.report_native_identity(&db, &id, &event);
        registry.check_mailboxes(&db).unwrap();
        registry.close_locked(&id);
        assert!(!registry.hook_mail_hint(&db, &current, &event));
        assert!(bytes.lock().unwrap().is_empty());
    }

    #[test]
    fn mailbox_delivery_closed_binding_does_not_cold_launch_its_old_batch() {
        let (registry, db, id, session, out) = mailbox_terminal(AgentTool::Codex);
        let rev = registry.notification_state(&id).unwrap().identity_revision;
        registry.set_managed(&db, &id, rev, true).unwrap();
        let mut event = native_event("mailbox-native");
        event.activity = Some(activity::ActivitySignal {
            state: activity::ActivityState::Working,
            starts_turn: true,
            turn_id: None,
        });
        registry.report_native_identity(&db, &id, &event);
        db.mailbox_send(&session, None, "before close").unwrap();
        registry.check_mailboxes(&db).unwrap();
        registry.close_locked(&id);
        let fresh = db.mailbox_send(&session, None, "after close").unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(
            notifications::Delivery::open(&db)
                .unwrap()
                .collect(&db)
                .unwrap()[&session],
            [fresh.id]
        );
        assert!(out.lock().unwrap().is_empty());
    }

    #[test]
    fn mailbox_delivery_desktop_only_retains_a_hint_but_never_schedules_a_pty() {
        let registry = registry();
        let db = binding_db();
        let session = ingested_native(&db, AgentTool::ZCode, "desktop-only").id;
        let early = db.mailbox_send(&session, None, "early").unwrap();
        registry.initialize_mailboxes(&db).unwrap();
        let m = db.mailbox_send(&session, None, "new").unwrap();
        registry.check_mailboxes(&db).unwrap();
        let later = db.mailbox_send(&session, None, "second batch").unwrap();
        registry.check_mailboxes(&db).unwrap();
        registry.initialize_mailboxes(&db).unwrap();
        assert_eq!(
            notifications::hint_candidates(&db, &session).unwrap(),
            HashSet::from([early.id.clone(), m.id.clone(), later.id.clone()])
        );
        db.mailbox_mark(&session, &early.id, early.revision, true)
            .unwrap();
        db.mailbox_mark(&session, &later.id, later.revision, true)
            .unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert!(notifications::Delivery::open(&db)
            .unwrap()
            .collect(&db)
            .unwrap()
            .is_empty());
        assert_eq!(
            notifications::hint_candidates(&db, &session).unwrap(),
            HashSet::from([m.id.clone()])
        );
        db.mailbox_mark(&session, &m.id, m.revision, true).unwrap();
        assert!(notifications::hint_candidates(&db, &session)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn mailbox_delivery_restarts_keep_only_unconfirmed_ids_and_protect_later_arrivals() {
        use notifications::Delivery;
        let db = binding_db();
        let session = ingested_native(&db, AgentTool::Codex, "delivery").id;
        let early = db
            .mailbox_send(&session, None, "before first startup")
            .unwrap();
        let mut state = Delivery::open(&db).unwrap();
        let startup = state.collect(&db).unwrap().remove(&session).unwrap();
        assert_eq!(startup, [early.id]);
        state.finish(&db, &session, &startup).unwrap();
        let a = db.mailbox_send(&session, None, "first").unwrap();
        let batch = state.collect(&db).unwrap().remove(&session).unwrap();
        assert_eq!(batch, [a.id.clone()]);
        state.park_for_directory(&batch);
        assert!(!state.can_start(&batch));
        assert_eq!(state.collect(&db).unwrap()[&session], batch);
        assert!(notifications::hint_candidates(&db, &session)
            .unwrap()
            .contains(&a.id));
        drop(state);
        let b = db.mailbox_send(&session, None, "during restart").unwrap();
        let mut state = Delivery::open(&db).unwrap();
        assert!(state.can_start(&batch));
        assert_eq!(state.collect(&db).unwrap()[&session], [a.id, b.id.clone()]);
        state.finish(&db, &session, &batch).unwrap();
        let mut state = Delivery::open(&db).unwrap();
        assert_eq!(state.collect(&db).unwrap()[&session], [b.id.clone()]);
        state.finish(&db, &session, &[b.id]).unwrap();
        assert!(Delivery::open(&db)
            .unwrap()
            .collect(&db)
            .unwrap()
            .is_empty());
        assert_eq!(db.mailbox_unread(&session).unwrap(), 3);
    }

    #[test]
    fn direct_terminal_messages_respect_delivery_mode_and_reject_stale_identity() {
        use messaging::MessageDelivery::{Queue, Steer};
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
        let identity = registry.attach(&id).unwrap().summary.identity_revision;
        let body = "用户消息\n第二行";
        let pasted = if cfg!(windows) {
            "用户消息\r第二行"
        } else {
            body
        };
        assert!(registry
            .send_terminal_message(&db, &id, identity + 1, body, Queue)
            .is_err());
        assert!(registry
            .send_terminal_message(&db, &id, identity, "\x1b[201~", Steer)
            .is_err());
        assert!(bytes.lock().unwrap().is_empty());
        registry
            .send_terminal_message(&db, &id, identity, body, Steer)
            .unwrap();
        assert_eq!(
            &*bytes.lock().unwrap(),
            format!("\x1b[200~{pasted}\x1b[201~\r").as_bytes()
        );
        assert_eq!(db.mailbox_unread(&session).unwrap(), 0);
        let mut event = native_event("mailbox-native");
        event.activity = Some(activity::ActivitySignal {
            state: activity::ActivityState::Working,
            turn_id: Some("turn".into()),
            starts_turn: true,
        });
        registry.report_native_identity(&db, &id, &event);
        assert!(!registry.notification_state(&id).unwrap().managed);
        registry
            .send_terminal_message(&db, &id, identity, body, Queue)
            .unwrap();
        assert_eq!(db.mailbox_unread(&session).unwrap(), 0);
        let expected = format!("\x1b[200~{pasted}\x1b[201~\r\x1b[200~{pasted}\x1b[201~\t");
        assert_eq!(&*bytes.lock().unwrap(), expected.as_bytes());
        event.activity = Some(activity::ActivitySignal {
            state: activity::ActivityState::Waiting,
            turn_id: Some("turn".into()),
            starts_turn: false,
        });
        registry.report_native_identity(&db, &id, &event);
        assert!(registry
            .send_terminal_message(&db, &id, identity, "不应提交", Queue)
            .is_err());
        assert!(registry
            .send_terminal_message(&db, &id, identity, body, Steer)
            .is_err());
        assert_eq!(&*bytes.lock().unwrap(), expected.as_bytes());
    }

    #[test]
    fn manual_reminders_use_steering_in_working_or_unconfirmed_states_and_skip_read_mail() {
        use activity::ActivityState::*;
        for state in [Working, Unknown, Interrupted, Failed] {
            let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
            let m = db
                .mailbox_send(&session, None, "not pasted into terminal")
                .unwrap();
            let mut e = native_event("mailbox-native");
            e.activity = Some(activity::ActivitySignal {
                state,
                turn_id: Some("turn".into()),
                starts_turn: state == Working,
            });
            registry.report_native_identity(&db, &id, &e);
            registry.check_mailboxes(&db).unwrap();
            assert!(bytes.lock().unwrap().is_empty());
            registry.request_reminder(&id).unwrap();
            // Another native status notice must not discard a user's manual request.
            registry.report_native_identity(&db, &id, &e);
            registry.check_mailboxes(&db).unwrap();
            assert_eq!(
                &*bytes.lock().unwrap(),
                format!("\x1b[200~{EXPECTED_MANUAL_MAIL_REMINDER}\x1b[201~\r").as_bytes()
            );
            assert_eq!(registry.attach(&id).unwrap().summary.activity.state, state);
            assert!(!registry.notification_state(&id).unwrap().managed);
            db.mailbox_mark(&session, &m.id, m.revision, true).unwrap();
            let before = bytes.lock().unwrap().clone();
            registry.request_reminder(&id).unwrap();
            registry.check_mailboxes(&db).unwrap();
            assert_eq!(*bytes.lock().unwrap(), before);
            e.activity = Some(activity::ActivitySignal {
                state: Waiting,
                turn_id: Some("turn".into()),
                starts_turn: false,
            });
            registry.report_native_identity(&db, &id, &e);
            assert!(registry.request_reminder(&id).is_err());
            assert!(registry
                .remind(&db, &id, notifications::ReminderKind::Manual)
                .is_err());
        }
    }
    #[test]
    fn unknown_defers_keyboard_reminders_and_keeps_pending_requests_until_idle() {
        use activity::ActivityState::*;
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
        let sender = ingested_native(&db, AgentTool::Codex, "mailbox-sender");
        let identity = registry.attach(&id).unwrap().summary.identity_revision;
        let mut event = native_event("mailbox-native");
        event.activity = Some(activity::ActivitySignal {
            state: Unknown,
            turn_id: None,
            starts_turn: false,
        });
        registry.report_native_identity(&db, &id, &event);
        let first = db
            .mailbox_send(&session, Some(&sender.id), "first")
            .unwrap();
        assert!(
            registry
                .set_managed(&db, &id, identity, true)
                .unwrap()
                .managed
        );
        // Identity-only native notices must not cancel notifications while activity remains unknown.
        event.activity = None;
        registry.report_native_identity(&db, &id, &event);
        registry.check_mailboxes(&db).unwrap();
        assert!(bytes.lock().unwrap().is_empty());
        let key = "\t";
        let first_frame = format!("\x1b[200~{EXPECTED_INCOMING_MAIL_REMINDER}\x1b[201~{key}");
        assert_eq!(
            registry.attach(&id).unwrap().summary.activity.state,
            Unknown
        );
        assert!(registry.notification_state(&id).unwrap().managed);
        let seen = registry.attach(&id).unwrap().summary.activity;
        registry.mark_activity_seen(&id, seen.revision);
        assert_eq!(
            registry.attach(&id).unwrap().summary.activity.state,
            Unknown
        );
        assert!(db
            .mailbox_read(&session, &first.id)
            .unwrap()
            .read_at
            .is_none());
        event.activity = Some(activity::ActivitySignal {
            state: Waiting,
            turn_id: None,
            starts_turn: false,
        });
        registry.report_native_identity(&db, &id, &event);
        db.mailbox_send(&session, Some(&sender.id), "second")
            .unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert!(bytes.lock().unwrap().is_empty());
        event.activity.as_mut().unwrap().state = Unknown;
        registry.report_native_identity(&db, &id, &event);
        registry.check_mailboxes(&db).unwrap();
        assert!(bytes.lock().unwrap().is_empty());
        assert!(registry.notification_state(&id).unwrap().managed);
        assert_eq!(
            registry.attach(&id).unwrap().summary.activity.state,
            Unknown
        );
        registry.check_mailboxes(&db).unwrap();
        assert!(bytes.lock().unwrap().is_empty());
        event.activity.as_mut().unwrap().state = Idle;
        registry.report_native_identity(&db, &id, &event);
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(*bytes.lock().unwrap(), first_frame.as_bytes());
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(*bytes.lock().unwrap(), first_frame.as_bytes());
    }
    #[test]
    fn failed_and_interrupted_disable_automatic_notifications_and_return_to_idle_when_viewed() {
        use activity::ActivityState::*;
        for state in [Interrupted, Failed] {
            let (registry, db, id, _, _) = mailbox_terminal(AgentTool::Codex);
            let identity = registry.attach(&id).unwrap().summary.identity_revision;
            registry.set_managed(&db, &id, identity, true).unwrap();
            let mut e = native_event("mailbox-native");
            e.activity = Some(activity::ActivitySignal {
                state,
                turn_id: None,
                starts_turn: false,
            });
            registry.report_native_identity(&db, &id, &e);
            assert!(!registry.notification_state(&id).unwrap().managed);
            assert!(registry.set_managed(&db, &id, identity, true).is_err());
            let seen = registry.attach(&id).unwrap().summary.activity;
            registry.mark_activity_seen(&id, seen.revision);
            assert_eq!(registry.attach(&id).unwrap().summary.activity.state, Idle);
            assert!(!registry.notification_state(&id).unwrap().managed);
            e.activity = Some(activity::ActivitySignal {
                state: Working,
                turn_id: Some("next".into()),
                starts_turn: true,
            });
            registry.report_native_identity(&db, &id, &e);
            assert_eq!(
                registry.attach(&id).unwrap().summary.activity.state,
                Working
            );
            registry.mark_activity_seen(&id, seen.revision);
            assert_eq!(
                registry.attach(&id).unwrap().summary.activity.state,
                Working
            );
        }
    }
    #[test]
    fn disabled_auto_notifications_allow_editing_both_senders_and_failed_reminders_leave_mail_unread(
    ) {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
        let sender = ingested_native(&db, AgentTool::Pi, "sender");
        let m = db.mailbox_send(&session, Some(&sender.id), "old").unwrap();
        let identity = registry.attach(&id).unwrap().summary.identity_revision;
        registry.set_managed(&db, &id, identity, true).unwrap();
        assert!(registry
            .edit_mailbox(&db, &id, identity, &m.id, m.revision, Some("new"))
            .is_err());
        registry.set_managed(&db, &id, identity, false).unwrap();
        let edited = registry
            .edit_mailbox(&db, &id, identity, &m.id, m.revision, Some("new"))
            .unwrap()
            .unwrap();
        assert_eq!(edited.body, "new");
        assert_eq!(edited.sender_session_id, sender.id);
        registry.records.lock().unwrap()[&id].lock().unwrap().writer = Some(std::sync::Arc::new(
            Mutex::new(Box::new(ReminderWriter(bytes, true))),
        ));
        assert!(registry
            .remind(&db, &id, notifications::ReminderKind::Manual)
            .is_err());
        assert!(db.mailbox_read(&session, &m.id).unwrap().read_at.is_none());
        assert!(!registry.notification_state(&id).unwrap().managed);
        registry
            .edit_mailbox(&db, &id, identity, &m.id, edited.revision, None)
            .unwrap();
        assert!(db.mailbox_read(&session, &m.id).is_err());
    }

    struct OnPaste(ReminderWriter, Option<Box<dyn FnOnce() + Send>>);
    impl std::io::Write for OnPaste {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            let n = self.0.write(data)?;
            if let Some(after_paste) = self.1.take() {
                after_paste();
            }
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.0.flush()
        }
    }

    #[test]
    fn mailbox_delivery_restart_after_submit_and_failed_checkpoint_skips_only_sent_mail() {
        use std::sync::Arc;
        for (agent, key) in [(AgentTool::Codex, "\t"), (AgentTool::ClaudeCode, "\x18\r")] {
            let (registry, db, id, session, bytes) = mailbox_terminal(agent);
            let rev = registry.notification_state(&id).unwrap().identity_revision;
            registry.set_managed(&db, &id, rev, true).unwrap();
            let first = db.mailbox_send(&session, None, "private").unwrap();
            let path = std::path::PathBuf::from(db.read().path().unwrap());
            let other = Arc::new(crate::storage::Db::open(&path).unwrap());
            let conn = other.clone();
            let recipient = session.clone();
            let after_paste = move || {
                // The batch is leased but not submitted. Other writers remain free.
                assert_eq!(conn.mailbox_unread_ids(&recipient).unwrap(), [first.id]);
                let state: String = conn.read().query_row(
                    "SELECT disposition FROM mailbox_reminder_progress WHERE lease_id IS NOT NULL",
                    [], |row| row.get(0),
                ).unwrap();
                assert_eq!(state, "pending");
                conn.write()
                    .busy_timeout(std::time::Duration::ZERO)
                    .unwrap();
                conn.write().execute_batch("BEGIN IMMEDIATE").unwrap();
                if agent == AgentTool::ClaudeCode {
                    conn.write().execute_batch("ROLLBACK").unwrap();
                }
            };
            registry.records.lock().unwrap()[&id].lock().unwrap().writer =
                Some(Arc::new(Mutex::new(Box::new(OnPaste(
                    ReminderWriter(bytes.clone(), false),
                    Some(Box::new(after_paste)),
                )))));
            db.write().busy_timeout(std::time::Duration::ZERO).unwrap();
            // Reject only the acknowledgement, not collection of the batch.
            if agent == AgentTool::ClaudeCode {
                db.write()
                    .execute_batch(
                        "CREATE TEMP TRIGGER reject_ack BEFORE UPDATE ON mailbox_reminder_progress
                     WHEN NEW.disposition='submitted'
                     BEGIN SELECT RAISE(ABORT,'reject_ack'); END;",
                    )
                    .unwrap();
            }
            let error = registry.check_mailboxes(&db).unwrap_err().to_string();
            assert!(
                error.contains(if agent == AgentTool::Codex {
                    "locked"
                } else {
                    "reject_ack"
                }),
                "{error}"
            );
            assert_eq!(
                *bytes.lock().unwrap(),
                format!("\x1b[200~{EXPECTED_INCOMING_MAIL_REMINDER}\x1b[201~{key}").as_bytes()
            );
            assert!(notifications::hint_candidates(&db, &session)
                .unwrap()
                .is_empty());
            drop(other);
            drop(registry);
            drop(db);

            let db = crate::storage::Db::open(&path).unwrap();
            let reopened = TerminalRegistry::new(None);
            reopened.initialize_mailboxes(&db).unwrap();
            let id = identity_terminal(&reopened, agent, Some("mailbox-native"), Some(&session));
            let record = reopened.records.lock().unwrap()[&id].clone();
            record.lock().unwrap().writer = Some(Arc::new(Mutex::new(Box::new(ReminderWriter(
                bytes.clone(),
                false,
            )))));
            record.lock().unwrap().summary.activity.state = activity::ActivityState::Idle;
            let rev = reopened.notification_state(&id).unwrap().identity_revision;
            let once = bytes.lock().unwrap().clone();
            reopened.set_managed(&db, &id, rev, true).unwrap();
            reopened.check_mailboxes(&db).unwrap();
            assert_eq!(*bytes.lock().unwrap(), once);
            db.mailbox_send(&session, None, "later").unwrap();
            reopened.check_mailboxes(&db).unwrap();
            assert_eq!(*bytes.lock().unwrap(), once.repeat(2));
            reopened.initialize_mailboxes(&db).unwrap();
            for managed in [false, true] {
                reopened.set_managed(&db, &id, rev, managed).unwrap();
                reopened.check_mailboxes(&db).unwrap();
            }
            assert_eq!(*bytes.lock().unwrap(), once.repeat(2));
            assert_eq!(db.mailbox_unread(&session).unwrap(), 2);
        }
    }

    #[test]
    fn mailbox_delivery_failed_pty_write_keeps_batch_without_retrying_into_a_draft() {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
        let rev = registry.notification_state(&id).unwrap().identity_revision;
        registry.set_managed(&db, &id, rev, true).unwrap();
        let mail = db.mailbox_send(&session, None, "unsubmitted").unwrap();
        let record = registry.records.lock().unwrap()[&id].clone();
        record.lock().unwrap().writer = Some(std::sync::Arc::new(Mutex::new(Box::new(
            ReminderWriter(bytes.clone(), true),
        ))));
        registry.check_mailboxes(&db).unwrap();
        let state = registry.notification_state(&id).unwrap();
        assert!(!state.managed && state.error.is_some());
        record.lock().unwrap().writer = Some(std::sync::Arc::new(Mutex::new(Box::new(
            ReminderWriter(bytes.clone(), false),
        ))));
        registry.check_mailboxes(&db).unwrap();
        assert!(bytes.lock().unwrap().is_empty());
        let path = std::path::PathBuf::from(db.read().path().unwrap());
        drop(registry);
        drop(db);
        let db = crate::storage::Db::open(&path).unwrap();
        assert_eq!(
            notifications::Delivery::open(&db)
                .unwrap()
                .collect(&db)
                .unwrap()[&session],
            [mail.id]
        );
    }

    #[test]
    fn reminder_does_not_submit_into_an_approval_that_appears_after_paste() {
        use std::sync::Arc;

        for read in [false, true] {
            let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
            let mail = db.mailbox_send(&session, None, "unread message").unwrap();
            let registry = Arc::new(registry);
            let db = Arc::new(db);
            let weak_registry = Arc::downgrade(&registry);
            let event_db = db.clone();
            let event_terminal = id.clone();
            let owner = session.clone();
            let after_paste = move || {
                if read {
                    event_db
                        .mailbox_mark(&owner, &mail.id, mail.revision, true)
                        .unwrap();
                    event_db.mailbox_send(&owner, None, "new arrival").unwrap();
                    return;
                }
                let mut event = native_event("mailbox-native");
                event.activity = Some(activity::ActivitySignal {
                    state: activity::ActivityState::Waiting,
                    turn_id: Some("approval".into()),
                    starts_turn: false,
                });
                weak_registry.upgrade().unwrap().report_native_identity(
                    &event_db,
                    &event_terminal,
                    &event,
                );
            };
            registry.records.lock().unwrap()[&id].lock().unwrap().writer =
                Some(Arc::new(Mutex::new(Box::new(OnPaste(
                    ReminderWriter(bytes.clone(), false),
                    Some(Box::new(after_paste)),
                )))));

            let expected = if read {
                let revision = registry.notification_state(&id).unwrap().identity_revision;
                registry.set_managed(&db, &id, revision, true).unwrap();
                registry.check_mailboxes(&db).unwrap();
                registry.check_mailboxes(&db).unwrap();
                assert!(!registry.notification_state(&id).unwrap().managed);
                EXPECTED_INCOMING_MAIL_REMINDER
            } else {
                assert!(registry
                    .remind(&db, &id, notifications::ReminderKind::Manual)
                    .is_err());
                EXPECTED_MANUAL_MAIL_REMINDER
            };
            assert_eq!(
                &*bytes.lock().unwrap(),
                format!("\x1b[200~{expected}\x1b[201~").as_bytes()
            );

            assert_eq!(db.mailbox_unread(&session).unwrap(), 1);
            assert!(!registry.notification_state(&id).unwrap().writing);
        }
    }

    #[test]
    fn managed_wheel_reports_preserve_input_ownership_and_draft_state() {
        let (registry, db, id, _, out) = mailbox_terminal(AgentTool::Codex);
        let state = || registry.notification_state(&id).unwrap();
        let toggle = |managed| {
            registry
                .set_managed(&db, &id, state().identity_revision, managed)
                .unwrap()
        };
        let manual = toggle(false);
        let up = "\x1b[<64;3;3M";
        registry
            .write_guarded(&id, up, false, manual.input_revision)
            .unwrap();
        assert_eq!(state().draft_revision, None);
        let managed = toggle(true);
        let send = |s, binary| registry.write_guarded(&id, s, binary, managed.input_revision);
        send("\x1b[<73;1240;70M", false).unwrap();
        send("\x1b[Ma\u{85}#", true).unwrap();
        assert!(registry
            .write_guarded(&id, up, false, manual.input_revision)
            .is_err());
        for data in [
            "text",
            "\r",
            "\x1b[A",
            "\x1bOB",
            "\x1b[<0;3;3M",
            "\x1b[<32;3;3M",
            "\x1b[<64;3;3m",
            "\x1b[<64;3M",
            "\x1b[<64;3;3M\r",
            "\x1b[<64;3;3M\x1b[<65;3;3M",
        ] {
            assert!(send(data, false).is_err(), "{data:?}");
        }
        assert!(send("\x1b[M !!", true).is_err());
        assert!(send("\x1b[Ma!\r", true).is_err());
        let record = registry.records.lock().unwrap()[&id].clone();
        record.lock().unwrap().notification.writing = true;
        assert!(send(up, false).is_err());
        record.lock().unwrap().notification.writing = false;
        assert!(state().managed);
        assert_eq!(state().draft_revision, None);
        assert_eq!(
            *out.lock().unwrap(),
            b"\x1b[<64;3;3M\x1b[<73;1240;70M\x1b[Ma\x85#"
        );
        let manual = toggle(false);
        assert!(send(up, false).is_err());
        registry
            .write_guarded(&id, "draft", false, manual.input_revision)
            .unwrap();
        let draft = state().draft_revision.unwrap();
        registry
            .write_guarded(&id, up, false, manual.input_revision)
            .unwrap();
        assert_eq!(state().draft_revision, Some(draft));
    }

    #[test]
    fn hook_mail_takeover_keeps_submitted_batch_and_requires_current_draft_confirmation() {
        let (registry, db, id, session, out) = mailbox_terminal(AgentTool::Codex);
        let rev = registry.notification_state(&id).unwrap().identity_revision;
        let toggle = |value| registry.set_managed(&db, &id, rev, value);
        toggle(true).unwrap();
        db.mailbox_send(&session, None, "A").unwrap();
        registry.check_mailboxes(&db).unwrap();
        let once = out.lock().unwrap().clone();
        assert!(once.ends_with(b"\t"));
        toggle(false).unwrap();
        toggle(true).unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(*out.lock().unwrap(), once);
        let manual = toggle(false).unwrap();
        registry
            .write_guarded(&id, "draft", false, manual.input_revision)
            .unwrap();
        db.mailbox_send(&session, None, "B").unwrap();
        registry.check_mailboxes(&db).unwrap();
        registry
            .write_guarded(&id, "\r", false, manual.input_revision)
            .unwrap();
        assert!(toggle(true).is_err());
        registry
            .write_guarded(&id, "!", false, manual.input_revision)
            .unwrap();
        let mut prompt = native_event("mailbox-native");
        prompt.input = Some(identity::NativeInput {
            id: Some("delayed".into()),
        });
        registry.report_native_identity(&db, &id, &prompt);
        assert!(toggle(true).is_err());
        registry.check_mailboxes(&db).unwrap();
        assert!(out.lock().unwrap().ends_with(b"draft\r!"));
        registry
            .write_guarded(&id, "\r", false, manual.input_revision)
            .unwrap();
        assert!(toggle(true).is_err());
        prompt.input = Some(identity::NativeInput {
            id: Some("current".into()),
        });
        registry.report_native_identity(&db, &id, &prompt);
        toggle(true).unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(out.lock().unwrap().iter().filter(|b| **b == 9).count(), 2);
    }

    #[test]
    fn hook_mail_draft_confirmation_is_current_and_cannot_override_approval() {
        use activity::{ActivitySignal, ActivityState::*};
        let (registry, db, id, session, out) = mailbox_terminal(AgentTool::Codex);
        let snapshot = || registry.notification_state(&id).unwrap();
        let initial = snapshot();
        let enable = |confirmed| {
            registry.set_managed_with_confirmation(
                &db,
                &id,
                initial.identity_revision,
                true,
                confirmed,
            )
        };
        assert_eq!(initial.draft_revision, None);
        registry.write(&id, " ").unwrap();
        let stale = snapshot().draft_revision.unwrap();
        registry.write(&id, "\x7f").unwrap();
        let current = snapshot().draft_revision.unwrap();
        assert_ne!(stale, current);
        assert!(enable(None).is_err());
        assert!(enable(Some(stale)).is_err());
        let signal = |state| {
            let mut event = native_event("mailbox-native");
            event.activity = Some(ActivitySignal {
                state,
                turn_id: None,
                starts_turn: false,
            });
            registry.report_native_identity(&db, &id, &event);
        };
        signal(Waiting);
        assert!(snapshot().waiting);
        assert!(enable(Some(current)).is_err());
        assert!(!snapshot().managed);
        assert_eq!(snapshot().draft_revision, Some(current));
        db.mailbox_send(&session, None, "unread").unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(*out.lock().unwrap(), b" \x7f");
        signal(Completed);
        let enabled = enable(Some(current)).unwrap();
        assert!(enabled.managed);
        assert_eq!(enabled.draft_revision, None);
        registry.check_mailboxes(&db).unwrap();
        assert!(out.lock().unwrap().ends_with(b"\t"));
    }

    #[test]
    fn pi_draft_requires_a_standalone_submit_and_a_fresh_user_message() {
        let (registry, db, id, _, _) = mailbox_terminal(AgentTool::Pi);
        let state = || registry.notification_state(&id).unwrap();
        let manual = state();
        let write = |data: &str| {
            registry
                .write_guarded(&id, data, false, manual.input_revision)
                .unwrap();
            state().draft_revision.unwrap()
        };
        let message = |stamp: &str| {
            let mut event = native_event("mailbox-native");
            event.source = Some("message_start".into());
            event.input = Some(identity::NativeInput {
                id: Some(stamp.into()),
            });
            registry.apply_native_identity(&db, &id, &event).unwrap().1
        };

        // Neither newlines inside a paste nor a combined CRLF arm the input hook.
        let pasted = write("\x1b[200~甲\r乙\x1b[201~");
        assert!(message("41"));
        assert_eq!(state().draft_revision, Some(pasted));
        let combined = write("\r\n");
        assert_ne!(combined, pasted);
        assert!(message("42"));
        assert_eq!(state().draft_revision, Some(combined));

        let submitted = write("\n");
        let mut start = native_event("mailbox-native");
        start.source = Some("agent_start".into());
        start.activity = Some(activity::ActivitySignal {
            state: activity::ActivityState::Working,
            turn_id: Some("1".into()),
            starts_turn: true,
        });
        let turn = registry.report_native_identity(&db, &id, &start).unwrap();
        assert_eq!(turn.activity.state, activity::ActivityState::Working);
        assert_eq!(state().draft_revision, Some(submitted));
        assert!(!message("42"));
        assert_eq!(state().draft_revision, Some(submitted));
        assert!(message("43"));
        assert_eq!(state().draft_revision, None);
        assert!(!state().managed);
    }

    #[test]
    fn hook_mail_manual_submit_is_bound_to_the_original_identity() {
        let (registry, db, id, _, out) = mailbox_terminal(AgentTool::Codex);
        let other = ingested_native(&db, AgentTool::Codex, "other-native");
        let original = registry.notification_state(&id).unwrap();
        for data in ["draft", "\r"] {
            registry
                .write_guarded(&id, data, false, original.input_revision)
                .unwrap();
        }
        let mut event = native_event("other-native");
        registry.report_native_identity(&db, &id, &event).unwrap();
        let next = registry.notification_state(&id).unwrap();
        assert_eq!(next.session_id.as_ref(), Some(&other.id));
        event.input = Some(identity::NativeInput {
            id: Some("other-prompt".into()),
        });
        registry.report_native_identity(&db, &id, &event).unwrap();
        assert!(registry
            .set_managed(&db, &id, next.identity_revision, true)
            .is_err());
        assert_eq!(*out.lock().unwrap(), b"draft\r");
    }

    #[test]
    fn hook_mail_idle_prompt_cannot_dismiss_pending_approval() {
        use activity::{ActivitySignal, ActivityState::*};
        let (registry, db, id, session, out) = mailbox_terminal(AgentTool::ClaudeCode);
        let rev = registry.notification_state(&id).unwrap().identity_revision;
        registry.set_managed(&db, &id, rev, true).unwrap();
        let emit = |state, turn: Option<&str>, starts_turn| {
            let mut event = native_event("mailbox-native");
            event.activity = Some(ActivitySignal {
                state,
                turn_id: turn.map(String::from),
                starts_turn,
            });
            registry.report_native_identity(&db, &id, &event);
            registry.check_mailboxes(&db).unwrap();
        };
        for turn in [None, Some("now")] {
            emit(Working, turn, true);
            emit(Waiting, turn, false);
            db.mailbox_send(&session, None, "new").unwrap();
            emit(Completed, Some("old"), false);
            if turn.is_some() {
                emit(Completed, None, false);
            }
            emit(Idle, None, false);
            assert!(out.lock().unwrap().is_empty());
            emit(Working, turn, false);
            emit(Completed, turn, false);
            assert!(!out.lock().unwrap().is_empty());
            out.lock().unwrap().clear();
        }
    }

    #[test]
    fn pending_manual_checks_merge_and_override_automatic_queue_submission() {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
        let identity = registry.attach(&id).unwrap().summary.identity_revision;
        registry.set_managed(&db, &id, identity, true).unwrap();
        db.mailbox_send(&session, None, "one").unwrap();
        db.mailbox_send(&session, None, "two").unwrap();
        registry.request_reminder(&id).unwrap();
        registry.request_reminder(&id).unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(
            &*bytes.lock().unwrap(),
            format!("\x1b[200~{EXPECTED_MANUAL_MAIL_REMINDER}\x1b[201~\r").as_bytes()
        );
        registry.check_mailboxes(&db).unwrap();
        assert_eq!(
            String::from_utf8(bytes.lock().unwrap().clone())
                .unwrap()
                .matches(EXPECTED_MANUAL_MAIL_REMINDER)
                .count(),
            1
        );
    }
    #[test]
    fn automatic_reminders_recheck_enabled_and_unread_before_first_write() {
        use notifications::ReminderKind::{Automatic, Manual};
        for mark_read in [false, true] {
            let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
            let sender = ingested_native(&db, AgentTool::Codex, "mailbox-sender");
            let registry = std::sync::Arc::new(registry);
            let db = std::sync::Arc::new(db);
            let identity = registry.attach(&id).unwrap().summary.identity_revision;
            let mail = db.mailbox_send(&session, Some(&sender.id), "one").unwrap();
            registry.set_managed(&db, &id, identity, true).unwrap();
            let writer = registry.records.lock().unwrap()[&id]
                .lock()
                .unwrap()
                .writer
                .clone()
                .unwrap();
            let gate = writer.lock().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let r = registry.clone();
            let d = db.clone();
            let t = id.clone();
            let worker = std::thread::spawn(move || {
                tx.send(()).unwrap();
                r.remind(&d, &t, Automatic)
            });
            rx.recv().unwrap();
            if mark_read {
                db.mailbox_mark(&session, &mail.id, mail.revision, true)
                    .unwrap();
            } else {
                registry.set_managed(&db, &id, identity, false).unwrap();
            }
            drop(gate);
            worker.join().unwrap().unwrap();
            assert!(bytes.lock().unwrap().is_empty());
            if !mark_read {
                registry.remind(&db, &id, Manual).unwrap();
                assert!(!bytes.lock().unwrap().is_empty());
            }
        }
    }
    #[test]
    fn native_inputs_trigger_history_sync_even_while_already_working_and_tools_do_not() {
        let (registry, db, id, session, _) = mailbox_terminal(AgentTool::Codex);
        let mut event = native_event("mailbox-native");
        event.activity = Some(activity::ActivitySignal {
            state: activity::ActivityState::Working,
            turn_id: Some("t".into()),
            starts_turn: true,
        });
        for input in ["one", "two"] {
            event.input = Some(identity::NativeInput {
                id: Some(input.into()),
            });
            assert!(
                matches!(registry.native_ingest_request(&db,&id,&event),Some(crate::commands::ingestion::IngestScope::RefreshSession(s)) if s==session)
            );
        }
        assert!(registry.native_ingest_request(&db, &id, &event).is_none());
        event.input = None;
        event.activity.as_mut().unwrap().starts_turn = false;
        assert!(registry.native_ingest_request(&db, &id, &event).is_none());
    }
}

#[cfg(test)]
fn attach_fixture_paths(db: &crate::storage::Db) {
    let paths = db.list_workspace_paths().unwrap();
    for session in db
        .list_sessions(crate::storage::SessionFilter::default())
        .unwrap()
    {
        if session.workspace_path_id.is_none() {
            if let Some(path) = paths
                .iter()
                .find(|p| session.cwd.as_deref() == Some(p.canonical_path.as_str()))
            {
                crate::storage::session_paths::attach_session_workspace_path_conn(
                    &db.write(),
                    &session.id,
                    Some(&path.id),
                )
                .unwrap();
            }
        }
    }
}
