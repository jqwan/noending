//! Durable arrival cursor and unsubmitted batches. A single settings write
//! advances both, so a crash between observing mail and delivery is recoverable.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::PathBuf,
};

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
    // Re-enabling management checks the unread backlog, including after a
    // restart. Keep only IDs still unread, never suppress an unrelated arrival.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub(super) submitted: HashSet<String>,
    #[serde(skip)]
    dirty: bool,
    // Mail IDs are globally unique. Keep all outstanding receipts if several
    // wake workers complete while SQLite is unavailable.
    #[serde(skip)]
    receipts: HashSet<String>,
    // A live terminal's batch cannot become a fresh cold launch when the
    // user closes it or changes identity. Process recovery rechecks dispatch.
    #[serde(skip)]
    pub(super) attached: HashSet<String>,
    // Park only cold starts. The original IDs stay in durable pending, so
    // an attached terminal or an authenticated hook can still pick them up.
    #[serde(skip)]
    waiting_for_directory: HashSet<String>,
}

impl Delivery {
    fn receipt_path(db: &Db) -> Result<PathBuf> {
        let conn = db.read();
        let path = conn.path().ok_or_else(|| other("无法定位信箱数据库"))?;
        Ok(PathBuf::from(format!("{path}.mailbox-receipts")))
    }

    // The PTY and SQLite cannot commit atomically. Publish only completed
    // submissions, before waiting for the SQLite writer. Recovery subtracts
    // exact IDs from pending without advancing the cursor or touching passive.
    fn load(db: &Db) -> Result<Option<Self>> {
        let Some(value) = db.get_setting(CHECKPOINT)? else {
            return Ok(None);
        };
        let mut state: Self = serde_json::from_str(&value)?;
        match fs::read(Self::receipt_path(db)?) {
            Ok(bytes) => {
                state.receipts = serde_json::from_slice(&bytes)?;
                state.submitted.extend(state.receipts.iter().cloned());
                state.pending.retain(|_, ids| {
                    ids.retain(|id| !state.receipts.contains(id));
                    !ids.is_empty()
                });
                state.dirty = true;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(Some(state))
    }

    pub(in crate::terminal) fn open(db: &Db) -> Result<Self> {
        if let Some(state) = Self::load(db)? {
            return Ok(state);
        }
        // On upgrade old unread mail must not start dozens of sessions.
        let mut state = Self {
            through: db.mailbox_frontier()?,
            ..Default::default()
        };
        state.save(db)?;
        Ok(state)
    }

    fn save(&mut self, db: &Db) -> Result<()> {
        if !self.submitted.is_empty() {
            self.submitted = db.mailbox_still_unread(&self.submitted)?;
        }
        db.set_setting(CHECKPOINT, &serde_json::to_string(self)?)?;
        self.dirty = false;
        if !self.receipts.is_empty() {
            // A crash before cleanup is harmless: removal is idempotent.
            self.receipts.clear();
            if let Err(e) = fs::remove_file(Self::receipt_path(db)?) {
                if e.kind() != ErrorKind::NotFound {
                    eprintln!("[mailbox] 清理提醒回执失败：{e}");
                }
            }
        }
        Ok(())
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
                if !id.starts_with(DESKTOP_COLLABORATION_INVITE_PREFIX)
                    && !next.submitted.contains(&id)
                {
                    next.pending.entry(session).or_default().push(id);
                }
            }
            rows = db.mailbox_arrivals(next.through)?;
        }
        next.save(db)?;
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

    pub(in crate::terminal) fn can_start(&self, ids: &[String]) -> bool {
        ids.iter()
            .any(|id| !self.waiting_for_directory.contains(id))
    }

    pub(in crate::terminal) fn park_for_directory(&mut self, ids: &[String]) {
        self.waiting_for_directory.extend(ids.iter().cloned());
    }

    fn remove_pending(&mut self, session: &str, delivered: &[String]) -> bool {
        let Some(ids) = self.pending.get_mut(session) else {
            return false;
        };
        let done: HashSet<_> = delivered.iter().collect();
        for id in delivered {
            self.attached.remove(id);
            self.waiting_for_directory.remove(id);
        }
        let before = ids.len();
        ids.retain(|id| !done.contains(id));
        if ids.len() == before {
            return false;
        }
        if ids.is_empty() {
            self.pending.remove(session);
        }
        true
    }

    pub(super) fn dismiss(&mut self, db: &Db, session: &str, ids: &[String]) -> Result<()> {
        if self.remove_pending(session, ids) {
            self.dirty = true;
            self.save(db)?;
        }
        Ok(())
    }

    pub(in crate::terminal) fn finish(
        &mut self,
        db: &Db,
        session: &str,
        ids: &[String],
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        // A manual re-enable can include unread mail previously dismissed
        // while the user owned the terminal.
        self.remove_pending(session, ids);
        self.dirty = true;
        self.submitted.extend(ids.iter().cloned());
        self.receipts.extend(ids.iter().cloned());
        let receipt = crate::cli::transport::publish_private(
            &Self::receipt_path(db)?,
            &serde_json::to_string(&self.receipts)?,
        );
        // Always try SQLite even if the independent receipt could not be
        // published. Leave dirty set on failure so this process never repeats.
        if let Err(e) = receipt {
            eprintln!("[mailbox] 保存提醒回执失败：{e}");
        }
        self.save(db)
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
            // An external writer may have taken the lock during preparation.
            // The launcher reports this before spawning, so retry is safe.
            let deferred = matches!(
                result,
                Ok(false) | Err(crate::error::AppError::SessionOccupied(_))
            );
            if !deferred {
                let _pass = registry.mailbox_pass.lock().unwrap();
                // This includes unknown queue outcomes: retrying could start a
                // second turn. Leave the letter unread and expose the error.
                if matches!(
                    result,
                    Err(crate::error::AppError::DirectoryConfirmationRequired)
                ) {
                    // No process or external queue received input. Avoid a
                    // busy loop while waiting for the desktop confirmation.
                    registry.delivery.lock().unwrap().park_for_directory(&ids);
                } else if let Err(error) = registry.finish_mail(&state.db, &session, &ids) {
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
    let Some(mut saved) = Delivery::load(db)? else {
        return Ok(Default::default());
    };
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
    candidates.retain(|id| unread.contains(id) && !saved.submitted.contains(id));
    Ok(candidates)
}
