//! Scheduled prompts delivered to one existing, terminal-resumable session.
pub(crate) mod api;
mod work_orders;
mod worker;
use crate::{
    commands::{run_on_blocking_worker, AppState},
    error::{other, Result},
    storage::Db,
};
use chrono::{Datelike, Days, Local, NaiveTime, TimeZone, Utc};
use rmcp::schemars;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;
pub(crate) use worker::Scheduler;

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

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Definition {
    Prompt(PromptDefinition),
    Heartbeat(HeartbeatDefinition),
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PromptDefinition {
    pub(crate) name: String,
    pub(crate) description: String,
    /// Omit for manual only. at/start are Unix seconds, time is local HH:MM, weekdays are 1 (Mon) to 7 (Sun).
    pub(crate) frequency: Option<Frequency>,
}

impl PromptDefinition {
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

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HeartbeatDefinition {
    kind: HeartbeatKind,
    frequency: Frequency,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HeartbeatKind {
    Heartbeat,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Manual,
    Scheduled,
}

impl Definition {
    fn validate(&self, now: i64) -> Result<Option<i64>> {
        match self {
            Self::Prompt(definition) => definition.validate(now),
            Self::Heartbeat(definition) => definition.frequency.next(now),
        }
    }

    fn frequency(&self) -> Option<&Frequency> {
        match self {
            Self::Prompt(definition) => definition.frequency.as_ref(),
            Self::Heartbeat(definition) => Some(&definition.frequency),
        }
    }

    fn delivery_text(&self, trigger: Trigger) -> String {
        match self {
            Self::Prompt(definition) if trigger == Trigger::Manual => {
                definition.description.clone()
            }
            _ => crate::terminal::notifications::INCOMING_MAIL_REMINDER.to_owned(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Template {
    pub(crate) id: String,
    pub(crate) definition: PromptDefinition,
}
#[derive(Serialize)]
pub(crate) struct Schedule<D> {
    id: String,
    template_id: Option<String>,
    definition: D,
    next_at: Option<i64>,
    last_at: Option<i64>,
    last_result: Option<String>,
    finished: bool,
}

#[derive(Serialize)]
pub(crate) struct AgentHeartbeat {
    session_id: String,
    #[serde(flatten)]
    schedule: Schedule<HeartbeatDefinition>,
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
        result.push(Template {
            id: row.get(0)?,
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

#[tauri::command]
pub(crate) fn save_schedule_template(
    state: State<AppState>,
    id: Option<String>,
    definition: PromptDefinition,
) -> Result<String> {
    definition.validate(Utc::now().timestamp())?;
    let raw = serde_json::to_string(&definition)?;
    let conn = state.db.write();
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
}

#[tauri::command]
pub(crate) fn delete_schedule_template(state: State<AppState>, id: String) -> Result<()> {
    require_row(
        state
            .db
            .write()
            .execute("DELETE FROM schedule_templates WHERE id=?", [id])?,
    )
}

#[tauri::command]
pub(crate) fn list_session_schedules(
    state: State<AppState>,
    session_id: String,
) -> Result<Vec<Schedule<PromptDefinition>>> {
    session_schedules(&state.db, &session_id)
}

fn session_schedules(db: &Db, session_id: &str) -> Result<Vec<Schedule<PromptDefinition>>> {
    let conn = db.read();
    let mut st = conn.prepare(
        "SELECT id,template_id,definition,next_at,last_at,last_result,finished
         FROM session_schedules WHERE session_id=? AND json_extract(definition,'$.kind') IS NULL
         ORDER BY rowid DESC",
    )?;
    let mut rows = st.query([session_id])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(read_schedule(row)?);
    }
    Ok(result)
}

#[tauri::command]
pub(crate) fn list_agent_heartbeats(
    state: State<AppState>,
    agent_id: Uuid,
) -> Result<Vec<AgentHeartbeat>> {
    agent_heartbeats(&state.db, agent_id)
}

pub(crate) fn heartbeat_status(db: &Db, id: Uuid) -> Result<&'static str> {
    let schedules = agent_heartbeats(db, id)?;
    for entry in &schedules {
        if !entry.schedule.finished
            && entry.schedule.next_at.is_some()
            && db
                .get_session(&entry.session_id)?
                .is_some_and(|s| !s.is_archived())
            && crate::agent::session_agent_id(db, &entry.session_id)? == Some(id)
        {
            return Ok("scheduled");
        }
    }
    Ok(if schedules.is_empty() {
        "unconfigured"
    } else {
        "inactive"
    })
}

fn agent_heartbeats(db: &Db, agent_id: Uuid) -> Result<Vec<AgentHeartbeat>> {
    let conn = db.read();
    let mut st = conn.prepare(
        "SELECT q.id,q.template_id,q.definition,q.next_at,q.last_at,q.last_result,q.finished,q.session_id
         FROM project_agents a JOIN sessions s ON s.workspace_path_id=a.workspace_path_id
         JOIN session_schedules q ON q.session_id=s.id
         WHERE a.agent_id=? AND json_extract(q.definition,'$.kind')='heartbeat'
         ORDER BY q.rowid DESC",
    )?;
    let mut rows = st.query([agent_id.to_string()])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(AgentHeartbeat {
            session_id: row.get(7)?,
            schedule: read_schedule(row)?,
        });
    }
    Ok(result)
}

fn read_schedule<D: DeserializeOwned>(row: &rusqlite::Row<'_>) -> Result<Schedule<D>> {
    Ok(Schedule {
        id: row.get(0)?,
        template_id: row.get(1)?,
        definition: serde_json::from_str(&row.get::<_, String>(2)?)?,
        next_at: row.get(3)?,
        last_at: row.get(4)?,
        last_result: row.get(5)?,
        finished: row.get(6)?,
    })
}

fn require_heartbeat_session(conn: &Connection, session: &str) -> Result<()> {
    if crate::agent::session_agent_id_conn(conn, session)?.is_none() {
        return Err(other("只有智能体档案会话可以使用心跳"));
    }
    Ok(())
}

pub(crate) fn active_session(conn: &Connection, session: &str) -> Result<bool> {
    let active: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions s
         LEFT JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id
         LEFT JOIN projects p ON p.id=a.project_id
         WHERE s.id=?1 AND s.archived_at IS NULL
           AND (a.agent_id IS NULL OR p.visibility='normal'))",
        [session],
        |r| r.get(0),
    )?;
    Ok(active)
}

pub(crate) fn require_terminal(db: &Db, session_id: &str) -> Result<()> {
    let states =
        crate::launcher::availability::terminal_resume_states(db, &[session_id.to_owned()])?;
    let state = &states[session_id];
    if state.available {
        Ok(())
    } else {
        Err(other(
            state.reason.as_deref().unwrap_or("此会话无法在终端运行"),
        ))
    }
}

fn write_schedule(
    conn: &Connection,
    session: &str,
    id: Option<&str>,
    template: Option<&str>,
    definition: &Definition,
    enabled: bool,
    now: i64,
) -> Result<String> {
    if matches!(definition, Definition::Heartbeat(_)) {
        require_heartbeat_session(conn, session)?;
        if template.is_some() {
            return Err(other("心跳不使用指令模板"));
        }
    }
    let candidate = definition.validate(now)?;
    let next = if enabled && definition.frequency().is_some() {
        Some(candidate.ok_or_else(|| other("该设置没有将来的触发时间"))?)
    } else {
        None
    };
    let raw = serde_json::to_string(definition)?;
    if let Some(id) = id {
        let changed = conn.execute(
            "UPDATE session_schedules SET wake_at=NULL,
               next_at=CASE WHEN ?1 IS NOT NULL AND next_at IS NOT NULL
                            AND json_extract(definition,'$.frequency') IS json_extract(?2,'$.frequency')
                            THEN next_at ELSE ?1 END,
               finished=finished AND ?1 IS NULL AND json_extract(definition,'$.frequency') IS json_extract(?2,'$.frequency'),
               definition=?2, template_id=?3
             WHERE id=?4 AND session_id=?5
               AND json_extract(definition,'$.kind') IS json_extract(?2,'$.kind')",
            params![next, raw, template, id, session],
        )?;
        require_row(changed)?;
        Ok(id.to_owned())
    } else {
        let id = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO session_schedules(id,session_id,template_id,definition,next_at) VALUES (?,?,?,?,?)",
            params![id, session, template, raw, next],
        )?;
        Ok(id)
    }
}

#[tauri::command]
pub(crate) async fn save_session_schedule(
    app: AppHandle,
    session_id: String,
    id: Option<String>,
    template_id: Option<String>,
    definition: Definition,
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
        let conn = state.db.write();
        write_schedule(
            &conn,
            &session_id,
            id.as_deref(),
            template_id.as_deref(),
            &definition,
            enabled,
            Utc::now().timestamp(),
        )
        .map(|_| ())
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
        let definition: Definition = serde_json::from_str(&raw)?;
        if matches!(definition, Definition::Heartbeat(_)) {
            require_heartbeat_session(conn, session_id)?;
        }
        Some(
            definition
                .validate(now)?
                .ok_or_else(|| other("该设置没有将来的触发时间"))?,
        )
    } else {
        None
    };
    require_row(conn.execute(
        "UPDATE session_schedules SET wake_at=NULL,next_at=? WHERE id=? AND session_id=?",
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
        let conn = state.db.write();
        set_schedule_enabled(&conn, &session_id, &id, enabled, Utc::now().timestamp())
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
        "DELETE FROM session_schedules WHERE session_id=? AND id=?
         AND json_extract(definition,'$.kind') IS NULL",
        params![session_id, id],
    )?)
}

#[tauri::command]
pub(crate) async fn apply_schedule_template(app: AppHandle, id: String) -> Result<usize> {
    run_on_blocking_worker(move || {
        let scheduler = app.state::<Scheduler>();
        let _guard = scheduler.lock()?;
        app.state::<AppState>()
            .db
            .tx(|tx| apply_template(tx, &id, Utc::now().timestamp()))
    })
    .await?
}

fn apply_template(conn: &Connection, id: &str, now: i64) -> Result<usize> {
    let raw: String = conn
        .query_row(
            "SELECT definition FROM schedule_templates WHERE id=?",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| other("模板已删除"))?;
    let definition = serde_json::from_str::<PromptDefinition>(&raw)?;
    let next = definition.validate(now)?;
    if next.is_none() && definition.frequency.is_some() {
        return Err(other("请先将模板设为有将来触发时间的规则"));
    }
    Ok(conn.execute(
        "UPDATE session_schedules SET wake_at=NULL,
           next_at=CASE WHEN json_extract(definition,'$.frequency') IS NULL THEN ?2
                        WHEN next_at IS NULL OR json_extract(definition,'$.frequency') IS json_extract(?1,'$.frequency') THEN next_at ELSE ?2 END,
           finished=finished AND json_extract(definition,'$.frequency') IS json_extract(?1,'$.frequency'),
           definition=?1 WHERE template_id=?3",
        params![raw,next,id],
    )?)
}

#[tauri::command]
pub(crate) fn publish_session_schedule(
    state: State<AppState>,
    session_id: String,
    id: String,
    new_template: bool,
) -> Result<()> {
    state.db.tx(|tx| {
        let (raw, source): (String, Option<String>) = tx.query_row(
            "SELECT definition,template_id FROM session_schedules WHERE session_id=? AND id=?",
            params![session_id, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if matches!(
            serde_json::from_str::<Definition>(&raw)?,
            Definition::Heartbeat(_)
        ) {
            return Err(other("心跳没有可保存为模板的提示词"));
        }
        if new_template {
            let template = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO schedule_templates(id,definition) VALUES(?,?)",
                params![template, raw],
            )?;
            tx.execute(
                "UPDATE session_schedules SET template_id=? WHERE id=?",
                params![template, id],
            )?;
        } else {
            require_row(tx.execute(
                "UPDATE schedule_templates SET definition=? WHERE id=?",
                params![raw, source],
            )?)?;
        }
        Ok(())
    })
}

// A single wake can collect multiple occurrences for this session. Do not
// advance a deadline on a poll with no actual wake, or run a manual prompt.
pub(crate) fn collect_wakes(
    c: &Connection,
    session: &str,
    at: i64,
    events: &mut Vec<serde_json::Value>,
) -> Result<()> {
    let mut q=c.prepare("SELECT id,definition,wake_at,next_at FROM session_schedules
        WHERE session_id=?1 AND (wake_at IS NOT NULL OR next_at<=?2) ORDER BY coalesce(wake_at,next_at),id")?;
    let rows = q
        .query_map(params![session, at], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if events.is_empty() && !rows.iter().any(|r| r.2.is_some()) {
        return Ok(());
    }
    for (id, raw, pending, next) in rows {
        let definition: Definition = serde_json::from_str(&raw)?;
        let mut event = match &definition {
            Definition::Heartbeat(_) => {
                if crate::agent::session_agent_id_conn(c, session)?.is_none() {
                    continue;
                }
                serde_json::json!({"type":"heartbeat"})
            }
            Definition::Prompt(p) => serde_json::json!({"type":"schedule","text":p.description}),
        };
        if next.is_some_and(|due| due <= at) {
            let Some(freq) = definition.frequency() else {
                continue;
            };
            let upcoming = freq.next(at)?;
            c.execute("UPDATE session_schedules SET wake_at=NULL,next_at=?1,finished=?1 IS NULL,last_at=?2,last_result='已合并查收' WHERE id=?3",params![upcoming,at,id])?;
        } else {
            c.execute(
                "UPDATE session_schedules SET wake_at=NULL WHERE id=?",
                [&id],
            )?;
        }
        event["schedule_id"] = serde_json::json!(id);
        event["due_at"] = serde_json::json!(pending.or(next));
        events.push(event);
    }
    Ok(())
}
