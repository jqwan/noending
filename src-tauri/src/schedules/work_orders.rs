//! Work orders have their own durable one-shot claim. The schedule and mailbox
//! clocks never imply submission or trigger a second copy of a work order.
use super::require_terminal;
use crate::{
    commands::{noending_home, resume_work, AppState},
    error::{other, AppError, Result},
    storage::Db,
    terminal::{notifications::WorkReceipt, TerminalRegistry},
    workspace::{
        dispatch::{self, Delivery},
        item_worktrees,
    },
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};

pub(super) fn run(app: AppHandle, stop: &AtomicBool) {
    let state = app.state::<AppState>();
    let db = &state.db;
    if let Err(e) = dispatch::recover(db) {
        eprintln!("[dispatch] recovery: {e}");
        return;
    }
    let mut monitor = dispatch::automatic::Monitor::default();
    let mut last_cleanup = None;
    while !stop.load(Ordering::Acquire) {
        if crate::background::ready(&app) {
            use crate::workspace::task_development;
            let mut changed = task_development::prepare_pending(db, None).unwrap_or_else(|e| {
                eprintln!("[task worktree] prepare: {e}");
                false
            });
            if crate::workspace::worktree_git::take_recheck()
                || last_cleanup
                    .is_none_or(|at: std::time::Instant| at.elapsed() >= Duration::from_secs(60))
            {
                last_cleanup = Some(std::time::Instant::now());
                changed |= task_development::tick(db, &app.state::<TerminalRegistry>())
                    .unwrap_or_else(|e| {
                        eprintln!("[task worktree] cleanup: {e}");
                        false
                    });
            }
            if changed {
                let _ = app.emit("tasks-changed", ());
                let _ = app.emit("cli-data-changed", ());
                crate::commands::notify_mailbox_changed(&app);
            }
        }
        if let Err(e) = pass(&app, db, stop, &mut monitor) {
            eprintln!("[dispatch] {e}")
        }
        thread::park_timeout(Duration::from_secs(2));
    }
}

fn pass(
    app: &AppHandle,
    db: &Db,
    stop: &AtomicBool,
    monitor: &mut dispatch::automatic::Monitor,
) -> Result<()> {
    if !crate::background::ready(app) {
        return Ok(());
    }
    if crate::workspace::item_worktrees::tick(db, &app.state::<TerminalRegistry>())? {
        let _ = app.emit("tasks-changed", ());
        let _ = app.emit("cli-data-changed", ());
    }
    let planned = dispatch::automatic::plan(app, db, monitor)?;
    // Snapshot pending IDs first. Once removed, a restored PTY is already bound.
    let restoring = crate::background::recovery::pending_sessions(app)?;
    let live = app.state::<TerminalRegistry>().list();
    if crate::background::stopping(app) {
        return Ok(());
    }
    let monitored = monitor.poll(db, &live, &restoring)?;
    let changed = dispatch::confirm(db)? | planned | monitored;
    let alerted = dispatch::alerts::sweep(db)?;
    // A deadline (for example delivery without acceptance) can expire
    // without another database change or terminal event.
    if changed || alerted {
        let _ = app.emit("tasks-changed", ());
    }
    if alerted {
        crate::commands::notify_mailbox_changed(app);
    }
    // One head per destination. Independent cold launches must not delay the
    // schedule clock or monopolize every other work order.
    let orders = dispatch::pending(db)?;
    for batch in orders.chunks(4) {
        if stop.load(Ordering::Acquire) {
            break;
        }
        thread::scope(|scope| {
            for d in batch {
                scope.spawn(move || match attempt(app, db, d) {
                    Ok(true) => {
                        let _ = app.emit("tasks-changed", ());
                    }
                    Ok(false) => (),
                    Err(e) => eprintln!("[dispatch] {}: {e}", d.id),
                });
            }
        })
    }
    Ok(())
}

fn attempt(app: &AppHandle, db: &Db, d: &Delivery) -> Result<bool> {
    let _permit = crate::background::begin_terminal(Some(app))?;
    match dispatch::eligible(db, d) {
        Ok(false) if d.automatic => {
            dispatch::automatic::unsubmitted(db, &d.id)?;
            return Ok(true);
        }
        Ok(false) => return dispatch::waiting(db, &d.id, "用户已退出托管，等待手动恢复"),
        Err(AppError::WorktreeUnavailable(reason)) => {
            return item_worktrees::fail_unattempted(db, &d.message_id, &reason)
        }
        Err(_) if d.automatic => {
            dispatch::automatic::unsubmitted(db, &d.id)?;
            return Ok(true);
        }
        Err(e) if e.to_string().contains("permission_denied") => {
            dispatch::finish(db, &d.id, "revoked", "发前复核未通过，身份或归属变化")?;
            return Ok(true);
        }
        Err(e) if e.to_string().contains("unsupported_target") => {
            dispatch::finish(db, &d.id, "failed", "unsupported_target: 无法在终端续接")?;
            return Ok(true);
        }
        Err(e) => return Err(e),
        _ => (),
    }
    if dispatch::automatic::models::reselect_if_needed(db, d, &app.state::<TerminalRegistry>())? {
        return Ok(true);
    }
    let claimed = std::cell::Cell::new(false);
    let result = deliver(app, db, d, |resume| {
        dispatch::claim(db, d, resume)?;
        claimed.set(true);
        Ok(())
    });
    let claimed = claimed.get();
    let reserved: bool = d.resume_without_prompt()
        && db.read().query_row(
            "SELECT resumed=1 FROM dispatches WHERE id=?",
            [&d.id],
            |row| row.get(0),
        )?;
    match result {
        Ok(Some(WorkReceipt::Queued(proof))) if claimed => {
            dispatch::finish(db, &d.id, "queued", proof)?
        }
        Ok(Some(WorkReceipt::Confirmed(proof))) if claimed => {
            dispatch::finish(db, &d.id, "delivered", &proof)?
        }
        Ok(None) if reserved => {
            // The process started without work input. Keep the order queued
            // until its native event channel proves the original session.
            if stopped_unwritten(app, db, d)? {
                return Ok(true);
            }
            return dispatch::await_readiness(db, &d.id);
        }
        Ok(None) if claimed => {
            // Transport explicitly refused before touching input. This is different
            // from a partial write or a queue timeout.
            dispatch::release_unwritten(db, &d.id)?;
            if d.automatic {
                dispatch::automatic::unsubmitted(db, &d.id)?;
            }
        }
        Err(_) if claimed => {
            dispatch::finish(db, &d.id, "uncertain", "写入结果不明，禁止自动重发")?
        }
        Err(AppError::WorktreeUnavailable(reason)) => {
            return item_worktrees::fail_unattempted(db, &d.message_id, &reason)
        }
        Err(AppError::DispatchModelChanged) if d.automatic => {
            return dispatch::automatic::models::release_unattempted(db, d);
        }
        Err(_) if reserved => {
            if stopped_unwritten(app, db, d)? {
                return Ok(true);
            }
            return dispatch::await_readiness(db, &d.id);
        }
        Err(e) if d.automatic || dispatch::issue::common(&e).is_some() => {
            dispatch::automatic::launch_failed(db, &d.id, &e)?;
        }
        Ok(None) if d.automatic => {
            dispatch::automatic::unsubmitted(db, &d.id)?;
        }
        Ok(None) | Err(AppError::TerminalAwaitingIdentity) | Err(AppError::SessionOccupied(_)) => {
            let registry = app.state::<TerminalRegistry>();
            return match registry.work_pause(&d.target_session_id) {
                Some(reason) => dispatch::waiting(db, &d.id, reason),
                None => dispatch::await_readiness(db, &d.id),
            };
        }
        Err(e) => {
            dispatch::finish(db, &d.id, "failed", &e.to_string())?;
        }
        Ok(Some(_)) => (),
    }
    Ok(true)
}

fn stopped_unwritten(app: &AppHandle, db: &Db, d: &Delivery) -> Result<bool> {
    if !d.automatic {
        return Ok(false);
    }
    let terminal: Option<String> = db.read().query_row(
        "SELECT terminal_id FROM dispatches WHERE id=?",
        [&d.id],
        |r| r.get(0),
    )?;
    let Some(terminal) = terminal else {
        return Ok(false);
    };
    let registry = app.state::<TerminalRegistry>();
    let Some(current) = registry
        .list()
        .into_iter()
        .find(|row| row.terminal_id == terminal)
    else {
        return Ok(false);
    };
    if current.live
        || current
            .session_id
            .as_deref()
            .is_some_and(|id| id != d.target_session_id)
    {
        return Ok(false);
    }
    dispatch::automatic::stopped_unsubmitted(db, &d.id, &d.target_session_id)
}

// Only a newer native turn may supersede the launch model. A preference
// edit must never relabel an existing terminal.
fn observe_terminal(db: &Db, registry: &TerminalRegistry, id: &str, terminal: &str) -> Result<()> {
    let key = match registry
        .list()
        .into_iter()
        .find(|t| t.terminal_id == terminal && t.live)
    {
        Some(t) => dispatch::automatic::models::live_key(db, registry, &t)?,
        None => registry.launch_runtime(terminal),
    }
    .unwrap_or_default();
    db.write().execute(
        "UPDATE dispatches SET terminal_id=?2,model=?3 WHERE id=?1 AND active=1",
        rusqlite::params![id, terminal, key],
    )?;
    Ok(())
}

fn deliver(
    app: &AppHandle,
    db: &Db,
    d: &Delivery,
    claim: impl Fn(bool) -> Result<()>,
) -> Result<Option<WorkReceipt>> {
    let session = &d.target_session_id;
    let registry = app.state::<TerminalRegistry>();
    if let Some(terminal) = registry.for_session(session) {
        if d.automatic
            && !(d.resumed && d.resume_without_prompt())
            && !registry.automatic_idle(session)
        {
            return Ok(None);
        }
        observe_terminal(db, &registry, &d.id, &terminal.terminal_id)?;
        return registry.submit_work(db, &terminal, d, || claim(false));
    }
    if d.resumed {
        return Err(other("未确认原终端就绪，请人工检查，不重复启动"));
    }
    let home = noending_home(app).ok_or_else(|| other("工作区尚未初始化"))?;
    if let Some(sent) = registry.external_delivery(db, &home, session, |writer| {
        if d.automatic {
            return Ok(false);
        }
        writer.notify_when_idle(
            db,
            session,
            || true,
            || {
                claim(false)?;
                dispatch::verify_submission(db, d)
            },
        )
    })? {
        return Ok(sent.then_some(WorkReceipt::Queued("已进入原生队列，等待查收原信")));
    }
    if !matches!(
        d.tool.as_str(),
        "codex" | "claude_code" | "pi" | "antigravity"
    ) || uuid::Uuid::parse_str(&d.native_id).is_err()
    {
        return Err(other("unsupported_target: 原生会话 ID 无法核验"));
    }
    // An explicitly addressed session may not switch targets. Also
    // recheck here if a live candidate closed after it was selected.
    if d.tool == "codex" {
        let row = db
            .get_session(session)?
            .ok_or_else(|| other("会话已移除"))?;
        if !crate::terminal::codex_work_source(std::path::Path::new(&row.source_path), &d.native_id)
        {
            return Err(other("未找到可核验的 Codex 会话记录，请刷新会话后再试"));
        }
    }
    require_terminal(db, session)?;
    let terminal = resume_work(app, d, &|| {
        if d.resume_without_prompt() {
            dispatch::reserve_native_resume(db, d)
        } else {
            claim(true)
        }
    })?;
    observe_terminal(db, &registry, &d.id, &terminal)?;
    if d.resume_without_prompt() {
        // The next scheduler pass will see the bound terminal. The normal
        // readiness timeout still applies if no event channel appears.
        return Ok(None);
    }
    Ok(Some(WorkReceipt::Queued(
        "已携工作指令续接，等待原会话接单",
    )))
}
