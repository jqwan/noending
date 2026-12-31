//! Scheduled prompts arrive as letters. Manual triggers send the prompt directly.
pub(crate) mod api;
mod work_orders;
mod worker;
use crate::{
    commands::{run_on_blocking_worker, AppState},
    error::{other, Result},
    packages::official::shortcuts,
    storage::Db,
};
use chrono::{Datelike, Days, Local, NaiveTime, TimeZone, Utc};
use rmcp::schemars;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use uuid::Uuid;
pub(crate) use worker::{deliver_due, Scheduler};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Frequency {
    Custom { rule: String, start: i64 },
    Once { at: i64 },
    Interval { minutes: u32 },
    Daily { time: String },
    Weekly { time: String, weekdays: Vec<u32> },
}

impl Frequency {
    fn next(&self, now: i64) -> Result<Option<i64>> {
        let (time, weekdays) = match self {
            Self::Custom { rule, start } => return next_custom(rule, *start, now),
            Self::Once { at } => {
                Utc.timestamp_opt(*at, 0)
                    .single()
                    .ok_or_else(|| other("无效的开始时间"))?;
                return Ok((*at > now).then_some(*at));
            }
            Self::Interval { minutes } => {
                if *minutes == 0 {
                    return Err(other("间隔至少为 1 分钟"));
                }
                return Ok(Some(now + i64::from(*minutes) * 60));
            }
            Self::Daily { time } => (time, None),
            Self::Weekly { time, weekdays } => {
                if weekdays.is_empty() || weekdays.iter().any(|d| !(1..=7).contains(d)) {
                    return Err(other("请选择有效的星期"));
                }
                (time, Some(weekdays))
            }
        };
        let time = NaiveTime::parse_from_str(time, "%H:%M").map_err(|_| other("时间须为 HH:MM"))?;
        let today = Local
            .timestamp_opt(now, 0)
            .single()
            .ok_or_else(|| other("无效的时间"))?
            .date_naive();
        // Skip nonexistent wall times at DST transitions; run repeated wall times only once.
        for offset in 0..=14 {
            let date = today
                .checked_add_days(Days::new(offset))
                .ok_or_else(|| other("日期超出范围"))?;
            if weekdays.is_some_and(|days| !days.contains(&date.weekday().number_from_monday())) {
                continue;
            }
            if let Some(next) = Local.from_local_datetime(&date.and_time(time)).earliest() {
                if next.timestamp() > now {
                    return Ok(Some(next.timestamp()));
                }
            }
        }
        Err(other("无法计算下次运行时间"))
    }
}

fn next_custom(input: &str, start: i64, now: i64) -> Result<Option<i64>> {
    use rrule::{RRule, RRuleSet, Tz, Unvalidated};
    let timezone = Tz::Local(Local);
    let date = |ts| {
        timezone
            .timestamp_opt(ts, 0)
            .single()
            .ok_or_else(|| other("无效的时间"))
    };
    let anchor = date(start)?;
    let input = input.trim().to_ascii_uppercase();
    let rule: RRule<Unvalidated> = input
        .strip_prefix("RRULE:")
        .unwrap_or(&input)
        .parse()
        .map_err(other)?;
    if rule.get_freq() == rrule::Frequency::Secondly || rule.get_by_second().iter().any(|s| *s != 0)
    {
        return Err(other("指令支持分钟及以上的精度"));
    }
    let set = RRuleSet::new(anchor).rrule(rule.validate(anchor).map_err(other)?);
    let result = set.after(date(now + 1)?).all(1);
    if result.dates.is_empty() && result.limited {
        return Err(other("规则过于复杂，无法计算下一次时间"));
    }
    Ok(result.dates.first().map(|t| t.timestamp()))
}

#[tauri::command]
pub(crate) async fn preview_schedule(frequency: Frequency) -> Result<Option<i64>> {
    run_on_blocking_worker(move || frequency.next(Utc::now().timestamp())).await?
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PromptDefinition {
    pub(crate) name: String,
    pub(crate) description: String,
    /// Optional follow-up for a task led by this session. Requires frequency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) task_id: Option<String>,
    /// Omit for manual only. at/start are Unix seconds, time is local HH:MM, weekdays are 1 (Mon) to 7 (Sun).
    pub(crate) frequency: Option<Frequency>,
}

impl PromptDefinition {
    // A follow-up belongs to the session that scheduled it. Never transfer
    // its private text with the task or let a stale timer reassign work.
    fn check_task(&self, c: &Connection, session: &str) -> Result<()> {
        if let Some(task) = &self.task_id {
            if self.frequency.is_none() {
                return Err(other("任务跟进需要设置触发时间"));
            }
            if !can_follow(c, session, task)? {
                return Err(other("只能跟进本会话负责的进行中或已交付任务"));
            }
        }
        Ok(())
    }

    fn validate(&self, now: i64) -> Result<Option<i64>> {
        if self.name.trim().is_empty() || self.description.trim().is_empty() {
            return Err(other("请填写名称和提示词"));
        }
        if self
            .description
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        {
            return Err(other("提示词包含终端不支持的控制字符"));
        }
        self.frequency
            .as_ref()
            .map_or(Ok(None), |frequency| frequency.next(now))
    }
}

fn can_follow(c: &Connection, session: &str, task: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM workstreams WHERE id=?1 AND lead_session_id=?2
            AND visibility='normal' AND status IN ('active','completed'))",
        params![task, session],
        |row| row.get(0),
    )?)
}

pub(crate) fn pause_follow_ups(c: &Connection, task: &str) -> Result<()> {
    c.execute(
        "UPDATE session_schedules SET next_at=NULL
         WHERE next_at IS NOT NULL AND json_valid(definition) AND json_extract(definition,'$.task_id')=?",
        [task],
    )?;
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Template {
    pub(crate) shortcut: String,
    pub(crate) id: String,
    pub(crate) definition: PromptDefinition,
}
#[derive(Serialize)]
pub(crate) struct Schedule {
    id: String,
    definition: PromptDefinition,
    next_at: Option<i64>,
    last_at: Option<i64>,
    last_result: Option<String>,
    finished: bool,
}

#[tauri::command]
pub(crate) fn list_schedule_templates(state: State<AppState>) -> Result<Vec<Template>> {
    templates(&state.db)
}

pub(crate) fn templates(db: &Db) -> Result<Vec<Template>> {
    let conn = db.read();
    let mut st =
        conn.prepare("SELECT id,definition FROM schedule_templates ORDER BY rowid DESC")?;
    let mut rows = st.query([])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        result.push(Template {
            shortcut: shortcuts::template_name(&id),
            id,
            definition: serde_json::from_str(&row.get::<_, String>(1)?)?,
        });
    }
    Ok(result)
}

fn require_row(changed: usize) -> Result<()> {
    if changed == 0 {
        Err(other("记录已删除，请刷新"))
    } else {
        Ok(())
    }
}

// Commit before touching host files. A partial publication must not look
// like a failed save (retrying a new template would create a duplicate).
async fn change_template<T: Send + 'static>(
    app: AppHandle,
    change: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
) -> Result<T> {
    run_on_blocking_worker(move || {
        let db = &app.state::<AppState>().db;
        let result = change(&db.write())?;
        if let Some(home) = crate::commands::noending_home(&app) {
            if let Err(error) = shortcuts::sync(db, &home, shortcuts::Sync::Templates) {
                let _ = app.emit("template-sync-error", error.to_string());
            }
        }
        Ok(result)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn save_schedule_template(
    app: AppHandle,
    id: Option<String>,
    definition: PromptDefinition,
) -> Result<String> {
    if definition.task_id.is_some() {
        return Err(other("指令模板不能关联具体任务"));
    }
    definition.validate(Utc::now().timestamp())?;
    let raw = serde_json::to_string(&definition)?;
    change_template(app, move |conn| {
        if let Some(id) = id {
            require_row(conn.execute(
                "UPDATE schedule_templates SET definition=? WHERE id=?",
                params![raw, id],
            )?)?;
            return Ok(id);
        }
        let id = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO schedule_templates(id,definition) VALUES (?,?)",
            params![id, raw],
        )?;
        Ok(id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn delete_schedule_template(app: AppHandle, id: String) -> Result<()> {
    change_template(app, move |conn| {
        require_row(conn.execute("DELETE FROM schedule_templates WHERE id=?", [id])?)
    })
    .await
}

#[tauri::command]
pub(crate) fn list_session_schedules(
    state: State<AppState>,
    session_id: String,
) -> Result<Vec<Schedule>> {
    session_schedules(&state.db, &session_id)
}

fn session_schedules(db: &Db, session_id: &str) -> Result<Vec<Schedule>> {
    let conn = db.read();
    let mut st = conn.prepare(
        "SELECT id,definition,next_at,last_at,last_result,finished
         FROM session_schedules WHERE session_id=?
         ORDER BY rowid DESC",
    )?;
    let mut rows = st.query([session_id])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(read_schedule(row)?);
    }
    Ok(result)
}

fn read_schedule(row: &rusqlite::Row<'_>) -> Result<Schedule> {
    Ok(Schedule {
        id: row.get(0)?,
        definition: serde_json::from_str(&row.get::<_, String>(1)?)?,
        next_at: row.get(2)?,
        last_at: row.get(3)?,
        last_result: row.get(4)?,
        finished: row.get(5)?,
    })
}

pub(crate) fn active_session(conn: &Connection, session: &str) -> Result<bool> {
    let active: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions s
         LEFT JOIN workspace_paths wp ON wp.id=s.workspace_path_id
         LEFT JOIN project_agents a ON a.project_id=wp.project_id
         LEFT JOIN projects p ON p.id=a.project_id
         WHERE s.id=?1 AND s.archived_at IS NULL
           AND (a.agent_id IS NULL OR p.visibility='normal'))",
        [session],
        |r| r.get(0),
    )?;
    Ok(active)
}

pub(crate) use crate::launcher::availability::require_terminal;

fn write_schedule(
    conn: &Connection,
    session: &str,
    id: Option<&str>,
    definition: &PromptDefinition,
    enabled: bool,
    now: i64,
) -> Result<String> {
    definition.check_task(conn, session)?;
    let candidate = definition.validate(now)?;
    let next = if enabled && definition.frequency.as_ref().is_some() {
        Some(candidate.ok_or_else(|| other("该设置没有将来的触发时间"))?)
    } else {
        None
    };
    let raw = serde_json::to_string(definition)?;
    if let Some(id) = id {
        let changed = conn.execute(
            "UPDATE session_schedules SET
               next_at=CASE WHEN ?1 IS NOT NULL AND next_at IS NOT NULL
                            AND json_extract(definition,'$.frequency') IS json_extract(?2,'$.frequency')
                            THEN next_at ELSE ?1 END,
               finished=finished AND ?1 IS NULL AND json_extract(definition,'$.frequency') IS json_extract(?2,'$.frequency'),
               definition=?2
             WHERE id=?3 AND session_id=?4",
            params![next, raw, id, session],
        )?;
        require_row(changed)?;
        Ok(id.to_owned())
    } else {
        let id = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO session_schedules(id,session_id,definition,next_at) VALUES (?,?,?,?)",
            params![id, session, raw, next],
        )?;
        Ok(id)
    }
}

#[tauri::command]
pub(crate) async fn save_session_schedule(
    app: AppHandle,
    session_id: String,
    id: Option<String>,
    definition: PromptDefinition,
) -> Result<()> {
    run_on_blocking_worker(move || {
        let state = app.state::<AppState>();
        let scheduler = app.state::<Scheduler>();
        let _guard = scheduler.lock()?;
        let enabled = if let Some(id) = id.as_deref() {
            state
                .db
                .read()
                .query_row(
                    "SELECT next_at IS NOT NULL OR
                    json_extract(definition,'$.frequency') IS NULL
                 FROM session_schedules WHERE id=? AND session_id=?",
                    params![id, session_id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| other("指令已删除"))?
        } else {
            true
        };
        if enabled {
            require_terminal(&state.db, &session_id)?;
        }
        state.db.tx(|conn| {
            write_schedule(
                conn,
                &session_id,
                id.as_deref(),
                &definition,
                enabled,
                Utc::now().timestamp(),
            )
            .map(|_| ())
        })
    })
    .await?
}

fn set_schedule_enabled(
    conn: &Connection,
    session_id: &str,
    id: &str,
    enabled: bool,
    now: i64,
) -> Result<()> {
    let next_at = if enabled {
        let (raw, next_at, finished): (String, Option<i64>, bool) = conn
            .query_row(
                "SELECT definition,next_at,finished FROM session_schedules WHERE id=? AND session_id=?",
                params![id, session_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .ok_or_else(|| other("指令已删除"))?;
        if next_at.is_some() {
            return Ok(());
        }
        if finished {
            return Err(other("指令已结束，请先修改触发规则"));
        }
        let definition: PromptDefinition = serde_json::from_str(&raw)?;
        definition.check_task(conn, session_id)?;
        Some(
            definition
                .validate(now)?
                .ok_or_else(|| other("该设置没有将来的触发时间"))?,
        )
    } else {
        None
    };
    require_row(conn.execute(
        "UPDATE session_schedules SET next_at=? WHERE id=? AND session_id=?",
        params![next_at, id, session_id],
    )?)
}

#[tauri::command]
pub(crate) async fn trigger_session_schedule(
    app: AppHandle,
    session_id: String,
    id: String,
) -> Result<String> {
    run_on_blocking_worker(move || {
        let scheduler = app.state::<Scheduler>();
        let _guard = scheduler.lock()?;
        worker::trigger_prompt(&app, &session_id, &id)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn set_session_schedule_enabled(
    app: AppHandle,
    session_id: String,
    id: String,
    enabled: bool,
) -> Result<()> {
    run_on_blocking_worker(move || {
        let state = app.state::<AppState>();
        let scheduler = app.state::<Scheduler>();
        let _guard = scheduler.lock()?;
        if enabled {
            require_terminal(&state.db, &session_id)?;
        }
        state.db.tx(|conn| {
            set_schedule_enabled(conn, &session_id, &id, enabled, Utc::now().timestamp())
        })
    })
    .await?
}

#[tauri::command]
pub(crate) async fn delete_session_schedule(
    app: AppHandle,
    session_id: String,
    id: String,
) -> Result<()> {
    run_on_blocking_worker(move || {
        let scheduler = app.state::<Scheduler>();
        let _guard = scheduler.lock()?;
        let state = app.state::<AppState>();
        let conn = state.db.write();
        delete_prompt_schedule(&conn, &session_id, &id)
    })
    .await?
}

fn delete_prompt_schedule(conn: &Connection, session_id: &str, id: &str) -> Result<()> {
    require_row(conn.execute(
        "DELETE FROM session_schedules WHERE session_id=? AND id=?",
        params![session_id, id],
    )?)
}
