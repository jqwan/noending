//! Best-effort mailbox reminders and explicit terminal message submission.
mod delivery;
#[cfg(any(target_os = "macos", windows))]
mod events;
use super::{activity::ActivityState, messaging, TerminalRegistry};
use crate::{
    error::{other, Result},
    storage::Db,
};
pub(crate) use delivery::hint_candidates;
pub(super) use delivery::Delivery;
use serde::Serialize;
use std::{io::Write, sync::atomic::Ordering};
use tauri::{Emitter, Manager};

#[derive(Default)]
pub(super) struct NotificationState {
    // Only the launcher of this exact terminal may authorize a cold queue.
    #[cfg(target_os = "macos")]
    cold_order: Option<String>,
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
    pub fn observe(&mut self, state: ActivityState) {
        if matches!(state, ActivityState::Failed | ActivityState::Interrupted)
            && (self.managed || !self.pending.is_empty())
        {
            self.managed = false;
            self.pending.clear();
            self.hinted.clear();
            self.input_revision += 1;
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
    // Only for an unattended resume, before any other input on that PTY.
    AgyStartup(&'a str, &'a str, Option<&'a [String]>),
    Work(u64, &'a crate::workspace::dispatch::Delivery),
    Scheduled(u64, &'a str),
    Direct(u64, &'a str, messaging::MessageDelivery),
}
impl ReminderKind<'_> {
    fn user_initiated(self) -> bool {
        matches!(self, Self::Manual | Self::Direct(..))
    }

    fn delivery(self) -> messaging::MessageDelivery {
        match self {
            Self::Manual => messaging::MessageDelivery::Steer,
            Self::Direct(_, _, delivery) => delivery,
            _ => messaging::MessageDelivery::Queue,
        }
    }

    fn mailbox(self) -> bool {
        matches!(
            self,
            Self::Automatic | Self::Manual | Self::AgyStartup(_, _, Some(_))
        )
    }

    fn eligible(self, state: ActivityState) -> bool {
        use ActivityState::*;
        if matches!(self, Self::Work(..)) {
            return matches!(state, Idle | Completed);
        }
        matches!(state, Idle | Completed | Unknown)
            || self.user_initiated() && matches!(state, Working | Interrupted | Failed)
    }

    fn matches_work(self, r: &super::TerminalRecord) -> bool {
        let Self::Work(revision, d) = self else {
            return true;
        };
        r.summary.identity_revision == revision
            && r.summary.session_id.as_ref() == Some(&d.target_session_id)
            && r.root_native_session_id.as_ref() == Some(&d.native_id)
            && !r.session_access.is_empty()
            && r.notification.agy_paste_prefix.is_none()
            && r.notification.queued_inputs == 0
            && (!d.automatic || automatic_ready(r, &d.target_session_id))
    }

    #[cfg(target_os = "macos")]
    fn cold_codex(self, r: &super::TerminalRecord) -> bool {
        let Self::Work(_, d) = self else { return false };
        d.resumed
            && r.notification.cold_order.as_ref() == Some(&d.id)
            && r.summary.agent == crate::domain::AgentTool::Codex
            && r.summary.live
            && r.summary.identity_revision == 0
            && r.summary.activity.state == ActivityState::Unknown
            && r.summary.activity.revision == 0
            && r.started_turns == 0
            && r.observed_inputs.is_empty()
            && r.identity_bridge.is_some()
            && r.writer.is_some()
            && self.matches_work(r)
            && self.input_available(&r.notification)
            && r.notification.input_revision == 0
            && !r.notification.writing
            && r.notification.delivery_queue_clear()
    }

    fn input_available(self, state: &NotificationState) -> bool {
        !state.manual_input && (self.user_initiated() || state.managed)
    }
}
pub(crate) const MAIL_CONTEXT: &str =
    "【来信提醒】请使用 NoEnding Skill 查收本会话未读来信，核验发件身份和交办范围。";
pub(crate) const INCOMING_MAIL_REMINDER: &str = "【来信提醒】";
const MANUAL_MAIL_REMINDER: &str = "现在使用 NoEnding Skill，调用信箱工具逐封查收本次会话的未读来信。核对发件身份，执行用户已授权的请求，并标记读过的信。";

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
                Ok(true) => home.is_some_and(|h| crate::remote::peers::can_wake(h, session, id)),
                Err(_) => false,
            }
    })
}

// The final check runs while this submission owns the writer. Callers
// acquiring it must also check notification.writing under the same lock.
fn automatic_candidate(r: &super::TerminalRecord, session: &str) -> bool {
    let n = &r.notification;
    r.summary.live
        && matches!(
            r.summary.agent,
            crate::domain::AgentTool::Codex | crate::domain::AgentTool::Pi
        )
        && r.summary.session_id.as_deref() == Some(session)
        && !session.is_empty()
        && !r.session_access.is_empty()
        && r.root_native_session_id
            .as_deref()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        && r.writer.is_some()
        && matches!(
            r.summary.activity.state,
            ActivityState::Idle | ActivityState::Completed
        )
        && n.managed
        && !n.manual_input
        && n.awaiting_input_hook.is_none()
        && n.error.is_none()
        && n.agy_paste_prefix.is_none()
        && n.delivery_queue_clear()
}

fn automatic_ready(r: &super::TerminalRecord, session: &str) -> bool {
    if !automatic_candidate(r, session) {
        return false;
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        events::bound_worker(r)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        false
    }
}

fn untouched_agy(r: &super::TerminalRecord, session: &str) -> bool {
    r.summary.live
        && r.summary.agent == crate::domain::AgentTool::Antigravity
        && r.summary.session_id.as_deref() == Some(session)
        && r.summary.identity_revision == 0
        && r.summary.activity.revision == 0
        && r.root_native_session_id.is_some()
        && !r.session_access.is_empty()
        && r.notification.managed
        && !r.notification.manual_input
        && r.notification.input_revision == 0
        && !r.notification.writing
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
                    let unread =
                        db.mailbox_unread_ids(session.ok_or_else(|| other("终端尚未绑定"))?)?;
                    let delivery = self.delivery.lock().unwrap();
                    unread
                        .into_iter()
                        .filter(|id| {
                            !r.notification.submitted.contains(id)
                                && !delivery.submitted.contains(id)
                        })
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

    /// Resolve the owner once for mail, scheduled prompts and heartbeats.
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
        super::isolation::FileScope::resolve(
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
    // A resumed Codex server can load the thread without firing any
    // hooks. Coalesce checks across terminals until a pending batch is
    // consumed, taken over or the original process exits.
    #[cfg(any(target_os = "macos", windows))]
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
        if self.notification_worker.swap(true, Ordering::AcqRel) {
            return;
        }
        std::thread::spawn(move || {
            let registry = app.state::<TerminalRegistry>();
            loop {
                registry.notification_dirty.store(false, Ordering::Release);
                let state = app.state::<crate::commands::AppState>();
                if let Err(e) = registry.check_mailboxes(&state.db) {
                    eprintln!("[mailbox] {e}");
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
    pub fn check_mailboxes(&self, db: &Db) -> Result<()> {
        let _pass = self.mailbox_pass.lock().unwrap();
        let arrivals = self.delivery.lock().unwrap().collect(db)?;
        for (session, ids) in arrivals {
            if !crate::packages::official::session_enabled(db, &session)? {
                continue;
            }
            if self.waking_sessions.lock().unwrap().contains(&session) {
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
                            .keep_for_connector(&session, live, &unread);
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

    pub(crate) fn submit_agy_startup(
        &self,
        db: &Db,
        id: &str,
        session: &str,
        text: &str,
        arrivals: Option<&[String]>,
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
        self.write_reminder(
            db,
            id,
            ReminderKind::AgyStartup(session, &prompt.text, arrivals),
        )?
        .ok_or_else(|| other("Antigravity 启动消息未投递，终端已变化或来信已处理"))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn record_work_resume(&self, id: &str, order: &str) {
        if let Some(record) = self.records.lock().unwrap().get(id) {
            record.lock().unwrap().notification.cold_order = Some(order.to_owned());
        }
    }

    // The native queue targets a loaded Codex thread, never the keyboard.
    // A writer lock alone does not identify an untouched managed terminal.
    #[cfg(target_os = "macos")]
    fn submit_cold_codex(
        &self,
        db: &Db,
        terminal: &super::TerminalSummary,
        d: &crate::workspace::dispatch::Delivery,
        claim: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        let Some(record) = self
            .records
            .lock()
            .unwrap()
            .get(&terminal.terminal_id)
            .cloned()
        else {
            return Ok(false);
        };
        let kind = ReminderKind::Work(terminal.identity_revision, d);
        if !kind.cold_codex(&record.lock().unwrap()) {
            return Ok(false);
        }
        let session = &d.target_session_id;
        let row = db
            .get_session(session)?
            .ok_or_else(|| other("目标会话不存在"))?;
        let Some(writer) = crate::adapters::codex::inbox::loaded(&row)? else {
            return Ok(false);
        };
        let mut writing = false;
        let result = writer.queue_when_idle(
            db,
            session,
            Some(&d.instruction),
            || true,
            claim,
            || {
                crate::workspace::dispatch::verify_submission(db, d)?;
                // Reserve only after probing queue support and rechecking the
                // source, so a slow CLI cannot block input to other terminals.
                let Ok(_action) = self.notification_actions.try_lock() else {
                    return Ok(false);
                };
                let mut r = record.lock().unwrap();
                if !kind.cold_codex(&r) {
                    return Ok(false);
                }
                r.notification.writing = true;
                r.notification.input_revision += 1;
                r.notification.queued_inputs += 1;
                writing = true;
                Ok(true)
            },
        );
        if writing {
            let mut r = record.lock().unwrap();
            r.notification.writing = false;
            r.notification.input_revision += 1;
            drop(r);
            self.emit_notifications();
        }
        result
    }

    pub(crate) fn automatic_idle(&self, session: &str) -> bool {
        let Some(terminal) = self.for_session(session) else {
            return false;
        };
        let Some(record) = self
            .records
            .lock()
            .ok()
            .and_then(|records| records.get(&terminal.terminal_id).cloned())
        else {
            return false;
        };
        #[cfg(windows)]
        if !events::authorized(&record) {
            return false;
        }
        record
            .lock()
            .is_ok_and(|r| !r.notification.writing && automatic_ready(&r, session))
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
        match terminal.activity.state {
            ActivityState::Working => Some("原会话正在工作，等待本轮结束"),
            ActivityState::Waiting => Some("请在原终端处理待确认的请求"),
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
        #[cfg(target_os = "macos")]
        if !d.automatic
            && d.resumed
            && terminal.agent == crate::domain::AgentTool::Codex
            && terminal.activity.state == ActivityState::Unknown
        {
            return self.submit_cold_codex(db, terminal, d, claim).map(|ok| {
                ok.then_some(WorkReceipt::Queued(
                    "已进入原生队列，等待原生转录或原信回报",
                ))
            });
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
                None => WorkReceipt::Queued("已向绑定终端提交，等待原生转录或原信回报"),
            })
        })
    }

    pub(crate) fn submit_scheduled_prompt(
        &self,
        db: &Db,
        terminal: &super::TerminalSummary,
        prompt: &str,
        claim: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        self.write_when_ready(
            db,
            &terminal.terminal_id,
            ReminderKind::Scheduled(terminal.identity_revision, prompt),
            claim,
        )
        .map(|sent| sent.is_some())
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
                    || (matches!(kind, ReminderKind::Scheduled(..)) && binding.events.is_some())
                {
                    // A resumed Codex may have no user hook yet. Only an automatic
                    // event can use its pinned resume proof. Route::prepare also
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
        let (summary, writer, input_revision, batch) = {
            let r = record.lock().unwrap();
            if let ReminderKind::AgyStartup(session, ..) = kind {
                if !untouched_agy(&r, session) || r.notification.agy_paste_prefix.is_some() {
                    return Ok(None);
                }
            }
            if matches!(kind, ReminderKind::Automatic | ReminderKind::Scheduled(..))
                && r.notification.agy_paste_prefix.is_some()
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
                || matches!(kind, ReminderKind::Scheduled(revision, _) | ReminderKind::Direct(revision, _, _) if r.summary.identity_revision != revision)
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
                    ReminderKind::AgyStartup(_, _, Some(ids)) => ids.to_vec(),
                    _ => r.notification.pending.clone(),
                },
            )
        };
        let session = summary
            .session_id
            .as_deref()
            .ok_or_else(|| other("终端尚未绑定会话"))?;
        let mut input = writer.lock().map_err(|_| other("终端输入不可用"))?;
        let session_valid = || -> Result<bool> {
            Ok(db
                .get_session(session)?
                .is_some_and(|row| !row.is_archived() && row.agent == summary.agent))
        };
        if (mailbox || matches!(kind, ReminderKind::AgyStartup(..))) && !session_valid()? {
            return Err(other("收件会话不可用"));
        }
        let unread = if mailbox {
            db.mailbox_unread_ids(session)?
        } else {
            Vec::new()
        };
        if mailbox
            && !unread
                .iter()
                .any(|id| kind == ReminderKind::Manual || batch.contains(id))
        {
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
        // Automatic work and all Pi work must use the native channel.
        // A missing extension never authorizes a paste into the editor.
        #[cfg(any(target_os = "macos", windows))]
        if matches!(kind, ReminderKind::Work(_, d) if d.automatic || summary.agent == crate::domain::AgentTool::Pi)
            && !matches!(route, events::Route::Codex(_) | events::Route::Pi(..))
        {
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
        claim()?;
        {
            let mut r = record.lock().unwrap();
            if !r.summary.live
                || r.notification.writing
                || !kind.matches_work(&r)
                || (mailbox && r.session_access.is_empty())
                || r.summary.identity_revision != summary.identity_revision
                || r.notification.input_revision != input_revision
                || matches!(kind, ReminderKind::AgyStartup(target,..) if !untouched_agy(&r,target))
                || !kind.eligible(r.summary.activity.state)
                || !kind.input_available(&r.notification)
            {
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
        #[cfg(any(target_os = "macos", windows))]
        let mut deferred = false;
        #[allow(unused_mut)]
        let mut work_confirmation = None;
        let result = (|| -> std::io::Result<()> {
            let prompt = match kind {
                ReminderKind::AgyStartup(_, prompt, _)
                | ReminderKind::Scheduled(_, prompt)
                | ReminderKind::Direct(_, prompt, _) => prompt,
                ReminderKind::Work(_, d) => d.instruction.as_str(),
                ReminderKind::Automatic => INCOMING_MAIL_REMINDER,
                ReminderKind::Manual => MANUAL_MAIL_REMINDER,
            };
            #[cfg(any(target_os = "macos", windows))]
            if native {
                if let ReminderKind::Work(_, d) = kind {
                    crate::workspace::dispatch::verify_submission(db, d)
                        .map_err(std::io::Error::other)?;
                    if d.automatic && !events::still_ready(&record, &summary, kind, input_revision)
                    {
                        deferred = true;
                        return Ok(());
                    }
                }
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
            if let ReminderKind::Work(_, d) = kind {
                crate::workspace::dispatch::verify_submission(db, d).map_err(|_| {
                    std::io::Error::other("工作指令已失效或无法核实，已粘贴但未提交")
                })?;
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
        {
            let mut r = record.lock().unwrap();
            r.notification.writing = false;
            r.notification.input_revision += 1;
            #[cfg(any(target_os = "macos", windows))]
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
                if matches!(kind, ReminderKind::Direct(..)) {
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
        if self.waking_sessions.lock().unwrap().contains(session) {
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

    #[test]
    fn automatic_work_requires_an_idle_managed_binding_with_no_pending_input() {
        use ActivityState::*;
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
                automatic_candidate(&r, "s"),
                matches!(state, Idle | Completed)
            );
        }
        assert!(!automatic_candidate(&r, "other"));
        r.summary.agent = AgentTool::Pi;
        assert!(automatic_candidate(&r, "s"));
        assert!(!automatic_ready(&r, "s"));
        r.notification.mark_manual_input(None);
        assert!(!automatic_candidate(&r, "s"));
        r.notification.manual_input = false;
        r.summary.agent = AgentTool::ClaudeCode;
        assert!(!automatic_candidate(&r, "s"));
        r.summary.agent = AgentTool::Codex;
        r.notification.managed = false;
        assert!(!automatic_candidate(&r, "s"));
        r.notification.managed = true;
        r.notification.manual_check = true;
        assert!(!automatic_candidate(&r, "s"));
        r.notification.manual_check = false;
        r.notification.pending.push("letter".into());
        assert!(!automatic_candidate(&r, "s"));
        r.notification.pending.clear();
        r.notification.queued_inputs = 1;
        assert!(!automatic_candidate(&r, "s"));
        r.notification.turn_started();
        assert!(automatic_candidate(&r, "s"));
        r.notification.mark_manual_input(None);
        assert!(!automatic_candidate(&r, "s"));
        r.notification.manual_input = false;
        r.notification.awaiting_input_hook = Some(0);
        assert!(!automatic_candidate(&r, "s"));
        r.notification.awaiting_input_hook = None;
        assert!(automatic_candidate(&r, "s"));
        r.session_access.clear();
        assert!(!automatic_candidate(&r, "s"));
    }

    #[test]
    fn automatic_work_without_a_bound_event_channel_never_claims_or_pastes() {
        let (registry, db, id, session, bytes) =
            super::super::tests::mailbox_terminal(AgentTool::Codex);
        let record = registry.records.lock().unwrap()[&id].clone();
        let native = uuid::Uuid::new_v4().to_string();
        let terminal = {
            let mut r = record.lock().unwrap();
            r.root_native_session_id = Some(native.clone());
            r.notification.managed = true;
            assert!(automatic_candidate(&r, &session));
            r.summary.clone()
        };
        let mut d = crate::workspace::dispatch::Delivery {
            id: "order".into(),
            target_session_id: session.clone(),
            native_id: native,
            tool: "codex".into(),
            message_id: "letter".into(),
            instruction: "work".into(),
            resumed: false,
            automatic: false,
        };
        assert!(ReminderKind::Work(terminal.identity_revision, &d)
            .matches_work(&record.lock().unwrap()));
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

    #[cfg(target_os = "macos")]
    #[test]
    fn dispatch_cold_queue_only_accepts_the_exact_untouched_codex_resume() {
        use crate::workspace::dispatch;
        let (_dir, db, args) = dispatch::tests::fixture();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        let original = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &original, true).unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        let registry = TerminalRegistry::new(None);
        let id = super::super::tests::identity_terminal(
            &registry,
            AgentTool::Codex,
            Some(&d.native_id),
            Some(&d.target_session_id),
        );
        let record = registry.records.lock().unwrap()[&id].clone();
        let mut r = record.lock().unwrap();
        r.notification.managed = true;
        r.identity_bridge = Some(std::sync::Arc::new(
            crate::terminal::identity::prepare(
                &crate::adapters::AgentToolCommand {
                    program: "codex".into(),
                    args: vec![],
                    cwd: None,
                },
                AgentTool::Codex,
                &id,
            )
            .unwrap()
            .unwrap()
            .bridge,
        ));
        let kind = ReminderKind::Work(0, &d);
        assert!(!kind.cold_codex(&r));
        drop(r);
        registry.record_work_resume(&id, &d.id);
        let mut r = record.lock().unwrap();
        assert!(kind.cold_codex(&r));
        assert!(!ReminderKind::Work(0, &original).cold_codex(&r));
        assert!(!kind.eligible(ActivityState::Unknown));
        for state in [
            ActivityState::Waiting,
            ActivityState::Working,
            ActivityState::Interrupted,
        ] {
            r.summary.activity.state = state;
            assert!(!kind.cold_codex(&r));
        }
        r.summary.activity.state = ActivityState::Unknown;
        r.notification.managed = false;
        assert!(!kind.cold_codex(&r));
        r.notification.managed = true;
        r.notification.queued_inputs = 1;
        assert!(!kind.cold_codex(&r));
        r.notification.queued_inputs = 0;
        r.summary.identity_revision += 1;
        assert!(!ReminderKind::Work(1, &d).cold_codex(&r));
        r.summary.identity_revision = 0;
        r.notification.mark_manual_input(None);
        assert!(!kind.cold_codex(&r));
    }
}

#[cfg(test)]
mod agy_startup_tests {
    use super::*;
    use crate::domain::AgentTool;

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
                .write_reminder(&db, &id, ReminderKind::AgyStartup(&session, prompt, None))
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
            .write_reminder(&db, &id, ReminderKind::AgyStartup("other", prompt, None))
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
