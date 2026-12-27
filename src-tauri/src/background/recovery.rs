//! The desktop saves a batch before exit. Claim and notice creation commit together;
//! reading the notice retires the exact operation in the same database transaction.
use super::*;
use crate::storage::{
    mailbox::{insert_notice_with_fields, LetterFields, UpgradeResult},
    Db,
};
use crate::terminal::{activity::ActivityState, TerminalRegistry, TerminalSummary};
use rusqlite::params;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Mutex};
use tauri::Emitter;

// While a batch owns the recovery worker, track each pending session and its managed flag.
pub(super) type Restoring = std::sync::Arc<Mutex<Option<BTreeMap<String, bool>>>>;
type Plan = BTreeMap<String, Entry>;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Reason {
    Working,
    Waiting,
    Upgrade { expected: String, previous: String },
}
#[derive(Clone, Debug)]
struct Entry {
    id: String,
    native: String,
    previous_terminal: Option<String>,
    tool: String,
    managed: bool,
    reason: Reason,
    attempt: i64,
}

impl Entry {
    // Every embedded recovery has a previous terminal. External callers
    // keep their own process and only need the result in their inbox.
    fn external_upgrade(&self) -> bool {
        self.previous_terminal.is_none() && matches!(self.reason, Reason::Upgrade { .. })
    }
}

fn select(state: ActivityState, upgrade: Option<Reason>) -> Option<Reason> {
    upgrade.or(match state {
        ActivityState::Working => Some(Reason::Working),
        ActivityState::Waiting => Some(Reason::Waiting),
        _ => None,
    })
}

fn save_plan(db: &Db, next: Plan) -> Result<()> {
    db.tx(|tx| {
        tx.execute("DELETE FROM session_recovery WHERE attempt=0", [])?;
        for (session, entry) in next {
            let (kind, target, prior) = match entry.reason {
                Reason::Working => ("working", None, None),
                Reason::Waiting => ("waiting", None, None),
                Reason::Upgrade { expected, previous } => {
                    ("upgrade", Some(expected), Some(previous))
                }
            };
            tx.execute(
                "INSERT INTO session_recovery(session_id,operation_id,native_id,
                    previous_terminal,tool,managed,reason,expected_build,previous_build)
                 VALUES(?,?,?,?,?,?,?,?,?)
                 ON CONFLICT(session_id) DO UPDATE SET
                    operation_id=excluded.operation_id,
                    native_id=excluded.native_id, previous_terminal=excluded.previous_terminal,
                    tool=excluded.tool, managed=excluded.managed, reason=excluded.reason,
                    expected_build=excluded.expected_build, previous_build=excluded.previous_build,
                    attempt=0,error=NULL",
                params![
                    session,
                    entry.id,
                    entry.native,
                    entry.previous_terminal,
                    entry.tool,
                    entry.managed,
                    kind,
                    target,
                    prior
                ],
            )?;
        }
        Ok(())
    })
}

fn load_plan(db: &Db, retry: Option<&str>) -> Result<Vec<(String, Entry)>> {
    // Only one desktop owns this Home. An interrupted launch may have reached the
    // external program. Surface it for inspection instead of launching it again.
    if retry.is_none() {
        db.write().execute(
            "UPDATE session_recovery SET error='上次恢复未确认，请核对后重试。'
             WHERE attempt>0 AND error IS NULL",
            [],
        )?;
    }
    let conn = db.read();
    let mut query = conn.prepare(
        "SELECT session_id,operation_id,native_id,previous_terminal,tool,managed,reason,
                expected_build,previous_build,attempt FROM session_recovery
         WHERE (?1 IS NULL AND attempt=0) OR (session_id=?1 AND error IS NOT NULL)
         ORDER BY reason='upgrade' DESC,session_id",
    )?;
    let rows = query.query_map([retry], |row| {
        let reason = match row.get::<_, String>(6)?.as_str() {
            "working" => Reason::Working,
            "waiting" => Reason::Waiting,
            "upgrade" => Reason::Upgrade {
                expected: row.get(7)?,
                previous: row.get(8)?,
            },
            _ => return Err(rusqlite::Error::InvalidQuery),
        };
        Ok((
            row.get(0)?,
            Entry {
                id: row.get(1)?,
                native: row.get(2)?,
                previous_terminal: row.get(3)?,
                tool: row.get(4)?,
                managed: row.get(5)?,
                reason,
                attempt: row.get(9)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// The quit dialog and the saved recovery plan must use the same eligibility
// checks. A live PTY alone is not evidence of a resumable turn.
fn candidate(
    db: &Db,
    terminal: &TerminalSummary,
    upgrade: Option<Reason>,
) -> Result<Option<(crate::domain::Session, Reason)>> {
    if !terminal.live {
        return Ok(None);
    }
    let Some(id) = &terminal.session_id else {
        return Ok(None);
    };
    let Some(reason) = select(terminal.activity.state, upgrade) else {
        return Ok(None);
    };
    Ok(db
        .get_session(id)?
        .filter(|s| !s.is_archived() && s.agent == terminal.agent)
        .map(|s| (s, reason)))
}

pub(super) fn quit_candidates(app: &AppHandle) -> Result<BTreeSet<String>> {
    let state = app.state::<AppState>();
    let mut sessions = BTreeSet::new();
    for terminal in app.state::<TerminalRegistry>().list() {
        if let Some((row, _)) = candidate(&state.db, &terminal, None)? {
            sessions.insert(row.id);
        }
    }
    Ok(sessions)
}

pub(super) fn save(
    app: &AppHandle,
    restore: bool,
    upgrade: Option<(&crate::domain::Session, Option<&str>, Reason)>,
) -> Result<()> {
    let registry = app.state::<TerminalRegistry>();
    let state = app.state::<AppState>();
    let mut next = Plan::new();
    if restore {
        for t in registry.list() {
            let special = upgrade
                .as_ref()
                .filter(|(s, terminal, _)| {
                    t.session_id.as_ref() == Some(&s.id)
                        && *terminal == Some(t.terminal_id.as_str())
                })
                .map(|(_, _, r)| r.clone());
            let Some((row, reason)) = candidate(&state.db, &t, special)? else {
                continue;
            };
            let session = row.id;
            let n = registry.notification_state(&t.terminal_id)?;
            if n.session_id.as_ref() != Some(&session) || n.identity_revision != t.identity_revision
            {
                return Err(other("终端身份已变化，请重试。"));
            }
            next.entry(session).or_insert(Entry {
                id: crate::storage::new_id(),
                native: row.root_native_session_id,
                previous_terminal: Some(t.terminal_id),
                tool: t.agent.as_str().into(),
                managed: n.managed,
                reason,
                attempt: 0,
            });
        }
        if let Some((sender, terminal, reason)) = upgrade {
            if let Some(id) = terminal {
                if !next.get(&sender.id).is_some_and(|e| {
                    e.previous_terminal.as_deref() == Some(id)
                        && e.native == sender.root_native_session_id
                        && e.tool == sender.agent.as_str()
                        && e.reason == reason
                }) {
                    return Err(other("升级发起会话已关闭或切换。"));
                }
            } else {
                next.insert(
                    sender.id.clone(),
                    Entry {
                        id: crate::storage::new_id(),
                        native: sender.root_native_session_id.clone(),
                        previous_terminal: None,
                        tool: sender.agent.as_str().into(),
                        managed: false,
                        reason,
                        attempt: 0,
                    },
                );
            }
        }
    }
    save_plan(&state.db, next)
}

fn notice_for(reason: &Reason, build: &str) -> Option<(LetterFields, &'static str)> {
    match reason {
        Reason::Waiting => None,
        Reason::Working => Some((
            LetterFields::titled("工作接续"),
            "后台已重启，先核对已有结果。任务接续用 task_context 找回在途工作。",
        )),
        Reason::Upgrade { expected, previous } => {
            let (status, text) = if expected == build {
                ("installed", "已安装目标版本。")
            } else if previous == build {
                ("rolled_back", "已回滚到原版本。")
            } else {
                ("unverified", "当前版本与目标不符，升级结果待核实。")
            };
            let fields = LetterFields {
                upgrade: Some(UpgradeResult {
                    status: status.into(),
                    current_build: build.into(),
                    target_build: (expected != build).then(|| expected.clone()),
                }),
                ..LetterFields::titled("升级结果")
            };
            Some((fields, text))
        }
    }
}

fn claim(db: &Db, session: &str, entry: &mut Entry) -> Result<bool> {
    let notice = notice_for(&entry.reason, service::build_id());
    let claimed = db.tx(|tx| {
        let changed = tx.execute(
            "UPDATE session_recovery SET attempt=attempt+1,error=NULL
             WHERE session_id=? AND operation_id=? AND attempt=? AND (attempt=0 OR error IS NOT NULL)",
            params![session,entry.id,entry.attempt],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        let valid: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=? AND root_native_session_id=?
             AND agent_tool=? AND archived_at IS NULL)",
            params![session, entry.native, entry.tool],
            |row| row.get(0),
        )?;
        if !valid {
            tx.execute(
                "UPDATE session_recovery SET error='原会话身份或状态已变化' WHERE operation_id=?",
                [&entry.id],
            )?;
            return Ok(false);
        }
        if let Some((fields,text)) = notice {
            let key = format!("recovery:{}", entry.id);
            let (notice, _) = insert_notice_with_fields(tx,session,&key,text,Some(&fields))?;
            if entry.external_upgrade() {
                // Publish and finish atomically. A passive notice is visible
                // to the connector but cannot start a second local writer.
                tx.execute(
                    "INSERT OR IGNORE INTO mailbox_reminder_progress(seq,disposition)
                     SELECT seq,'passive' FROM mailbox_messages WHERE id=? AND read_at IS NULL",
                    [notice],
                )?;
                tx.execute("DELETE FROM session_recovery WHERE operation_id=?", [&entry.id])?;
                return Ok(false);
            }
        }
        Ok(true)
    })?;
    if claimed {
        entry.attempt += 1;
    }
    Ok(claimed)
}

fn update(db: &Db, session: &str, entry: &Entry, error: Option<String>) -> Result<()> {
    // A late timeout cannot overwrite a newer retry or a subsequent restart.
    if let Some(message) = error {
        db.write().execute(
            "UPDATE session_recovery SET error=? WHERE session_id=? AND operation_id=? AND attempt=?",
            params![message,session,entry.id,entry.attempt],
        )?;
    } else {
        db.write().execute(
            "DELETE FROM session_recovery WHERE session_id=? AND operation_id=? AND attempt=?",
            params![session, entry.id, entry.attempt],
        )?;
    }
    Ok(())
}

pub(super) fn failures(db: &Db) -> Result<Vec<Value>> {
    let conn = db.read();
    let mut query = conn.prepare(
        "SELECT session_id,error FROM session_recovery WHERE error IS NOT NULL ORDER BY session_id",
    )?;
    let failures = query.query_map([], |row| {
        Ok(json!({"session":row.get::<_,String>(0)?,"error":row.get::<_,String>(1)?}))
    })?;
    Ok(failures.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn managed(app: &AppHandle, session: &str) -> Option<bool> {
    let runtime = app.try_state::<Runtime>()?;
    let restoring = runtime.restoring.lock().ok()?;
    restoring.as_ref()?.get(session).copied()
}

pub(crate) fn pending_sessions(app: &AppHandle) -> Result<BTreeSet<String>> {
    let runtime = app.state::<Runtime>();
    let restoring = runtime.restoring.lock().map_err(other)?;
    Ok(restoring.iter().flat_map(|m| m.keys().cloned()).collect())
}

// An initial CLI argument is not an acknowledgement from the macOS Codex
// worker. For a managed upgrade, the existing native mail queue owns the
// single notice. Keep ordinary startup and silent waiting on their own paths.
fn native_upgrade(e: &Entry) -> bool {
    cfg!(target_os = "macos")
        && e.managed
        && e.tool == "codex"
        && matches!(e.reason, Reason::Upgrade { .. })
}

// Capture the exact unread notice and its original dispatch rounds in one
// snapshot. Never hold a database lock across terminal startup.
struct LaunchNotice {
    id: String,
    orders: BTreeSet<String>,
}

fn current_notice(db: &Db, session: &str, e: &Entry) -> Result<Option<LaunchNotice>> {
    let conn = db.read();
    let mut q = conn.prepare(
        "SELECT m.id,d.id FROM session_recovery r JOIN mailbox_messages m
           ON m.recipient_session_id=r.session_id AND m.event_key='recovery:' || r.operation_id
         LEFT JOIN dispatches d ON d.target_session_id=r.session_id AND d.terminal_id=r.previous_terminal
           AND d.native_id=r.native_id AND d.tool=r.tool AND d.active=1 AND d.attempted_at IS NOT NULL
         WHERE r.session_id=? AND r.operation_id=? AND r.attempt=? AND r.attempt>0
           AND r.error IS NULL AND r.previous_terminal IS ? AND r.native_id=? AND r.tool=?
           AND m.sender_session_id='system' AND m.read_at IS NULL",
    )?;
    let mut rows = q.query(params![
        session,
        e.id,
        e.attempt,
        e.previous_terminal,
        e.native,
        e.tool
    ])?;
    let mut notice = None;
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        let launch = notice.get_or_insert_with(|| LaunchNotice {
            id,
            orders: BTreeSet::new(),
        });
        if let Some(order) = row.get::<_, Option<String>>(1)? {
            launch.orders.insert(order);
        }
    }
    Ok(notice)
}

fn launch(app: &AppHandle, session: &str, e: &Entry) -> Result<()> {
    let db = &app.state::<AppState>().db;
    let current = db
        .get_session(session)?
        .ok_or_else(|| other("会话不存在"))?;
    if current.is_archived()
        || current.root_native_session_id != e.native
        || current.agent.as_str() != e.tool
    {
        return Err(other("原会话身份或状态已变化"));
    }
    if app.state::<TerminalRegistry>().has_live(session) {
        return Err(other("原会话已打开，请在原终端查收恢复信件。"));
    }
    // Snapshot before starting the terminal. A racing arrival after this
    // snapshot must still be eligible for its own notification.
    let prompt = e.reason != Reason::Waiting && !native_upgrade(e);
    let batch = if prompt {
        db.mailbox_unread_ids(session)?
    } else {
        Vec::new()
    };
    let registry = app.state::<TerminalRegistry>();
    let Some((terminal, notice)) = resume_and_follow(db, session, e, || {
        let terminal = crate::commands::resume_in_background(
            app,
            session,
            prompt.then_some(crate::terminal::notifications::INCOMING_MAIL_REMINDER),
        )?;
        if !registry
            .for_session(session)
            .is_some_and(|t| t.terminal_id == terminal && t.agent.as_str() == e.tool)
        {
            return Err(other("恢复终端已退出或切换会话。"));
        }
        let runtime = registry.launch_runtime(&terminal);
        Ok((terminal, runtime))
    })?
    else {
        return Ok(());
    };
    if prompt {
        registry.record_initial_reminder(&terminal, session, &batch);
        registry.finish_mail(db, session, &batch)?;
    } else if let Some(id) = notice {
        registry.queue_upgrade_notice(&terminal, session, id)?;
    }
    Ok(())
}

fn resume_and_follow(
    db: &Db,
    session: &str,
    e: &Entry,
    resume: impl FnOnce() -> Result<(String, Option<String>)>,
) -> Result<Option<(String, Option<String>)>> {
    let notice = if e.reason == Reason::Waiting {
        None
    } else {
        let Some(notice) = current_notice(db, session, e)? else {
            // Read or superseded while we were preparing the launch.
            return Ok(None);
        };
        Some(notice)
    };
    // The restore worker and terminal permit exclude retries and restarts
    // across this synchronous launch. A failed launch carries no proof.
    let (terminal, runtime) = resume()?;
    follow_launch(
        db,
        session,
        e,
        &terminal,
        runtime.as_deref(),
        notice.as_ref(),
    )?;
    Ok(Some((terminal, notice.map(|n| n.id))))
}

fn follow_launch(
    db: &Db,
    session: &str,
    e: &Entry,
    terminal: &str,
    runtime: Option<&str>,
    launch: Option<&LaunchNotice>,
) -> Result<()> {
    // Until the notice is read, a retry must start at the last verified
    // terminal. Move both references together, once per claimed attempt.
    db.tx(|tx| {
        let changed = tx.execute(
            "UPDATE session_recovery SET previous_terminal=?1
             WHERE session_id=?2 AND operation_id=?3 AND attempt=?4 AND attempt>0
               AND error IS NULL AND previous_terminal IS ?5 AND previous_terminal IS NOT ?1
               AND native_id=?6 AND tool=?7
               AND EXISTS (SELECT 1 FROM sessions WHERE id=?2 AND root_native_session_id=?6
                           AND agent_tool=?7 AND archived_at IS NULL)",
            params![
                terminal,
                session,
                e.id,
                e.attempt,
                e.previous_terminal,
                e.native,
                e.tool
            ],
        )?;
        if changed == 0 {
            // Reading the exact notice deletes the plan. Never recreate it
            // or let a detached callback infer a launch from a read receipt.
            let Some(LaunchNotice { id, orders }) = launch else {
                return Ok(());
            };
            if orders.is_empty() || e.previous_terminal.as_deref().is_none_or(|old| old == terminal) {
                return Ok(());
            }
            let read: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM mailbox_messages m JOIN sessions s ON s.id=m.recipient_session_id
                 WHERE m.id=?1 AND s.id=?2 AND m.sender_session_id='system'
                   AND m.event_key='recovery:'||?3 AND m.read_at IS NOT NULL
                   AND s.root_native_session_id=?4 AND s.agent_tool=?5 AND s.archived_at IS NULL
                   AND NOT EXISTS (SELECT 1 FROM session_recovery WHERE session_id=?2)
                   AND NOT EXISTS (SELECT 1 FROM mailbox_messages newer
                       WHERE newer.recipient_session_id=?2 AND newer.seq>m.seq
                       AND newer.sender_session_id='system' AND newer.event_key LIKE 'recovery:%'))",
                params![id, session, e.id, e.native, e.tool],
                |row| row.get(0),
            )?;
            if !read {
                return Ok(());
            }
        }
        // Legacy plans have no terminal against which to snapshot the orders.
        let original = launch.filter(|_| e.previous_terminal.is_some()).map(|n| &n.orders);
        crate::workspace::dispatch::automatic::follow_recovery(
            tx,
            session,
            e.previous_terminal.as_deref(),
            terminal,
            runtime,
            original,
        )
    })
}

pub(super) fn start(app: &AppHandle, retry: Option<String>) -> Result<()> {
    struct Guard(Restoring);
    impl Drop for Guard {
        fn drop(&mut self) {
            *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }
    let restoring = app.state::<Runtime>().restoring.clone();
    let mut active = restoring.lock().map_err(other)?;
    if active.is_some() {
        return Err(other("正在恢复会话"));
    }
    let app = app.clone();
    let entries = load_plan(&app.state::<AppState>().db, retry.as_deref())?;
    if entries.is_empty() {
        return Ok(());
    }
    *active = Some(
        entries
            .iter()
            .filter(|(_, e)| !e.external_upgrade())
            .map(|(s, e)| (s.clone(), e.managed))
            .collect(),
    );
    drop(active);
    let guard = Guard(restoring);
    std::thread::Builder::new()
        .name("restore-sessions".into())
        .spawn(move || {
            let db = &app.state::<AppState>().db;
            let restore = |s: String, mut e: Entry| -> Result<()> {
                if stopping(&app) {
                    return Ok(());
                }
                if e.external_upgrade() {
                    claim(db, &s, &mut e)?;
                    return Ok(());
                }
                let _permit = begin_terminal(Some(&app))?;
                if !claim(db, &s, &mut e)? {
                    return Ok(());
                }
                match launch(&app, &s, &e) {
                    Err(err) => update(db, &s, &e, Some(err.to_string()))?,
                    Ok(()) if e.reason == Reason::Waiting => update(db, &s, &e, None)?,
                    Ok(()) => {
                        let notify = app.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_secs(90));
                            if let Err(err) = update(
                                &notify.state::<AppState>().db,
                                &s,
                                &e,
                                Some("尚未确认恢复，请在原会话查收或关闭后重试。".into()),
                            ) {
                                eprintln!("[recovery] {err}");
                            }
                            let _ = notify.emit(crate::terminal::EVENT_CHANGED, ());
                        });
                    }
                }
                Ok(())
            };
            for (session, entry) in entries {
                if let Err(err) = restore(session.clone(), entry) {
                    eprintln!("[recovery] {err}");
                }
                if let Some(pending) = guard.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    pending.remove(&session);
                }
                crate::commands::notify_mailbox_changed(&app);
            }
            let _ = app.emit(crate::terminal::EVENT_CHANGED, ());
        })?;
    Ok(())
}

#[tauri::command]
pub(crate) fn background_retry_recovery(app: AppHandle, session: String) -> Result<()> {
    if !ready(&app) {
        return Err(other("后台尚未就绪"));
    }
    start(&app, Some(session))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::dispatch;

    fn recovery_order() -> (tempfile::TempDir, Db, String, Entry) {
        let (_dir, db, args) = dispatch::tests::fixture();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &d, false).unwrap();
        dispatch::verify_submission(&db, &d).unwrap();
        dispatch::finish(&db, &d.id, "delivered", "native").unwrap();
        db.write()
            .execute(
                "UPDATE dispatches SET terminal_id='A',accepted_at=? WHERE id=?",
                params![crate::storage::now(), d.id],
            )
            .unwrap();
        let first = Entry {
            id: crate::storage::new_id(),
            native: "nx".into(),
            previous_terminal: Some("A".into()),
            tool: "codex".into(),
            managed: true,
            reason: Reason::Working,
            attempt: 0,
        };
        save_plan(&db, Plan::from([("x".into(), first.clone())])).unwrap();
        (_dir, db, d.id, first)
    }

    #[test]
    fn reading_the_notice_during_launch_still_follows_the_verified_terminal() {
        let (_dir, db, id, mut first) = recovery_order();
        assert!(claim(&db, "x", &mut first).unwrap());
        resume_and_follow(&db, "x", &first, || {
            let notice = current_notice(&db, "x", &first)?.unwrap().id;
            db.mailbox_mark("x", &notice, 1, true)?;
            assert!(current_notice(&db, "x", &first)?.is_none());
            Ok(("B".into(), Some("model-b".into())))
        })
        .unwrap()
        .unwrap();
        let observed: (String, String) = db
            .read()
            .query_row(
                "SELECT terminal_id,model FROM dispatches WHERE id=?",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(observed, ("B".into(), "model-b".into()));
        assert!(
            resume_and_follow(&db, "x", &first, || panic!("already read"))
                .unwrap()
                .is_none()
        );
        assert!(dispatch::next(&db).unwrap().is_none());
    }

    #[test]
    fn early_read_cannot_move_a_replaced_operation_session_or_order() {
        for change in [
            "INSERT INTO session_recovery(session_id,operation_id,native_id,previous_terminal,tool,managed,reason)
             VALUES('x','other','nx','A','codex',1,'working')",
            "UPDATE sessions SET archived_at='closed' WHERE id='x'",
            "UPDATE dispatches SET id='replacement',round=round+1",
            "UPDATE dispatches SET terminal_id='other'",
        ] {
            let (_dir, db, _, mut first) = recovery_order();
            assert!(claim(&db, "x", &mut first).unwrap());
            let notice = current_notice(&db, "x", &first).unwrap().unwrap().id;
            resume_and_follow(&db, "x", &first, || {
                db.mailbox_mark("x", &notice, 1, true)?;
                db.write().execute(change, [])?;
                Ok(("B".into(), Some("model-b".into())))
            }).unwrap().unwrap();
            let moved: bool = db.read().query_row(
                "SELECT terminal_id='B' OR model='model-b' FROM dispatches", [], |r| r.get(0)
            ).unwrap();
            assert!(!moved, "{change}");
        }
    }

    #[test]
    fn retry_follows_the_last_verified_terminal_of_the_same_operation() {
        let (_dir, db, id, mut first) = recovery_order();
        let observed = || {
            db.read()
                .query_row(
                    "SELECT terminal_id,model FROM dispatches WHERE id=?",
                    [&id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .unwrap()
        };
        assert!(claim(&db, "x", &mut first).unwrap());
        let notice = current_notice(&db, "x", &first).unwrap().unwrap().id;
        resume_and_follow(&db, "x", &first, || {
            Ok(("B".into(), Some("model-b".into())))
        })
        .unwrap()
        .unwrap();
        assert_eq!(observed(), ("B".into(), "model-b".into()));
        update(&db, "x", &first, Some("timeout".into())).unwrap();
        let mut retry = load_plan(&db, Some("x")).unwrap().pop().unwrap().1;
        assert_eq!(retry.previous_terminal.as_deref(), Some("B"));
        assert!(claim(&db, "x", &mut retry).unwrap());
        assert_eq!(
            current_notice(&db, "x", &retry).unwrap().map(|n| n.id),
            Some(notice.clone())
        );

        // Even a callback that names the right predecessor must own this attempt.
        for invalid in [
            Entry {
                id: "other".into(),
                ..retry.clone()
            },
            Entry {
                attempt: first.attempt,
                ..retry.clone()
            },
            Entry {
                native: "ny".into(),
                ..retry.clone()
            },
            Entry {
                previous_terminal: None,
                ..retry.clone()
            },
        ] {
            follow_launch(&db, "x", &invalid, "wrong", None, None).unwrap();
            assert_eq!(observed(), ("B".into(), "model-b".into()));
        }
        follow_launch(&db, "x", &retry, "C", Some("model-c"), None).unwrap();
        follow_launch(&db, "x", &first, "late", None, None).unwrap();
        follow_launch(&db, "x", &retry, "duplicate", None, None).unwrap();
        assert_eq!(observed(), ("C".into(), "model-c".into()));

        update(&db, "x", &retry, Some("timeout".into())).unwrap();
        let mut last = load_plan(&db, Some("x")).unwrap().pop().unwrap().1;
        assert_eq!(last.previous_terminal.as_deref(), Some("C"));
        follow_launch(&db, "x", &last, "expired", None, None).unwrap();
        assert!(claim(&db, "x", &mut last).unwrap());
        db.mailbox_mark("x", &notice, 1, true).unwrap();
        follow_launch(&db, "x", &last, "retired", None, None).unwrap();
        assert_eq!(observed(), ("C".into(), "model-c".into()));
        assert!(dispatch::next(&db).unwrap().is_none());
    }

    #[test]
    fn recovery_letter_is_session_bound_and_consumed_once_even_after_a_lost_reply() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let path = std::path::PathBuf::from(db.read().path().unwrap());
        let pending = Entry {
            id: "recovery-event".into(),
            native: "ns".into(),
            previous_terminal: None,
            tool: "codex".into(),
            managed: false,
            reason: Reason::Working,
            attempt: 0,
        };
        save_plan(&db, Plan::from([("s".into(), pending)])).unwrap();
        let mut first_attempt = load_plan(&db, None).unwrap().pop().unwrap().1;
        let mut stale = first_attempt.clone();
        assert!(claim(&db, "s", &mut first_attempt).unwrap());
        assert!(crate::terminal::notifications::hint_candidates(&db, "s")
            .unwrap()
            .is_empty());
        assert!(!claim(&db, "s", &mut stale).unwrap());
        drop(db);
        let db = Db::open(&path).unwrap();
        assert!(load_plan(&db, None).unwrap().is_empty());
        assert_eq!(failures(&db).unwrap().len(), 1);
        let mut retry = load_plan(&db, Some("s")).unwrap().pop().unwrap().1;
        assert!(claim(&db, "s", &mut retry).unwrap());
        update(&db, "s", &first_attempt, Some("late".into())).unwrap();
        assert!(failures(&db).unwrap().is_empty());
        let id = db.mailbox_unread_ids("s").unwrap().pop().unwrap();
        let pull = |s, id| crate::mailbox::receive::batch(&db, s, id).unwrap();
        assert_eq!(pull("x", "other")["items"], json!([]));
        let first = pull("s", "first");
        assert_eq!(first["items"][0]["id"], id);
        assert_eq!(first["items"].as_array().unwrap().len(), 1);
        assert_eq!(first, pull("s", "first"));
        assert_eq!(pull("s", "next")["items"], json!([]));
        assert!(load_plan(&db, None).unwrap().is_empty());
        assert!(failures(&db).unwrap().is_empty());
    }
    #[test]
    fn late_notice_and_timeout_cannot_retire_a_replacement_with_the_same_attempt_number() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let start = || {
            let mut entry = Entry {
                id: crate::storage::new_id(),
                native: "ns".into(),
                previous_terminal: None,
                tool: "codex".into(),
                managed: true,
                reason: Reason::Working,
                attempt: 0,
            };
            save_plan(&db, Plan::from([("s".into(), entry.clone())])).unwrap();
            assert!(claim(&db, "s", &mut entry).unwrap());
            entry
        };
        let first = start();
        let replacement = start();
        assert_eq!(first.attempt, replacement.attempt);
        let notices = db.mailbox_unread_ids("s").unwrap();
        assert_eq!(notices.len(), 2);
        db.mailbox_mark("s", &notices[0], 1, true).unwrap();
        update(&db, "s", &first, Some("expired".into())).unwrap();
        assert!(failures(&db).unwrap().is_empty());
        update(&db, "s", &replacement, Some("retry".into())).unwrap();
        let retry = load_plan(&db, Some("s")).unwrap();
        assert_eq!(retry[0].1.id, replacement.id);
        db.mailbox_mark("s", &notices[1], 1, true).unwrap();
        assert!(failures(&db).unwrap().is_empty());
    }

    #[test]
    fn recovery_plan_preserves_upgrade_priority_and_silent_waiting_across_reopen() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let path = std::path::PathBuf::from(db.read().path().unwrap());
        let waiting = Entry {
            id: crate::storage::new_id(),
            native: "ns".into(),
            previous_terminal: Some("last".into()),
            tool: "codex".into(),
            managed: true,
            reason: Reason::Waiting,
            attempt: 0,
        };
        let upgrade = Entry {
            id: crate::storage::new_id(),
            native: "nx".into(),
            reason: Reason::Upgrade {
                expected: "new".into(),
                previous: "old".into(),
            },
            ..waiting.clone()
        };
        save_plan(
            &db,
            Plan::from([("s".into(), waiting), ("x".into(), upgrade.clone())]),
        )
        .unwrap();
        drop(db);
        let db = Db::open(&path).unwrap();
        let mut entries = load_plan(&db, None).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].1.reason, upgrade.reason);
        let (session, mut entry) = entries.pop().unwrap();
        assert!(entry.managed);
        assert_eq!(entry.previous_terminal.as_deref(), Some("last"));
        assert!(claim(&db, &session, &mut entry).unwrap());
        assert_eq!(db.mailbox_unread(&session).unwrap(), 0);
        update(&db, &session, &entry, None).unwrap();
        db.write()
            .execute("UPDATE sessions SET archived_at='x' WHERE id='x'", [])
            .unwrap();
        assert!(!claim(&db, "x", &mut entries[0].1).unwrap());
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
        assert_eq!(failures(&db).unwrap()[0]["session"], "x");
    }

    #[test]
    fn external_upgrade_reports_once_without_claiming_an_embedded_terminal() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let path = std::path::PathBuf::from(db.read().path().unwrap());
        let mut external = Entry {
            id: crate::storage::new_id(),
            native: "ns".into(),
            previous_terminal: None,
            tool: "codex".into(),
            managed: false,
            attempt: 0,
            reason: Reason::Upgrade {
                expected: service::build_id().to_owned(),
                previous: "old".into(),
            },
        };
        let mut working = external.clone();
        working.id = crate::storage::new_id();
        working.native = "nx".into();
        working.reason = Reason::Working;
        working.previous_terminal = Some("embedded".into());
        save_plan(
            &db,
            Plan::from([("s".into(), external.clone()), ("x".into(), working)]),
        )
        .unwrap();
        drop(db);
        let db = Db::open(&path).unwrap();
        let (session, mut entry) = load_plan(&db, None).unwrap().remove(0);
        assert_eq!(session, "s");
        assert!(entry.external_upgrade());
        assert!(!claim(&db, &session, &mut entry).unwrap());
        assert!(!claim(&db, &session, &mut external).unwrap());
        let remaining = load_plan(&db, None).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].0, "x");
        assert!(!remaining[0].1.external_upgrade());
        assert!(failures(&db).unwrap().is_empty());
        assert_eq!(db.mailbox_unread("s").unwrap(), 1);
        let registry = TerminalRegistry::new(None);
        registry.initialize_mailboxes(&db).unwrap();
        registry.check_mailboxes(&db).unwrap();
        assert!(!registry.has_live("s"));
        assert_eq!(
            crate::terminal::notifications::hint_candidates(&db, "s")
                .unwrap()
                .len(),
            1
        );
        let result = crate::mailbox::receive::batch(&db, "s", "result").unwrap();
        let mail = &result["items"][0];
        assert_eq!(mail["subject"], "升级结果");
        assert_eq!(mail["body"], "已安装目标版本。");
        assert_eq!(mail["upgrade"]["status"], "installed");
        assert_eq!(mail["upgrade"]["current_build"], service::build_id());
        assert!(mail["upgrade"].get("target_build").is_none());
        assert!(result["hint"].as_str().unwrap().contains("互联"));
        assert_eq!(
            crate::mailbox::receive::batch(&db, "s", "result").unwrap(),
            result
        );
        assert_eq!(
            crate::mailbox::receive::batch(&db, "s", "again").unwrap()["items"],
            json!([])
        );
        assert!(crate::terminal::notifications::hint_candidates(&db, "s")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn managed_upgrade_uses_only_the_current_unread_notice() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let mut entry = Entry {
            id: crate::storage::new_id(),
            native: "ns".into(),
            previous_terminal: Some("original".into()),
            tool: "codex".into(),
            managed: true,
            attempt: 0,
            reason: Reason::Upgrade {
                expected: "new".into(),
                previous: "old".into(),
            },
        };
        save_plan(&db, Plan::from([("s".into(), entry.clone())])).unwrap();
        let stale = entry.clone();
        assert!(claim(&db, "s", &mut entry).unwrap());
        assert_eq!(native_upgrade(&entry), cfg!(target_os = "macos"));
        assert!(current_notice(&db, "s", &stale).unwrap().is_none());
        let id = current_notice(&db, "s", &entry).unwrap().unwrap().id;
        assert_eq!(db.mailbox_unread_ids("s").unwrap(), [id]);
        crate::mailbox::receive::batch(&db, "s", "resume").unwrap();
        assert!(current_notice(&db, "s", &entry).unwrap().is_none());
        entry.managed = false;
        assert!(!native_upgrade(&entry));
        entry.managed = true;
        entry.reason = Reason::Waiting;
        assert!(!native_upgrade(&entry));
    }

    #[test]
    fn quit_candidates_require_a_live_binding_to_the_current_unarchived_session() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let mut t = TerminalSummary {
            terminal_id: "pty".into(),
            session_id: Some("s".into()),
            identity_revision: 1,
            activity: Default::default(),
            agent: crate::domain::AgentTool::Codex,
            cwd: None,
            created_at: String::new(),
            live: true,
            exit_code: None,
            session_title: None,
        };
        let eligible = |t: &TerminalSummary| candidate(&db, t, None).unwrap().is_some();
        assert!(!eligible(&t));
        t.activity.state = ActivityState::Completed;
        assert!(!eligible(&t));
        t.activity.state = ActivityState::Working;
        assert!(eligible(&t));
        t.live = false;
        assert!(!eligible(&t));
        t.live = true;
        t.activity.state = ActivityState::Waiting;
        for id in [None, Some("missing")] {
            t.session_id = id.map(str::to_owned);
            assert!(!eligible(&t));
        }
        t.session_id = Some("s".into());
        t.agent = crate::domain::AgentTool::Pi;
        assert!(!eligible(&t));
        t.agent = crate::domain::AgentTool::Codex;
        assert!(eligible(&t));
        db.write()
            .execute(
                "UPDATE sessions SET archived_at = '2026-01-01' WHERE id = 's'",
                [],
            )
            .unwrap();
        assert!(!eligible(&t));
    }

    #[test]
    fn selection_depends_only_on_activity_and_upgrade_origin() {
        use ActivityState::*;
        for state in [Unknown, Idle, Completed, Failed, Interrupted] {
            assert_eq!(select(state, None), None);
        }
        assert_eq!(select(Working, None), Some(Reason::Working));
        assert_eq!(notice_for(&select(Waiting, None).unwrap(), "b"), None);
        let (fields, text) = notice_for(&Reason::Working, "b").unwrap();
        assert_eq!(fields.subject.as_deref(), Some("工作接续"));
        assert!(text.contains("task_context"));
        let r = Reason::Upgrade {
            expected: "new".into(),
            previous: "old".into(),
        };
        for state in [Unknown, Waiting, Idle, Working] {
            assert_eq!(select(state, Some(r.clone())), Some(r.clone()));
        }
        for (build, status) in [
            ("new", "installed"),
            ("old", "rolled_back"),
            ("other", "unverified"),
        ] {
            let (fields, text) = notice_for(&r, build).unwrap();
            let upgrade = fields.upgrade.unwrap();
            assert_eq!(upgrade.status, status);
            assert_eq!(upgrade.current_build, build);
            assert_eq!(
                upgrade.target_build.as_deref(),
                (build != "new").then_some("new")
            );
            assert!(!text.contains(status));
        }
    }
}
