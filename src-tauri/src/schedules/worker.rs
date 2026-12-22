use super::{require_heartbeat_session, require_terminal, Definition, Trigger};
use crate::{
    commands::{noending_home, resume_in_background, AppState},
    error::{other, AppError, Result},
    storage::Db,
    terminal::TerminalRegistry,
};
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use std::{
    collections::HashSet,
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

enum Delivery {
    Submitted,
    Waiting(&'static str),
}

fn dispatch(
    app: &AppHandle,
    db: &Db,
    session: &str,
    definition: &Definition,
    trigger: Trigger,
    claim: &mut dyn FnMut() -> Result<()>,
) -> Result<Delivery> {
    let registry = app.state::<TerminalRegistry>();
    if !super::active_session(&db.read(), session)? {
        return Err(other("会话或所属智能体已失效，无法触发指令"));
    }
    if matches!(definition, Definition::Heartbeat(_)) {
        require_heartbeat_session(&db.read(), session)?;
    }
    if trigger == Trigger::Scheduled && !crate::packages::official::session_enabled(db, session)? {
        return Ok(Delivery::Waiting(
            "等待投递：该工具的 NoEnding 官方插件已停用",
        ));
    }
    if trigger == Trigger::Scheduled
        && (crate::wake::pending(db, session)? || crate::wake::fresh_mail(db, session)?)
    {
        return Ok(Delivery::Waiting("等待投递：本会话有待查收的唤醒"));
    }
    let prompt = definition.delivery_text(trigger);
    if let Some(terminal) = registry.for_session(session) {
        if trigger == Trigger::Manual {
            registry.send_terminal_message(
                db,
                &terminal.terminal_id,
                terminal.identity_revision,
                &prompt,
                crate::terminal::messaging::MessageDelivery::Queue,
            )?;
        } else if !registry.submit_scheduled_prompt(db, &terminal, &prompt, claim)? {
            return Ok(Delivery::Waiting("等待投递：内嵌终端尚未空闲或未托管"));
        }
    } else {
        let home = noending_home(app).ok_or_else(|| other("NoEnding Home 尚未初始化"))?;
        match registry.external_delivery(db, &home, session, |writer| {
            if trigger == Trigger::Manual {
                writer.schedule_when_idle(db, session, &prompt, &mut *claim)
            } else {
                writer.automatic_when_idle(db, session, Some(&prompt), || true, &mut *claim)
            }
        })? {
            Some(true) => (),
            Some(false) => return Ok(Delivery::Waiting("等待投递：外部会话暂时无法接收指令")),
            None => {
                require_terminal(db, session)?;
                #[cfg(any(target_os = "macos", windows))]
                if trigger == Trigger::Scheduled
                    && db.get_session(session)?.is_some_and(|s| {
                        matches!(
                            s.agent,
                            crate::domain::AgentTool::Codex | crate::domain::AgentTool::Pi
                        )
                    })
                {
                    // Leave this occurrence unclaimed through startup. The next
                    // tick revalidates the definition, user takeover and owner.
                    resume_in_background(app, session, None)?;
                    return Ok(Delivery::Waiting("等待投递：正在恢复原会话"));
                }
                claim()?;
                resume_in_background(app, session, Some(&prompt))?;
            }
        }
    }
    Ok(Delivery::Submitted)
}

// Keep the original deadline durable while waiting. Claim only at the input
// boundary, before an external queue, PTY write or cold launch can consume it.
struct Due {
    session: String,
    raw: String,
    at: i64,
}

impl Due {
    fn load(db: &Db, id: &str, now: i64) -> Result<Option<Self>> {
        Ok(db.read().query_row(
            "SELECT session_id,definition,next_at FROM session_schedules WHERE id=? AND next_at<=?",
            params![id,now],
            |row| Ok(Self {session: row.get(0)?, raw: row.get(1)?, at: row.get(2)?}),
        ).optional()?)
    }

    fn claim(&self, db: &Db, id: &str, now: i64, definition: &Definition) -> Result<()> {
        self.advance(db, id, now, definition, true)
    }

    fn advance(
        &self,
        db: &Db,
        id: &str,
        now: i64,
        definition: &Definition,
        notify: bool,
    ) -> Result<()> {
        let next = definition
            .frequency()
            .ok_or_else(|| other("该指令未设置定时触发"))?
            .next(now)?;
        let changed = db.write().execute(
            "UPDATE session_schedules SET wake_at=CASE WHEN ? THEN next_at END,next_at=?,finished=?,last_at=?,last_result='已开始投递，结果待确认'
             WHERE id=? AND session_id=? AND definition=? AND next_at=?",
            params![notify,next,next.is_none(),now,id,self.session,self.raw,self.at],
        )?;
        super::require_row(changed)
    }

    // Scheduler gate excludes concurrent edits. Only a definite pre-send
    // refusal can restore a claim. A timeout or partial write stays consumed.
    fn attempt(
        &self,
        db: &Db,
        id: &str,
        now: i64,
        deliver: impl FnOnce(&Definition, &mut dyn FnMut() -> Result<()>) -> Result<Delivery>,
    ) -> Result<bool> {
        let definition = serde_json::from_str(&self.raw)?;
        let mut claimed = false;
        let result = deliver(&definition, &mut || {
            self.claim(db, id, now, &definition)?;
            claimed = true;
            Ok(())
        });
        let result = match result {
            Err(AppError::SessionOccupied(_)) => {
                Ok(Delivery::Waiting("等待投递：会话正在启动或已被占用"))
            }
            Err(AppError::TerminalAwaitingIdentity) => {
                Ok(Delivery::Waiting("等待投递：终端尚未完成会话核验"))
            }
            other => other,
        };
        let status = match result {
            Ok(Delivery::Submitted) => "已投递".to_owned(),
            Err(error) => format!("投递失败：{error}"),
            Ok(Delivery::Waiting(reason)) => {
                // Avoid rotating the CLI/MCP revision every poll. A claim may
                // need undoing if ownership changed at the final write check.
                let changed = db.write().execute(
                    "UPDATE session_schedules SET wake_at=CASE WHEN ?7 THEN NULL ELSE wake_at END,next_at=?1,finished=0,last_at=?2,last_result=?3
                 WHERE id=?4 AND session_id=?5 AND definition=?6 AND last_result IS NOT ?3
                   AND ((?7 AND wake_at=?1 AND last_at=?2 AND last_result='已开始投递，结果待确认')
                        OR (NOT ?7 AND next_at=?1))",
                    params![self.at, now, reason, id, self.session, self.raw, claimed],
                )?;
                return Ok(changed > 0);
            }
        };
        if !claimed {
            // Invalid source, archived target or other permanent rejection.
            self.advance(db, id, now, &definition, false)?;
        }
        save_result(db, id, now, &status)?;
        Ok(true)
    }
}

fn reserve_manual(db: &Db, session: &str, id: &str, now: i64) -> Result<Definition> {
    db.tx(|tx| {
        if !super::active_session(tx,session)? {
            return Err(other("会话或所属智能体已失效，无法触发指令"));
        }
        let raw: String = tx.query_row(
            "SELECT definition FROM session_schedules WHERE id=? AND session_id=? AND json_extract(definition,'$.kind') IS NULL",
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
        "UPDATE session_schedules SET last_result=? WHERE id=? AND last_at=?",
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
    let result = match dispatch(app, db, session, &definition, Trigger::Manual, &mut || {
        Ok(())
    }) {
        Ok(Delivery::Submitted) => "已投递".into(),
        Ok(Delivery::Waiting(_)) => "投递失败：外部会话暂时无法接收指令，请稍后重试".into(),
        Err(error) => format!("投递失败：{error}"),
    };
    save_result(db, id, now, &result)?;
    let _ = app.emit("session-schedules-changed", session);
    Ok(result)
}

fn tick(app: &AppHandle, gate: &Mutex<()>, stop: &AtomicBool) -> Result<()> {
    let state = app.state::<AppState>();
    let db = &state.db;
    let rows = {
        let conn = db.read();
        let mut st = conn.prepare(
            "SELECT id,session_id FROM session_schedules s WHERE next_at<=?1
             AND NOT EXISTS(SELECT 1 FROM session_schedules p WHERE p.session_id=s.session_id AND p.wake_at IS NOT NULL AND p.last_at>?1-60)
             ORDER BY next_at,id",
        )?;
        let rows = st.query_map([Utc::now().timestamp()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut attempted = HashSet::new();
    for (id, session) in rows {
        let _guard = gate.lock().map_err(|_| other("指令暂不可用"))?;
        if stop.load(Ordering::Acquire) {
            break;
        }
        if attempted.contains(&session) {
            continue;
        }
        let now = Utc::now().timestamp();
        let _permit = crate::background::begin_terminal(Some(app))?;
        let Some(due) = Due::load(db, &id, now)? else {
            continue;
        };
        if due.session != session {
            continue;
        }
        attempted.insert(session.clone());
        match due.attempt(db, &id, now, |definition, claim| {
            dispatch(app, db, &session, definition, Trigger::Scheduled, claim)
        }) {
            Ok(true) => {
                let _ = app.emit("session-schedules-changed", &session);
            }
            Ok(false) => (),
            Err(error) => eprintln!("[session schedules] could not deliver {id}: {error}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedules::{
        agent_heartbeats, apply_template, delete_prompt_schedule, session_schedules,
        set_schedule_enabled, write_schedule, Definition, Frequency, PromptDefinition,
    };
    use chrono::{Local, TimeZone};

    fn reserve(db: &Db, id: &str, now: i64) -> Result<Option<(String, Definition)>> {
        let Some(due) = Due::load(db, id, now)? else {
            return Ok(None);
        };
        let definition = serde_json::from_str(&due.raw)?;
        due.claim(db, id, now, &definition)?;
        Ok(Some((due.session, definition)))
    }

    fn pending(db: &Db, frequency: Frequency) -> String {
        db.write().execute("INSERT OR IGNORE INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES ('s','codex','root','test','source')", []).unwrap();
        write_schedule(
            &db.write(),
            "s",
            None,
            None,
            &Definition::Prompt(PromptDefinition {
                name: "检查".into(),
                description: "正文".into(),
                frequency: Some(frequency),
            }),
            true,
            100,
        )
        .unwrap()
    }

    #[test]
    fn waiting_once_survives_restart_and_launch_race_but_never_replays_after_submission() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("db.sqlite");
        let db = Db::open(&path).unwrap();
        let id = pending(&db, Frequency::Once { at: 120 });
        let due = Due::load(&db, &id, 120).unwrap().unwrap();
        let wait = || Ok(Delivery::Waiting("等待投递：外部会话忙碌"));
        assert!(due.attempt(&db, &id, 120, |_, _| wait()).unwrap());
        assert!(!due.attempt(&db, &id, 135, |_, _| wait()).unwrap());
        drop(db);
        let db = Db::open(&path).unwrap();
        let rows = session_schedules(&db, "s").unwrap();
        assert!(!rows[0].finished);
        assert_eq!(rows[0].next_at, Some(120));
        assert_eq!(rows[0].last_at, Some(120));
        let due = Due::load(&db, &id, 150).unwrap().unwrap();
        due.attempt(&db, &id, 150, |_, claim| {
            claim()?;
            assert!(Due::load(&db, &id, 150)?.is_none());
            Err(AppError::SessionOccupied("external"))
        })
        .unwrap();
        let due = Due::load(&db, &id, 165).unwrap().unwrap();
        assert_eq!(due.at, 120);
        due.attempt(&db, &id, 165, |definition, claim| {
            assert_eq!(definition.delivery_text(Trigger::Scheduled), "【唤醒】");
            claim()?;
            Ok(Delivery::Submitted)
        })
        .unwrap();
        drop(db);
        let db = Db::open(&path).unwrap();
        assert!(Due::load(&db, &id, 500).unwrap().is_none());
        let rows = session_schedules(&db, "s").unwrap();
        assert!(rows[0].finished);
        assert_eq!(rows[0].last_result.as_deref(), Some("已投递"));
    }

    #[test]
    fn pending_edits_cancel_stale_claims_and_uncertain_sends_are_not_retried() {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("db.sqlite")).unwrap();
        let id = pending(&db, Frequency::Once { at: 120 });
        let due = Due::load(&db, &id, 120).unwrap().unwrap();
        due.attempt(&db, &id, 120, |_, _| {
            Err(AppError::TerminalAwaitingIdentity)
        })
        .unwrap();
        set_schedule_enabled(&db.write(), "s", &id, false, 125).unwrap();
        assert!(due
            .claim(&db, &id, 130, &serde_json::from_str(&due.raw).unwrap())
            .is_err());
        assert!(Due::load(&db, &id, 130).unwrap().is_none());
        let id = pending(&db, Frequency::Once { at: 130 });
        let due = Due::load(&db, &id, 130).unwrap().unwrap();
        due.attempt(&db, &id, 130, |_, claim| {
            claim()?;
            Err(AppError::AgentLaunchUncertain("timeout".into()))
        })
        .unwrap();
        assert!(Due::load(&db, &id, 150).unwrap().is_none());

        let id = pending(&db, Frequency::Interval { minutes: 1 });
        let due = Due::load(&db, &id, 160).unwrap().unwrap();
        due.attempt(&db, &id, 160, |_, _| Ok(Delivery::Waiting("等待投递")))
            .unwrap();
        due.attempt(&db, &id, 600, |_, claim| {
            claim()?;
            Ok(Delivery::Submitted)
        })
        .unwrap();
        assert!(Due::load(&db, &id, 659).unwrap().is_none());
        assert_eq!(Due::load(&db, &id, 660).unwrap().unwrap().at, 660);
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
            description: "【心跳】".into(),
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
        write_schedule(
            &db.write(),
            "s",
            None,
            Some(template),
            &Definition::Prompt(draft.clone()),
            true,
            120,
        )
        .unwrap();
        let id: String = db
            .read()
            .query_row("SELECT id FROM session_schedules", [], |r| r.get(0))
            .unwrap();
        assert!(reserve(&db, &id, 179).unwrap().is_none());
        assert_eq!(
            reserve(&db, &id, 600)
                .unwrap()
                .map(|(session, definition)| (
                    session,
                    definition.delivery_text(Trigger::Scheduled)
                )),
            Some(("s".into(), "【唤醒】".into()))
        );
        drop(db);
        let db = Db::open(&path).unwrap();
        assert!(reserve(&db, &id, 720).unwrap().is_none());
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
            &Definition::Prompt(draft.clone()),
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
            &Definition::Prompt(draft),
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
        assert!(reserve(&db, &id, 900).unwrap().is_none());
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
        assert!(reserve(&db, &id, 839).unwrap().is_none());
        assert_eq!(
            reserve(&db, &id, 1200)
                .unwrap()
                .map(|(session, definition)| (
                    session,
                    definition.delivery_text(Trigger::Scheduled)
                )),
            Some(("s".into(), "【唤醒】".into()))
        );
        assert!(reserve(&db, &id, 1201).unwrap().is_none());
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
        assert!(reserve(&db, &id, 5000).unwrap().is_none());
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
        write_schedule(
            &db.write(),
            "s",
            None,
            Some(template),
            &Definition::Prompt(draft.clone()),
            true,
            100,
        )
        .unwrap();
        let id = session_schedules(&db, "s").unwrap()[0].id.clone();
        let state = || {
            let row = session_schedules(&db, "s").unwrap().pop().unwrap();
            (row.next_at, row.finished, row.last_at)
        };
        assert!(reserve(&db, &id, 150).unwrap().is_none());
        assert!(reserve_manual(&db, "wrong", &id, 150).is_err());
        assert_eq!(state(), (None, false, None));
        assert_eq!(
            reserve_manual(&db, "s", &id, 151)
                .unwrap()
                .delivery_text(Trigger::Manual),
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
            reserve_manual(&db, "s", &id, 160)
                .unwrap()
                .delivery_text(Trigger::Manual),
            "核对进度"
        );
        assert_eq!(state(), (Some(300), false, Some(160)));
        set_schedule_enabled(&db.write(), "s", &id, false, 161).unwrap();
        reserve_manual(&db, "s", &id, 162).unwrap();
        assert_eq!(state(), (None, false, Some(162)));
        set_schedule_enabled(&db.write(), "s", &id, true, 163).unwrap();
        reserve(&db, &id, 300).unwrap().unwrap();
        reserve_manual(&db, "s", &id, 310).unwrap();
        assert_eq!(state(), (None, true, Some(310)));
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

    #[test]
    fn heartbeat_requires_an_archive_and_delivers_only_the_fixed_message() {
        let root = std::env::temp_dir().join(format!(
            "noending-heartbeat-schedule-{}",
            uuid::Uuid::new_v4()
        ));
        let db = Db::open(&root.join("db.sqlite")).unwrap();
        let value = serde_json::json!({"kind": "heartbeat", "frequency": {"kind": "interval", "minutes": 5}});
        let heartbeat: Definition = serde_json::from_value(value.clone()).unwrap();
        let mut with_prompt = value.clone();
        with_prompt["description"] = "用户输入的提示词".into();
        assert!(serde_json::from_value::<Definition>(with_prompt).is_err());
        db.write()
            .execute_batch(
                "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
             VALUES ('s','codex','root','test','source');",
            )
            .unwrap();
        assert!(write_schedule(&db.write(), "s", None, None, &heartbeat, true, 100).is_err());
        db.write().execute_batch(
            "INSERT INTO projects(id,name,created_at,updated_at) VALUES ('p','档案','now','now');
             INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES ('archive','/archive','p');
             INSERT INTO project_agents(agent_id,project_id,workspace_path_id)
             VALUES ('3264f753-f5b8-48a8-8220-2bc635e80d0b','p','archive');
             UPDATE sessions SET workspace_path_id='archive' WHERE id='s';"
        ).unwrap();
        assert!(write_schedule(
            &db.write(),
            "s",
            None,
            Some("template"),
            &heartbeat,
            true,
            100
        )
        .is_err());
        write_schedule(&db.write(), "s", None, None, &heartbeat, true, 100).unwrap();
        let (id, raw): (String, String) = db
            .read()
            .query_row("SELECT id,definition FROM session_schedules", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&raw).unwrap(),
            value
        );
        let agent_id = uuid::Uuid::parse_str("3264f753-f5b8-48a8-8220-2bc635e80d0b").unwrap();
        let prompt = Definition::Prompt(PromptDefinition {
            name: "检查进度".into(),
            description: "核对发布进度".into(),
            frequency: Some(Frequency::Interval { minutes: 30 }),
        });
        write_schedule(&db.write(), "s", None, None, &prompt, false, 100).unwrap();
        let commands = session_schedules(&db, "s").unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].definition.name, "检查进度");
        delete_prompt_schedule(&db.write(), "s", &commands[0].id).unwrap();
        assert!(session_schedules(&db, "s").unwrap().is_empty());
        assert!(delete_prompt_schedule(&db.write(), "s", &id).is_err());
        let heartbeats = agent_heartbeats(&db, agent_id).unwrap();
        assert_eq!(heartbeats.len(), 1);
        let response = serde_json::to_value(&heartbeats[0]).unwrap();
        assert_eq!(response["session_id"], "s");
        assert_eq!(response["id"], id);
        assert_eq!(response["definition"], value);
        assert!(agent_heartbeats(&db, uuid::Uuid::new_v4())
            .unwrap()
            .is_empty());
        let (session, reserved) = reserve(&db, &id, 400).unwrap().unwrap();
        assert_eq!(session, "s");
        assert_eq!(reserved.delivery_text(Trigger::Scheduled), "【唤醒】");
        assert!(reserve(&db, &id, 401).unwrap().is_none());
        set_schedule_enabled(&db.write(), "s", &id, false, 400).unwrap();
        db.write()
            .execute(
                "UPDATE sessions SET workspace_path_id=NULL WHERE id='s'",
                [],
            )
            .unwrap();
        assert!(set_schedule_enabled(&db.write(), "s", &id, true, 400).is_err());
        assert!(agent_heartbeats(&db, agent_id).unwrap().is_empty());
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
