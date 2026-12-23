//! One restart journal per Home. Only the desktop writes the plan. The read mark on its
//! system letter is the durable acknowledgement, including after a lost MCP reply.
use super::*;
use crate::terminal::{activity::ActivityState, TerminalRegistry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, sync::Mutex};
use tauri::Emitter;

static JOURNAL: Mutex<()> = Mutex::new(());
// While a batch owns the recovery worker, track each pending session and its managed flag.
pub(super) type Restoring = std::sync::Arc<Mutex<Option<BTreeMap<String, bool>>>>;
type Plan = BTreeMap<String, Entry>;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reason {
    Working,
    Waiting,
    Upgrade { expected: String, previous: String },
}
#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    id: String,
    native: String,
    previous_terminal: Option<String>,
    tool: String,
    managed: bool,
    reason: Reason,
    #[serde(default)]
    attempted: bool,
    error: Option<String>,
}

fn select(state: ActivityState, upgrade: Option<Reason>) -> Option<Reason> {
    upgrade.or(match state {
        ActivityState::Working => Some(Reason::Working),
        ActivityState::Waiting => Some(Reason::Waiting),
        _ => None,
    })
}

fn journal<T>(home: &NoEndingHome, edit: impl FnOnce(&mut Plan) -> Result<(T, bool)>) -> Result<T> {
    let _lock = JOURNAL.lock().map_err(other)?;
    let path = home.runtime_dir.join("session-recovery.json");
    let mut plan: Plan = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Plan::new(),
        Err(e) => return Err(e.into()),
    };
    let (result, changed) = edit(&mut plan)?;
    if changed {
        crate::external_session::trusted_launch::write_private_atomic(
            &path,
            &serde_json::to_string(&plan)?,
        )
        .map_err(other)?;
    }
    Ok(result)
}

pub(super) fn save(app: &AppHandle, restore: bool, upgrade: Option<(&str, Reason)>) -> Result<()> {
    let home = app.state::<NoEndingHome>();
    let registry = app.state::<TerminalRegistry>();
    let state = app.state::<AppState>();
    let mut next = Plan::new();
    if restore {
        for t in registry.list().into_iter().filter(|t| t.live) {
            let Some(session) = t.session_id else {
                continue;
            };
            let special = upgrade
                .as_ref()
                .filter(|(id, _)| *id == session)
                .map(|(_, r)| r.clone());
            let Some(reason) = select(t.activity.state, special) else {
                continue;
            };
            let Some(row) = state.db.get_session(&session)? else {
                continue;
            };
            if row.is_archived() || row.agent != t.agent {
                continue;
            }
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
                attempted: false,
                error: None,
            });
        }
        if upgrade.is_some_and(|(session, _)| !next.contains_key(session)) {
            return Err(other("升级发起会话已关闭或切换。"));
        }
    }
    journal(&home, |plan| {
        plan.retain(|_, e| e.attempted);
        plan.extend(next);
        Ok(((), true))
    })
}

fn seen(c: &rusqlite::Connection, session: &str, id: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM mailbox_messages
         WHERE recipient_session_id=? AND event_key=? AND kind='system' AND read_at IS NOT NULL)",
        rusqlite::params![session, format!("recovery:{id}")],
        |r| r.get(0),
    )?)
}

fn body(reason: &Reason, build: &str) -> Option<String> {
    match reason {
        Reason::Waiting => None,
        Reason::Working => Some(
            "后台重启中断了原工作。先核对原任务和已产生的结果，再继续未完成部分。不要重复执行已完成或结果不明的操作。".into(),
        ),
        Reason::Upgrade { expected, previous } => {
            let status = if expected == build {
                "installed"
            } else if previous == build {
                "rolled_back"
            } else {
                "unverified"
            };
            Some(format!(
                "升级结果 {status}，当前构建 {build}，目标构建 {expected}。核对安装结果、工作区和互联状态，向原委托会话回信。失败时报告原因，不重复安装。"
            ))
        }
    }
}

fn enqueue(db: &crate::storage::Db, session: &str, e: &Entry) -> Result<Option<String>> {
    let Some(text) = body(&e.reason, service::build_id()) else {
        return Ok(None);
    };
    db.tx(|c| {
        crate::storage::mailbox::insert_notice(
            c,
            session,
            &format!("recovery:{}", e.id),
            "noending:system",
            &text,
        )
        .map(|(id, _)| Some(id))
    })
}

pub(crate) fn delivered(db: &crate::storage::Db, home: &NoEndingHome, session: &str) {
    let Ok(Some(id)) = journal(home, |p| {
        Ok((
            p.get(session).filter(|e| e.attempted).map(|e| e.id.clone()),
            false,
        ))
    }) else {
        return;
    };
    if seen(&db.read(), session, &id).unwrap_or(false) {
        let _ = update(home, session, &id, None);
    }
}

fn update(home: &NoEndingHome, s: &str, id: &str, error: Option<String>) -> Result<()> {
    journal(home, |p| {
        if let Some(row) = p.get_mut(s).filter(|e| e.id == id) {
            if error.is_some() {
                row.error = error;
            } else {
                p.remove(s);
            }
            return Ok(((), true));
        }
        Ok(((), false))
    })
}
pub(super) fn failures(home: &NoEndingHome) -> Result<Vec<Value>> {
    journal(home, |p| {
        Ok((
            p.iter()
                .filter_map(|(session, e)| {
                    e.error
                        .as_deref()
                        .map(|error| json!({"session":session,"error":error}))
                })
                .collect(),
            false,
        ))
    })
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
    let notice = enqueue(db, session, e)?;
    let batch = if notice.is_some() {
        db.mailbox_unread_ids(session)?
    } else {
        Vec::new()
    };
    let prompt = notice
        .as_ref()
        .map(|_| crate::terminal::notifications::INCOMING_MAIL_REMINDER);
    let terminal = crate::commands::resume_in_background(app, session, prompt)?;
    if !batch.is_empty() {
        let registry = app.state::<TerminalRegistry>();
        registry.record_initial_reminder(&terminal, session, &batch);
        registry.finish_mail(db, session, &batch)?;
    }
    crate::workspace::dispatch::automatic::follow_recovery(
        db,
        session,
        e.previous_terminal.as_deref(),
        &terminal,
    )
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
    let home = app.state::<NoEndingHome>().inner().clone();
    let mut entries: Vec<_> = journal(&home, |p| Ok((p.clone(), false)))?
        .into_iter()
        .filter(|(s, _)| retry.as_ref().is_none_or(|id| id == s))
        .collect();
    entries.sort_by_key(|(_, e)| !matches!(e.reason, Reason::Upgrade { .. }));
    if entries.is_empty() {
        return Ok(());
    }
    *active = Some(
        entries
            .iter()
            .map(|(s, e)| (s.clone(), e.managed))
            .collect(),
    );
    drop(active);
    let guard = Guard(restoring);
    std::thread::Builder::new()
        .name("restore-sessions".into())
        .spawn(move || {
            let db = &app.state::<AppState>().db;
            let restore = |s: String, e: Entry| {
                if stopping(&app) {
                    return;
                }
                if seen(&db.read(), &s, &e.id).unwrap_or(false) {
                    let _ = update(&home, &s, &e.id, None);
                    return;
                }
                if e.attempted && retry.is_none() {
                    let _ = update(
                        &home,
                        &s,
                        &e.id,
                        Some("上次恢复未确认，请核对后重试。".into()),
                    );
                    return;
                }
                let claimed = journal(&home, |p| {
                    let Some(row) = p.get_mut(&s).filter(|r| r.id == e.id) else {
                        return Ok((false, false));
                    };
                    row.attempted = true;
                    row.error = None;
                    Ok((true, true))
                });
                if !matches!(claimed, Ok(true)) {
                    return;
                }
                match launch(&app, &s, &e) {
                    Err(err) => {
                        let _ = update(&home, &s, &e.id, Some(err.to_string()));
                    }
                    Ok(()) if e.reason == Reason::Waiting => {
                        let _ = update(&home, &s, &e.id, None);
                    }
                    Ok(()) => {
                        let h = home.clone();
                        let notify = app.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_secs(90));
                            delivered(&notify.state::<AppState>().db, &h, &s);
                            let _ = update(
                                &h,
                                &s,
                                &e.id,
                                Some("尚未确认恢复，请在原会话查收或关闭后重试。".into()),
                            );
                            let _ = notify.emit(crate::terminal::EVENT_CHANGED, ());
                        });
                    }
                }
            };
            for (session, entry) in entries {
                restore(session.clone(), entry);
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
    #[test]
    fn recovery_letter_is_session_bound_and_consumed_once_even_after_a_lost_reply() {
        let (dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let pending = Entry {
            id: "recovery-event".into(),
            native: "n".into(),
            previous_terminal: None,
            tool: "codex".into(),
            managed: false,
            reason: Reason::Working,
            attempted: true,
            error: None,
        };
        let id = enqueue(&db, "s", &pending).unwrap().unwrap();
        assert_eq!(enqueue(&db, "s", &pending).unwrap(), Some(id.clone()));
        journal(&home, |p| {
            p.insert("s".into(), pending);
            Ok(((), true))
        })
        .unwrap();
        let pull = |s, id| crate::mailbox::receive::batch(&db, s, id).unwrap();
        assert_eq!(pull("x", "other")["items"], json!([]));
        let first = pull("s", "first");
        assert_eq!(first["items"][0]["type"], "system");
        assert_eq!(first["items"][0]["id"], id);
        assert_eq!(first["items"].as_array().unwrap().len(), 1);
        assert_eq!(first, pull("s", "first"));
        assert_eq!(pull("s", "next")["items"], json!([]));
        delivered(&db, &home, "s");
        assert!(journal(&home, |p| Ok((p.is_empty(), false))).unwrap());
    }
    #[test]
    fn selection_depends_only_on_activity_and_upgrade_origin() {
        use ActivityState::*;
        for state in [Unknown, Idle, Completed, Failed, Interrupted] {
            assert_eq!(select(state, None), None);
        }
        assert_eq!(select(Working, None), Some(Reason::Working));
        assert_eq!(body(&select(Waiting, None).unwrap(), "b"), None);
        let r = Reason::Upgrade {
            expected: "new".into(),
            previous: "old".into(),
        };
        for state in [Unknown, Waiting, Idle, Working] {
            assert_eq!(select(state, Some(r.clone())), Some(r.clone()));
        }
        assert!(body(&r, "new").unwrap().contains("installed"));
        assert!(body(&r, "old").unwrap().contains("rolled_back"));
        assert!(body(&r, "other").unwrap().contains("unverified"));
    }
}
