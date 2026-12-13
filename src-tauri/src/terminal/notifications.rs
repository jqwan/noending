//! Best-effort mailbox reminders and explicit terminal message submission.
use super::{activity::ActivityState, messaging, TerminalRegistry};
use crate::{
    error::{other, Result},
    storage::{mailbox::DESKTOP_COLLABORATION_INVITE_PREFIX, Db},
};
use serde::Serialize;
use std::{io::Write, sync::atomic::Ordering};
use tauri::{Emitter, Manager};

#[derive(Default)]
pub(super) struct NotificationState {
    pub managed: bool,
    pub writing: bool,
    pub input_revision: u64,
    pending: bool,
    manual_check: bool,
    pub error: Option<String>,
}
impl NotificationState {
    pub fn reset(&mut self) {
        self.managed = false;
        self.pending = false;
        self.manual_check = false;
        self.input_revision += 1;
    }
    pub fn observe(&mut self, state: ActivityState) {
        if matches!(state, ActivityState::Failed | ActivityState::Interrupted)
            && (self.managed || self.pending)
        {
            self.managed = false;
            self.pending = false;
            self.input_revision += 1;
        }
    }
}
#[derive(Clone, Serialize)]
pub struct NotificationSnapshot {
    pub terminal_id: String,
    pub session_id: Option<String>,
    pub managed: bool,
    pub writing: bool,
    pub input_revision: u64,
    pub identity_revision: u64,
    pub error: Option<String>,
    pub revision: u64,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReminderKind<'a> {
    Automatic,
    Manual,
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
        matches!(self, Self::Automatic | Self::Manual)
    }

    fn eligible(self, state: ActivityState) -> bool {
        use ActivityState::*;
        matches!(state, Idle | Completed | Unknown)
            || self.user_initiated() && matches!(state, Working | Interrupted | Failed)
    }

    fn input_available(self, state: &NotificationState) -> bool {
        self.user_initiated() || state.managed
    }
}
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
    ids.iter().any(|id| {
        db.mailbox_read(session, id)
            .is_ok_and(|m| m.read_at.is_none())
            && (!id.starts_with("peer:")
                || home.is_some_and(|h| crate::remote::peers::can_wake(h, session, id)))
    })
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
            let session = r
                .summary
                .session_id
                .as_deref()
                .filter(|_| r.summary.live && r.summary.identity_revision == identity)
                .ok_or_else(|| other("终端身份已变化或尚未绑定"))?;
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
                r.notification.pending = managed && db.mailbox_unread(session)? > 0;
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
    pub(crate) fn notify_external_writer(
        &self,
        db: &Db,
        home: &crate::workspace::home::NoEndingHome,
        session: &str,
        arrivals: Option<&[String]>,
    ) -> Result<bool> {
        let row = db
            .get_session(session)?
            .ok_or_else(|| other("收件会话不存在"))?;
        let Some(writer) = crate::adapters::codex::inbox::loaded(&row)? else {
            return Ok(false);
        };
        let _reservation = self.reserve_resume(session).map_err(other)?;
        crate::launcher::availability::validate_resume_session(&row)?;
        #[cfg(any(target_os = "macos", windows))]
        super::isolation::FileScope::resolve(
            db,
            home,
            std::path::Path::new(
                row.cwd
                    .as_deref()
                    .ok_or_else(|| other("收件会话缺少工作目录"))?,
            ),
            Some(session),
            false,
        )?;
        writer.remind(db, session, || match arrivals {
            Some(ids) => allows_cold_wake(db, Some(home), session, ids),
            None => db.mailbox_unread(session).is_ok_and(|n| n > 0),
        })?;
        Ok(true)
    }

    pub fn initialize_mailboxes(&self, db: &Db) -> Result<()> {
        *self.mailbox_frontier.lock().unwrap() = db.mailbox_frontier()?;
        Ok(())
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
    // One worker per recipient. The frontier has already advanced, so keep
    // arrivals that race with a slow CLI request for the next eligibility check.
    fn enqueue_wake(&self, session: &str, ids: Vec<String>) -> bool {
        let mut waking = self.waking_sessions.lock().unwrap();
        if let Some(pending) = waking.get_mut(session) {
            pending.extend(ids);
            return false;
        }
        waking.insert(session.to_owned(), ids);
        true
    }

    fn take_wake(&self, session: &str) -> Option<Vec<String>> {
        let mut waking = self.waking_sessions.lock().unwrap();
        let ids = waking.get_mut(session)?;
        if ids.is_empty() {
            waking.remove(session);
            return None;
        }
        Some(std::mem::take(ids))
    }

    pub fn check_mailboxes(&self, db: &Db) -> Result<()> {
        let mut arrivals = std::collections::HashMap::<String, Vec<String>>::new();
        loop {
            let mut frontier = self.mailbox_frontier.lock().unwrap();
            let rows = db.mailbox_arrivals(*frontier)?;
            if rows.is_empty() {
                break;
            }
            for (seq, session, id) in rows {
                *frontier = seq;
                if id.starts_with(DESKTOP_COLLABORATION_INVITE_PREFIX) {
                    continue;
                }
                arrivals.entry(session).or_default().push(id);
            }
        }
        for (session, ids) in arrivals {
            if let Some(t) = self.for_session(&session) {
                let records = self.records.lock().unwrap();
                if let Some(r) = records.get(&t.terminal_id) {
                    let mut r = r.lock().unwrap();
                    if r.notification.managed {
                        r.notification.pending = true;
                    }
                }
            } else if let Some(s) = db.get_session(&session)? {
                let adapter = crate::adapters::adapter_for(s.agent);
                if s.archived_at.is_none()
                    && adapter.has_terminal_cli()
                    && adapter.continue_route(&s) == crate::adapters::ResumeRoute::Terminal
                {
                    if let Some(app) = &self.app {
                        let home = crate::commands::noending_home(app);
                        if allows_cold_wake(db, home.as_ref(), &session, &ids)
                            && self.enqueue_wake(&session, ids)
                        {
                            let app = app.clone();
                            std::thread::spawn(move || {
                                let local = app.state::<crate::commands::AppState>();
                                let registry = app.state::<TerminalRegistry>();
                                while let Some(ids) = registry.take_wake(&session) {
                                    if !allows_cold_wake(&local.db, home.as_ref(), &session, &ids) {
                                        continue;
                                    }
                                    if let Err(error) = crate::commands::wake_mailbox_terminal(
                                        &app,
                                        &session,
                                        Some(&ids),
                                    ) {
                                        let _ = app.emit(
                                            "mailbox-notification-error",
                                            serde_json::json!({
                                                "session_id": session,
                                                "error": error.to_string(),
                                            }),
                                        );
                                    }
                                }
                            });
                        }
                    }
                }
            }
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
                        && r.notification.pending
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
            let _ = self.remind(db, &id, kind);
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
                || !ReminderKind::Manual.eligible(r.summary.activity.state)
            {
                return Err(other("当前 运行工具 状态不允许提醒"));
            }
            r.notification.manual_check = true;
        }
        self.kick_notifications(id);
        Ok(())
    }
    pub(super) fn remind(&self, db: &Db, id: &str, kind: ReminderKind<'_>) -> Result<()> {
        let result = self.write_reminder(db, id, kind);
        if let Err(error) = &result {
            let records = self.records.lock().unwrap();
            if let Some(record) = records.get(id) {
                let mut r = record.lock().unwrap();
                r.notification.error = Some(error.to_string());
                if kind != ReminderKind::Manual {
                    r.notification.pending = false;
                }
            }
            drop(records);
            self.emit_notifications();
        }
        result.map(drop)
    }

    pub(crate) fn submit_scheduled_prompt(
        &self,
        db: &Db,
        terminal: &super::TerminalSummary,
        prompt: &str,
    ) -> Result<bool> {
        self.write_reminder(
            db,
            &terminal.terminal_id,
            ReminderKind::Scheduled(terminal.identity_revision, prompt),
        )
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
        if self.write_reminder(db, id, ReminderKind::Direct(identity, body, delivery))? {
            Ok(())
        } else {
            Err(other("当前终端无法接收消息，请检查会话状态"))
        }
    }

    fn write_reminder(&self, db: &Db, id: &str, kind: ReminderKind<'_>) -> Result<bool> {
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
        #[cfg(windows)]
        let native_root = {
            let binding = record.lock().unwrap().windows_binding.clone();
            if let Some(weak) = binding {
                let binding = weak
                    .upgrade()
                    .filter(|b| {
                        if mailbox {
                            b.may_remind()
                        } else {
                            b.authorized()
                        }
                    })
                    .ok_or_else(|| other("当前终端的会话授权已失效"))?;
                binding.native_root().map(std::path::Path::to_owned)
            } else {
                None
            }
        };
        #[cfg(not(windows))]
        let native_root: Option<std::path::PathBuf> = None;
        let (summary, writer, input_revision) = {
            let r = record.lock().unwrap();
            if !r.summary.live
                || !kind.eligible(r.summary.activity.state)
                || !kind.input_available(&r.notification)
                || matches!(kind, ReminderKind::Scheduled(revision, _) | ReminderKind::Direct(revision, _, _) if r.summary.identity_revision != revision)
            {
                return if kind == ReminderKind::Manual {
                    Err(other("当前 运行工具 状态不允许提醒"))
                } else {
                    Ok(false)
                };
            }
            (
                r.summary.clone(),
                r.writer.clone().ok_or_else(|| other("终端输入不可用"))?,
                r.notification.input_revision,
            )
        };
        let session = summary
            .session_id
            .as_deref()
            .ok_or_else(|| other("终端尚未绑定会话"))?;
        let mut input = writer.lock().map_err(|_| other("终端输入不可用"))?;
        if mailbox && db.mailbox_unread(session)? == 0 {
            let mut r = record.lock().unwrap();
            if r.summary.identity_revision == summary.identity_revision
                && r.notification.input_revision == input_revision
            {
                r.notification.pending = false;
            }
            return Ok(false);
        }
        let key = messaging::submit_key(summary.agent, kind.delivery(), native_root.as_deref())
            .map_err(|e| other(e.message))?;
        {
            let mut r = record.lock().unwrap();
            if !r.summary.live
                || r.summary.identity_revision != summary.identity_revision
                || r.notification.input_revision != input_revision
                || !kind.eligible(r.summary.activity.state)
                || !kind.input_available(&r.notification)
            {
                return if kind == ReminderKind::Manual {
                    Err(other("通知条件已变化"))
                } else {
                    Ok(false)
                };
            }
            r.notification.writing = true;
            r.notification.input_revision += 1;
            if mailbox {
                r.notification.pending = false;
            }
        }
        self.emit_notifications();
        let result = (|| -> std::io::Result<()> {
            let prompt = match kind {
                ReminderKind::Scheduled(_, prompt) | ReminderKind::Direct(_, prompt, _) => prompt,
                ReminderKind::Automatic => INCOMING_MAIL_REMINDER,
                ReminderKind::Manual => MANUAL_MAIL_REMINDER,
            };
            input.write_all(format!("\x1b[200~{prompt}\x1b[201~").as_bytes())?;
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
            {
                let r = record.lock().unwrap();
                if !r.summary.live || r.summary.identity_revision != summary.identity_revision {
                    return Err(std::io::Error::other("终端已关闭或身份变化"));
                }
                if !kind.eligible(r.summary.activity.state)
                    || !kind.input_available(&r.notification)
                {
                    return Err(std::io::Error::other("通知条件已变化"));
                }
            }
            messaging::write_submit(&mut **input, key)
        })();
        {
            let mut r = record.lock().unwrap();
            r.notification.writing = false;
            r.notification.input_revision += 1;
            if let Err(e) = &result {
                r.notification.reset();
                r.notification.error = Some(format!("消息写入失败，请检查终端输入框：{e}"));
            }
        }
        self.emit_notifications();
        result.map(|_| true).map_err(|e| {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_arrivals_during_delivery_stay_with_the_same_worker() {
        let registry = TerminalRegistry::new(None);
        assert!(registry.enqueue_wake("a", vec!["first".into()]));
        assert_eq!(registry.take_wake("a").unwrap(), ["first"]);
        assert!(!registry.enqueue_wake("a", vec!["second".into()]));
        assert!(registry.enqueue_wake("b", vec!["other".into()]));
        assert!(!registry.enqueue_wake("a", vec!["third".into()]));
        assert_eq!(registry.take_wake("a").unwrap(), ["second", "third"]);
        assert!(registry.take_wake("a").is_none());
        assert!(registry.enqueue_wake("a", vec!["later".into()]));
        assert_eq!(registry.take_wake("b").unwrap(), ["other"]);
    }
}
