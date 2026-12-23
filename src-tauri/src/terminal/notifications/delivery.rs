//! Reminder work is derived from unread mail. A lease protects only the exact
//! batch being submitted. No database transaction spans a PTY or external call.
use super::*;
use crate::storage::mailbox::REMINDABLE;
use rusqlite::params;
use std::collections::{HashMap, HashSet};

type Batches = HashMap<String, Vec<String>>;

#[derive(Default)]
pub(in crate::terminal) struct Delivery {
    // A live terminal's pending batch cannot become a new cold start on close.
    pub(super) attached: HashSet<String>,
    waiting_for_directory: HashSet<String>,
    // Keep completed batches locally if SQLite was briefly busy at submit.
    receipts: Batches,
    pub(super) retry_pending: bool,
}

enum Audience {
    Watcher,
    Connector,
    Reenable,
}

fn candidates(db: &Db, session: Option<&str>, audience: Audience) -> Result<(Batches, bool)> {
    let visible = match audience {
        Audience::Watcher => "p.disposition IS NULL OR p.disposition='pending'",
        Audience::Connector => "p.disposition IS NULL OR p.disposition IN ('passive','pending')",
        Audience::Reenable => "p.disposition IS NULL OR p.disposition!='submitted'",
    };
    let conn = db.read();
    let recipient = if session.is_some() {
        "m.recipient_session_id=?1"
    } else {
        "m.recipient_session_id IS NOT NULL"
    };
    let mut query = conn.prepare_cached(&format!(
        "SELECT m.recipient_session_id,m.id,coalesce(p.lease_until>unixepoch(),0)
         FROM mailbox_messages m LEFT JOIN mailbox_reminder_progress p ON p.seq=m.seq
         WHERE {recipient} AND m.read_at IS NULL AND ({visible}) AND {REMINDABLE}
           AND NOT EXISTS (SELECT 1 FROM session_recovery r WHERE r.session_id=m.recipient_session_id
                           AND m.event_key='recovery:' || r.operation_id)
         ORDER BY m.recipient_session_id,m.seq"
    ))?;
    let mut rows = query.query(rusqlite::params_from_iter(session))?;
    let mut batches = Batches::new();
    let mut retry = false;
    while let Some(row) = rows.next()? {
        if row.get::<_, bool>(2)? {
            retry = true;
        } else {
            batches.entry(row.get(0)?).or_default().push(row.get(1)?);
        }
    }
    Ok((batches, retry))
}

pub(super) fn backlog(db: &Db, session: &str) -> Result<Vec<String>> {
    Ok(candidates(db, Some(session), Audience::Reenable)?
        .0
        .remove(session)
        .unwrap_or_default())
}

pub(crate) fn hint_candidates(db: &Db, session: &str) -> Result<HashSet<String>> {
    if crate::mailbox::receive::pending(db, session)? {
        return Ok(HashSet::new());
    }
    let (mut batches, _) = candidates(db, Some(session), Audience::Connector)?;
    Ok(batches
        .remove(session)
        .unwrap_or_default()
        .into_iter()
        .collect())
}

// A claim is all-or-nothing. A concurrently read, submitted or leased item
// invalidates this snapshot. Only the matching owner may release its lease.
pub(super) struct Lease {
    token: String,
}

impl Lease {
    pub(super) fn acquire(
        db: &Db,
        session: &str,
        ids: &[String],
        backlog: bool,
    ) -> Result<Option<Self>> {
        if ids.is_empty() {
            return Ok(None);
        }
        let token = crate::storage::new_id();
        let encoded = serde_json::to_string(ids)?;
        let claimed = db.tx(|tx| {
            tx.execute_batch("SAVEPOINT reminder_claim")?;
            let sql = format!(
                "INSERT INTO mailbox_reminder_progress(seq,disposition,lease_id,lease_until)
                 SELECT m.seq,'pending',?3,unixepoch()+120 FROM mailbox_messages m
                 WHERE m.recipient_session_id=?1 AND m.id IN (SELECT value FROM json_each(?2))
                   AND m.read_at IS NULL AND {REMINDABLE}
                 ON CONFLICT(seq) DO UPDATE SET lease_id=excluded.lease_id,lease_until=excluded.lease_until
                   WHERE (lease_until IS NULL OR lease_until<=unixepoch()) AND disposition!='submitted'
                   AND (?4 OR disposition='pending')"
            );
            let n = tx.execute(&sql, params![session, encoded, token, backlog])?;
            if n != ids.len() {
                tx.execute_batch("ROLLBACK TO reminder_claim")?;
            }
            tx.execute_batch("RELEASE reminder_claim")?;
            Ok(n == ids.len())
        })?;
        Ok(claimed.then_some(Self { token }))
    }

    pub(super) fn release(self, db: &Db) -> Result<()> {
        db.tx(|tx| {
            tx.execute("DELETE FROM mailbox_reminder_progress WHERE lease_id=? AND disposition='pending'", [&self.token])?;
            tx.execute("UPDATE mailbox_reminder_progress SET lease_id=NULL,lease_until=NULL WHERE lease_id=?", [&self.token])?;
            Ok(())
        })
    }
}

fn record(db: &Db, session: &str, ids: &[String], disposition: &str) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    db.write().execute(
        "INSERT INTO mailbox_reminder_progress(seq,disposition)
         SELECT seq,?3 FROM mailbox_messages
         WHERE recipient_session_id=?1 AND id IN (SELECT value FROM json_each(?2)) AND read_at IS NULL
         ON CONFLICT(seq) DO UPDATE SET disposition=excluded.disposition,lease_id=NULL,lease_until=NULL
           WHERE disposition!='submitted' AND (?3='submitted' OR lease_until IS NULL OR lease_until<=unixepoch())",
        params![session,serde_json::to_string(ids)?,disposition],
    )?;
    Ok(())
}

impl Delivery {
    pub(in crate::terminal) fn open(db: &Db) -> Result<Self> {
        // Fail at bootstrap if the active database cannot serve reminders.
        db.read()
            .prepare("SELECT seq,disposition,lease_until FROM mailbox_reminder_progress LIMIT 0")?;
        Ok(Self::default())
    }

    pub(in crate::terminal) fn collect(&mut self, db: &Db) -> Result<Batches> {
        for (session, ids) in &self.receipts {
            record(db, session, ids, "submitted")?;
        }
        self.receipts.clear();
        let (batches, retry) = candidates(db, None, Audience::Watcher)?;
        self.retry_pending = retry;
        // Leased IDs are temporarily absent from batches. Retain ownership
        // across that interval, including while a cold start becomes live.
        if !self.attached.is_empty() || !self.waiting_for_directory.is_empty() {
            let tracked = self
                .attached
                .union(&self.waiting_for_directory)
                .cloned()
                .collect();
            let unread = db.mailbox_still_unread(&tracked)?;
            self.attached.retain(|id| unread.contains(id));
            self.waiting_for_directory.retain(|id| unread.contains(id));
        }
        Ok(batches)
    }

    pub(in crate::terminal) fn can_start(&self, ids: &[String]) -> bool {
        ids.iter()
            .any(|id| !self.waiting_for_directory.contains(id))
    }

    pub(in crate::terminal) fn park_for_directory(&mut self, ids: &[String]) {
        self.waiting_for_directory.extend(ids.iter().cloned());
    }

    pub(super) fn dismiss(&mut self, db: &Db, session: &str, ids: &[String]) -> Result<()> {
        record(db, session, ids, "dismissed")
    }

    pub(super) fn keep_for_connector(&self, db: &Db, session: &str, ids: &[String]) -> Result<()> {
        record(db, session, ids, "passive")
    }

    pub(in crate::terminal) fn finish(
        &mut self,
        db: &Db,
        session: &str,
        ids: &[String],
    ) -> Result<()> {
        for id in ids {
            self.attached.remove(id);
            self.waiting_for_directory.remove(id);
        }
        if let Err(err) = record(db, session, ids, "submitted") {
            self.receipts
                .entry(session.to_owned())
                .or_default()
                .extend_from_slice(ids);
            return Err(err);
        }
        Ok(())
    }
}

impl TerminalRegistry {
    pub(crate) fn finish_mail(&self, db: &Db, session: &str, ids: &[String]) -> Result<()> {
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
            let lease = Lease::acquire(&state.db, &session, &ids, false);
            let Ok(Some(lease)) = lease else {
                if let Err(err) = lease {
                    eprintln!("[mailbox] {err}");
                }
                registry.waking_sessions.lock().unwrap().remove(&session);
                registry.retry_event_mail(ReminderKind::Automatic);
                return;
            };
            let result = crate::commands::wake_mailbox_terminal(&app, &session, Some(&ids));
            // An external writer may have taken the lock during preparation.
            // The launcher reports this before spawning, so retry is safe.
            let deferred = matches!(
                result,
                Ok(false) | Err(crate::error::AppError::SessionOccupied(_))
            );
            if !deferred {
                let _pass = registry.mailbox_pass.lock().unwrap();

                if matches!(
                    result,
                    Err(crate::error::AppError::DirectoryConfirmationRequired)
                ) {
                    // No process or external queue received input. Avoid a
                    // busy loop while waiting for the desktop confirmation.
                    registry.delivery.lock().unwrap().park_for_directory(&ids);
                    if let Err(err) = lease.release(&state.db) {
                        eprintln!("[mailbox] {err}");
                    }
                } else if result.is_ok() {
                    if let Err(error) = registry.finish_mail(&state.db, &session, &ids) {
                        eprintln!("[mailbox] {error}");
                    }
                } else {
                    // A queue failure may be ambiguous. Do not open a second terminal.
                    registry.delivery.lock().unwrap().park_for_directory(&ids);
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
                if let Err(err) = lease.release(&state.db) {
                    eprintln!("[mailbox] {err}");
                }
                drop(permit);
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            registry.waking_sessions.lock().unwrap().remove(&session);
            registry.kick_notifications("");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mailbox_delivery_lease_expires_and_stale_release_cannot_displace_a_new_owner() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let path = std::path::PathBuf::from(db.read().path().unwrap());
        let peer = Db::open(&path).unwrap();
        let a = db.mailbox_send("s", None, "a").unwrap();
        let b = db.mailbox_send("s", None, "b").unwrap();
        let batch = [b.id.clone()];
        let first = Lease::acquire(&db, "s", &batch, false).unwrap().unwrap();
        assert!(
            Lease::acquire(&peer, "s", &[a.id.clone(), b.id.clone()], false)
                .unwrap()
                .is_none()
        );
        let mut watcher = Delivery::open(&peer).unwrap();
        assert_eq!(watcher.collect(&peer).unwrap()["s"], [a.id.clone()]);
        assert!(watcher.retry_pending);
        db.write()
            .execute("UPDATE mailbox_reminder_progress SET lease_until=0", [])
            .unwrap();
        assert_eq!(
            watcher.collect(&peer).unwrap()["s"],
            [a.id.clone(), b.id.clone()]
        );
        let second = Lease::acquire(&peer, "s", &batch, false).unwrap().unwrap();
        first.release(&db).unwrap();
        assert!(Lease::acquire(&db, "s", &batch, false).unwrap().is_none());
        second.release(&peer).unwrap();
        watcher.finish(&db, "s", &batch).unwrap();
        assert_eq!(watcher.collect(&peer).unwrap()["s"], [a.id]);
        db.mailbox_mark("s", &b.id, b.revision, true).unwrap();
        let count: i64 = peer
            .read()
            .query_row(
                "SELECT count(*) FROM mailbox_reminder_progress",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}
