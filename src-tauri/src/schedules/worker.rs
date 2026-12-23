use super::{active_session, require_terminal, PromptDefinition};
use crate::{
    commands::{noending_home, resume_in_background, AppState},
    error::{other, Result},
    storage::{
        mailbox::{active_recipient, insert_notice},
        Db,
    },
    terminal::TerminalRegistry,
};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};

pub(crate) struct Scheduler {
    gate: Arc<Mutex<()>>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    orders: Mutex<Option<JoinHandle<()>>>,
}

impl Scheduler {
    pub(crate) fn start(app: AppHandle) -> Self {
        let gate = Arc::new(Mutex::new(()));
        let stop = Arc::new(AtomicBool::new(false));
        let (worker_gate, worker_stop) = (gate.clone(), stop.clone());
        let order_app = app.clone();
        let order_stop = stop.clone();
        let orders = thread::spawn(move || super::work_orders::run(order_app, &order_stop));
        let worker = thread::spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                if let Err(e) = tick(&app, &worker_gate, &worker_stop) {
                    eprintln!("[session schedules] {e}");
                }
                thread::park_timeout(Duration::from_secs(15));
            }
        });
        Self {
            gate,
            stop,
            worker: Mutex::new(Some(worker)),
            orders: Mutex::new(Some(orders)),
        }
    }
    pub(super) fn lock(&self) -> Result<MutexGuard<'_, ()>> {
        self.gate.lock().map_err(|_| other("指令暂不可用"))
    }
    pub(crate) fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        for worker in [&self.worker, &self.orders]
            .into_iter()
            .filter_map(|w| w.lock().unwrap().take())
        {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

// Manual triggers are explicit user input, including on paused or finished schedules.
fn send_manual(app: &AppHandle, db: &Db, session: &str, prompt: &str) -> Result<()> {
    let registry = app.state::<TerminalRegistry>();
    if !active_session(&db.read(), session)? {
        return Err(other("会话或所属智能体已失效，无法触发指令"));
    }
    if let Some(terminal) = registry.for_session(session) {
        return registry
            .send_terminal_message(
                db,
                &terminal.terminal_id,
                terminal.identity_revision,
                prompt,
                crate::terminal::messaging::MessageDelivery::Queue,
            )
            .map(|_| ());
    }
    let home = noending_home(app).ok_or_else(|| other("NoEnding Home 尚未初始化"))?;
    match registry.external_delivery(db, &home, session, |writer| {
        writer.schedule_when_idle(db, session, prompt, || Ok(()))
    })? {
        Some(true) => Ok(()),
        Some(false) => Err(other("外部会话暂时无法接收指令，请稍后重试")),
        None => {
            require_terminal(db, session)?;
            resume_in_background(app, session, Some(prompt)).map(|_| ())
        }
    }
}

fn reserve_manual(db: &Db, session: &str, id: &str, now: i64) -> Result<PromptDefinition> {
    db.tx(|tx| {
        if !active_session(tx,session)? {
            return Err(other("会话或所属智能体已失效，无法触发指令"));
        }
        let raw: String = tx.query_row(
            "SELECT definition FROM session_schedules WHERE id=? AND session_id=?",
            params![id, session], |row| row.get(0),
        ).optional()?.ok_or_else(|| other("会话指令不存在"))?;
        let definition = serde_json::from_str(&raw)?;
        tx.execute(
            "UPDATE session_schedules SET last_at=?,last_result='已开始投递，结果待确认' WHERE id=?",
            params![now,id],
        )?;
        Ok(definition)
    })
}

fn save_result(db: &Db, id: &str, now: i64, result: &str) -> Result<()> {
    db.write().execute(
        "UPDATE session_schedules SET last_result=? WHERE id=? AND last_at=?
           AND last_result='已开始投递，结果待确认'",
        params![result, id, now],
    )?;
    Ok(())
}

pub(super) fn trigger_prompt(app: &AppHandle, session: &str, id: &str) -> Result<String> {
    let state = app.state::<AppState>();
    let db = &state.db;
    let now = Utc::now().timestamp();
    let _permit = crate::background::begin_terminal(Some(app))?;
    let definition = reserve_manual(db, session, id, now)?;
    let result = match send_manual(app, db, session, &definition.description) {
        Ok(()) => "已投递".into(),
        Err(error) => format!("投递失败：{error}"),
    };
    save_result(db, id, now, &result)?;
    let _ = app.emit("session-schedules-changed", session);
    Ok(result)
}

/// The timer and mailbox_receive share this transaction boundary. Re-read
/// deadlines after acquiring the writer, so edits, pauses and a competing
/// receiver cannot send a stale occurrence. A missed series produces one
/// letter and advances from the current time, never from the old deadline.
pub(crate) fn deliver_due(c: &Connection, session: &str, now: i64) -> Result<usize> {
    if c.is_autocommit() {
        return Err(other("定时投信需要数据库事务"));
    }
    let mut stmt = c.prepare(
        "SELECT id, definition, next_at FROM session_schedules
         WHERE session_id=? AND next_at<=? ORDER BY next_at,id",
    )?;
    let due = stmt
        .query_map(params![session, now], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if due.is_empty() || !active_recipient(c, session)? {
        return Ok(0);
    }
    if !crate::workspace::task_space::session_enabled(c, session)? {
        c.execute(
            "UPDATE session_schedules SET last_at=?1,last_result=?2
             WHERE session_id=?3 AND next_at<=?1 AND last_result IS NOT ?2",
            params![now, "等待投递：该工具的 NoEnding 官方插件已停用", session],
        )?;
        return Ok(0);
    }

    let mut count = 0;
    for (id, raw, due_at) in due {
        let parsed = serde_json::from_str::<PromptDefinition>(&raw)
            .ok()
            .filter(|d| d.frequency.is_some())
            .and_then(|d| d.validate(now).ok().map(|next| (d, next)));
        let Some((definition, next)) = parsed else {
            // An invalid stored rule must not block other letters in the inbox.
            c.execute(
                "UPDATE session_schedules SET next_at=NULL,finished=1,last_at=?,last_result='投递失败：定时指令设置无效'
                 WHERE id=? AND session_id=?",
                params![now, id, session],
            )?;
            continue;
        };
        let (_, fresh) = insert_notice(
            c,
            session,
            &format!("schedule:{id}:{due_at}"),
            "noending:schedule",
            &definition.description,
        )?;
        super::require_row(c.execute(
            "UPDATE session_schedules SET next_at=?1,finished=?1 IS NULL,last_at=?2,last_result='已投递到信箱'
             WHERE id=?3 AND session_id=?4 AND next_at=?5",
            params![next, now, id, session, due_at],
        )?)?;
        count += usize::from(fresh);
    }
    Ok(count)
}

fn deliver_session(db: &Db, session: &str, now: i64) -> Result<(usize, bool)> {
    let mut conn = db.write();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let before = tx.total_changes();
    let count = deliver_due(&tx, session, now)?;
    let changed = tx.total_changes() != before;
    tx.commit()?;
    Ok((count, changed))
}

fn tick(app: &AppHandle, gate: &Mutex<()>, stop: &AtomicBool) -> Result<()> {
    let state = app.state::<AppState>();
    let db = &state.db;
    let sessions = {
        let conn = db.read();
        let mut st = conn.prepare(
            "SELECT session_id FROM session_schedules WHERE next_at<=?
             GROUP BY session_id ORDER BY min(next_at),session_id",
        )?;
        let rows = st.query_map([Utc::now().timestamp()], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut notify = false;
    for session in sessions {
        if stop.load(Ordering::Acquire) || crate::background::stopping(app) {
            break;
        }
        let result = {
            let _guard = gate.lock().map_err(|_| other("指令暂不可用"))?;
            deliver_session(db, &session, Utc::now().timestamp())
        };
        match result {
            Ok((count, changed)) => {
                notify |= count > 0;
                if changed {
                    let _ = app.emit("session-schedules-changed", &session);
                }
            }
            Err(error) => eprintln!("[session schedules] could not deliver to {session}: {error}"),
        }
    }
    if notify {
        crate::commands::notify_mailbox_changed(app);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedules::{
        apply_template, delete_prompt_schedule, session_schedules, set_schedule_enabled,
        write_schedule, Frequency, PromptDefinition,
    };
    use chrono::{Local, TimeZone};

    fn deliver(db: &Db, now: i64) -> usize {
        deliver_session(db, "s", now).unwrap().0
    }

    fn letters(db: &Db) -> Vec<String> {
        db.read()
            .prepare(
                "SELECT body FROM mailbox_messages WHERE recipient_session_id='s'
            AND sender_session_id='noending:schedule' AND kind='schedule' ORDER BY seq",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<String>>>()
            .unwrap()
    }

    fn pending(db: &Db, frequency: Frequency) -> String {
        db.write().execute("INSERT OR IGNORE INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES ('s','codex','root','test','source')", []).unwrap();
        write_schedule(
            &db.write(),
            "s",
            None,
            None,
            &PromptDefinition {
                name: "检查".into(),
                description: "正文".into(),
                frequency: Some(frequency),
            },
            true,
            100,
        )
        .unwrap()
    }

    #[test]
    fn letter_and_deadline_commit_together_even_after_failure_and_restart() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("db.sqlite");
        let db = Db::open(&path).unwrap();
        let id = pending(&db, Frequency::Once { at: 120 });
        assert_eq!(deliver(&db, 119), 0);
        db.write()
            .execute_batch(
                "CREATE TEMP TRIGGER stop_advance BEFORE UPDATE OF next_at ON session_schedules
             BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
            )
            .unwrap();
        assert!(deliver_session(&db, "s", 120).is_err());
        assert!(letters(&db).is_empty());
        assert_eq!(session_schedules(&db, "s").unwrap()[0].next_at, Some(120));
        drop(db);
        let db = Db::open(&path).unwrap();
        assert_eq!(deliver(&db, 150), 1);
        assert_eq!(letters(&db), ["正文"]);
        let key: String = db
            .read()
            .query_row("SELECT event_key FROM mailbox_messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(key, format!("schedule:{id}:120"));
        let arrived = db.mailbox_arrivals(0).unwrap();
        assert_eq!(arrived.len(), 1);
        let (cursor, to, letter) = arrived.into_iter().next().unwrap();
        assert_eq!(to, "s");
        assert!(db.mailbox_edit("s", &letter, 1, "changed").is_err());
        assert!(db.mailbox_delete("s", &letter, 1).is_err());
        drop(db);
        let db = Db::open(&path).unwrap();
        assert_eq!(deliver(&db, 500), 0);
        assert!(db.mailbox_arrivals(cursor).unwrap().is_empty());
        assert_eq!(db.mailbox_unread_ids("s").unwrap(), [letter.clone()]);
        db.mailbox_mark("s", &letter, 1, true).unwrap();
        assert!(db.mailbox_unread_ids("s").unwrap().is_empty());
        assert_eq!(letters(&db), ["正文"]);
        let rows = session_schedules(&db, "s").unwrap();
        assert!(rows[0].finished);
        assert_eq!(rows[0].last_at, Some(150));
        assert_eq!(rows[0].last_result.as_deref(), Some("已投递到信箱"));
    }

    #[test]
    fn edited_due_prompt_is_snapshotted_and_occurrence_key_prevents_replay() {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("db.sqlite")).unwrap();
        let id = pending(&db, Frequency::Interval { minutes: 1 });
        let mut draft = session_schedules(&db, "s")
            .unwrap()
            .pop()
            .unwrap()
            .definition;
        draft.description = "投信前更新".into();
        write_schedule(&db.write(), "s", Some(&id), None, &draft, true, 160).unwrap();
        assert_eq!(deliver(&db, 160), 1);
        // A repeated attempt with the same deadline must not publish a second letter.
        db.write()
            .execute("UPDATE session_schedules SET next_at=160 WHERE id=?", [&id])
            .unwrap();
        assert_eq!(deliver(&db, 160), 0);
        assert_eq!(session_schedules(&db, "s").unwrap()[0].next_at, Some(220));
        draft.description = "第二次投信".into();
        write_schedule(&db.write(), "s", Some(&id), None, &draft, true, 170).unwrap();
        assert_eq!(deliver(&db, 220), 1);
        delete_prompt_schedule(&db.write(), "s", &id).unwrap();
        assert_eq!(deliver(&db, 280), 0);
        assert_eq!(letters(&db), ["投信前更新", "第二次投信"]);
    }

    #[test]
    fn concurrent_timer_and_receive_claim_each_due_occurrence_once() {
        use crate::mailbox::receive::batch;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("db.sqlite");
        let db = Db::open(&path).unwrap();
        let other = Db::open(&path).unwrap();
        let mut due = [
            pending(&db, Frequency::Once { at: 160 }),
            pending(&db, Frequency::Once { at: 160 }),
        ];
        due.sort();
        pending(
            &db,
            Frequency::Once {
                at: Utc::now().timestamp() + 86400,
            },
        );
        let gate = std::sync::Barrier::new(2);
        let result = thread::scope(|scope| {
            let timer = scope.spawn(|| {
                gate.wait();
                deliver(&db, Utc::now().timestamp())
            });
            gate.wait();
            let result = batch(&other, "s", "first").unwrap();
            assert!(matches!(timer.join().unwrap(), 0 | 2));
            result
        });
        let items = result["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        for (letter, id) in items.iter().zip(due) {
            let key: String = db
                .read()
                .query_row(
                    "SELECT event_key FROM mailbox_messages WHERE id=?",
                    [letter["id"].as_str().unwrap()],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(key, format!("schedule:{id}:160"));
        }
        assert_eq!(letters(&db), ["正文", "正文"]);
        assert_eq!(batch(&db, "s", "first").unwrap(), result);
        assert_eq!(
            batch(&db, "s", "second").unwrap()["items"],
            serde_json::json!([])
        );
        assert_eq!(db.mailbox_unread("s").unwrap(), 0);
        assert!(db.mailbox_unread_ids("s").unwrap().is_empty());
    }

    #[test]
    fn missed_occurrences_coalesce_but_later_occurrences_do_not_replace_unread_mail() {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("db.sqlite")).unwrap();
        pending(&db, Frequency::Interval { minutes: 1 });
        assert_eq!(deliver(&db, 600), 1);
        assert_eq!(deliver(&db, 659), 0);
        assert_eq!(deliver(&db, 660), 1);
        assert_eq!(letters(&db), ["正文", "正文"]);
        assert_eq!(db.mailbox_unread("s").unwrap(), 2);
    }

    #[test]
    fn paused_archived_and_disabled_targets_do_not_emit_and_invalid_rules_do_not_block_mail() {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("db.sqlite")).unwrap();
        let id = pending(&db, Frequency::Once { at: 120 });
        set_schedule_enabled(&db.write(), "s", &id, false, 110).unwrap();
        pending(&db, Frequency::Once { at: 120 });
        db.write()
            .execute("UPDATE sessions SET archived_at='now' WHERE id='s'", [])
            .unwrap();
        assert_eq!(deliver(&db, 120), 0);
        db.write()
            .execute_batch(
                "INSERT INTO projects(id,name,visibility,created_at,updated_at)
             VALUES ('p','Archived','archived','now','now');
             INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES ('w','/example','p');
             UPDATE sessions SET archived_at=NULL, workspace_path_id='w' WHERE id='s';",
            )
            .unwrap();
        assert_eq!(deliver(&db, 120), 0);
        db.write()
            .execute("UPDATE projects SET visibility='normal' WHERE id='p'", [])
            .unwrap();
        db.set_setting("plugins.noending.codex", "disabled")
            .unwrap();
        assert_eq!(deliver_session(&db, "s", 120).unwrap(), (0, true));
        assert_eq!(deliver_session(&db, "s", 135).unwrap(), (0, false));
        assert!(letters(&db).is_empty());
        db.set_setting("plugins.noending.codex", "enabled").unwrap();
        db.write()
            .execute(
                "INSERT INTO session_schedules(id,session_id,definition,next_at)
                VALUES ('invalid','s','{}',115)",
                [],
            )
            .unwrap();
        assert_eq!(deliver(&db, 150), 1);
        assert_eq!(letters(&db), ["正文"]);
        let invalid: bool = db
            .read()
            .query_row(
                "SELECT finished AND next_at IS NULL AND last_result LIKE '投递失败%'
             FROM session_schedules WHERE id='invalid'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(invalid);
    }

    #[test]
    fn calendar_rules_use_local_time_and_stop_after_the_final_occurrence() {
        let local = |m, d, h| {
            Local
                .with_ymd_and_hms(2026, m, d, h, 0, 0)
                .earliest()
                .unwrap()
                .timestamp()
        };
        let start = local(1, 1, 9);
        let rule = Frequency::Custom {
            start,
            rule: "RRULE:FREQ=MONTHLY;BYMONTHDAY=1;BYHOUR=9;BYMINUTE=0;COUNT=2".into(),
        };
        assert_eq!(rule.next(start - 1).unwrap(), Some(start));
        assert_eq!(rule.next(start).unwrap(), Some(local(2, 1, 9)));
        assert_eq!(rule.next(local(2, 1, 9)).unwrap(), None);
        let until = chrono::Utc
            .timestamp_opt(local(1, 19, 23) + 3599, 0)
            .single()
            .unwrap()
            .format("%Y%m%dT%H%M%SZ");
        let custom_weekly = Frequency::Custom {
            start,
            rule: format!("FREQ=WEEKLY;INTERVAL=2;BYDAY=MO;BYHOUR=9;BYMINUTE=0;UNTIL={until}"),
        };
        assert_eq!(custom_weekly.next(start).unwrap(), Some(local(1, 12, 9)));
        assert_eq!(custom_weekly.next(local(1, 12, 9)).unwrap(), None);
        let weekly = Frequency::Weekly {
            time: "09:00".into(),
            weekdays: vec![1, 5],
        };
        assert_eq!(weekly.next(local(1, 2, 9)).unwrap(), Some(local(1, 5, 9)));
        assert_eq!(
            Frequency::Daily {
                time: "09:00".into()
            }
            .next(start)
            .unwrap(),
            Some(local(1, 2, 9))
        );
        assert!(Frequency::Custom {
            start,
            rule: "FREQ=NEVER".into()
        }
        .next(start)
        .is_err());
    }

    #[test]
    fn template_snapshots_and_due_claims_survive_restart_without_replaying_once() {
        let root = std::env::temp_dir().join(format!("noending-schedule-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("db.sqlite");
        let db = Db::open(&path).unwrap();
        db.write().execute("INSERT INTO sessions (id,agent_tool,root_native_session_id,source_kind,source_path) VALUES ('s','codex','root','test','source')",[]).unwrap();
        assert!(crate::schedules::templates(&db).unwrap().is_empty());
        let template = "scheduled-check";
        let mut draft = PromptDefinition {
            name: "检查来信".into(),
            description: "自定义正文".into(),
            frequency: Some(Frequency::Interval { minutes: 30 }),
        };
        let raw = serde_json::to_string(&draft).unwrap();
        db.write()
            .execute(
                "INSERT INTO schedule_templates(id,definition) VALUES (?1,?2)",
                params![template, raw],
            )
            .unwrap();
        draft.frequency = Some(Frequency::Once { at: 180 });
        write_schedule(&db.write(), "s", None, Some(template), &draft, true, 120).unwrap();
        let id: String = db
            .read()
            .query_row("SELECT id FROM session_schedules", [], |r| r.get(0))
            .unwrap();
        assert_eq!(deliver(&db, 179), 0);
        assert_eq!(deliver(&db, 600), 1);
        assert_eq!(letters(&db), ["自定义正文"]);
        drop(db);
        let db = Db::open(&path).unwrap();
        assert_eq!(deliver(&db, 720), 0);
        let finished: bool = db
            .read()
            .query_row(
                "SELECT finished FROM session_schedules WHERE id=?",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(finished);
        assert!(set_schedule_enabled(&db.write(), "s", &id, true, 720).is_err());
        assert!(write_schedule(
            &db.write(),
            "s",
            Some(&id),
            Some(template),
            &draft,
            true,
            720
        )
        .is_err());
        draft.frequency = Some(Frequency::Interval { minutes: 2 });
        draft.description = "核对昨日结果".into();
        write_schedule(
            &db.write(),
            "s",
            Some(&id),
            Some(template),
            &draft,
            true,
            720,
        )
        .unwrap();
        let saved: String = db
            .read()
            .query_row(
                "SELECT definition FROM session_schedules WHERE id=?",
                [&id],
                |row| row.get(0),
            )
            .unwrap();
        set_schedule_enabled(&db.write(), "s", &id, false, 720).unwrap();
        assert_eq!(deliver(&db, 900), 0);
        set_schedule_enabled(&db.write(), "s", &id, true, 720).unwrap();
        set_schedule_enabled(&db.write(), "s", &id, true, 750).unwrap();
        let (next, definition_after_toggle, source): (i64, String, String) = db
            .read()
            .query_row(
                "SELECT next_at,definition,template_id FROM session_schedules WHERE id=?",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(next, 840);
        assert_eq!(definition_after_toggle, saved);
        assert_eq!(source, template);
        assert_eq!(deliver(&db, 839), 0);
        assert_eq!(deliver(&db, 1200), 1);
        assert_eq!(deliver(&db, 1201), 0);
        db.tx(|tx| apply_template(tx, &template, 1202)).unwrap();
        let (definition, next): (String, i64) = db
            .read()
            .query_row(
                "SELECT definition,next_at FROM session_schedules WHERE id=?",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(definition, raw);
        assert_eq!(letters(&db), ["自定义正文", "核对昨日结果"]);
        assert_eq!(next, 3002);
        db.write()
            .execute("DELETE FROM schedule_templates WHERE id=?", [&template])
            .unwrap();
        let (source, applied, applied_next): (Option<String>, String, i64) = db
            .read()
            .query_row(
                "SELECT template_id,definition,next_at FROM session_schedules WHERE id=?",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert!(source.is_none());
        assert_eq!(applied, raw);
        assert_eq!(applied_next, next);
        db.write()
            .execute("DELETE FROM sessions WHERE id='s'", [])
            .unwrap();
        assert_eq!(deliver(&db, 5000), 0);
        drop(db);
        let reopened = Db::open(&path).unwrap();
        let count: i64 = reopened
            .read()
            .query_row("SELECT COUNT(*) FROM schedule_templates", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn manual_triggers_preserve_timed_paused_and_finished_schedules() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("db.sqlite")).unwrap();
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES ('s','codex','root','test','source')", []).unwrap();
        let mut draft = PromptDefinition {
            name: "核对".into(),
            description: "核对进度".into(),
            frequency: None,
        };
        let template = "audit";
        db.write()
            .execute(
                "INSERT INTO schedule_templates(id,definition) VALUES (?,?)",
                params![template, serde_json::to_string(&draft).unwrap()],
            )
            .unwrap();
        write_schedule(&db.write(), "s", None, Some(template), &draft, true, 100).unwrap();
        let id = session_schedules(&db, "s").unwrap()[0].id.clone();
        let state = || {
            let row = session_schedules(&db, "s").unwrap().pop().unwrap();
            (row.next_at, row.finished, row.last_at)
        };
        assert_eq!(deliver(&db, 150), 0);
        assert!(reserve_manual(&db, "wrong", &id, 150).is_err());
        assert_eq!(state(), (None, false, None));
        assert_eq!(
            reserve_manual(&db, "s", &id, 151).unwrap().description,
            "核对进度"
        );
        assert_eq!(state(), (None, false, Some(151)));
        draft.frequency = Some(Frequency::Once { at: 300 });
        db.write()
            .execute(
                "UPDATE schedule_templates SET definition=? WHERE id=?",
                params![serde_json::to_string(&draft).unwrap(), template],
            )
            .unwrap();
        db.tx(|tx| apply_template(tx, template, 155)).unwrap();
        assert_eq!(
            reserve_manual(&db, "s", &id, 160).unwrap().description,
            "核对进度"
        );
        assert_eq!(state(), (Some(300), false, Some(160)));
        set_schedule_enabled(&db.write(), "s", &id, false, 161).unwrap();
        reserve_manual(&db, "s", &id, 162).unwrap();
        assert_eq!(state(), (None, false, Some(162)));
        set_schedule_enabled(&db.write(), "s", &id, true, 163).unwrap();
        assert_eq!(deliver(&db, 300), 1);
        reserve_manual(&db, "s", &id, 310).unwrap();
        assert_eq!(state(), (None, true, Some(310)));
        assert_eq!(letters(&db), ["核对进度"]);
        draft.frequency = None;
        db.write()
            .execute(
                "UPDATE schedule_templates SET definition=? WHERE id=?",
                params![serde_json::to_string(&draft).unwrap(), template],
            )
            .unwrap();
        db.tx(|tx| apply_template(tx, template, 320)).unwrap();
        assert_eq!(state(), (None, false, Some(310)));
        db.write()
            .execute(
                "UPDATE sessions SET archived_at=? WHERE id='s'",
                [crate::storage::now()],
            )
            .unwrap();
        assert!(reserve_manual(&db, "s", &id, 321).is_err());
        assert_eq!(state(), (None, false, Some(310)));
    }
}
