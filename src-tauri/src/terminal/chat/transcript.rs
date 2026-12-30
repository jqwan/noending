//! Observe model settings on bound Codex terminals, and turn details only
//! while a chat is visible. Native writes wake the existing incremental ingester. Opening
//! a second Codex thread/resume subscription could itself load a thread.
use super::{identifier, Progress, Runtime, ToolPhase};
use crate::{
    commands::{ingestion, AppState},
    domain::{AgentTool, Session},
    terminal::{
        activity::{ActivityState, ChatWatch},
        notifications::events::bound_worker,
        TerminalRecord, TerminalRegistry, TerminalSummary,
    },
};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};

const LEASE: Duration = Duration::from_secs(30);
const COALESCE: Duration = Duration::from_millis(120);
const MAX_TAIL: u64 = 512 * 1024;

impl TerminalRegistry {
    pub(crate) fn watch_chat(&self, app: &AppHandle, session: &Session) -> bool {
        if session.is_archived()
            || !matches!(
                session.agent,
                AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Pi
            )
        {
            return false;
        }
        let record = self.records.lock().ok().and_then(|records| {
            records
                .values()
                .find(|record| {
                    record.lock().is_ok_and(|r| {
                        r.summary.live && r.summary.session_id.as_deref() == Some(&session.id)
                    })
                })
                .cloned()
        });
        let Some(record) = record else { return false };
        let (expected, lease) = {
            let Ok(mut r) = record.lock() else {
                return false;
            };
            if !r.summary.live
                || r.summary.session_id.as_deref() != Some(&session.id)
                || r.summary.agent != session.agent
                || r.summary.activity.state != ActivityState::Working
                || r.root_native_session_id.as_deref() != Some(&session.root_native_session_id)
                || r.session_access.is_empty()
                || !bound_worker(&r)
            {
                return false;
            }
            if session.agent == AgentTool::Pi {
                return r.summary.activity.preview_sequence > 0;
            }
            let until = Instant::now() + LEASE;
            if let Some(lease) = r.summary.activity.watch.upgrade() {
                if let Ok(mut deadline) = lease.lock() {
                    deadline.until = until;
                    return deadline.ready;
                }
                return false;
            }
            let lease = Arc::new(Mutex::new(ChatWatch {
                until,
                ready: false,
            }));
            r.summary.activity.watch = Arc::downgrade(&lease);
            (r.summary.clone(), lease)
        };
        let weak = Arc::downgrade(&record);
        let session = session.clone();
        let app = app.clone();
        let _ = std::thread::Builder::new()
            .name("chat-transcript".into())
            .spawn(move || {
                observe(&app, weak, &session, expected, lease);
            });
        // Do not slow the first fallback read until the OS watch really exists.
        false
    }
}

fn bound(r: &TerminalRecord, expected: &TerminalSummary, session: &Session) -> bool {
    r.summary.live
        && r.summary.session_id == expected.session_id
        && r.summary.identity_revision == expected.identity_revision
        && r.root_native_session_id.as_deref() == Some(&session.root_native_session_id)
        && !r.session_access.is_empty()
        && bound_worker(r)
}

fn current(r: &TerminalRecord, expected: &TerminalSummary, session: &Session) -> bool {
    // The lease survives completion but never the next turn or binding.
    bound(r, expected, session) && r.summary.activity.watch.ptr_eq(&expected.activity.watch)
}

// Codex writes settings even when idle, without a lifecycle hook. Watch
// only this terminal's own rollout, without loading or resuming a thread.
impl TerminalRegistry {
    pub(in crate::terminal) fn watch_codex_selection(&self, expected: &TerminalSummary) {
        if !expected.live || expected.agent != AgentTool::Codex || expected.session_id.is_none() {
            return;
        }
        let Some(app) = self.app.clone() else { return };
        let Some(record) = self
            .records
            .lock()
            .ok()
            .and_then(|r| r.get(&expected.terminal_id).map(Arc::downgrade))
        else {
            return;
        };
        let expected = expected.clone();
        let _ = std::thread::Builder::new()
            .name("codex-selection".into())
            .spawn(move || {
                follow_settings(&app, record, expected);
            });
    }
}

fn follow_settings(
    app: &AppHandle,
    weak: Weak<Mutex<TerminalRecord>>,
    expected: TerminalSummary,
) -> Option<()> {
    let session = app
        .state::<AppState>()
        .db
        .get_session(expected.session_id.as_ref()?)
        .ok()??;
    if session.is_archived() || session.agent != AgentTool::Codex {
        return None;
    }
    let started = chrono::DateTime::parse_from_rfc3339(&expected.created_at).ok()?;
    let (mut file, watch) = (0..=20).find_map(|attempt| {
        // A cold resume may still be expanding the compressed rollout.
        if attempt > 0 {
            std::thread::sleep(COALESCE);
        }
        open_watch(&weak, &session, &expected, true)
    })?;
    let mut tail = RuntimeTail::default();
    let mut inspect = true;
    loop {
        let record = weak.upgrade()?;
        if !bound(&*record.lock().ok()?, &expected, &session) {
            return None;
        }
        if inspect {
            let size = file.metadata().ok()?.len();
            tail.read(
                &mut file,
                size,
                session.agent,
                &session.root_native_session_id,
                None,
            )
            .ok()?;
            if let Some((_, value)) = tail.selection.take().filter(|(at, _)| *at >= started) {
                let mut r = record.lock().ok()?;
                if !bound(&r, &expected, &session) {
                    return None;
                }
                if r.set_selection(&session.root_native_session_id, value) {
                    drop(r);
                    app.state::<TerminalRegistry>().emit_activity();
                }
            }
        }
        drop(record);
        inspect = watch.changed()?;
        if inspect {
            std::thread::sleep(COALESCE);
        }
    }
}

fn open_watch(
    weak: &Weak<Mutex<TerminalRecord>>,
    session: &Session,
    expected: &TerminalSummary,
    settings_only: bool,
) -> Option<(File, platform::Watch)> {
    let registered = Path::new(&session.source_path);
    let record = weak.upgrade()?;
    {
        let r = record.lock().ok()?;
        if !bound(&r, expected, session) {
            return None;
        }
    }
    #[cfg(target_os = "macos")]
    let (file, path) = {
        use std::os::unix::fs::OpenOptionsExt;
        let (admitted, store) = {
            let r = record.lock().ok()?;
            let launch = r.launch_identity.as_ref()?;
            (launch.permits_binding(session), launch.event_store())
        };
        let id = &session.root_native_session_id;
        let path = match store.as_ref() {
            Some(s) if settings_only => s.event_source(id, registered)?,
            _ if admitted => registered.to_owned(),
            _ => return None,
        };
        if path.canonicalize().ok()? != path {
            return None;
        }
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .ok()?;
        if !admitted && !store?.matches_resume_file(id, &path, &file) {
            return None;
        }
        (file, path)
    };
    #[cfg(windows)]
    let (file, path) = {
        let binding = record.lock().ok()?.windows_binding.as_ref()?.upgrade()?;
        let path = if settings_only && binding.may_remind() {
            // Same pinned resume proof as the private Codex event channel.
            binding.codex_event_source(registered)?
        } else if binding.authorized() {
            registered.to_owned()
        } else {
            return None;
        };
        (
            crate::terminal::windows_launch::pin(&path, false).ok()?,
            path,
        )
    };
    drop(record);
    let watch = platform::Watch::new(&file, &path)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((file, watch))
}

fn observe(
    app: &AppHandle,
    weak: Weak<Mutex<TerminalRecord>>,
    session: &Session,
    expected: TerminalSummary,
    lease: Arc<Mutex<ChatWatch>>,
) -> Option<()> {
    let (mut file, watch) = open_watch(&weak, session, &expected, false)?;
    lease.lock().ok()?.ready = true;
    let mut previous = session.source_byte_offset;
    let mut tail = RuntimeTail::default();
    let mut inspect = true;
    loop {
        if Instant::now() >= lease.lock().ok()?.until {
            return None;
        }
        let record = weak.upgrade()?;
        let ended = {
            let r = record.lock().ok()?;
            if !current(&r, &expected, session) {
                return None;
            }
            !matches!(
                r.summary.activity.state,
                ActivityState::Working | ActivityState::Waiting
            )
        };
        if ended {
            std::thread::sleep(COALESCE);
        }
        if inspect || ended {
            let size = file.metadata().ok()?.len();
            let state = app.state::<AppState>();
            let row = state.db.get_session(&session.id).ok()??;
            if row.is_archived()
                || row.agent != session.agent
                || row.root_native_session_id != session.root_native_session_id
                || row.source_path != session.source_path
            {
                return None;
            }
            {
                tail.read(
                    &mut file,
                    size,
                    session.agent,
                    &session.root_native_session_id,
                    expected.activity.working_turn(),
                )
                .ok()?;
                let mut r = record.lock().ok()?;
                if !current(&r, &expected, session) {
                    return None;
                }
                if tail.apply(&mut r) {
                    drop(r);
                    app.state::<TerminalRegistry>().emit_activity();
                }
            }
            if size != previous {
                ingestion::refresh_chat(app, &row);
                previous = size;
            }
        }
        if ended {
            return None;
        }
        drop(record);
        inspect = watch.changed()?;
        if inspect {
            std::thread::sleep(COALESCE);
        }
    }
}

fn codex_selection(
    row: &serde_json::Value,
    thread: &str,
) -> Option<(
    chrono::DateTime<chrono::FixedOffset>,
    crate::terminal::selection::Selection,
)> {
    let p = &row["payload"];
    if row["type"] != "event_msg"
        || p["type"] != "thread_settings_applied"
        || p["thread_id"] != thread
    {
        return None;
    }
    let at = chrono::DateTime::parse_from_rfc3339(row["timestamp"].as_str()?).ok()?;
    let model = identifier(p["thread_settings"]["model"].as_str()?)?;
    Some((
        at,
        crate::terminal::selection::Selection {
            model,
            provider: None,
        },
    ))
}

#[derive(Default)]
struct RuntimeTail {
    selection: Option<(
        chrono::DateTime<chrono::FixedOffset>,
        crate::terminal::selection::Selection,
    )>,
    offset: u64,
    active: bool,
    runtime: Runtime,
    progress: Option<Progress>,
    checks: super::checks::CodexChecks,
}

impl RuntimeTail {
    // Metadata only. Never forward arbitrary tool arguments, results, internal
    // reasoning, or prose from a file. History is always read by the adapter.
    fn read(
        &mut self,
        file: &mut File,
        size: u64,
        agent: AgentTool,
        thread: &str,
        turn: Option<&str>,
    ) -> io::Result<()> {
        if self.offset > size {
            return Err(io::Error::other("transcript truncated"));
        }
        let start = self.offset.max(size.saturating_sub(MAX_TAIL));
        if start == size {
            return Ok(());
        }
        let mut data = Vec::new();
        file.seek(SeekFrom::Start(start))?;
        file.take(size - start).read_to_end(&mut data)?;
        let mut skip = start != self.offset;
        if skip {
            self.active = false;
            self.progress = None;
        }
        self.offset = start;
        for line in data.split_inclusive(|byte| *byte == b'\n') {
            if line.last() != Some(&b'\n') {
                break;
            }
            self.offset += line.len() as u64;
            if std::mem::take(&mut skip) {
                continue;
            }
            if agent == AgentTool::Codex
                && turn.is_none()
                && !std::str::from_utf8(line).is_ok_and(|s| s.contains("thread_settings_applied"))
            {
                continue;
            }
            if let Ok(row) = serde_json::from_slice(line) {
                match (agent, turn) {
                    (AgentTool::Codex, None) => {
                        if let Some(settings) = codex_selection(&row, thread) {
                            self.selection = Some(settings);
                        }
                    }
                    (AgentTool::Codex, Some(turn)) => self.codex(&row, thread, turn),
                    (AgentTool::ClaudeCode, _) => self.claude(&row, thread),
                    _ => (),
                }
            }
        }
        Ok(())
    }

    fn claude(&mut self, row: &serde_json::Value, session: &str) {
        if !crate::adapters::claude::root_runtime_row(row, session) {
            return;
        }
        let message = &row["message"];
        if row["type"] == "user" {
            self.progress = None;
            return;
        }
        if row["type"] != "assistant" || message["role"] != "assistant" {
            return;
        }
        let Some(model) = message["model"].as_str().and_then(identifier) else {
            return;
        };
        self.active = true;
        self.runtime.model = Some(model);
        // These three independently reported buckets make up the latest
        // input. Do not use output, cumulative cost or a guessed window.
        let usage = &message["usage"];
        self.runtime.context_tokens = [
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .into_iter()
        .try_fold(0u64, |sum, key| sum.checked_add(usage[key].as_u64()?));
        self.progress = message["content"].as_array().and_then(|parts| {
            parts
                .iter()
                .rev()
                .find(|part| part["type"] == "tool_use")
                .and_then(|part| part["name"].as_str())
                .map(|name| Progress::tool(name, ToolPhase::Start))
        });
    }

    fn codex(&mut self, row: &serde_json::Value, thread: &str, turn: &str) {
        let p = &row["payload"];
        let event = (
            row["type"].as_str().unwrap_or(""),
            p["type"].as_str().unwrap_or(""),
        );
        if event == ("event_msg", "task_started") || event.0 == "turn_context" {
            self.active = p["turn_id"] == turn;
            if !self.active {
                return;
            }
        }
        if !self.active
            || p["thread_id"].as_str().is_some_and(|id| id != thread)
            || p["turn_id"].as_str().is_some_and(|id| id != turn)
        {
            return;
        }
        self.checks.observe(event, p);
        match event {
            ("event_msg", "task_started") => {
                self.runtime.context_window = p["model_context_window"].as_u64();
            }
            ("turn_context", _) => {
                self.runtime.model = p["model"].as_str().and_then(identifier);
                self.runtime.effort = p["effort"].as_str().and_then(identifier);
            }
            ("event_msg", "thread_settings_applied") if p["thread_id"] == thread => {
                let settings = &p["thread_settings"];
                // thread_settings_applied can already describe the next turn.
                // Only turn_context establishes this turn's model.
                self.runtime.provider = settings["model_provider_id"].as_str().and_then(identifier);
            }
            ("event_msg", "token_count") => {
                let info = &p["info"];
                if let Some(last) = info["last_token_usage"]["total_tokens"].as_u64() {
                    self.runtime.context_tokens = Some(last);
                    self.runtime.context_window = info["model_context_window"]
                        .as_u64()
                        .or(self.runtime.context_window);
                }
            }
            ("compacted", _) | ("event_msg", "context_compacted" | "compact") => {
                self.runtime.compacted = true;
                self.runtime.context_tokens = None;
                self.progress = Some(Progress {
                    kind: "compact",
                    label: "已压缩上下文",
                    detail: None,
                });
            }
            ("response_item", "function_call" | "custom_tool_call") => {
                self.progress = Some(Progress::tool(
                    p["name"].as_str().unwrap_or(""),
                    ToolPhase::Start,
                ));
            }
            ("response_item", "function_call_output" | "custom_tool_call_output") => {
                self.progress = Some(Progress::tool("", ToolPhase::End));
            }
            ("response_item", "message") if p["role"] == "assistant" => self.progress = None,
            ("event_msg", "task_complete" | "turn_aborted") => self.progress = None,
            _ => (),
        }
    }

    fn apply(&self, record: &mut TerminalRecord) -> bool {
        if !self.active {
            return false;
        }
        let a = &mut record.summary.activity;
        let runtime = self.runtime.clone().sanitized();
        let progress = if a.state == ActivityState::Working {
            self.progress.clone()
        } else {
            None
        };
        let checks = self.checks.results();
        if a.runtime == runtime && a.progress == progress && a.checks == checks {
            return false;
        }
        a.checks = checks;
        a.runtime = runtime;
        a.progress = progress;
        true
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::ptr::{null, null_mut};

    pub(super) struct Watch(OwnedFd);
    impl Watch {
        pub(super) fn new(file: &File, _: &Path) -> Option<Self> {
            // SAFETY: a successful kqueue call transfers ownership of one fd.
            let fd = unsafe { libc::kqueue() };
            if fd < 0 {
                return None;
            }
            let queue = unsafe { OwnedFd::from_raw_fd(fd) };
            let event = libc::kevent {
                ident: file.as_raw_fd() as usize,
                filter: libc::EVFILT_VNODE,
                flags: libc::EV_ADD | libc::EV_CLEAR,
                fflags: libc::NOTE_WRITE
                    | libc::NOTE_DELETE
                    | libc::NOTE_RENAME
                    | libc::NOTE_REVOKE,
                data: 0,
                udata: null_mut(),
            };
            // SAFETY: the file and queue outlive registration. The one change
            // is initialized, and no output buffer is requested.
            let rc = unsafe { libc::kevent(fd, &event, 1, null_mut(), 0, null()) };
            (rc == 0).then_some(Self(queue))
        }

        pub(super) fn changed(&self) -> Option<bool> {
            let timeout = libc::timespec {
                tv_sec: 1,
                tv_nsec: 0,
            };
            let mut event = std::mem::MaybeUninit::<libc::kevent>::uninit();
            // SAFETY: one writable slot; a return count of one initializes it.
            match unsafe {
                libc::kevent(
                    self.0.as_raw_fd(),
                    null(),
                    0,
                    event.as_mut_ptr(),
                    1,
                    &timeout,
                )
            } {
                0 => Some(false),
                1 => {
                    let result = unsafe { event.assume_init() };
                    (result.flags & libc::EV_ERROR == 0 && result.fflags == libc::NOTE_WRITE)
                        .then_some(true)
                }
                _ => None,
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Storage::FileSystem::{
            FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
            FILE_NOTIFY_CHANGE_SIZE,
        },
        System::Threading::WaitForSingleObject,
    };

    pub(super) struct Watch(HANDLE);
    impl Watch {
        pub(super) fn new(_: &File, path: &Path) -> Option<Self> {
            let parent: Vec<_> = path
                .parent()?
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect();
            // SAFETY: nul-terminated path, no recursive listing or file names
            // obtained. Only the pinned transcript's size/bytes are inspected.
            let handle = unsafe {
                FindFirstChangeNotificationW(parent.as_ptr(), 0, FILE_NOTIFY_CHANGE_SIZE)
            };
            (handle != INVALID_HANDLE_VALUE).then_some(Self(handle))
        }

        pub(super) fn changed(&self) -> Option<bool> {
            // SAFETY: this worker owns the notification handle until Drop.
            match unsafe { WaitForSingleObject(self.0, 1000) } {
                WAIT_TIMEOUT => Some(false),
                WAIT_OBJECT_0 => {
                    (unsafe { FindNextChangeNotification(self.0) } != 0).then_some(true)
                }
                _ => None,
            }
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            // SAFETY: the handle came from FindFirstChangeNotificationW.
            unsafe {
                FindCloseChangeNotification(self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn idle_codex_switch_requires_a_complete_matching_settings_record() {
        let mut file = tempfile::tempfile().unwrap();
        let mut tail = RuntimeTail::default();
        let mut append = |tail: &mut RuntimeTail, bytes: &str| {
            file.seek(SeekFrom::End(0)).unwrap();
            file.write_all(bytes.as_bytes()).unwrap();
            let size = file.metadata().unwrap().len();
            tail.read(&mut file, size, AgentTool::Codex, "root", None)
                .unwrap();
        };
        let line = r#"{"timestamp":"2026-12-30T16:30:58.529Z","type":"event_msg","payload":{"type":"thread_settings_applied","thread_id":"root","thread_settings":{"model":"next"}}}"#;
        append(
            &mut tail,
            &format!("{}\n{}", line.replace("root", "child"), line),
        );
        assert!(tail.selection.is_none());
        append(&mut tail, "\n");
        assert_eq!(tail.selection.unwrap().1.model, "next");
        assert!(!tail.active);
        assert!(tail.runtime.model.is_none());
    }

    #[test]
    fn claude_uses_only_the_latest_root_response_and_complete_input_buckets() {
        use serde_json::json;
        let mut tail = RuntimeTail::default();
        let response = json!({
            "type":"assistant","sessionId":"root","isSidechain":false,
            "message":{"role":"assistant","model":"claude-local","usage":{
                "input_tokens":148,"cache_creation_input_tokens":7,"cache_read_input_tokens":601,
                "output_tokens":9999
            },"content":[{"type":"tool_use","name":"Read","input":{"path":"secret"}}]}
        });
        tail.claude(&response, "root");
        assert_eq!(tail.runtime.model.as_deref(), Some("claude-local"));
        assert_eq!(tail.runtime.context_tokens, Some(756));
        assert_eq!(tail.runtime.context_window, None);
        assert_eq!(
            tail.progress.as_ref().unwrap().detail.as_deref(),
            Some("Read")
        );
        for (key, value) in [
            ("sessionId", json!("other")),
            ("isSidechain", json!(true)),
            ("isSidechain", json!(null)),
            ("isMeta", json!(true)),
            ("isVisibleInTranscriptOnly", json!(true)),
            ("agentId", json!("subagent")),
            ("isCompactSummary", json!(true)),
            ("type", json!("api-request-blob")),
        ] {
            let mut other = response.clone();
            other[key] = value;
            other["message"]["model"] = json!("wrong");
            tail.claude(&other, "root");
        }
        assert_eq!(tail.runtime.model.as_deref(), Some("claude-local"));
        let mut next = response;
        next["message"]["model"] = json!("new-model");
        next["message"]["usage"]["cache_read_input_tokens"] = json!(null);
        tail.claude(&next, "root");
        assert_eq!(tail.runtime.model.as_deref(), Some("new-model"));
        assert!(tail.runtime.context_tokens.is_none());
        next["message"]["usage"]["cache_read_input_tokens"] = json!(u64::MAX);
        tail.claude(&next, "root");
        assert!(tail.runtime.context_tokens.is_none());
    }

    #[test]
    fn native_writes_wake_the_reader_and_partial_lines_wait_for_the_same_turn() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let mut writer = File::create(&path).unwrap();
        let mut file = File::open(&path).unwrap();
        let watch = platform::Watch::new(&file, &path).unwrap();
        let mut tail = RuntimeTail::default();
        let mut read = |tail: &mut RuntimeTail| {
            let size = file.metadata().unwrap().len();
            tail.read(&mut file, size, AgentTool::Codex, "root", Some("turn"))
                .unwrap();
        };
        let write = |writer: &mut File, line: &str| {
            writer.write_all(line.as_bytes()).unwrap();
            writer.flush().unwrap();
            writer.sync_data().unwrap();
            assert_eq!(watch.changed(), Some(true));
        };
        write(
            &mut writer,
            concat!(
                r#"{"type":"turn_context","payload":{"turn_id":"old","model":"wrong"}}"#,
                "\n",
                r#"{"type":"response_item","payload":{"type":"function_call","name":"secret"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"turn","model_context_window":200000}}"#,
                "\n",
                r#"{"type":"turn_context","payload":{"turn_id":"turn","model":"fixture","effort":"high"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"thread_settings_applied","thread_id":"root","thread_settings":{"model_provider_id":"local","model":"next-turn"}}}"#,
                "\n",
                r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","input":"private"#,
            ),
        );
        read(&mut tail);
        assert_eq!(tail.runtime.model.as_deref(), Some("fixture"));
        assert_eq!(tail.runtime.provider.as_deref(), Some("local"));
        assert_eq!(tail.runtime.effort.as_deref(), Some("high"));
        assert!(tail.progress.is_none());
        write(
            &mut writer,
            concat!(
                r#" input"}}"#,
                "\n",
                r#"{"type":"response_item","payload":{"type":"reasoning","text":"private reasoning"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":987654},"last_token_usage":{"total_tokens":1234}}}}"#,
                "\n"
            ),
        );
        read(&mut tail);
        assert_eq!(
            tail.progress.as_ref().unwrap().detail.as_deref(),
            Some("apply_patch")
        );
        assert_eq!(tail.runtime.context_tokens, Some(1234));
        assert_eq!(tail.runtime.context_window, Some(200000));
        let ui = serde_json::to_string(&(&tail.progress, &tail.runtime)).unwrap();
        assert!(!ui.contains("private"));
        write(
            &mut writer,
            concat!(
                r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","output":"secret"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"context_compacted"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"token_count","thread_id":"elsewhere","info":{"last_token_usage":{"total_tokens":444}}}}"#,
                "\n"
            ),
        );
        read(&mut tail);
        assert!(tail.runtime.compacted);
        assert_eq!(tail.runtime.context_tokens, None);
        write(
            &mut writer,
            concat!(
                r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"another"}}"#,
                "\n",
                r#"{"type":"response_item","payload":{"type":"function_call","name":"not_this_turn"}}"#,
                "\n"
            ),
        );
        read(&mut tail);
        assert!(!tail.active);
        assert_eq!(tail.progress.as_ref().unwrap().kind, "compact");
        assert_eq!(tail.offset, file.metadata().unwrap().len());
    }
}
