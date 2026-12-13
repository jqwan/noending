//! Durable arrival cursor and unsubmitted batches. A single settings write
//! advances both, so a crash between observing mail and delivery is recoverable.
use super::*;
use std::collections::{HashMap, HashSet};

const CHECKPOINT: &str = "terminal.mailbox.delivery.v1";
type Batches = HashMap<String, Vec<String>>;

#[derive(Clone, Default, Serialize, serde::Deserialize)]
pub(in crate::terminal) struct Delivery {
    through: i64,
    pending: Batches,
    // Desktop-only sessions have no PTY fallback. Keep all unresolved batches
    // available to authenticated MCP reads after the watcher has advanced.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    passive: Batches,
    #[serde(skip)]
    dirty: bool,
    // A live terminal's batch cannot become a fresh cold launch when the
    // user closes it or changes identity. Process recovery rechecks dispatch.
    #[serde(skip)]
    pub(super) attached: HashSet<String>,
}

impl Delivery {
    pub(in crate::terminal) fn open(db: &Db) -> Result<Self> {
        if let Some(value) = db.get_setting(CHECKPOINT)? {
            return Ok(serde_json::from_str(&value)?);
        }
        // On upgrade old unread mail must not start dozens of sessions.
        let state = Self {
            through: db.mailbox_frontier()?,
            ..Default::default()
        };
        state.save(db)?;
        Ok(state)
    }

    fn save(&self, db: &Db) -> Result<()> {
        db.set_setting(CHECKPOINT, &serde_json::to_string(self)?)
    }

    pub(in crate::terminal) fn collect(&mut self, db: &Db) -> Result<Batches> {
        let mut rows = db.mailbox_arrivals(self.through)?;
        if rows.is_empty() && !self.dirty {
            return Ok(self.pending.clone());
        }
        let mut next = self.clone();
        while !rows.is_empty() {
            for (seq, session, id) in rows {
                next.through = seq;
                if !id.starts_with(DESKTOP_COLLABORATION_INVITE_PREFIX) {
                    next.pending.entry(session).or_default().push(id);
                }
            }
            rows = db.mailbox_arrivals(next.through)?;
        }
        next.save(db)?;
        next.dirty = false;
        *self = next;
        Ok(self.pending.clone())
    }

    pub(super) fn keep_for_connector(
        &mut self,
        session: &str,
        ids: Vec<String>,
        unread: &HashSet<String>,
    ) {
        // Pending arrivals have strictly newer sequence numbers. Prune old
        // IDs against the current recipient, never import an upgrade backlog.
        let saved = self.passive.entry(session.to_owned()).or_default();
        saved.retain(|id| unread.contains(id));
        saved.extend(ids);
    }

    pub(in crate::terminal) fn finish(
        &mut self,
        db: &Db,
        session: &str,
        delivered: &[String],
    ) -> Result<()> {
        let Some(ids) = self.pending.get_mut(session) else {
            return Ok(());
        };
        let done: HashSet<_> = delivered.iter().collect();
        for id in delivered {
            self.attached.remove(id);
        }
        let before = ids.len();
        ids.retain(|id| !done.contains(id));
        if ids.len() == before {
            return Ok(());
        }
        if ids.is_empty() {
            self.pending.remove(session);
        }
        // A failed persistence acknowledgement must not resubmit in this process.
        self.dirty = true;
        self.save(db)?;
        self.dirty = false;
        Ok(())
    }
}

impl TerminalRegistry {
    pub(super) fn finish_mail(&self, db: &Db, session: &str, ids: &[String]) -> Result<()> {
        self.delivery.lock().unwrap().finish(db, session, ids)
    }

    // One worker owns the local decision for this session, including a slow
    // external queue. Other recipients never wait on that host's command.
    pub(super) fn start_wake(&self, session: String, ids: Vec<String>) {
        let Some(app) = self.app.clone() else { return };
        let Ok(permit) = crate::background::begin_terminal(Some(&app)) else {
            return; // The durable batch remains for the next service.
        };
        if !self.waking_sessions.lock().unwrap().insert(session.clone()) {
            return;
        }
        std::thread::spawn(move || {
            let state = app.state::<crate::commands::AppState>();
            let registry = app.state::<TerminalRegistry>();
            let result = crate::commands::wake_mailbox_terminal(&app, &session, Some(&ids));
            let deferred = matches!(result, Ok(false));
            if !deferred {
                let _pass = registry.mailbox_pass.lock().unwrap();
                // This includes unknown queue outcomes: retrying could start a
                // second turn. Leave the letter unread and expose the error.
                if let Err(error) = registry.finish_mail(&state.db, &session, &ids) {
                    eprintln!("[mailbox] {error}");
                }
                if let Err(error) = result {
                    let _ = app.emit(
                        "mailbox-notification-error",
                        serde_json::json!({
                            "session_id":session,"error":error.to_string()
                        }),
                    );
                }
            } else {
                // A busy external writer has no embedded lifecycle callback.
                // Release its resume reservation before sleeping and redetect
                // ownership, permissions and unread IDs on the next pass.
                drop(permit);
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            registry.waking_sessions.lock().unwrap().remove(&session);
            registry.kick_notifications("");
        });
    }
}

/// A connector can race the arrival watcher. Include both persisted pending
/// IDs and later arrivals, never the unread backlog from before the upgrade.
pub(crate) fn hint_candidates(db: &Db, session: &str) -> Result<HashSet<String>> {
    let unread: HashSet<_> = db.mailbox_unread_ids(session)?.into_iter().collect();
    if unread.is_empty() {
        return Ok(Default::default());
    }
    let Some(state) = db.get_setting(CHECKPOINT)? else {
        return Ok(Default::default());
    };
    let mut saved: Delivery = serde_json::from_str(&state)?;
    let mut candidates: HashSet<_> = saved
        .pending
        .remove(session)
        .unwrap_or_default()
        .into_iter()
        .chain(saved.passive.remove(session).unwrap_or_default())
        .collect();
    loop {
        let rows = db.mailbox_arrivals(saved.through)?;
        if rows.is_empty() {
            break;
        }
        for (seq, owner, id) in rows {
            saved.through = seq;
            if owner == session {
                candidates.insert(id);
            }
        }
    }
    candidates.retain(|id| unread.contains(id));
    Ok(candidates)
}
