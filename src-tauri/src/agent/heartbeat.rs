//! Desktop heartbeat scheduling. Each configured agent resumes only its selected session.
use super::profiles::{project_archive_by_id, validate_directory};
use crate::{
    adapters::{adapter_for, ResumeRoute},
    commands::{resume_in_background, AppState},
    error::{other, Result},
    storage::Db,
    terminal::TerminalRegistry,
    workspace::home::NoEndingHome,
};
use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;

const KEY_PREFIX: &str = "agent.heartbeat.";
pub(crate) const PROMPT: &str = "NoEnding 心跳。请按 NoEnding Skill 检查自己的智能体信箱中是否有待接手的来信。只读取并简要报告需要关注的事项；确有已授权的工作时按该授权处理。没有待处理事项时简短回复即可。本次心跳本身不授权写入、发信或启动其他会话。";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatSettings {
    pub session_id: String,
    pub interval_minutes: u32,
}

impl HeartbeatSettings {
    fn interval_seconds(&self) -> Result<i64> {
        if !(5..=1440).contains(&self.interval_minutes) {
            return Err(other("心跳间隔须在 5 到 1440 分钟之间。"));
        }
        Ok(i64::from(self.interval_minutes) * 60)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct HeartbeatSchedule {
    pub settings: HeartbeatSettings,
    pub next_at: i64,
    pub last: Option<HeartbeatReport>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct HeartbeatReport {
    pub at: i64,
    pub status: HeartbeatStatus,
    pub detail: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeartbeatStatus {
    Dispatching,
    Sent,
    Skipped,
    Failed,
}

fn key(agent: Uuid) -> String {
    format!("{KEY_PREFIX}{agent}")
}

fn target(db: &Db, home: &NoEndingHome, agent: Uuid, id: &str) -> Result<crate::domain::Session> {
    let (project, path) = project_archive_by_id(db, home, agent)?
        .filter(|(project, _)| project.visibility == "normal")
        .ok_or_else(|| other("所选智能体已归档或不可用。"))?;
    validate_directory(home, &path)?;
    let session = db
        .get_session(id)?
        .filter(|session| {
            !session.is_archived()
                && session.project_id.as_deref() == Some(project.id.as_str())
                && session.workspace_path_id.as_deref() == Some(path.id.as_str())
        })
        .ok_or_else(|| other("心跳需要此智能体档案下未归档的会话。"))?;
    let adapter = adapter_for(session.agent);
    if !adapter.has_terminal_cli() || adapter.continue_route(&session) != ResumeRoute::Terminal {
        return Err(other("所选会话目前无法在内嵌终端继续。"));
    }
    Ok(session)
}

pub(crate) fn get(db: &Db, agent: Uuid) -> Result<Option<HeartbeatSchedule>> {
    db.get_setting(&key(agent))?
        .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
        .transpose()
}

fn save(
    db: &Db,
    home: &NoEndingHome,
    agent: Uuid,
    settings: Option<HeartbeatSettings>,
    now: i64,
) -> Result<Option<HeartbeatSchedule>> {
    let Some(settings) = settings else {
        db.delete_setting(&key(agent))?;
        return Ok(None);
    };
    let interval = settings.interval_seconds()?;
    target(db, home, agent, &settings.session_id)?;
    let schedule = HeartbeatSchedule {
        settings,
        next_at: now + interval,
        last: None,
    };
    db.set_setting(&key(agent), &serde_json::to_string(&schedule)?)?;
    Ok(Some(schedule))
}

fn reserve_tick(
    db: &Db,
    setting_key: &str,
    raw: &str,
    mut schedule: HeartbeatSchedule,
    now: i64,
) -> Result<Option<(HeartbeatSchedule, String)>> {
    if schedule.next_at > now {
        return Ok(None);
    }
    schedule.next_at = now + schedule.settings.interval_seconds()?;
    schedule.last = Some(HeartbeatReport {
        at: now,
        status: HeartbeatStatus::Dispatching,
        detail: None,
    });
    let reserved = serde_json::to_string(&schedule)?;
    Ok(replace_snapshot(db, setting_key, raw, &reserved)?.then_some((schedule, reserved)))
}

fn replace_snapshot(db: &Db, key: &str, expected: &str, next: &str) -> Result<bool> {
    Ok(db.write().execute(
        "UPDATE settings SET value=?1 WHERE key=?2 AND value=?3",
        params![next, key, expected],
    )? == 1)
}

fn dispatch(
    app: &AppHandle,
    db: &Db,
    home: &NoEndingHome,
    agent: Uuid,
    settings: &HeartbeatSettings,
) -> Result<(HeartbeatStatus, Option<String>)> {
    let registry = app.state::<TerminalRegistry>();
    let session = target(db, home, agent, &settings.session_id).inspect_err(|_| {
        registry.release_heartbeat_input(&settings.session_id);
    })?;
    if let Some(terminal) = registry.for_session(&session.id) {
        let terminal_path = terminal
            .cwd
            .as_deref()
            .and_then(crate::workspace::path_identity_of);
        if terminal_path != session.workspace_path_id {
            registry.release_heartbeat_input(&session.id);
            return Err(other("终端当前的工作目录已离开智能体档案。"));
        }
        if !registry.submit_heartbeat(db, &terminal)? {
            return Ok((
                HeartbeatStatus::Skipped,
                Some("会话未空闲，或当前终端由用户直接输入。".into()),
            ));
        }
    } else {
        let terminal = resume_in_background(app, &session.id, Some(PROMPT))?;
        // This terminal was opened by the enabled schedule. Automatic input
        // ownership lets later ticks share it without pasting into user drafts.
        registry.allow_heartbeat_input(&terminal, &session.id);
    }
    Ok((HeartbeatStatus::Sent, None))
}

pub(crate) struct HeartbeatWorker {
    gate: Arc<Mutex<()>>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl HeartbeatWorker {
    pub(crate) fn start(app: AppHandle, home: NoEndingHome) -> Self {
        let gate = Arc::new(Mutex::new(()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_gate = gate.clone();
        let worker_stop = stop.clone();
        let worker = thread::spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                let state = app.state::<AppState>();
                if let Err(error) = tick(&app, &state.db, &home, &worker_gate, &worker_stop) {
                    eprintln!("[agent heartbeat] {error}");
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

    pub(crate) fn configure(
        &self,
        db: &Db,
        home: &NoEndingHome,
        agent: Uuid,
        settings: Option<HeartbeatSettings>,
        registry: &TerminalRegistry,
    ) -> Result<Option<HeartbeatSchedule>> {
        let _guard = self.gate.lock().map_err(|_| other("心跳暂不可用。"))?;
        let previous = get(db, agent)?;
        let current = save(db, home, agent, settings, Utc::now().timestamp())?;
        if let Some(previous) = previous.filter(|previous| {
            current.as_ref().map(|current| &current.settings.session_id)
                != Some(&previous.settings.session_id)
        }) {
            registry.release_heartbeat_input(&previous.settings.session_id);
        }
        Ok(current)
    }

    pub(crate) fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.lock().unwrap().take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

fn tick(
    app: &AppHandle,
    db: &Db,
    home: &NoEndingHome,
    gate: &Mutex<()>,
    stop: &AtomicBool,
) -> Result<()> {
    let rows = {
        let conn = db.read();
        let mut statement =
            conn.prepare("SELECT key, value FROM settings WHERE key LIKE 'agent.heartbeat.%'")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (setting_key, raw) in rows {
        let Some(agent) = setting_key
            .strip_prefix(KEY_PREFIX)
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            continue;
        };
        let Ok(schedule) = serde_json::from_str::<HeartbeatSchedule>(&raw) else {
            continue;
        };
        let now = Utc::now().timestamp();
        let _guard = gate.lock().map_err(|_| other("心跳暂不可用。"))?;
        if stop.load(Ordering::Acquire) {
            break;
        }
        let Some((mut schedule, reserved)) = reserve_tick(db, &setting_key, &raw, schedule, now)?
        else {
            continue;
        };
        let (status, detail) = dispatch(app, db, home, agent, &schedule.settings)
            .unwrap_or_else(|error| (HeartbeatStatus::Failed, Some(error.to_string())));
        schedule.last = Some(HeartbeatReport {
            at: now,
            status,
            detail,
        });
        replace_snapshot(
            db,
            &setting_key,
            &reserved,
            &serde_json::to_string(&schedule)?,
        )?;
        let _ = app.emit("agent-heartbeat-changed", agent);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_reserves_one_due_tick_after_downtime_and_rejects_stale_snapshots() {
        let path = std::env::temp_dir().join(format!("agent-heartbeat-{}", Uuid::new_v4()));
        let db_path = path.join("noending.db");
        let db = Db::open(&db_path).unwrap();
        let agent = Uuid::new_v4();
        let setting_key = key(agent);
        let initial = HeartbeatSchedule {
            settings: HeartbeatSettings {
                session_id: "selected-session".into(),
                interval_minutes: 30,
            },
            next_at: 2_000,
            last: None,
        };
        let raw = serde_json::to_string(&initial).unwrap();
        db.set_setting(&setting_key, &raw).unwrap();
        assert!(
            reserve_tick(&db, &setting_key, &raw, initial.clone(), 1_999)
                .unwrap()
                .is_none()
        );

        let after_downtime = 12_000;
        let (claimed, reserved) =
            reserve_tick(&db, &setting_key, &raw, initial.clone(), after_downtime)
                .unwrap()
                .unwrap();
        assert_eq!(claimed.next_at, 13_800);
        assert!(matches!(
            claimed.last.unwrap().status,
            HeartbeatStatus::Dispatching
        ));
        assert!(
            reserve_tick(&db, &setting_key, &raw, initial, after_downtime)
                .unwrap()
                .is_none()
        );

        drop(db);
        let reopened = Db::open(&db_path).unwrap();
        let current = get(&reopened, agent).unwrap().unwrap();
        assert!(
            reserve_tick(&reopened, &setting_key, &reserved, current, after_downtime)
                .unwrap()
                .is_none()
        );
        reopened.delete_setting(&setting_key).unwrap();
        assert!(!replace_snapshot(&reopened, &setting_key, &reserved, &raw).unwrap());
        drop(reopened);
        std::fs::remove_dir_all(path).unwrap();
    }
}
