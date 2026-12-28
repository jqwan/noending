//! Best-effort mailbox reminders and explicit terminal message submission.
mod delivery;
#[cfg(any(target_os = "macos", windows))]
pub(super) mod events;
use super::{activity::ActivityState, messaging, TerminalRegistry};
use crate::{
    error::{other, Result},
    storage::Db,
};
pub(crate) use delivery::hint_candidates;
pub(super) use delivery::Delivery;
#[cfg(any(target_os = "macos", windows))]
pub(super) use events::watch_prompt;
use serde::Serialize;
use std::{io::Write, sync::atomic::Ordering};
use tauri::{Emitter, Manager};

#[derive(Default)]
pub(super) struct NotificationState {
    pub(super) agy_paste_prefix: Option<usize>,
    pub managed: bool,
    pub writing: bool,
    // A successful PTY write precedes the native start event. An earlier
    // turn completing in between must not make a queued prompt disposable.
    queued_inputs: usize,
    pub input_revision: u64,
    pending: Vec<String>,
    submitted: std::collections::HashSet<String>,
    pub manual_input: bool,
    // Unlike input_revision (ownership), this changes with every manual edit.
    draft_revision: u64,
    pub awaiting_input_hook: Option<u64>,
    hinted: std::collections::HashSet<String>,
    manual_check: bool,
    pub error: Option<String>,
}
impl NotificationState {
    pub(super) fn mark_manual_input(&mut self, awaiting_input_hook: Option<u64>) {
        self.draft_revision += 1;
        self.manual_input = true;
        self.awaiting_input_hook = awaiting_input_hook;
    }

    // A PTY can accept writes before agy starts reading. Wait for its first
    // bracketed-paste enable, which can straddle two PTY reads. This is only
    // an input readiness signal, never proof of the session's identity.
    pub(super) fn startup_releases_mail(&mut self, bytes: &[u8]) -> bool {
        const ENABLE: &[u8] = b"\x1b[?2004h";
        let Some(prefix) = &mut self.agy_paste_prefix else {
            return false;
        };
        for &byte in bytes {
            if byte == ENABLE[*prefix] {
                *prefix += 1;
                if *prefix == ENABLE.len() {
                    self.agy_paste_prefix = None;
                    return !self.pending.is_empty();
                }
            } else {
                *prefix = usize::from(byte == ENABLE[0]);
            }
        }
        false
    }

    pub(super) fn pending_handoff(&self) -> bool {
        self.writing || self.queued_inputs != 0 || self.agy_paste_prefix.is_some()
    }
    fn delivery_queue_clear(&self) -> bool {
        !self.manual_check && self.pending.is_empty() && self.queued_inputs == 0
    }
    pub(super) fn turn_started(&mut self) {
        self.queued_inputs = self.queued_inputs.saturating_sub(1);
    }
    pub fn reset(&mut self) {
        self.queued_inputs = 0;
        self.managed = false;
        self.pending.clear();
        self.submitted.clear();
        self.awaiting_input_hook = None;
        self.hinted.clear();
        self.manual_check = false;
        self.input_revision += 1;
    }
}

impl super::TerminalRecord {
    pub(super) fn observe_input_ownership(&mut self) {
        let activity = &self.summary.activity;
        // Stopping the current turn from chat is not a manual takeover. The
        // queue still sees Interrupted and requires an explicit resume.
        if activity.state == ActivityState::Interrupted && activity.interrupt_requested {
            return;
        }
        let input = &mut self.notification;
        if matches!(
            activity.state,
            ActivityState::Failed | ActivityState::Interrupted
        ) && (input.managed || !input.pending.is_empty())
        {
            input.managed = false;
            input.pending.clear();
            input.hinted.clear();
            input.input_revision += 1;
        }
    }
}
pub(crate) enum WorkReceipt {
    Queued(&'static str),
    Confirmed(String),
}
pub(super) struct Submission {
    work_confirmation: Option<String>,
    session: String,
    batch: Vec<String>,
}

#[derive(Clone, Serialize)]
pub struct NotificationSnapshot {
    pub terminal_id: String,
    pub session_id: Option<String>,
    pub managed: bool,
    pub writing: bool,
    pub input_revision: u64,
    pub identity_revision: u64,
    pub draft_revision: Option<u64>,
    pub waiting: bool,
    pub error: Option<String>,
    pub revision: u64,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReminderKind<'a> {
    Automatic,
    Manual,
    // A real, retained user message to the original, untouched worker.
    CodexChat(&'a str, &'a str),
    // Only for an unattended resume, before any other input on that PTY.
    AgyStartup(
        &'a str,
        &'a str,
        Option<&'a [String]>,
        Option<&'a crate::workspace::dispatch::Delivery>,
    ),
    Work(u64, &'a crate::workspace::dispatch::Delivery),
    Direct(u64, &'a str, messaging::MessageDelivery),
    // Only still-managed, original bindings can drain deferred chat messages.
    Pending(&'a super::chat_queue::Entry, messaging::MessageDelivery),
}
impl ReminderKind<'_> {
    // An idle Codex worker can acknowledge a real user turn. A PTY write
    // (notably Tab through ConPTY) does not prove the worker consumed it.
    fn needs_chat_receipt(self, summary: &super::TerminalSummary) -> bool {
        use messaging::MessageDelivery::Queue;
        summary.agent == crate::domain::AgentTool::Codex
            && match self {
                Self::CodexChat(..) | Self::Pending(_, Queue) => true,
                Self::Direct(_, _, Queue) => matches!(
                    summary.activity.state,
                    ActivityState::Idle
                        | ActivityState::Completed
                        | ActivityState::Interrupted
                        | ActivityState::Failed
                ),
                _ => false,
            }
    }

    fn user_initiated(self) -> bool {
        matches!(self, Self::Manual | Self::Direct(..))
    }

    fn delivery(self) -> messaging::MessageDelivery {
        match self {
            Self::Manual => messaging::MessageDelivery::Steer,
            Self::Direct(_, _, delivery) | Self::Pending(_, delivery) => delivery,
            _ => messaging::MessageDelivery::Queue,
        }
    }

    fn mailbox(self) -> bool {
        matches!(
            self,
            Self::Automatic | Self::Manual | Self::AgyStartup(_, _, Some(_), _)
        )
    }

    fn eligible(self, state: ActivityState) -> bool {
        use crate::terminal::activity::DispatchActivity::*;
        let activity = state.dispatch_activity();
        if let Self::Pending(item, mode) = self {
            return activity == Ready
                || (item.resume_revision.is_some() && matches!(activity, Interrupted | Failed))
                || (mode == messaging::MessageDelivery::Steer && activity == Working);
        }
        if let Self::Work(_, d) = self {
            // A prompt-free resume may have no user hook. Only the pinned
            // native worker can establish readiness in this state.
            return activity == Ready
                || (activity == Unknown && d.resumed && d.resume_without_prompt());
        }
        matches!(activity, Ready | Unknown)
            || self.user_initiated() && matches!(activity, Working | Interrupted | Failed)
    }

    fn matches_work(self, r: &super::TerminalRecord) -> bool {
        let (revision, d) = match self {
            Self::CodexChat(session, _) => {
                return untouched_resume(r, session, crate::domain::AgentTool::Codex)
            }
            Self::Pending(item, _) => {
                let a = &r.summary.activity;
                return item.matches(&r.summary)
                    && (!matches!(a.state, ActivityState::Failed | ActivityState::Interrupted)
                        || item.resume_revision == Some(a.revision));
            }
            Self::Work(revision, d) => (revision, d),
            Self::AgyStartup(_, _, _, Some(d)) => (0, d),
            _ => return true,
        };
        r.summary.identity_revision == revision
            && r.summary.agent.as_str() == d.tool
            && r.summary.session_id.as_ref() == Some(&d.target_session_id)
            && r.root_native_session_id.as_ref() == Some(&d.native_id)
            && !r.session_access.is_empty()
            && r.notification.agy_paste_prefix.is_none()
            && r.notification.queued_inputs == 0
            && (r.summary.activity.state != ActivityState::Unknown
                || r.summary.activity.revision == 0)
            && (!d.automatic
                || matches!(self, Self::AgyStartup(..))
                || automatic_ready_for_work(
                    r,
                    &d.target_session_id,
                    d.resumed && d.resume_without_prompt(),
                )
                .is_ok())
    }

    fn input_available(self, state: &NotificationState) -> bool {
        if let Self::Pending(_, mode) = self {
            return state.managed
                && !state.manual_input
                && state.agy_paste_prefix.is_none()
                && (mode == messaging::MessageDelivery::Steer || state.queued_inputs == 0);
        }
        !state.manual_input && (self.user_initiated() || state.managed)
    }
}
pub(crate) const MAIL_CONTEXT: &str = "📩调用 NoEnding inbox_receive，传入新的 request_id。";
pub(crate) const INCOMING_MAIL_REMINDER: &str = "📩";
const MANUAL_MAIL_REMINDER: &str = "用 NoEnding 查收未读信件，核对来源并处理。";

// A managed terminal can receive reminders as before. Starting a new process
// requires a specific unread arrival, not an unrelated unread count.
pub(crate) fn allows_cold_wake(
    db: &Db,
    home: Option<&crate::workspace::home::NoEndingHome>,
    session: &str,
    ids: &[String],
) -> bool {
    let Ok(unread) = db.mailbox_unread_ids(session) else {
        return false;
    };
    let targets: std::collections::HashSet<_> = ids.iter().collect();
    unread.iter().any(|id| {
        targets.contains(id)
            && match db.mailbox_is_peer(session, id) {
                Ok(false) => true,
                Ok(true) => {
                    home.is_some_and(|h| crate::remote::peers::can_wake(db, h, session, id))
                }
                Err(_) => false,
            }
    })
}

// The final check runs while this submission owns the writer. Callers
// acquiring it must also check notification.writing under the same lock.
type Readiness = std::result::Result<(), &'static str>;

fn automatic_candidate(r: &super::TerminalRecord, session: &str) -> Readiness {
    automatic_candidate_for_work(r, session, false)
}

fn automatic_candidate_for_work(
    r: &super::TerminalRecord,
    session: &str,
    resumed_without_prompt: bool,
) -> Readiness {
    use crate::domain::AgentTool;
    let n = &r.notification;
    if !r.summary.live
        || !matches!(
            r.summary.agent,
            AgentTool::Codex | AgentTool::Pi | AgentTool::ClaudeCode | AgentTool::Antigravity
        )
        || r.summary.session_id.as_deref() != Some(session)
        || session.is_empty()
        || r.session_access.is_empty()
        || !r
            .root_native_session_id
            .as_deref()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        || r.writer.is_none()
    {
        return Err("terminal_unbound");
    }
    if !n.managed {
        return Err("unmanaged");
    }
    if n.manual_input {
        return Err("manual_input");
    }
    let activity = r.summary.activity.state.dispatch_activity();
    if activity != crate::terminal::activity::DispatchActivity::Ready
        && !(resumed_without_prompt
            && activity == crate::terminal::activity::DispatchActivity::Unknown
            && r.summary.activity.revision == 0)
    {
        return Err("terminal_not_idle");
    }
    if n.awaiting_input_hook.is_some() || n.agy_paste_prefix.is_some() || !n.delivery_queue_clear()
    {
        return Err("pending_input");
    }
    if n.error.is_some() {
        return Err("delivery_error");
    }
    Ok(())
}

fn automatic_ready(r: &super::TerminalRecord, session: &str) -> Readiness {
    automatic_ready_for_work(r, session, false)
}

fn automatic_ready_for_work(
    r: &super::TerminalRecord,
    session: &str,
    resumed_without_prompt: bool,
) -> Readiness {
    if resumed_without_prompt {
        automatic_candidate_for_work(r, session, true)?;
    } else {
        automatic_candidate(r, session)?;
    }
    #[cfg(any(target_os = "macos", windows))]
    if events::bound_worker(r) {
        return Ok(());
    }
    Err("terminal_unbound")
}

fn untouched_agy(r: &super::TerminalRecord, session: &str) -> bool {
    untouched_resume(r, session, crate::domain::AgentTool::Antigravity)
}

fn untouched_resume(
    r: &super::TerminalRecord,
    session: &str,
    agent: crate::domain::AgentTool,
) -> bool {
    r.summary.live
        && r.summary.agent == agent
        && r.summary.session_id.as_deref() == Some(session)
        && r.summary.identity_revision == 0
        && r.summary.activity.revision == 0
        && r.root_native_session_id.is_some()
        && !r.session_access.is_empty()
        && r.notification.managed
        && !r.notification.manual_input
        && r.notification.queued_inputs == 0
        && r.notification.input_revision == 0
        && !r.notification.writing
}

// The native stop hook can precede the worker's transition to idle.
// Only a preflight with no turn/start returns Ok(false) for a pinned
// Codex queue item. Success and uncertain I/O both end this operation.
// Never hold a database, writer, terminal or input lock between checks.
#[cfg(any(target_os = "macos", windows))]
fn wait_for_idle_worker(
    mut attempt: impl FnMut() -> Result<bool>,
    current: impl Fn() -> bool,
    mut pause: impl FnMut(std::time::Duration),
) -> Result<bool> {
    for delay in [0, 80, 160, 320, 640, 800] {
        if delay != 0 {
            pause(std::time::Duration::from_millis(delay));
        }
        if !current() {
            return Ok(false);
        }
        if attempt()? {
            return Ok(true);
        }
    }
    Ok(false)
}

impl TerminalRegistry {
    pub fn notification_state(&self, id: &str) -> Result<NotificationSnapshot> {
        let records = self.records.lock().map_err(|_| other("终端不可用"))?;
        let r = records
            .get(id)
            .ok_or_else(|| other("终端不存在"))?
            .lock()
            .map_err(|_| other("终端不可用"))?;
        Ok(NotificationSnapshot {
            terminal_id: id.into(),
            session_id: r.summary.session_id.clone(),
            managed: r.notification.managed,
            writing: r.notification.writing,
            input_revision: r.notification.input_revision,
            identity_revision: r.summary.identity_revision,
            draft_revision: r
                .notification
                .manual_input
                .then_some(r.notification.draft_revision),
            waiting: r.summary.activity.state == ActivityState::Waiting,
            error: r.notification.error.clone(),
            revision: r.notification.input_revision,
        })
    }
    pub fn set_managed(
        &self,
        db: &Db,
        id: &str,
        identity: u64,
        managed: bool,
    ) -> Result<NotificationSnapshot> {
        self.set_managed_with_confirmation(db, id, identity, managed, None)
    }
    pub fn set_managed_with_confirmation(
        &self,
        db: &Db,
        id: &str,
        identity: u64,
        managed: bool,
        confirmed_draft_revision: Option<u64>,
    ) -> Result<NotificationSnapshot> {
        #[cfg(windows)]
        if managed {
            let binding = self
                .records
                .lock()
                .unwrap()
                .get(id)
                .and_then(|record| record.lock().unwrap().windows_binding.clone());
            if binding.is_some_and(|weak| weak.upgrade().is_none_or(|b| !b.may_remind())) {
                return Err(other("当前终端尚未确认会话授权"));
            }
        }
        {
            let records = self.records.lock().map_err(|_| other("终端不可用"))?;
            let mut r = records
                .get(id)
                .ok_or_else(|| other("终端不存在"))?
                .lock()
                .map_err(|_| other("终端不可用"))?;
            if !r.summary.live || r.summary.identity_revision != identity {
                return Err(other("终端身份已变化或尚未绑定"));
            }
            // A fresh CLI may need login or a first prompt before it can
            // bind. The user can always take over that exact live terminal.
            let session = r.summary.session_id.as_deref();
            if r.notification.managed != managed {
                if r.notification.writing {
                    return Err(other("正在提交消息，请稍后再切换托管状态"));
                }
                if managed
                    && matches!(
                        r.summary.activity.state,
                        ActivityState::Failed | ActivityState::Interrupted
                    )
                {
                    return Err(other("运行工具当前状态不允许开启自动托管"));
                }
                if managed && !crate::adapters::adapter_for(r.summary.agent).has_terminal_cli() {
                    return Err(other("此运行工具不支持终端托管"));
                }
                if managed && r.summary.activity.state == ActivityState::Waiting {
                    return Err(other("请先处理运行工具正在等待的确认"));
                }
                if managed
                    && r.notification.manual_input
                    && confirmed_draft_revision != Some(r.notification.draft_revision)
                {
                    return Err(other("终端输入已变化，请重新开启托管并确认没有草稿。"));
                }
                let bound = session.map(str::to_owned);
                r.notification.pending = if managed {
                    let session = session.ok_or_else(|| other("终端尚未绑定"))?;
                    delivery::backlog(db, session)?
                        .into_iter()
                        .filter(|id| !r.notification.submitted.contains(id))
                        .collect()
                } else {
                    Vec::new()
                };
                if managed {
                    r.notification.manual_input = false;
                    r.notification.awaiting_input_hook = None;
                }
                // Closing an explicitly unmanaged terminal must not let a cold
                // work order retake it. Only this user action clears the veto.
                if let Some(s) = bound.as_deref() {
                    db.write().execute(if managed {"DELETE FROM dispatch_unmanaged WHERE session_id=?"}
                      else {"INSERT OR IGNORE INTO dispatch_unmanaged SELECT id FROM sessions WHERE id=?"},[s])?;
                }
                r.notification.managed = managed;
                r.notification.error = None;
                r.notification.input_revision += 1;
            }
        }
        self.emit_notifications();
        self.kick_notifications(id);
        self.notification_state(id)
    }
    /// Occupied external Codex threads own their next turn. No embedded
    /// fallback is safe once we may have delivered to that thread.
    #[cfg(test)]
    pub(crate) fn notify_external_writer(
        &self,
        db: &Db,
        home: &crate::workspace::home::NoEndingHome,
        session: &str,
        arrivals: Option<&[String]>,
    ) -> Result<bool> {
        self.external_mail(db, home, session, arrivals)
            .map(|result| result.is_some())
    }

    /// None means no writer. Some(false) defers the original batch.
    pub(crate) fn external_mail(
        &self,
        db: &Db,
        home: &crate::workspace::home::NoEndingHome,
        session: &str,
        arrivals: Option<&[String]>,
    ) -> Result<Option<bool>> {
        self.external_delivery(db, home, session, |writer| {
            if let Some(ids) = arrivals {
                return writer.remind_when_idle(db, session, || {
                    allows_cold_wake(db, Some(home), session, ids)
                });
            }
            writer.remind(db, session, || {
                db.mailbox_unread_ids(session)
                    .is_ok_and(|ids| !ids.is_empty())
            })?;
            Ok(true)
        })
    }

    /// Resolve the owner once for mail and scheduled prompts.
    /// Hold the reservation through queue submission. Only None permits spawn.
    pub(crate) fn external_delivery(
        &self,
        db: &Db,
        home: &crate::workspace::home::NoEndingHome,
        session: &str,
        deliver: impl FnOnce(&crate::adapters::codex::inbox::Writer) -> Result<bool>,
    ) -> Result<Option<bool>> {
        let row = db
            .get_session(session)?
            .ok_or_else(|| other("目标会话不存在"))?;
        #[cfg(target_os = "macos")]
        if crate::external_session::claude_loaded(&row) {
            return Ok(Some(false));
        }
        // agy cannot accept a queued turn from a second process. Wait for release.
        if crate::adapters::antigravity::cli_writer_active(&row)? {
            return Ok(Some(false));
        }
        let Some(writer) = crate::adapters::codex::inbox::loaded(&row)? else {
            return Ok(None);
        };
        let _reservation = self.reserve_resume(session)?;
        crate::launcher::availability::validate_resume_session(&row)?;
        #[cfg(any(target_os = "macos", windows))]
        super::launch::LaunchScope::resolve(
            db,
            home,
            std::path::Path::new(
                row.cwd
                    .as_deref()
                    .ok_or_else(|| other("目标会话缺少工作目录"))?,
            ),
            Some(session),
            false,
        )?;
        deliver(&writer).map(Some)
    }

    // Recovery mail is excluded from normal discovery until acknowledged.
    // Attach its exact ID to this terminal only. The post-recovery mailbox
    // pass checks worker readiness, unread state and the lease before submit.
    pub(crate) fn queue_upgrade_notice(
        &self,
        id: &str,
        session: &str,
        notice: String,
    ) -> Result<()> {
        let records = self.records.lock().unwrap();
        let mut r = records
            .get(id)
            .ok_or_else(|| other("接续终端不存在"))?
            .lock()
            .unwrap();
        if !r.summary.live
            || r.summary.session_id.as_deref() != Some(session)
            || r.summary.agent != crate::domain::AgentTool::Codex
            || r.summary.identity_revision != 0
            || r.session_access.is_empty()
            || !r.notification.managed
            || r.notification.manual_input
        {
            return Err(other("接续会话身份或托管状态已变化"));
        }
        #[cfg(target_os = "macos")]
        if !events::bound_worker(&r) {
            return Err(other("接续终端缺少可信的 Codex 事件通道"));
        }
        if !r.notification.pending.contains(&notice) && !r.notification.submitted.contains(&notice)
        {
            r.notification.pending.push(notice);
        }
        Ok(())
    }

    pub(crate) fn record_initial_reminder(&self, id: &str, session: &str, ids: &[String]) {
        if let Some(record) = self.records.lock().unwrap().get(id) {
            let mut r = record.lock().unwrap();
            if r.summary.live && r.summary.session_id.as_deref() == Some(session) {
                r.notification.submitted.extend(ids.iter().cloned());
                r.notification.pending.retain(|id| !ids.contains(id));
            }
        }
    }

    pub fn initialize_mailboxes(&self, db: &Db) -> Result<()> {
        *self.delivery.lock().unwrap() = Delivery::open(db)?;
        Ok(())
    }
    // Coalesce readiness checks across terminals. The hold on mail for
    // an unaccepted order can expire without another hook or database write.
    fn retry_event_mail(&self, kind: ReminderKind<'_>) {
        let Some(app) = self.app.clone() else { return };
        if kind != ReminderKind::Automatic || self.notification_retry.swap(true, Ordering::AcqRel) {
            return;
        }
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let registry = app.state::<TerminalRegistry>();
            registry.notification_retry.store(false, Ordering::Release);
            registry.kick_notifications("");
        });
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn attach_waking_batch(&self, ids: &[String]) {
        self.delivery
            .lock()
            .unwrap()
            .attached
            .extend(ids.iter().cloned());
    }

    pub(crate) fn kick_notifications(&self, _terminal: &str) {
        self.notification_dirty.store(true, Ordering::Release);
        let Some(app) = self.app.clone() else { return };
        // Recovery publishes the reserved sessions before opening the first pass.
        if !crate::background::ready(&app) {
            return;
        }
        if self.notification_worker.swap(true, Ordering::AcqRel) {
            return;
        }
        std::thread::spawn(move || {
            let registry = app.state::<TerminalRegistry>();
            loop {
                registry.notification_dirty.store(false, Ordering::Release);
                let state = app.state::<crate::commands::AppState>();
                if let Some(queue) = app.try_state::<super::chat_queue::ChatQueue>() {
                    queue.drain(&registry, &state.db);
                }
                if let Err(e) = registry.check_mailboxes(&state.db) {
                    eprintln!("[mailbox] {e}");
                    registry.retry_event_mail(ReminderKind::Automatic);
                }
                if registry.notification_dirty.load(Ordering::Acquire) {
                    continue;
                }
                registry.notification_worker.store(false, Ordering::Release);
                if registry.notification_dirty.load(Ordering::Acquire) {
                    registry.kick_notifications("");
                }
                break;
            }
        });
    }
    pub(crate) fn emit_notifications(&self) {
        if let Some(app) = &self.app {
            let _ = app.emit("terminal-notifications-changed", ());
        }
    }
    fn waiting_for_order(&self, db: &Db, session: &str) -> Result<bool> {
        if !crate::mailbox::receive::pending(db, session)? {
            return Ok(false);
        }
        self.retry_event_mail(ReminderKind::Automatic);
        Ok(true)
    }
    pub fn check_mailboxes(&self, db: &Db) -> Result<()> {
        let _pass = self.mailbox_pass.lock().unwrap();
        let arrivals = {
            let mut delivery = self.delivery.lock().unwrap();
            let batches = delivery.collect(db)?;
            if delivery.retry_pending {
                self.retry_event_mail(ReminderKind::Automatic);
            }
            batches
        };
        for (session, ids) in arrivals {
            if !crate::packages::official::session_enabled(db, &session)? {
                continue;
            }
            if self
                .app
                .as_ref()
                .is_some_and(|app| crate::background::recovery::managed(app, &session).is_some())
                || self.waiting_for_order(db, &session)?
                || self.waking_sessions.lock().unwrap().contains(&session)
            {
                continue;
            }
            let unread: std::collections::HashSet<_> =
                db.mailbox_unread_ids(&session)?.into_iter().collect();
            let mut live: Vec<_> = ids
                .iter()
                .filter(|id| unread.contains(*id))
                .cloned()
                .collect();
            if !live.is_empty() {
                if let Some(t) = self.for_session(&session) {
                    let valid = db
                        .get_session(&session)?
                        .is_some_and(|row| !row.is_archived() && row.agent == t.agent);
                    let records = self.records.lock().unwrap();
                    if let Some(r) = records.get(&t.terminal_id) {
                        let mut r = r.lock().unwrap();
                        if !r.summary.live
                            || r.summary.identity_revision != t.identity_revision
                            || r.summary.session_id.as_deref() != Some(&session)
                        {
                            continue;
                        }
                        if r.notification.managed && (!valid || r.session_access.is_empty()) {
                            r.notification.reset();
                        }
                        // A failed paste disables automation to protect the
                        // editor. Keep the unsubmitted batch for recovery.
                        if !r.notification.managed
                            && r.notification.manual_input
                            && !r.notification.pending.is_empty()
                        {
                            continue;
                        }
                        if r.notification.managed {
                            self.delivery
                                .lock()
                                .unwrap()
                                .attached
                                .extend(live.iter().cloned());
                            r.notification.pending.retain(|id| unread.contains(id));
                            r.notification.submitted.retain(|id| unread.contains(id));
                            let seen: std::collections::HashSet<_> =
                                r.notification.pending.iter().cloned().collect();
                            for id in live {
                                if !seen.contains(&id) && !r.notification.submitted.contains(&id) {
                                    r.notification.pending.push(id);
                                }
                            }
                            continue;
                        }
                    }
                } else if let Some(s) = db.get_session(&session)? {
                    {
                        let mut delivery = self.delivery.lock().unwrap();
                        let (attached, new): (Vec<_>, Vec<_>) = live
                            .into_iter()
                            .partition(|id| delivery.attached.contains(id));
                        delivery.dismiss(db, &session, &attached)?;
                        if !new.is_empty() && !delivery.can_start(&new) {
                            continue;
                        }
                        live = new;
                    }
                    let adapter = crate::adapters::adapter_for(s.agent);
                    if !live.is_empty()
                        && !s.is_archived()
                        && adapter.has_terminal_cli()
                        && adapter.continue_route(&s) == crate::adapters::ResumeRoute::Terminal
                    {
                        let home = self.app.as_ref().and_then(crate::commands::noending_home);
                        if allows_cold_wake(db, home.as_ref(), &session, &live) {
                            self.start_wake(session, live);
                            continue;
                        }
                    } else if !live.is_empty() && !s.is_archived() {
                        self.delivery
                            .lock()
                            .unwrap()
                            .keep_for_connector(db, &session, &live)?;
                        continue;
                    }
                }
            }
            // Read, explicitly taken over, or no longer eligible.
            self.delivery.lock().unwrap().dismiss(db, &session, &ids)?;
        }
        let targets: Vec<_> = {
            let records = self.records.lock().unwrap();
            records
                .iter()
                .filter_map(|(id, r)| {
                    let mut r = r.lock().ok()?;
                    if !r.summary.live {
                        return None;
                    }
                    let kind = if r.notification.manual_check
                        && ReminderKind::Manual.eligible(r.summary.activity.state)
                    {
                        r.notification.manual_check = false;
                        ReminderKind::Manual
                    } else if r.notification.managed
                        && !r.notification.pending.is_empty()
                        && ReminderKind::Automatic.eligible(r.summary.activity.state)
                    {
                        ReminderKind::Automatic
                    } else {
                        return None;
                    };
                    Some((id.clone(), kind))
                })
                .collect()
        };
        for (id, kind) in targets {
            // A cleared queue can also mean failure or takeover. Acknowledge
            // the actual binding and batch at submit, not the earlier snapshot.
            if let Ok(Some(sent)) = self.remind(db, &id, kind) {
                self.finish_mail(db, &sent.session, &sent.batch)?;
            }
        }
        self.emit_notifications();
        Ok(())
    }
    pub fn request_reminder(&self, id: &str) -> Result<()> {
        {
            let records = self.records.lock().map_err(|_| other("终端不可用"))?;
            let mut r = records
                .get(id)
                .ok_or_else(|| other("终端不存在"))?
                .lock()
                .map_err(|_| other("终端不可用"))?;
            if !r.summary.live
                || r.summary.session_id.is_none()
                || r.notification.manual_input
                || !ReminderKind::Manual.eligible(r.summary.activity.state)
            {
                return Err(other("当前 运行工具 状态不允许提醒"));
            }
            r.notification.manual_check = true;
        }
        self.kick_notifications(id);
        Ok(())
    }
    pub(super) fn remind(
        &self,
        db: &Db,
        id: &str,
        kind: ReminderKind<'_>,
    ) -> Result<Option<Submission>> {
        let result = self.write_reminder(db, id, kind);
        if let Err(error) = &result {
            let records = self.records.lock().unwrap();
            if let Some(record) = records.get(id) {
                let mut r = record.lock().unwrap();
                r.notification.error = Some(error.to_string());
            }
            drop(records);
            self.emit_notifications();
        }
        result
    }

    /// Never put a chat prompt in the Codex resume argv. Some CLI sessions
    /// load successfully but silently discard that positional argument.
    /// Poll only readiness. A missing turn/start acknowledgement is final.
    pub(crate) fn submit_codex_chat(
        &self,
        db: &Db,
        id: &str,
        session: &str,
        body: &str,
    ) -> Result<()> {
        use std::time::{Duration, Instant};
        let record = self
            .records
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| other("终端已关闭"))?;
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if !untouched_resume(
                &record.lock().unwrap(),
                session,
                crate::domain::AgentTool::Codex,
            ) {
                return Err(other("原会话或输入已变化，未发送这条消息"));
            }
            if self
                .write_reminder(db, id, ReminderKind::CodexChat(session, body))?
                .is_some()
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(other("Codex 尚未就绪，消息未发送。请检查终端后重试"));
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    }

    pub(crate) fn submit_agy_startup(
        &self,
        db: &Db,
        id: &str,
        session: &str,
        text: &str,
        arrivals: Option<&[String]>,
        work: Option<crate::workspace::dispatch::ResumeWork<'_>>,
    ) -> Result<()> {
        use std::time::{Duration, Instant};
        let record = self
            .records
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| other("终端已关闭"))?;
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            || (arrivals.is_some() && text != INCOMING_MAIL_REMINDER)
        {
            return Err(other("不支持的终端启动消息"));
        }
        let start = Instant::now();
        let mut ready = None;
        loop {
            let (paste_enabled, native) = {
                let r = record.lock().unwrap();
                if !untouched_agy(&r, session) {
                    return Err(other("Antigravity 会话或输入已变化，未发送启动消息"));
                }
                (
                    r.notification.agy_paste_prefix.is_none(),
                    r.root_native_session_id.clone(),
                )
            };
            if start.elapsed() >= Duration::from_secs(30) {
                return Err(other("Antigravity 未准备好接收输入，请检查登录或目录确认"));
            }
            if paste_enabled {
                let row = db
                    .get_session(session)?
                    .ok_or_else(|| other("会话已移除"))?;
                if row.is_archived()
                    || native.as_deref() != Some(row.root_native_session_id.as_str())
                {
                    return Err(other("Antigravity 原生会话已变化"));
                }
                // The presence lock is a readiness check only. It cannot grant
                // tool access or stand in for the native lifecycle callback.
                if crate::adapters::antigravity::cli_writer_active(&row)? {
                    // The TUI and provider initialize concurrently. Allow the
                    // initial plugin policy refresh to settle after resume.
                    if ready.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2)
                        && start.elapsed() >= Duration::from_secs(6)
                    {
                        break;
                    }
                } else {
                    ready = None;
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        if let Some(ids) = arrivals {
            let home = self.app.as_ref().and_then(crate::commands::noending_home);
            if !allows_cold_wake(db, home.as_ref(), session, ids) {
                return Ok(());
            }
        }
        let prompt = crate::launcher::message::prepare(text)?;
        if let Some(file) = prompt.file {
            self.retain_runtime_file(id, file)?;
        }
        self.write_when_ready(
            db,
            id,
            ReminderKind::AgyStartup(session, &prompt.text, arrivals, work.map(|w| w.delivery)),
            || work.map_or(Ok(()), |w| (w.claim)()),
        )?
        .ok_or_else(|| other("Antigravity 启动消息未投递，终端已变化或来信已处理"))?;
        Ok(())
    }

    pub(crate) fn automatic_idle(&self, session: &str) -> bool {
        self.automatic_readiness(session).is_ok()
    }

    pub(crate) fn automatic_readiness(&self, session: &str) -> Readiness {
        let terminal = self.for_session(session).ok_or("terminal_missing")?;
        let record = self
            .records
            .lock()
            .ok()
            .and_then(|records| records.get(&terminal.terminal_id).cloned())
            .ok_or("terminal_missing")?;
        #[cfg(windows)]
        if !events::authorized(&record) {
            return Err("terminal_unauthorized");
        }
        let r = record.lock().map_err(|_| "terminal_unavailable")?;
        if r.notification.writing {
            return Err("terminal_writing");
        }
        automatic_ready(&r, session)
    }

    /// A known pause has its own recovery action. Absence of a reliable
    /// signal instead uses the scheduler's bounded readiness wait.
    pub(crate) fn work_pause(&self, session: &str) -> Option<&'static str> {
        // With no local terminal, a deferred delivery belongs to an external
        // writer (Codex busy or AGY still holding its session). Its current
        // turn is not a startup wait, regardless of how long it runs.
        let Some(terminal) = self.for_session(session) else {
            return Some("原会话由外部工具占用，等待空闲或释放。请检查原会话及队列支持");
        };
        let state = self.notification_state(&terminal.terminal_id).ok()?;
        if !state.managed {
            return Some("请在原终端检查状态并恢复托管");
        }
        if state.draft_revision.is_some() {
            return Some("请在原终端处理草稿后恢复托管");
        }
        match terminal.activity.state.dispatch_activity() {
            crate::terminal::activity::DispatchActivity::Working => {
                Some("原会话正在工作，等待本轮结束")
            }
            crate::terminal::activity::DispatchActivity::Waiting => {
                Some("请在原终端处理待确认的请求")
            }
            _ => None,
        }
    }

    pub(crate) fn submit_work(
        &self,
        db: &Db,
        terminal: &super::TerminalSummary,
        d: &crate::workspace::dispatch::Delivery,
        claim: impl FnOnce() -> Result<()>,
    ) -> Result<Option<WorkReceipt>> {
        if terminal.agent.as_str() != d.tool {
            return Err(other("运行工具已变化"));
        }
        self.write_when_ready(
            db,
            &terminal.terminal_id,
            ReminderKind::Work(terminal.identity_revision, d),
            claim,
        )
        .map(|sent| {
            sent.map(|s| match s.work_confirmation {
                Some(proof) => WorkReceipt::Confirmed(proof),
                None => WorkReceipt::Queued("已向绑定终端提交，等待查收原信或回信"),
            })
        })
    }

    /// Submit user-authored text to the currently bound terminal, not its mailbox.
    pub(crate) fn send_terminal_message(
        &self,
        db: &Db,
        id: &str,
        identity: u64,
        body: &str,
        delivery: messaging::MessageDelivery,
    ) -> Result<()> {
        if body.trim().is_empty()
            || body.len() > 16_384
            || body
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(other("消息需非空且不超过 16 KiB，不可包含终端控制字符"));
        }
        if self
            .write_reminder(db, id, ReminderKind::Direct(identity, body, delivery))?
            .is_some()
        {
            Ok(())
        } else {
            Err(other("当前终端无法接收消息，请检查会话状态"))
        }
    }

    pub(super) fn deliver_pending(
        &self,
        db: &Db,
        item: &super::chat_queue::Entry,
        delivery: messaging::MessageDelivery,
    ) -> Result<bool> {
        let kind = ReminderKind::Pending(item, delivery);
        let send = || {
            self.write_reminder(db, &item.terminal_id, kind)
                .map(|s| s.is_some())
        };
        #[cfg(any(target_os = "macos", windows))]
        if delivery == messaging::MessageDelivery::Queue {
            let record = self.records.lock().unwrap().get(&item.terminal_id).cloned();
            if let Some(record) = record {
                let snapshot = {
                    let r = record.lock().unwrap();
                    (kind.needs_chat_receipt(&r.summary) && events::bound_worker(&r))
                        .then(|| (r.summary.activity.clone(), r.notification.input_revision))
                };
                if let Some((turn, input)) = snapshot {
                    return wait_for_idle_worker(
                        send,
                        || {
                            let r = record.lock().unwrap();
                            item.matches(&r.summary)
                                && r.summary.activity.same_signal_as(&turn)
                                && r.notification.input_revision == input
                                && !r.notification.writing
                                && kind.input_available(&r.notification)
                                && !r.session_access.is_empty()
                                && events::bound_worker(&r)
                        },
                        std::thread::sleep,
                    );
                }
            }
        }
        send()
    }

    fn write_reminder(
        &self,
        db: &Db,
        id: &str,
        kind: ReminderKind<'_>,
    ) -> Result<Option<Submission>> {
        self.write_when_ready(db, id, kind, || Ok(()))
    }

    fn write_when_ready(
        &self,
        db: &Db,
        id: &str,
        kind: ReminderKind<'_>,
        claim: impl FnOnce() -> Result<()>,
    ) -> Result<Option<Submission>> {
        let _permit = crate::background::begin_terminal(self.app.as_ref())?;
        // One local operation owns the writer; no lock is retained for a model response.
        let _action = self
            .notification_actions
            .lock()
            .map_err(|_| other("通知不可用"))?;
        let record = self
            .records
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| other("终端不存在"))?;
        let mailbox = kind.mailbox();
        if mailbox {
            let tool = record
                .lock()
                .map_err(|_| other("终端不可用"))?
                .summary
                .agent;
            if !crate::packages::official::enabled(db, tool) {
                return Ok(None);
            }
        }
        #[cfg(windows)]
        let native_root = {
            let binding = record.lock().unwrap().windows_binding.clone();
            if let Some(weak) = binding {
                let binding = weak
                    .upgrade()
                    .ok_or_else(|| other("当前终端的会话授权已失效"))?;
                if let ReminderKind::AgyStartup(session, ..) = kind {
                    // Only the launch operation which reserved this exact
                    // resume may deliver the original argv payload. A normal
                    // send still requires the first authenticated hook.
                    let r = record.lock().unwrap();
                    if !binding.may_remind() || !binding.matches(&r) || !untouched_agy(&r, session)
                    {
                        return Err(crate::error::AppError::TerminalAwaitingIdentity);
                    }
                } else if mailbox
                    || matches!(kind, ReminderKind::CodexChat(..))
                    || matches!(kind, ReminderKind::Work(_, d) if d.resumed && d.resume_without_prompt() && d.tool=="codex")
                {
                    // A resumed Codex may have no user hook yet. Only a native turn
                    // can use its pinned resume proof. Route::prepare also
                    // requires the private worker, loaded thread and exact rollout.
                    // This never enables manual input or session RPC.
                    if !binding.may_remind() {
                        return Err(other("当前终端的会话授权已失效"));
                    }
                } else if !binding.authorized() {
                    return Err(if binding.may_remind() {
                        crate::error::AppError::TerminalAwaitingIdentity
                    } else {
                        other("当前终端的会话授权已失效")
                    });
                }
                binding.native_root().map(std::path::Path::to_owned)
            } else {
                None
            }
        };
        #[cfg(not(windows))]
        let native_root: Option<std::path::PathBuf> = None;
        let (summary, writer, input_revision, mut batch) = {
            let r = record.lock().unwrap();
            if let ReminderKind::AgyStartup(session, ..) = kind {
                if !untouched_agy(&r, session) || r.notification.agy_paste_prefix.is_some() {
                    return Ok(None);
                }
            }
            if matches!(kind, ReminderKind::Automatic) && r.notification.agy_paste_prefix.is_some()
            {
                // Keep this batch pending for the next mailbox pass.
                return Ok(None);
            }
            if !r.summary.live
                || r.notification.writing
                || !kind.matches_work(&r)
                || (mailbox && r.session_access.is_empty())
                || !kind.eligible(r.summary.activity.state)
                || !kind.input_available(&r.notification)
                || matches!(kind, ReminderKind::Direct(revision, _, _) if r.summary.identity_revision != revision)
            {
                return if kind == ReminderKind::Manual {
                    Err(other("当前 运行工具 状态不允许提醒"))
                } else {
                    Ok(None)
                };
            }
            (
                r.summary.clone(),
                r.writer.clone().ok_or_else(|| other("终端输入不可用"))?,
                r.notification.input_revision,
                match kind {
                    ReminderKind::AgyStartup(_, _, Some(ids), _) => ids.to_vec(),
                    _ => r.notification.pending.clone(),
                },
            )
        };
        let session = summary
            .session_id
            .as_deref()
            .ok_or_else(|| other("终端尚未绑定会话"))?;
        if matches!(kind, ReminderKind::Automatic) && self.waiting_for_order(db, session)? {
            return Ok(None);
        }
        let mut input = writer.lock().map_err(|_| other("终端输入不可用"))?;
        let session_valid = || -> Result<bool> {
            Ok(db
                .get_session(session)?
                .is_some_and(|row| !row.is_archived() && row.agent == summary.agent))
        };
        if (mailbox
            || matches!(
                kind,
                ReminderKind::AgyStartup(..) | ReminderKind::Pending(..)
            ))
            && !session_valid()?
        {
            return Err(other("收件会话不可用"));
        }
        let unread = if mailbox {
            db.mailbox_unread_ids(session)?
        } else {
            Vec::new()
        };
        if kind == ReminderKind::Manual {
            batch = unread.clone();
        } else if mailbox {
            batch.retain(|id| unread.contains(id));
        }
        if mailbox && batch.is_empty() {
            let mut r = record.lock().unwrap();
            if r.summary.identity_revision == summary.identity_revision
                && r.notification.input_revision == input_revision
            {
                r.notification.pending.clear();
            }
            return Ok(None);
        }
        #[cfg(any(target_os = "macos", windows))]
        let route = events::Route::prepare(db, &record, &summary, session, kind)?;
        #[cfg(any(target_os = "macos", windows))]
        if kind.needs_chat_receipt(&summary) && !matches!(route, events::Route::Codex(_)) {
            return Ok(None);
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        if kind.needs_chat_receipt(&summary) {
            return Err(other("当前平台不支持 Codex 会话接续"));
        }
        // Unknown is not an idle signal. Only a verified native channel may
        // deliver an automatic reminder before the first lifecycle callback.
        #[cfg(any(target_os = "macos", windows))]
        if kind == ReminderKind::Automatic
            && summary.activity.state == ActivityState::Unknown
            && matches!(&route, events::Route::Keyboard)
        {
            return Ok(None);
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        if kind == ReminderKind::Automatic && summary.activity.state == ActivityState::Unknown {
            return Ok(None);
        }
        #[cfg(any(target_os = "macos", windows))]
        if matches!(kind, ReminderKind::Work(..)) && !route.supports_work(summary.agent) {
            return Ok(None);
        }
        #[cfg(any(target_os = "macos", windows))]
        if matches!(route, events::Route::Wait) {
            self.retry_event_mail(kind);
            return Ok(None);
        }
        #[cfg(any(target_os = "macos", windows))]
        let native = !matches!(route, events::Route::Keyboard);
        #[cfg(not(any(target_os = "macos", windows)))]
        let native = false;
        if native
            && (!session_valid()?
                || (mailbox
                    && !db
                        .mailbox_unread_ids(session)?
                        .iter()
                        .any(|v| batch.contains(v))))
        {
            return Ok(None);
        }
        let key = messaging::submit_key(summary.agent, kind.delivery(), native_root.as_deref())
            .map_err(|e| other(e.message))?;
        // Persist an automatic occurrence only after the readiness checks.
        // Recheck the binding and draft after the database write.
        let startup_claim = if matches!(kind, ReminderKind::AgyStartup(_, _, _, Some(_))) {
            Some(claim)
        } else {
            claim()?;
            None
        };
        let lease = if kind == ReminderKind::Automatic {
            let Some(lease) = delivery::Lease::acquire(db, session, &batch, true)? else {
                // Another writer may have acknowledged or leased some of the IDs.
                let remaining = delivery::backlog(db, session)?;
                let mut r = record.lock().unwrap();
                if r.summary.identity_revision == summary.identity_revision {
                    r.notification.pending.retain(|id| remaining.contains(id));
                }
                self.retry_event_mail(kind);
                return Ok(None);
            };
            Some(lease)
        } else {
            None
        };
        {
            let mut r = record.lock().unwrap();
            if !r.summary.live
                || r.notification.writing
                || !kind.matches_work(&r)
                || (mailbox && r.session_access.is_empty())
                || r.summary.identity_revision != summary.identity_revision
                || r.notification.input_revision != input_revision
                || (kind.needs_chat_receipt(&summary)
                    && !r.summary.activity.same_signal_as(&summary.activity))
                || matches!(kind, ReminderKind::AgyStartup(target,..) if !untouched_agy(&r,target))
                || !kind.eligible(r.summary.activity.state)
                || !kind.input_available(&r.notification)
            {
                drop(r);
                if let Some(lease) = lease {
                    lease.release(db)?;
                }
                return if kind == ReminderKind::Manual {
                    Err(other("通知条件已变化"))
                } else {
                    Ok(None)
                };
            }
            r.notification.writing = true;
            r.notification.input_revision += 1;
        }
        self.emit_notifications();
        #[allow(unused_mut)]
        let mut deferred = false;
        #[allow(unused_mut)]
        let mut work_confirmation = None;
        let result = (|| -> std::io::Result<()> {
            let prompt = match kind {
                ReminderKind::CodexChat(_, prompt)
                | ReminderKind::AgyStartup(_, prompt, ..)
                | ReminderKind::Direct(_, prompt, _) => prompt,
                ReminderKind::Pending(item, _) => item.body.as_str(),
                ReminderKind::Work(_, d) => d.instruction.as_str(),
                ReminderKind::Automatic => INCOMING_MAIL_REMINDER,
                ReminderKind::Manual => MANUAL_MAIL_REMINDER,
            };
            #[cfg(any(target_os = "macos", windows))]
            if let ReminderKind::Work(_, d) = kind {
                // Recheck after the claim, before any native event or automatic paste.
                if native || d.automatic {
                    crate::workspace::dispatch::verify_submission(db, d)
                        .map_err(std::io::Error::other)?;
                    if d.automatic && !events::still_ready(&record, &summary, kind, input_revision)
                    {
                        deferred = true;
                        return Ok(());
                    }
                }
            }
            #[cfg(any(target_os = "macos", windows))]
            if native {
                match route.submit(prompt, kind, &record, &summary, self.app.as_ref())? {
                    events::Receipt::Deferred => deferred = true,
                    events::Receipt::Accepted => (),
                    events::Receipt::WorkAccepted => {
                        work_confirmation = Some("Pi 扩展已在绑定会话确认接收工作指令".into())
                    }
                    events::Receipt::Turn(id) => {
                        work_confirmation =
                            Some(format!("原生 Codex 已在绑定会话确认工作轮次 {id}"))
                    }
                }
                self.emit_activity();
                return Ok(());
            }
            // A resumed AGY process has seen no work until the first paste.
            // Claim rechecks the original letter and authorization atomically.
            if let Some(claim) = startup_claim {
                claim().map_err(std::io::Error::other)?;
            }
            input.write_all(
                messaging::paste_frame(summary.agent, prompt, cfg!(windows)).as_bytes(),
            )?;
            if let Some(gap) = messaging::reminder_submit_gap(summary.agent) {
                input.flush()?;
                // Keep user input locked out via `writing`, but let terminal
                // protocol replies reach the agent tool while the paste settles.
                drop(input);
                std::thread::sleep(gap);
                input = writer
                    .lock()
                    .map_err(|_| std::io::Error::other("终端输入不可用"))?;
            }
            if let ReminderKind::Work(_, d) | ReminderKind::AgyStartup(_, _, _, Some(d)) = kind {
                crate::workspace::dispatch::verify_submission(db, d).map_err(|_| {
                    std::io::Error::other("工作指令已失效或无法核实，已粘贴但未提交")
                })?;
                // A paste may already be visible. Never defer or retry at this point.
                #[cfg(any(target_os = "macos", windows))]
                if matches!(kind, ReminderKind::Work(..))
                    && d.automatic
                    && !events::still_ready(&record, &summary, kind, input_revision)
                {
                    return Err(std::io::Error::other("终端状态已变化，已粘贴但未提交"));
                }
            }
            if mailbox {
                // Paste and submit are separate PTY operations. Never submit
                // an obsolete prompt or erase possible user input on failure.
                if !session_valid().map_err(|e| std::io::Error::other(e.to_string()))? {
                    return Err(std::io::Error::other("收件会话不可用"));
                }
                let ids = db
                    .mailbox_unread_ids(session)
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
                if !ids
                    .iter()
                    .any(|id| kind == ReminderKind::Manual || batch.contains(id))
                {
                    return Err(std::io::Error::other("来信已处理，提醒已粘贴但未提交"));
                }
            }
            {
                let mut r = record.lock().unwrap();
                if !r.summary.live
                    || !kind.matches_work(&r)
                    || (mailbox && r.session_access.is_empty())
                    || r.summary.identity_revision != summary.identity_revision
                {
                    return Err(std::io::Error::other("终端已关闭或身份变化"));
                }
                if !kind.eligible(r.summary.activity.state)
                    || !kind.input_available(&r.notification)
                {
                    return Err(std::io::Error::other("通知条件已变化"));
                }
                if matches!(kind.delivery(), messaging::MessageDelivery::Queue)
                    || r.summary.activity.state != ActivityState::Working
                {
                    r.notification.queued_inputs += 1;
                }
            }
            messaging::write_submit(&mut **input, key)
        })();
        if deferred || (result.is_err() && !native) {
            if let Some(lease) = lease {
                if let Err(err) = lease.release(db) {
                    eprintln!("[mailbox] {err}");
                }
            }
        }
        {
            let mut r = record.lock().unwrap();
            r.notification.writing = false;
            r.notification.input_revision += 1;
            if deferred {
                drop(r);
                self.retry_event_mail(kind);
                self.emit_notifications();
                return Ok(None);
            }
            if result.is_ok() && mailbox && r.summary.identity_revision == summary.identity_revision
            {
                // A takeover only changes who types. It must not cause another
                // turn for unread mail already submitted to this same binding.
                r.notification.pending.clear();
                r.notification.submitted.extend(
                    unread
                        .into_iter()
                        .filter(|id| kind == ReminderKind::Manual || batch.contains(id)),
                );
            }
            if let Err(e) = &result {
                let retry = mailbox
                    && !native
                    && r.notification.managed
                    && r.summary.identity_revision == summary.identity_revision;
                r.notification.reset();
                if retry {
                    r.notification.pending = batch.clone();
                }
                r.notification.mark_manual_input(None);
                r.notification.error = Some(if native {
                    format!("事件投递未确认，请检查会话：{e}")
                } else {
                    format!("消息写入失败，请检查终端输入框：{e}")
                });
            }
        }
        self.emit_notifications();
        result
            .map(|_| {
                Some(Submission {
                    work_confirmation,
                    session: session.to_owned(),
                    batch,
                })
            })
            .map_err(|e| {
                let message = format!("消息写入失败，请检查终端后再操作：{e}");
                if matches!(
                    kind,
                    ReminderKind::Direct(..)
                        | ReminderKind::Pending(..)
                        | ReminderKind::CodexChat(..)
                ) {
                    crate::error::AppError::Io(std::io::Error::other(message))
                } else {
                    other(message)
                }
            })
    }
    pub fn edit_mailbox(
        &self,
        db: &Db,
        id: &str,
        identity: u64,
        message: &str,
        revision: i64,
        body: Option<&str>,
    ) -> Result<Option<crate::storage::mailbox::MailboxMessage>> {
        let _action = self
            .notification_actions
            .lock()
            .map_err(|_| other("通知不可用"))?;
        // Hold the record across the short mutation, making toggle/edit atomic.
        let records = self.records.lock().unwrap();
        let r = records
            .get(id)
            .ok_or_else(|| other("终端不存在"))?
            .lock()
            .unwrap();
        if r.notification.managed
            || r.notification.writing
            || !r.summary.live
            || r.summary.identity_revision != identity
        {
            return Err(other("请先接管终端并刷新会话身份，再编辑来信"));
        }
        let session = r
            .summary
            .session_id
            .as_deref()
            .ok_or_else(|| other("终端尚未绑定会话"))?;
        let old = db.mailbox_read(session, message)?;
        let result = if let Some(body) = body {
            Some(db.mailbox_edit(session, message, revision, body)?)
        } else {
            db.mailbox_delete(session, message, revision)?;
            None
        };
        let session = session.to_owned();
        drop(r);
        drop(records);
        if let Some(home) = self.app.as_ref().and_then(crate::commands::noending_home) {
            super::images::cleanup(&home, db, &session, Some(&old.body));
        }
        if let Some(app) = &self.app {
            let _ = app.emit("mailbox-changed", ());
        }
        Ok(result)
    }
}

impl TerminalRegistry {
    /// The native helper is only allowed to learn one bit, never sender,
    /// counts, text or a session ID. A hint is not a delivery receipt.
    pub(super) fn hook_mail_hint(
        &self,
        db: &Db,
        current: &super::TerminalSummary,
        event: &super::identity::NativeIdentityEvent,
    ) -> bool {
        use crate::domain::AgentTool::*;
        if !crate::packages::official::enabled(db, current.agent)
            || current.activity.state != ActivityState::Working
            || event
                .activity
                .as_ref()
                .is_some_and(|s| !current.activity.matches_turn(s))
            || !matches!(
                (current.agent, event.source.as_deref()),
                (Codex | ClaudeCode, Some("PostToolUse"))
                    | (Pi, Some("mailbox_context" | "mailbox_context_continue"))
                    | (Antigravity, Some("PreInvocation"))
            )
        {
            return false;
        }
        let Some(session) = current.session_id.as_deref() else {
            return false;
        };
        if self
            .app
            .as_ref()
            .is_some_and(|app| crate::background::recovery::managed(app, session).is_some())
            || self.waking_sessions.lock().unwrap().contains(session)
            || crate::mailbox::receive::pending(db, session).unwrap_or(true)
        {
            return false;
        }
        let Some(record) = self
            .records
            .lock()
            .unwrap()
            .get(&current.terminal_id)
            .cloned()
        else {
            return false;
        };
        let valid = |r: &super::TerminalRecord| {
            #[cfg(windows)]
            if r.windows_binding
                .as_ref()
                .is_some_and(|weak| weak.upgrade().is_none_or(|b| !b.may_remind()))
            {
                return false;
            }
            r.summary.live
                && r.notification.managed
                && !r.notification.writing
                && !r.session_access.is_empty()
                && r.summary.identity_revision == current.identity_revision
                && r.summary.activity.revision == current.activity.revision
                && r.summary.session_id.as_deref() == Some(session)
                && r.root_native_session_id.as_deref() == Some(&event.native_id)
        };
        let revision = {
            let r = record.lock().unwrap();
            if !valid(&r) {
                return false;
            }
            r.notification.input_revision
        };
        let Ok(ids) = db.mailbox_unread_ids(session) else {
            return false;
        };
        if ids.is_empty()
            || !db.get_session(session).is_ok_and(|s| {
                s.is_some_and(|s| {
                    !s.is_archived()
                        && s.agent == current.agent
                        && s.root_native_session_id == event.native_id
                })
            })
        {
            return false;
        }
        // Native events can beat the normal database watcher. Capture those
        // arrivals too, but never consume the idle fallback on a hook ACK.
        let Ok(mut batches) = self.delivery.lock().unwrap().collect(db) else {
            return false;
        };
        let pending = batches.remove(session).unwrap_or_default();
        let mut r = record.lock().unwrap();
        if !valid(&r) || r.notification.input_revision != revision {
            return false;
        }
        let state = &mut r.notification;
        let unread: std::collections::HashSet<_> = ids.into_iter().collect();
        state.hinted.retain(|id| unread.contains(id));
        self.delivery
            .lock()
            .unwrap()
            .attached
            .extend(pending.iter().cloned());
        let mut changed = false;
        for id in pending.iter().chain(&state.pending) {
            if !state.submitted.contains(id) && unread.contains(id) && !state.hinted.contains(id) {
                changed |= state.hinted.insert(id.clone());
            }
        }
        // A continuation keeps Pi's existing context item, it never
        // submits another prompt or marks mail as read.
        changed
            || (event.source.as_deref() == Some("mailbox_context_continue")
                && state.hinted.iter().any(|id| !state.submitted.contains(id)))
    }
}

#[cfg(test)]
mod dispatch_startup_tests {
    use super::*;
    use crate::domain::AgentTool;

    const WORKERS: [AgentTool; 4] = [
        AgentTool::Codex,
        AgentTool::Pi,
        AgentTool::ClaudeCode,
        AgentTool::Antigravity,
    ];

    #[test]
    fn automatic_work_requires_an_idle_managed_binding_with_no_pending_input() {
        for agent in WORKERS {
            check_candidate(agent);
        }
    }

    fn check_candidate(agent: AgentTool) {
        use ActivityState::*;
        let registry = TerminalRegistry::new(None);
        let native = uuid::Uuid::new_v4().to_string();
        let id = super::super::tests::identity_terminal(&registry, agent, Some(&native), Some("s"));
        let record = registry.records.lock().unwrap()[&id].clone();
        let mut r = record.lock().unwrap();
        r.notification.managed = true;
        for state in [
            Unknown,
            Working,
            Waiting,
            Interrupted,
            Failed,
            Idle,
            Completed,
        ] {
            r.summary.activity.state = state;
            assert_eq!(
                automatic_candidate(&r, "s").is_ok(),
                matches!(state, Idle | Completed)
            );
        }
        assert!(automatic_candidate(&r, "other").is_err());
        assert!(automatic_ready(&r, "s").is_err());
        r.notification.agy_paste_prefix = Some(0);
        assert!(automatic_candidate(&r, "s").is_err());
        r.notification.agy_paste_prefix = None;
        r.notification.managed = false;
        assert_eq!(automatic_candidate(&r, "s"), Err("unmanaged"));
        r.notification.managed = true;
        r.notification.manual_check = true;
        assert!(automatic_candidate(&r, "s").is_err());
        r.notification.manual_check = false;
        r.notification.pending.push("letter".into());
        assert!(automatic_candidate(&r, "s").is_err());
        r.notification.pending.clear();
        r.notification.queued_inputs = 1;
        assert_eq!(automatic_candidate(&r, "s"), Err("pending_input"));
        r.notification.turn_started();
        assert!(automatic_candidate(&r, "s").is_ok());
        r.notification.mark_manual_input(None);
        assert_eq!(automatic_candidate(&r, "s"), Err("manual_input"));
        r.notification.manual_input = false;
        r.notification.awaiting_input_hook = Some(0);
        assert!(automatic_candidate(&r, "s").is_err());
        r.notification.awaiting_input_hook = None;
        assert!(automatic_candidate(&r, "s").is_ok());
        r.notification.error = Some("未确认".into());
        assert!(automatic_candidate(&r, "s").is_err());
        r.notification.error = None;
        assert!(automatic_candidate(&r, "s").is_ok());
        r.summary.agent = AgentTool::Qoder;
        assert!(automatic_candidate(&r, "s").is_err());
        r.summary.agent = agent;
        r.session_access.clear();
        assert!(automatic_candidate(&r, "s").is_err());
    }

    #[test]
    fn prompt_free_resumed_work_allows_only_an_untouched_unknown_worker() {
        let registry = TerminalRegistry::new(None);
        let native = uuid::Uuid::new_v4().to_string();
        let id = super::super::tests::identity_terminal(
            &registry,
            AgentTool::Codex,
            Some(&native),
            Some("s"),
        );
        let record = registry.records.lock().unwrap()[&id].clone();
        let mut r = record.lock().unwrap();
        r.notification.managed = true;
        r.summary.activity.state = ActivityState::Unknown;
        assert!(automatic_candidate(&r, "s").is_err());
        assert!(automatic_candidate_for_work(&r, "s", true).is_ok());
        r.summary.activity.revision = 1;
        assert!(automatic_candidate_for_work(&r, "s", true).is_err());
        r.summary.activity.revision = 0;
        r.notification.queued_inputs = 1;
        assert!(automatic_candidate_for_work(&r, "s", true).is_err());
    }

    #[test]
    fn automatic_work_without_a_platform_binding_never_claims_or_pastes() {
        for agent in WORKERS {
            check_unbound(agent);
        }
    }

    fn check_unbound(agent: AgentTool) {
        let (registry, db, id, session, bytes) = super::super::tests::mailbox_terminal(agent);
        let record = registry.records.lock().unwrap()[&id].clone();
        let native = uuid::Uuid::new_v4().to_string();
        let terminal = {
            let mut r = record.lock().unwrap();
            r.root_native_session_id = Some(native.clone());
            r.summary.activity.state = ActivityState::Idle;
            r.notification.managed = true;
            assert!(automatic_candidate(&r, &session).is_ok(), "{agent:?}");
            r.summary.clone()
        };
        let mut d = crate::workspace::dispatch::Delivery {
            id: "order".into(),
            target_session_id: session.clone(),
            native_id: native,
            tool: agent.as_str().into(),
            message_id: "letter".into(),
            instruction: "work".into(),
            resumed: false,
            automatic: false,
        };
        assert!(ReminderKind::Work(terminal.identity_revision, &d)
            .matches_work(&record.lock().unwrap()));
        if matches!(agent, AgentTool::Codex | AgentTool::Pi) {
            assert!(registry
                .submit_work(&db, &terminal, &d, || panic!("unbound addressed work"))
                .unwrap()
                .is_none());
        }
        d.automatic = true;
        assert!(!registry.automatic_idle(&session));
        assert!(registry
            .submit_work(&db, &terminal, &d, || panic!("unsafe claim"))
            .unwrap()
            .is_none());
        assert!(bytes.lock().unwrap().is_empty());
    }

    #[test]
    fn dispatch_external_occupancy_and_known_pauses_do_not_use_startup_timeout() {
        use super::super::tests::identity_terminal;
        for tool in [AgentTool::Antigravity, AgentTool::Codex] {
            let registry = TerminalRegistry::new(None);
            assert!(registry.work_pause("s").unwrap().contains("外部"));
            let id = identity_terminal(&registry, tool, Some("n"), Some("s"));
            let record = registry.records.lock().unwrap()[&id].clone();
            record.lock().unwrap().notification.managed = true;
            assert_eq!(registry.work_pause("s"), None);
            for state in [ActivityState::Working, ActivityState::Waiting] {
                record.lock().unwrap().summary.activity.state = state;
                assert!(registry.work_pause("s").is_some());
            }
            record.lock().unwrap().summary.activity.state = ActivityState::Unknown;
            record.lock().unwrap().notification.mark_manual_input(None);
            assert!(registry.work_pause("s").unwrap().contains("草稿"));
            record.lock().unwrap().notification.managed = false;
            assert!(registry.work_pause("s").unwrap().contains("托管"));
        }
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use crate::domain::AgentTool;

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn queue_waits_for_native_idle_but_never_replays_or_follows_a_new_turn() {
        use std::cell::Cell;
        let calls = Cell::new(0);
        let probe = || {
            calls.set(calls.get() + 1);
            Ok(calls.get() == 3)
        };
        assert!(wait_for_idle_worker(probe, || true, |_| {}).unwrap());
        assert_eq!(calls.get(), 3);
        calls.set(0);
        let current = Cell::new(true);
        assert!(!wait_for_idle_worker(probe, || current.get(), |_| current.set(false)).unwrap());
        assert_eq!(calls.get(), 1);
        assert!(wait_for_idle_worker(
            || Err(crate::error::AppError::Io(std::io::Error::other(
                "lost ACK"
            ))),
            || true,
            |_| panic!("must not retry a write")
        )
        .is_err());
        let elapsed = Cell::new(std::time::Duration::ZERO);
        assert!(
            !wait_for_idle_worker(|| Ok(false), || true, |d| elapsed.set(elapsed.get() + d))
                .unwrap()
        );
        assert_eq!(elapsed.get(), std::time::Duration::from_secs(2));
    }

    #[test]
    fn codex_chat_requires_an_untouched_matching_worker_and_never_falls_back_to_input() {
        let (registry, db, id, session, bytes) =
            super::super::tests::mailbox_terminal(AgentTool::Codex);
        let record = registry.records.lock().unwrap()[&id].clone();
        let first = ReminderKind::CodexChat(&session, "only once");
        {
            let mut r = record.lock().unwrap();
            r.notification = NotificationState {
                managed: true,
                ..Default::default()
            };
            r.summary.activity = Default::default();
            r.summary.identity_revision = 0;
            assert!(first.matches_work(&r));
            assert!(!ReminderKind::CodexChat("wrong", "only once").matches_work(&r));
        }
        #[cfg(any(target_os = "macos", windows))]
        assert!(registry.write_reminder(&db, &id, first).unwrap().is_none());
        {
            let mut r = record.lock().unwrap();
            r.notification.managed = false;
            assert!(!first.matches_work(&r));
            r.notification.managed = true;
            r.notification.queued_inputs = 1;
            assert!(!first.matches_work(&r));
            r.notification.queued_inputs = 0;
            r.summary.identity_revision += 1;
            assert!(!first.matches_work(&r));
        }
        assert!(registry
            .submit_codex_chat(&db, &id, &session, "only once")
            .is_err());
        assert!(bytes.lock().unwrap().is_empty());
    }

    #[test]
    fn first_pty_message_requires_the_original_untouched_resume_and_is_single_use() {
        let (registry, db, id, session, bytes) =
            super::super::tests::mailbox_terminal(AgentTool::Antigravity);
        let record = registry.records.lock().unwrap()[&id].clone();
        {
            let mut r = record.lock().unwrap();
            r.notification = NotificationState::default();
            r.notification.managed = true;
            r.notification.agy_paste_prefix = Some(0);
            r.summary.activity = Default::default();
            r.summary.identity_revision = 0;
        }
        let prompt = "【定时指令】\n\n第一行\n第二行";
        let send = || {
            registry
                .write_reminder(
                    &db,
                    &id,
                    ReminderKind::AgyStartup(&session, prompt, None, None),
                )
                .unwrap()
                .is_some()
        };
        assert!(!send());
        record
            .lock()
            .unwrap()
            .notification
            .startup_releases_mail(b"\x1b[?2004h");
        assert!(registry
            .write_reminder(
                &db,
                &id,
                ReminderKind::AgyStartup("other", prompt, None, None)
            )
            .unwrap()
            .is_none());
        record.lock().unwrap().notification.managed = false;
        assert!(!send());
        {
            let mut r = record.lock().unwrap();
            r.notification.managed = true;
            r.notification.manual_input = true;
        }
        assert!(!send());
        record.lock().unwrap().notification.manual_input = false;
        record.lock().unwrap().summary.identity_revision = 2;
        assert!(!send());
        record.lock().unwrap().summary.identity_revision = 0;
        assert!(bytes.lock().unwrap().is_empty());
        assert!(send());
        assert!(!send());
        assert_eq!(
            &*bytes.lock().unwrap(),
            format!("\x1b[200~{prompt}\x1b[201~\r").as_bytes()
        );
    }
}
