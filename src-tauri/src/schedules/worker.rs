use super::{require_terminal, Definition, HEARTBEAT_PROMPT};
use crate::{
    commands::{resume_in_background, AppState},
    error::{other, Result},
    storage::Db,
    terminal::TerminalRegistry,
};
use chrono::Utc;
use rusqlite::params;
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
}

impl Scheduler {
    pub(crate) fn start(app: AppHandle) -> Self {
        let gate = Arc::new(Mutex::new(()));
        let stop = Arc::new(AtomicBool::new(false));
        let (worker_gate, worker_stop) = (gate.clone(), stop.clone());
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
        }
    }
    pub(super) fn lock(&self) -> Result<MutexGuard<'_, ()>> {
        self.gate.lock().map_err(|_| other("指令暂不可用"))
    }
    pub(crate) fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.lock().unwrap().take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

fn dispatch(app: &AppHandle, db: &Db, session: &str, prompt: &str) -> Result<&'static str> {
    let registry = app.state::<TerminalRegistry>();
    require_terminal(db, session)?;
    if let Some(terminal) = registry.for_session(session) {
        if !registry.submit_scheduled_prompt(db, &terminal, prompt)? {
            return Ok("已跳过：会话忙碌或终端未托管");
        }
    } else {
        let terminal = resume_in_background(app, session, Some(prompt))?;
        // The initial prompt travels with the launch. Ownership changes apply
        // to the new terminal only while it is still bound to this session.
        if let Ok(snapshot) = registry.notification_state(&terminal) {
            if snapshot.session_id.as_deref() == Some(session) {
                if let Err(error) =
                    registry.set_managed(db, &terminal, snapshot.identity_revision, true)
                {
                    eprintln!("[session schedules] could not enable terminal management: {error}");
                }
            }
        }
    }
    Ok("已投递")
}

// Reserve before touching the terminal. A restart never replays a claimed occurrence.
fn reserve(db: &Db, id: &str, now: i64) -> Result<Option<(String, String)>> {
    db.tx(|tx| {
        let mut st = tx.prepare(
            "SELECT session_id,definition FROM session_schedules WHERE id=? AND next_at<=?",
        )?;
        let mut rows = st.query(params![id,now])?;
        let Some(row) = rows.next()? else {return Ok(None)};
        let session = row.get(0)?;
        let definition: Definition = serde_json::from_str(&row.get::<_,String>(1)?)?;
        let next = definition.frequency.next(now)?;
        let finished = next.is_none();
        tx.execute(
            "UPDATE session_schedules SET next_at=?,finished=?,last_at=?,last_result='已开始投递，结果待确认' WHERE id=?",
            params![next, finished, now, id],
        )?;
        let prompt = if definition.description.trim() == HEARTBEAT_PROMPT {
            HEARTBEAT_PROMPT.to_owned()
        } else {
            format!("【NoEnding · 定时指令】\n\n{}", definition.description)
        };
        Ok(Some((session, prompt)))
    })
}

fn tick(app: &AppHandle, gate: &Mutex<()>, stop: &AtomicBool) -> Result<()> {
    let state = app.state::<AppState>();
    let db = &state.db;
    let rows = {
        let conn = db.read();
        let mut st = conn.prepare(
            "SELECT id,session_id FROM session_schedules WHERE next_at<=? ORDER BY next_at,id",
        )?;
        let rows = st.query_map([Utc::now().timestamp()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut delivered = HashSet::new();
    for (id, session) in rows {
        let _guard = gate.lock().map_err(|_| other("指令暂不可用"))?;
        if stop.load(Ordering::Acquire) {
            break;
        }
        if delivered.contains(&session) {
            continue;
        }
        let now = Utc::now().timestamp();
        let (session, prompt) = match reserve(db, &id, now) {
            Ok(Some(work)) => work,
            Ok(None) => continue,
            Err(error) => {
                eprintln!("[session schedules] could not reserve {id}: {error}");
                continue;
            }
        };
        let result = match dispatch(app, db, &session, &prompt) {
            Ok(status) => {
                delivered.insert(session.clone());
                status.to_owned()
            }
            Err(e) => format!("投递失败：{e}"),
        };
        db.write().execute(
            "UPDATE session_schedules SET last_result=? WHERE id=? AND last_at=?",
            params![result, id, now],
        )?;
        let _ = app.emit("session-schedules-changed", session);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedules::{
        apply_template, set_schedule_enabled, write_schedule, Definition, Frequency,
    };
    use chrono::{Local, TimeZone};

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
        let (template, raw): (String, String) = db
            .read()
            .query_row("SELECT id,definition FROM schedule_templates", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let mut draft: Definition = serde_json::from_str(&raw).unwrap();
        assert_eq!(draft.name, "NoEnding 心跳");
        assert_eq!(draft.description, "【NoEnding · 心跳】");
        draft.frequency = Frequency::Once { at: 180 };
        write_schedule(&db.write(), "s", None, Some(&template), &draft, true, 120).unwrap();
        let id: String = db
            .read()
            .query_row("SELECT id FROM session_schedules", [], |r| r.get(0))
            .unwrap();
        assert!(reserve(&db, &id, 179).unwrap().is_none());
        assert_eq!(
            reserve(&db, &id, 600).unwrap(),
            Some(("s".into(), "【NoEnding · 心跳】".into()))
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
            Some(&template),
            &draft,
            true,
            720
        )
        .is_err());
        draft.frequency = Frequency::Interval { minutes: 2 };
        draft.description = "核对昨日结果".into();
        write_schedule(
            &db.write(),
            "s",
            Some(&id),
            Some(&template),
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
            reserve(&db, &id, 1200).unwrap(),
            Some(("s".into(), "【NoEnding · 定时指令】\n\n核对昨日结果".into()))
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
        let source: Option<String> = db
            .read()
            .query_row(
                "SELECT template_id FROM session_schedules WHERE id=?",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(source.is_none());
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
}
