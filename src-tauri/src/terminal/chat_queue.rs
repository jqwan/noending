//! A small, process-local outbox for the desktop chat. Queue only while a
//! managed terminal is busy. Never replay input across a terminal/service restart.
use super::{
    activity::ActivityState, messaging::MessageDelivery, TerminalRegistry, TerminalSummary,
};
use crate::{
    commands::AppState,
    error::{other, AppError, Result},
    storage::{new_id, Db},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, sync::Mutex};
use tauri::{AppHandle, Emitter, Manager};

const LIMIT: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Queued,
    Held,
    Sending,
    Uncertain,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub(crate) struct Entry {
    id: String,
    revision: u64,
    session_id: String,
    pub(super) terminal_id: String,
    identity_revision: u64,
    pub(super) body: String,
    phase: Phase,
    #[serde(skip)]
    pub(super) resume_revision: Option<u64>,
    error: Option<String>,
}

impl Entry {
    pub(super) fn matches(&self, terminal: &TerminalSummary) -> bool {
        terminal.live
            && terminal.terminal_id == self.terminal_id
            && terminal.session_id.as_ref() == Some(&self.session_id)
            && terminal.identity_revision == self.identity_revision
    }
}

#[derive(Default)]
pub(crate) struct ChatQueue(Mutex<Vec<Entry>>);

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    List,
    Enqueue {
        terminal_id: String,
        identity_revision: u64,
        body: String,
    },
    Change {
        id: String,
        revision: u64,
        edit: Edit,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Edit {
    Hold,
    Resume(u64),
    Replace(String),
    Cancel,
    Steer,
}

fn validate(body: &str) -> Result<()> {
    if body.trim().is_empty()
        || body.len() > 16384
        || body
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
    {
        return Err(other("消息需非空且不超过 16 KiB，不可包含终端控制字符"));
    }
    Ok(())
}

impl ChatQueue {
    pub(super) fn has_pending(&self, session: &str) -> bool {
        self.0
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.session_id == session)
    }

    fn list(&self, session: &str) -> Vec<Entry> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|item| item.session_id == session)
            .cloned()
            .collect()
    }

    fn change(&self, session: &str, id: &str, revision: u64, edit: Edit) -> Result<Option<Entry>> {
        let mut rows = self.0.lock().unwrap();
        let index = rows
            .iter()
            .position(|item| {
                item.session_id == session && item.id == id && item.revision == revision
            })
            .ok_or_else(|| other("这条消息的状态已变化，请重新查看"))?;
        let row = &mut rows[index];
        if row.phase == Phase::Sending {
            return Err(other("正在提交，不能更改"));
        }
        if matches!(edit, Edit::Cancel) {
            rows.remove(index);
            return Ok(None);
        }
        if row.phase == Phase::Uncertain {
            return Err(other("请先核对终端，避免重复发送"));
        }
        let retry = match &edit {
            Edit::Resume(rev) if row.phase == Phase::Held => Some(*rev),
            Edit::Resume(_) => return Err(other("此消息未暂停")),
            _ => None,
        };
        row.phase = match edit {
            Edit::Cancel => unreachable!(),
            Edit::Hold => Phase::Held,
            Edit::Replace(body) => {
                validate(&body)?;
                row.body = body;
                Phase::Queued
            }
            Edit::Resume(_) => Phase::Queued,
            Edit::Steer => Phase::Sending,
        };
        row.revision += 1;
        row.resume_revision = retry;
        row.error = None;
        Ok((row.phase == Phase::Sending).then(|| row.clone()))
    }

    pub(super) fn perform(
        &self,
        registry: &TerminalRegistry,
        db: &Db,
        session: &str,
        request: Request,
    ) -> Result<Vec<Entry>> {
        if !matches!(
            request,
            Request::Change {
                edit: Edit::Cancel,
                ..
            }
        ) && !db.get_session(session)?.is_some_and(|s| !s.is_archived())
        {
            return Err(other("会话已不可用"));
        }
        match request {
            Request::List => return Ok(self.list(session)),
            Request::Enqueue {
                terminal_id,
                identity_revision,
                body,
            } => {
                validate(&body)?;
                let binding = registry.notification_state(&terminal_id)?;
                if binding.identity_revision != identity_revision
                    || binding.session_id.as_deref() != Some(session)
                    || !binding.managed
                    || binding.waiting
                    || binding.draft_revision.is_some()
                {
                    return Err(other("当前终端未就绪，请先检查托管状态和输入"));
                }
                let row = Entry {
                    id: new_id(),
                    revision: 1,
                    terminal_id,
                    session_id: session.to_owned(),
                    identity_revision,
                    body,
                    phase: Phase::Queued,
                    resume_revision: None,
                    error: None,
                };
                if !registry.list().iter().any(|t| row.matches(t)) {
                    return Err(other("终端已切换"));
                }
                let mut rows = self.0.lock().unwrap();
                if rows.len() >= 512
                    || rows.iter().filter(|r| r.session_id == session).count() >= LIMIT
                {
                    return Err(other("待发队列已满，请先处理待发消息"));
                }
                rows.push(row);
            }
            Request::Change { id, revision, edit } => {
                if let Some(row) = self.change(session, &id, revision, edit)? {
                    notify(registry);
                    self.deliver(registry, db, &row, MessageDelivery::Steer);
                }
            }
        }
        notify(registry);
        registry.kick_notifications("");
        Ok(self.list(session))
    }

    // The registry serializes this pass. Claim before PTY I/O, then drop the
    // queue mutex. Editing either wins against this claim or sees a new revision.
    pub(super) fn drain(&self, registry: &TerminalRegistry, db: &Db) {
        let candidates = {
            let rows = self.0.lock().unwrap();
            let mut seen = HashSet::new();
            rows.iter()
                .filter(|r| seen.insert(&r.session_id) && r.phase == Phase::Queued)
                .cloned()
                .collect::<Vec<_>>()
        };
        if candidates.is_empty() {
            return;
        }
        for row in candidates {
            let record = registry
                .records
                .lock()
                .unwrap()
                .get(&row.terminal_id)
                .cloned();
            let mut stopped = false;
            let bound = if let Some(record) = record {
                let r = record.lock().unwrap();
                if row.matches(&r.summary) {
                    stopped = matches!(
                        r.summary.activity.state,
                        ActivityState::Failed | ActivityState::Interrupted
                    ) && row.resume_revision != Some(r.summary.activity.revision);
                    if r.notification.pending_handoff()
                        || matches!(
                            r.summary.activity.state,
                            ActivityState::Working
                                | ActivityState::Waiting
                                | ActivityState::Unknown
                        )
                    {
                        continue;
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            let claimed = {
                let mut rows = self.0.lock().unwrap();
                let Some(item) = rows.iter_mut().find(|r| {
                    r.id == row.id && r.revision == row.revision && r.phase == Phase::Queued
                }) else {
                    continue;
                };
                item.phase = Phase::Sending;
                item.revision += 1;
                item.clone()
            };
            if !bound {
                self.finish(
                    &claimed,
                    Phase::Held,
                    Some("原终端已关闭或切换，请复制后在当前会话核对".into()),
                );
            } else {
                if stopped {
                    self.finish(
                        &claimed,
                        Phase::Held,
                        Some("上一轮已中断或失败，点继续排队后发送".into()),
                    );
                } else {
                    self.deliver(registry, db, &claimed, MessageDelivery::Queue);
                }
            }
            notify(registry);
        }
    }

    fn deliver(&self, registry: &TerminalRegistry, db: &Db, row: &Entry, mode: MessageDelivery) {
        match registry.deliver_pending(db, row, mode) {
            Ok(true) => self.0.lock().unwrap().retain(|item| item.id != row.id),
            Ok(false) => self.finish(row, Phase::Held, Some("终端暂不可用，请确认后继续".into())),
            Err(e) => {
                // After a write error we cannot prove the PTY got zero bytes.
                let state = if matches!(e, AppError::Io(_)) {
                    Phase::Uncertain
                } else {
                    Phase::Held
                };
                self.finish(row, state, Some(e.to_string()));
            }
        }
    }
    fn finish(&self, row: &Entry, phase: Phase, error: Option<String>) {
        let mut rows = self.0.lock().unwrap();
        if let Some(entry) = rows
            .iter_mut()
            .find(|r| r.id == row.id && r.revision == row.revision)
        {
            entry.phase = phase;
            entry.error = error;
            entry.revision += 1;
        }
    }
}

fn notify(registry: &TerminalRegistry) {
    if let Some(app) = &registry.app {
        let _ = app.emit("chat-queue-changed", ());
    }
}

#[tauri::command]
pub(crate) async fn chat_queue(
    app: AppHandle,
    session_id: String,
    request: Request,
) -> Result<Vec<Entry>> {
    crate::commands::run_on_blocking_worker(move || {
        app.state::<ChatQueue>().perform(
            &app.state::<TerminalRegistry>(),
            &app.state::<AppState>().db,
            &session_id,
            request,
        )
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::AgentTool, terminal::tests::mailbox_terminal};

    fn enqueue(registry: &TerminalRegistry, id: &str, body: &str) -> Request {
        Request::Enqueue {
            terminal_id: id.to_owned(),
            identity_revision: registry.notification_state(id).unwrap().identity_revision,
            body: body.to_owned(),
        }
    }

    #[test]
    fn codex_cannot_remove_a_queued_message_on_a_keyboard_write_alone() {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Codex);
        let queue = ChatQueue::default();
        let record = registry.records.lock().unwrap()[&id].clone();
        {
            let mut r = record.lock().unwrap();
            r.notification.managed = true;
            r.summary.activity.state = ActivityState::Working;
        }
        queue
            .perform(
                &registry,
                &db,
                &session,
                enqueue(&registry, &id, "keep this"),
            )
            .unwrap();
        record.lock().unwrap().summary.activity.state = ActivityState::Completed;
        queue.drain(&registry, &db);
        queue.drain(&registry, &db);
        let rows = queue.list(&session);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].phase, Phase::Held);
        assert_eq!(rows[0].body, "keep this");
        assert!(bytes.lock().unwrap().is_empty());
    }

    #[test]
    fn drain_one_at_a_time_and_never_reuse_a_prior_revision() {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Pi);
        let queue = ChatQueue::default();
        let record = registry.records.lock().unwrap()[&id].clone();
        let set = |state| {
            let mut r = record.lock().unwrap();
            r.summary.activity.state = state;
            r.notification.managed = true;
        };
        set(ActivityState::Working);
        let first = queue
            .perform(&registry, &db, &session, enqueue(&registry, &id, "initial"))
            .unwrap()[0]
            .clone();
        queue
            .perform(&registry, &db, &session, enqueue(&registry, &id, "later"))
            .unwrap();
        queue.drain(&registry, &db);
        assert!(bytes.lock().unwrap().is_empty());
        assert!(queue.change("another", &first.id, 1, Edit::Cancel).is_err());
        queue.change(&session, &first.id, 1, Edit::Hold).unwrap();
        assert!(queue.change(&session, &first.id, 1, Edit::Cancel).is_err());
        set(ActivityState::Completed);
        queue.drain(&registry, &db);
        assert!(bytes.lock().unwrap().is_empty());
        queue
            .change(&session, &first.id, 2, Edit::Replace("updated".into()))
            .unwrap();
        queue.drain(&registry, &db);
        queue.drain(&registry, &db);
        let result = || String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        assert!(result().contains("updated"));
        assert!(!result().contains("initial") && !result().contains("later"));
        assert_eq!(queue.list(&session)[0].phase, Phase::Queued);
        record.lock().unwrap().notification.turn_started();
        set(ActivityState::Working);
        queue.drain(&registry, &db);
        assert!(!result().contains("later"));
        set(ActivityState::Completed);
        queue.drain(&registry, &db);
        assert_eq!(result().matches("later").count(), 1);
        assert!(queue.list(&session).is_empty());
    }

    #[test]
    fn stopped_turn_pauses_queue_until_reviewed_and_a_stale_resume_cannot_release_it() {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Pi);
        let queue = ChatQueue::default();
        let record = registry.records.lock().unwrap()[&id].clone();
        let set = |state, revision| {
            let mut r = record.lock().unwrap();
            r.summary.activity.state = state;
            r.summary.activity.revision = revision;
            r.notification.managed = true;
        };
        set(ActivityState::Working, 1);
        queue
            .perform(
                &registry,
                &db,
                &session,
                enqueue(&registry, &id, "after-review"),
            )
            .unwrap();
        set(ActivityState::Interrupted, 2);
        {
            let mut r = record.lock().unwrap();
            r.summary.activity.interrupt_requested = true;
            r.observe_input_ownership();
            assert!(r.notification.managed);
        }
        queue.drain(&registry, &db);
        assert!(bytes.lock().unwrap().is_empty());
        let resume = |revision| {
            let row = &queue.list(&session)[0];
            assert_eq!(row.phase, Phase::Held);
            queue
                .change(&session, &row.id, row.revision, Edit::Resume(revision))
                .unwrap();
        };
        resume(2);
        set(ActivityState::Failed, 4);
        queue.drain(&registry, &db);
        assert!(bytes.lock().unwrap().is_empty());
        resume(4);
        queue.drain(&registry, &db);
        queue.drain(&registry, &db);
        assert_eq!(
            String::from_utf8(bytes.lock().unwrap().clone())
                .unwrap()
                .matches("after-review")
                .count(),
            1
        );
        assert!(!queue.has_pending(&session));
    }

    #[test]
    fn steer_requires_the_original_managed_session_and_waiting_does_not_submit() {
        let (registry, db, id, session, bytes) = mailbox_terminal(AgentTool::Pi);
        let queue = ChatQueue::default();
        let record = registry.records.lock().unwrap()[&id].clone();
        let set = |state| {
            let mut r = record.lock().unwrap();
            r.summary.activity.state = state;
            r.notification.managed = true;
        };
        let add =
            |body: &str| queue.perform(&registry, &db, &session, enqueue(&registry, &id, body));
        set(ActivityState::Working);
        assert!(add("\x1b[201~").is_err());
        let item = add("next").unwrap()[0].clone();
        set(ActivityState::Waiting);
        assert!(add("extra").is_err());
        queue.drain(&registry, &db);
        assert!(bytes.lock().unwrap().is_empty());
        set(ActivityState::Working);
        queue
            .perform(
                &registry,
                &db,
                &session,
                Request::Change {
                    id: item.id,
                    revision: 1,
                    edit: Edit::Steer,
                },
            )
            .unwrap();
        assert!(String::from_utf8(bytes.lock().unwrap().clone())
            .unwrap()
            .contains("next"));
        bytes.lock().unwrap().clear();
        add("never").unwrap();
        set(ActivityState::Completed);
        record.lock().unwrap().summary.identity_revision += 1;
        queue.drain(&registry, &db);
        assert!(bytes.lock().unwrap().is_empty());
        let held = &queue.list(&session)[0];
        assert_eq!(held.phase, Phase::Held);
        queue
            .change(&session, &held.id, held.revision, Edit::Cancel)
            .unwrap();
        assert!(queue.list(&session).is_empty());
    }
}
