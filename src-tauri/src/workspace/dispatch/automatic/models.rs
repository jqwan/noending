//! Ordered model selections apply only to automatic work.
//! Quota reads belong to this desktop instance and never contain credentials.
use super::*;
use crate::agent_runtime::{self, quota::Quota, AgentRuntimeOverrides as Runtime};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct DispatchModel {
    pub(super) model: String,
    pub(super) provider: Option<String>,
}

impl DispatchModel {
    pub(super) fn runtime(&self) -> Runtime {
        Runtime {
            model: Some(self.model.clone()),
            provider: self.provider.clone(),
            effort: None,
        }
    }
}

fn setting(tool: AgentTool) -> String {
    format!("dispatch.models.{}", tool.as_str())
}

fn supported(tool: AgentTool) -> Result<()> {
    if tools::SUPPORTED.contains(&tool) {
        Ok(())
    } else {
        Err(other("该工具不支持内嵌派工"))
    }
}

pub(super) fn normalize(tool: AgentTool, item: &mut DispatchModel) -> Result<()> {
    supported(tool)?;
    item.model = item.model.trim().to_owned();
    item.provider = item
        .provider
        .take()
        .map(|v| v.trim().to_owned())
        .filter(|s| !s.is_empty());
    if item.provider.is_some() && tool != AgentTool::Pi {
        return Err(other("只有 Pi 支持指定供应商"));
    }
    for id in std::iter::once(&item.model).chain(item.provider.iter()) {
        if id.is_empty() || id.starts_with('-') || id.chars().any(char::is_control) {
            return Err(other("请输入有效的模型或供应商标识"));
        }
    }
    Ok(())
}

fn disabled_setting(tool: AgentTool) -> String {
    format!("dispatch.disabled_models.{}", tool.as_str())
}

fn read_list(c: &Connection, tool: AgentTool, name: String) -> Result<Vec<DispatchModel>> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key=?", [name], |r| {
            r.get(0)
        })
        .optional()?;
    match raw {
        Some(raw) => {
            let mut models: Vec<DispatchModel> = serde_json::from_str(&raw)?;
            for model in &mut models {
                normalize(tool, model)?;
            }
            Ok(models)
        }
        None => Ok(vec![]),
    }
}

pub(super) fn list(c: &Connection, tool: AgentTool) -> Result<Vec<DispatchModel>> {
    if let Some(rows) = tools::saved(c)? {
        return Ok(rows
            .iter()
            .filter(|r| r.agent == tool && r.enabled)
            .filter_map(|r| r.selected())
            .collect());
    }
    legacy_list(c, tool)
}

pub(super) fn legacy_list(c: &Connection, tool: AgentTool) -> Result<Vec<DispatchModel>> {
    read_list(c, tool, setting(tool))
}

// Pi can spell a provider in the model ID. Without a known provider we
// cannot safely select between a denied and an allowed copy of the same ID.
fn matches_disabled(tool: AgentTool, item: &DispatchModel, id: &DispatchModel) -> bool {
    if item.model == id.model {
        return item.provider.is_none() || id.provider.is_none() || item.provider == id.provider;
    }
    if tool != AgentTool::Pi {
        return false;
    }
    let qualified = |full: &DispatchModel, parts: &DispatchModel| {
        full.provider.is_none()
            && full.model.split_once('/').is_some_and(|(p, m)| {
                m == parts.model
                    && parts
                        .provider
                        .as_deref()
                        .is_none_or(|provider| provider == p)
            })
    };
    qualified(id, item) || qualified(item, id)
}

fn disabled_reason(disabled: &[DispatchModel], tool: AgentTool, raw: &str) -> Option<&'static str> {
    if disabled.is_empty() {
        return None;
    }
    let Some(id) = decode_model(raw) else {
        return Some("model_unverified");
    };
    disabled
        .iter()
        .any(|item| matches_disabled(tool, item, &id))
        .then_some("model_disabled")
}

pub(super) fn matches(tool: AgentTool, item: &DispatchModel, key: &str) -> bool {
    decode_model(key).is_some_and(|id| same_model(tool, item, &id))
}

fn same_model(tool: AgentTool, item: &DispatchModel, id: &DispatchModel) -> bool {
    let qualified = |full: &DispatchModel, parts: &DispatchModel| {
        full.provider.is_none()
            && parts
                .provider
                .as_ref()
                .is_some_and(|provider| full.model == format!("{provider}/{}", parts.model))
    };
    item == id || (tool == AgentTool::Pi && (qualified(item, id) || qualified(id, item)))
}

pub(super) fn policy_block(
    c: &Connection,
    tool: AgentTool,
    key: &str,
) -> Result<Option<&'static str>> {
    let selected = list(c, tool)?;
    if !selected.is_empty() {
        let Some(id) = decode_model(key) else {
            return Ok(Some("model_unverified"));
        };
        // A provider-qualified selection must not admit the same Pi model
        // from another provider or a launch without a verifiable provider.
        let allowed = selected.iter().any(|item| same_model(tool, item, &id));
        return Ok((!allowed).then_some("model_disabled"));
    }
    Ok(disabled_reason(
        &read_list(c, tool, disabled_setting(tool))?,
        tool,
        key,
    ))
}

pub(in crate::workspace::dispatch) fn verify_choice(c: &Connection, d: &Delivery) -> Result<()> {
    let tool = AgentTool::parse(&d.tool).ok_or_else(denied)?;
    let key: String = c.query_row("SELECT model FROM dispatches WHERE id=?", [&d.id], |row| {
        row.get(0)
    })?;
    if !tools::permits(c, tool)? || policy_block(c, tool, &key)?.is_some() {
        return Err(crate::error::AppError::DispatchModelChanged);
    }
    Ok(())
}

pub(super) fn has_exclusions(c: &Connection, tool: AgentTool) -> Result<bool> {
    Ok(!read_list(c, tool, disabled_setting(tool))?.is_empty())
}

pub(super) fn retire_legacy(c: &Connection, tool: AgentTool, preserve: bool) -> Result<()> {
    c.execute("DELETE FROM settings WHERE key=?", [setting(tool)])?;
    if !preserve {
        c.execute("DELETE FROM settings WHERE key=?", [disabled_setting(tool)])?;
    }
    Ok(())
}

pub(super) fn invalidate_pi(db: &Db) {
    let mut samples = db.model_cache.samples.lock().unwrap();
    if let Some(pi) = samples.get_mut(AgentTool::Pi.as_str()) {
        // Keep a single probe in flight, but discard its obsolete result.
        pi.invalidated = pi.refreshing;
        pi.checked_at = None;
        pi.readiness.clear();
    }
}

pub(crate) fn key(tool: AgentTool, r: &Runtime) -> String {
    availability::key(tool, r.provider.as_deref(), r.model.as_deref())
}

fn options(db: &Db, tool: AgentTool, models: &[DispatchModel]) -> Result<Vec<Runtime>> {
    if models.is_empty() {
        return Ok(vec![agent_runtime::runtime_overrides_for_launch(db, tool)?]);
    }
    Ok(models.iter().map(DispatchModel::runtime).collect())
}

#[derive(Clone, Default)]
struct Sample {
    rows: Vec<Quota>,
    readiness: BTreeMap<String, bool>,
    checked_at: Option<i64>,
    note: Option<&'static str>,
    refreshing: bool,
    invalidated: bool,
}

#[derive(Default)]
pub(crate) struct Cache {
    history: Mutex<BTreeMap<String, History>>,
    samples: Mutex<BTreeMap<&'static str, Sample>>,
    success: Mutex<BTreeMap<String, i64>>,
}

const FRESH: i64 = 120;
fn now_s() -> i64 {
    chrono::Utc::now().timestamp()
}
fn probeable(tool: AgentTool) -> bool {
    matches!(
        tool,
        AgentTool::Codex | AgentTool::Antigravity | AgentTool::Pi
    )
}

impl Cache {
    fn sample(&self, tool: AgentTool) -> Sample {
        self.samples
            .lock()
            .unwrap()
            .get(tool.as_str())
            .cloned()
            .unwrap_or_default()
    }
    pub(super) fn observed(&self, key: &str, succeeded: bool) {
        let mut success = self.success.lock().unwrap();
        let now = now_s();
        success.retain(|_, at| *at > now - FRESH);
        if succeeded {
            success.insert(key.into(), now);
        } else {
            success.remove(key);
        }
    }
    fn begin(&self, tool: AgentTool, force: bool) -> bool {
        let mut all = self.samples.lock().unwrap();
        let sample = all.entry(tool.as_str()).or_default();
        if sample.refreshing
            || (!force
                && sample
                    .checked_at
                    .is_some_and(|at| (0..FRESH).contains(&(now_s() - at))))
        {
            return false;
        }
        sample.refreshing = true;
        true
    }
}

fn probe(db: &Db, tool: AgentTool) {
    // No DB or cache lock while a native process is in flight.
    let mut snapshot = Sample::default();
    if tool == AgentTool::Pi {
        let configured = list(&db.read(), tool);
        if let Ok(choices) = configured.and_then(|models| options(db, tool, &models)) {
            let ready = agent_runtime::quota::pi_readiness(db, &choices);
            for (runtime, result) in choices.iter().zip(ready) {
                if let Some(ready) = result {
                    snapshot.readiness.insert(key(tool, runtime), ready);
                }
            }
        }
    } else {
        match agent_runtime::quota::read(db, tool) {
            Ok(rows) if !rows.is_empty() => snapshot.rows = rows,
            Ok(_) => snapshot.note = Some("当前配置未提供额度"),
            Err(_) => snapshot.note = Some("额度读取失败，按运行反馈判断"),
        }
    }
    snapshot.checked_at = Some(now_s());
    let mut samples = db.model_cache.samples.lock().unwrap();
    if let Some(sample) = samples.get_mut(tool.as_str()) {
        *sample = if sample.invalidated {
            Sample::default()
        } else {
            snapshot
        };
    }
}

// The scheduler polls every two seconds. Defer just this unbound order until
// the first bounded probe returns. Other work and monitoring stay responsive.
pub(super) fn refreshing(app: &AppHandle, db: &Arc<Db>, tool: AgentTool) -> bool {
    if !probeable(tool) {
        return false;
    }
    if db.model_cache.begin(tool, false) {
        let client = Arc::clone(db);
        let app = app.clone();
        if std::thread::Builder::new()
            .name("dispatch-quota".into())
            .spawn(move || {
                probe(&client, tool);
                notify(&app, tool);
            })
            .is_err()
        {
            db.model_cache.samples.lock().unwrap().remove(tool.as_str());
            return false;
        }
        return true;
    }
    db.model_cache.sample(tool).refreshing
}

// Only an observed successful turn proves that a model worked. A positive
// account check or a matching catalog entry with auth only proves readiness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    Available,
    Ready,
    Unknown,
    Unavailable,
}

fn evidence(db: &Db, tool: AgentTool, key: &str) -> State {
    let now = now_s();
    let success = db
        .model_cache
        .success
        .lock()
        .unwrap()
        .get(key)
        .copied()
        .filter(|at| (0..FRESH).contains(&(now - at)));
    let samples = db.model_cache.samples.lock().unwrap();
    let sample = samples.get(tool.as_str()).filter(|s| {
        s.checked_at
            .is_some_and(|at| (0..FRESH).contains(&(now - at)))
    });
    let mut ready = false;
    if let Some(s) = sample {
        if success > s.checked_at {
            return State::Available;
        }
        match s.readiness.get(key) {
            Some(false) => return State::Unavailable,
            Some(true) => ready = true,
            None => {}
        }
        for q in &s.rows {
            if q.reset_at.is_some_and(|at| at <= now) {
                continue;
            }
            if availability::key(tool, None, q.model.as_deref()) != key {
                continue;
            }
            // AGY reports a shared balance without identifying the default
            // model. It supports a readiness hint, never proof of success.
            match q.allowed {
                Some(false) => return State::Unavailable,
                Some(true) => ready = true,
                None if tool == AgentTool::Antigravity && q.model.is_none() => {
                    ready |= q.remaining_percent.is_some_and(|p| p > 0.0)
                        || q.remaining_count.is_some_and(|n| n > 0);
                }
                None => {}
            }
        }
    }
    if success.is_some() {
        State::Available
    } else if ready {
        State::Ready
    } else {
        State::Unknown
    }
}

impl State {
    fn block(self, tool: AgentTool) -> Option<&'static str> {
        (self == Self::Unavailable).then_some(if tool == AgentTool::Pi {
            "provider_auth_blocked"
        } else {
            "model_blocked"
        })
    }
}
pub(super) fn quota_block(db: &Db, tool: AgentTool, key: &str) -> Option<&'static str> {
    evidence(db, tool, key).block(tool)
}

pub(super) fn reason(db: &Db, tool: AgentTool, key: &str) -> Result<Option<&'static str>> {
    Ok(availability_reason(&db.read(), tool, key)?.or_else(|| quota_block(db, tool, key)))
}

// New sessions and replacements take the first usable model in user order.
// Keep a blocked first choice if all fail, so the wait path reports its cause.
fn evaluated(
    db: &Db,
    tool: AgentTool,
    models: &[DispatchModel],
) -> Result<Vec<(Runtime, State, Option<&'static str>)>> {
    let runtimes = options(db, tool, models)?;
    let c = db.read();
    let common = tool_block(&c, tool)?;
    let disabled = if models.is_empty() {
        read_list(&c, tool, disabled_setting(tool))?
    } else {
        vec![]
    };
    runtimes
        .into_iter()
        .map(|runtime| {
            let k = key(tool, &runtime);
            let evidence = evidence(db, tool, &k);
            let block = common
                .or_else(|| disabled_reason(&disabled, tool, &k))
                .or(model_fault(&c, &k)?)
                .or_else(|| evidence.block(tool));
            let state = if block.is_some() {
                State::Unavailable
            } else {
                evidence
            };
            Ok((runtime, state, block))
        })
        .collect()
}
pub(crate) fn preferred(db: &Db, tool: AgentTool) -> Result<Runtime> {
    let choices = list(&db.read(), tool)?;
    evaluated(db, tool, &choices)?
        .into_iter()
        .min_by_key(|(_, _, block)| block.is_some())
        .map(|(runtime, _, _)| runtime)
        .ok_or_else(denied)
}
fn report(db: &Db, agent: AgentTool) -> Result<Value> {
    let models = list(&db.read(), agent)?;
    let enabled = tools::permits(&db.read(), agent)?;
    let choices: Vec<_> = evaluated(db, agent, &models)?
        .into_iter()
        .map(|(runtime, state, block)| {
            json!({
                "model":runtime.model, "provider":runtime.provider, "state":state,
                "reason":block.map(status::reason)
            })
        })
        .collect();
    let s = db.model_cache.sample(agent);
    let note = match agent {
        AgentTool::ClaudeCode => Some("按运行反馈判断，额度可在工具内用 /usage 查看"),
        _ if s.refreshing => Some("正在刷新额度"),
        _ if s
            .checked_at
            .is_some_and(|at| !(0..FRESH).contains(&(now_s() - at))) =>
        {
            Some("额度快照已过期")
        }
        AgentTool::Pi if s.readiness.is_empty() => Some("未确认供应商认证，按运行反馈判断"),
        AgentTool::Pi => Some("已核对模型目录和供应商认证，无统一额度"),
        _ => s.note,
    };
    Ok(json!({
        "agent":agent, "enabled":enabled, "refreshing":s.refreshing, "choices":choices,
        "quotas":s.rows, "checked_at":s.checked_at, "note":note
    }))
}

pub(crate) fn notify(app: &AppHandle, agent: AgentTool) {
    use tauri::Emitter;
    let _ = app.emit("model-availability-changed", agent);
}

#[tauri::command]
pub(crate) async fn get_model_availability(
    state: tauri::State<'_, crate::commands::AppState>,
    agent: AgentTool,
    refresh: bool,
) -> Result<Value> {
    supported(agent)?;
    let db = state.db.clone();
    crate::commands::run_on_blocking_worker(move || {
        if probeable(agent) && db.model_cache.begin(agent, refresh) {
            probe(&db, agent);
        }
        report(&db, agent)
    })
    .await?
}

// Only an unattempted automatic order may release its recipient. Keep the
// original letter, round and retry budget; a model change is not a worker fault.
pub(crate) fn reselect_if_needed(
    db: &Db,
    d: &Delivery,
    registry: &TerminalRegistry,
) -> Result<bool> {
    if !d.automatic || (d.resumed && !d.resume_without_prompt()) {
        return Ok(false);
    }
    let tool = AgentTool::parse(&d.tool).ok_or_else(denied)?;
    let current = if let Some(live) = registry.for_session(&d.target_session_id) {
        live_key(db, registry, &live)?.unwrap_or_default()
    } else if d.resumed {
        // The existing readiness path owns an unbound or stopped process.
        return Ok(false);
    } else {
        key(
            tool,
            &for_session(db, tool, &d.target_session_id, &d.native_id)?,
        )
    };
    // A promptless resume already owns a terminal. Only an explicit policy
    // change may release it here, never a transient readiness failure.
    if d.resumed {
        let c = db.read();
        if tools::permits(&c, tool)? && policy_block(&c, tool, &current)?.is_none() {
            return Ok(false);
        }
    } else if still_selected(db, d, &current)? && reason(db, tool, &current)?.is_none() {
        return Ok(false);
    }
    release_unattempted(db, d)
}

pub(crate) fn release_unattempted(db: &Db, d: &Delivery) -> Result<bool> {
    db.tx(|c|{
        if c.execute("UPDATE dispatches SET target_session_id='',tool='',native_id='',path_id='',terminal_id=NULL,
            model='',resumed=0,issue='',reason='',updated_at=?4
            WHERE id=?1 AND target_session_id=?2 AND message_id=?3 AND active=1 AND selection IS NOT NULL
              AND resumed=?5 AND accepted_at IS NULL AND attempted_at IS NULL AND delivery='queued' AND NOT EXISTS(SELECT 1 FROM mailbox_messages WHERE reply_to=dispatches.message_id AND dispatch_late=0)",
            params![d.id,d.target_session_id,d.message_id,now(),d.resumed])?==0 {return Ok(false)}
        if c.execute("UPDATE mailbox_messages SET recipient_session_id=NULL WHERE id=? AND recipient_session_id=? AND reply_to IS NULL AND read_at IS NULL",
            params![d.message_id,d.target_session_id])?!=1 {return Err(denied())}
        record(c,&d.id,"dispatch_delivery")?;
        Ok(true)
    })
}

// If a model changed after selection, rank the whole project again. The
// next allowed model for this tool may be behind another tool or session.
fn still_selected(db: &Db, d: &Delivery, key: &str) -> Result<bool> {
    Ok(db.read().query_row(
        "SELECT EXISTS(SELECT 1 FROM dispatches WHERE id=?1 AND target_session_id=?2
         AND message_id=?3 AND model=?4 AND active=1 AND delivery='queued' AND selection IS NOT NULL
         AND attempted_at IS NULL AND resumed=0)",
        params![d.id, d.target_session_id, d.message_id, key],
        |r| r.get(0),
    )?)
}

pub(crate) fn resume(db: &Db, d: &Delivery) -> Result<Runtime> {
    let tool = AgentTool::parse(&d.tool).ok_or_else(denied)?;
    let runtime = for_session(db, tool, &d.target_session_id, &d.native_id)?;
    let chosen = key(tool, &runtime);
    if !still_selected(db, d, &chosen)? || reason(db, tool, &chosen)?.is_some() {
        return Err(crate::error::AppError::DispatchModelChanged);
    }
    Ok(runtime)
}

fn decode_model(raw: &str) -> Option<DispatchModel> {
    let (agent, rest) = raw.split_once(':')?;
    AgentTool::parse(agent)?;
    let (provider, model) = rest.split_once(':')?;
    if model.is_empty() || model.contains(':') {
        return None;
    }
    let decode = |v: &str| {
        url::form_urlencoded::parse(v.as_bytes())
            .next()
            .map(|(s, _)| s.into_owned())
    };
    Some(DispatchModel {
        model: decode(model)?,
        provider: decode(provider),
    })
}

pub(crate) fn label(raw: &str) -> Option<String> {
    let id = decode_model(raw)?;
    Some(match id.provider {
        Some(p) => format!("{p}/{}", id.model),
        None => id.model,
    })
}

// History is advisory. Cache only the model and source version, never the
// transcript. Ingestion advances the cursor even on model-only changes.
struct History {
    agent: AgentTool,
    native: String,
    path: String,
    cursor: crate::domain::SourceCursor,
    key: Option<String>,
}

impl Cache {
    // Refresh on an actual history change, outside the ingestion transaction.
    // Older sessions not yet touched by ingestion are filled on first use.
    pub(crate) fn synced(
        &self,
        s: &crate::domain::Session,
        src: &crate::domain::SourceCursorUpdate,
    ) {
        if !tools::SUPPORTED.contains(&s.agent)
            || (s.source_file_identity == src.file_identity
                && s.source_generation == src.generation
                && s.source_byte_offset == src.byte_offset
                && s.source_prefix_hash == src.prefix_hash
                && s.source_mtime == src.mtime
                && s.source_last_seen_size == src.last_seen_size)
        {
            return;
        }
        self.read_history(
            s,
            crate::domain::SourceCursor {
                source_file_identity: src.file_identity.clone(),
                generation: src.generation,
                byte_offset: src.byte_offset,
                last_seen_size: src.last_seen_size,
                mtime: src.mtime,
                prefix_hash: src.prefix_hash.clone(),
                identity_tail_hash: String::new(),
            },
        );
    }

    fn cached(
        &self,
        s: &crate::domain::Session,
        cursor: &crate::domain::SourceCursor,
    ) -> Option<Option<String>> {
        let cache = self.history.lock().unwrap();
        let entry = cache.get(&s.id)?;
        (entry.agent == s.agent
            && entry.native == s.root_native_session_id
            && entry.path == s.source_path
            && entry.cursor == *cursor)
            .then(|| entry.key.clone())
    }

    fn read_history(
        &self,
        s: &crate::domain::Session,
        mut cursor: crate::domain::SourceCursor,
    ) -> Option<String> {
        cursor.identity_tail_hash.clear();
        if let Some(value) = self.cached(s, &cursor) {
            return value;
        }
        let value = crate::adapters::session_model(
            s.agent,
            std::path::Path::new(&s.source_path),
            &s.root_native_session_id,
        )
        .filter(|r| r.model.is_some())
        .map(|r| key(s.agent, &r));
        let mut entries = self.history.lock().unwrap();
        if entries.len() >= 4096 {
            entries.clear();
        }
        entries.insert(
            s.id.clone(),
            History {
                agent: s.agent,
                native: s.root_native_session_id.clone(),
                path: s.source_path.clone(),
                cursor,
                key: value.clone(),
            },
        );
        value
    }
}

// Directory queries must not scan native transcripts or probe providers.
pub(crate) fn last_known(db: &Db, s: &crate::domain::Session) -> Option<String> {
    let mut cursor = s.source_cursor();
    cursor.identity_tail_hash.clear();
    let model = db.model_cache.cached(s, &cursor).flatten().or_else(|| {
        agent_runtime::store::last_launch(db, &s.id, &s.root_native_session_id, s.agent)
            .ok()
            .flatten()
    })?;
    label(&model)
}

pub(super) fn history(db: &Db, s: &crate::domain::Session) -> Option<String> {
    db.model_cache.read_history(s, s.source_cursor())
}

pub(crate) fn live_key(
    db: &Db,
    registry: &TerminalRegistry,
    t: &crate::terminal::TerminalSummary,
) -> Result<Option<String>> {
    if let Some(selected) = t.selected_model_key() {
        return Ok(Some(selected));
    }
    let launched = registry.launch_runtime(&t.terminal_id);
    let Some(id) = &t.session_id else {
        return Ok(launched);
    };
    if let Some(s) = db.get_session(id)? {
        // An old turn must not undo an explicit model override at resume.
        let after_launch = s
            .last_activity_at
            .as_deref()
            .and_then(|a| chrono::DateTime::parse_from_rfc3339(a).ok())
            .zip(chrono::DateTime::parse_from_rfc3339(&t.created_at).ok())
            .is_some_and(|(a, b)| a >= b);
        if s.agent == t.agent && after_launch {
            if let Some(k) = history(db, &s) {
                return Ok(Some(k));
            }
        }
    }
    Ok(t.turn_model()
        .map(|(model, provider)| availability::key(t.agent, provider, Some(model)))
        .or(launched))
}

pub(super) fn resume_choice(db: &Db, s: &crate::domain::Session) -> Result<(Runtime, bool)> {
    let tool = s.agent;
    let native = &s.root_native_session_id;
    let selected = list(&db.read(), tool)?;
    let last = agent_runtime::store::last_launch(db, &s.id, native, tool)?;
    let observed = history(db, s);
    let original = observed.as_ref().or(last.as_ref());
    if let Some(raw) = original {
        // Never turn an arbitrary string in a transcript into a launch flag.
        // Explicit choices use the configured spelling (including Pi provider).
        if let Some(m) = selected.iter().find(|m| matches(tool, m, raw)) {
            let runtime = m.runtime();
            let explicit = key(tool, &runtime);
            if reason(db, tool, &explicit)?.is_none()
                && (explicit == *raw || reason(db, tool, raw)?.is_none())
            {
                return Ok((runtime, false));
            }
        } else if selected.is_empty() && last.as_ref() == Some(raw) {
            if let Some(mut m) = decode_model(raw) {
                if normalize(tool, &mut m).is_ok() && reason(db, tool, raw)?.is_none() {
                    return Ok((m.runtime(), false));
                }
            }
        }
    }
    Ok((preferred(db, tool)?, !selected.is_empty()))
}

fn for_session(db: &Db, tool: AgentTool, session: &str, native: &str) -> Result<Runtime> {
    let row = db
        .get_session(session)?
        .filter(|s| s.agent == tool && s.root_native_session_id == native)
        .ok_or_else(denied)?;
    Ok(resume_choice(db, &row)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::dispatch;
    const TOOL: AgentTool = AgentTool::Codex;

    fn candidate(m: &str) -> DispatchModel {
        DispatchModel {
            model: m.into(),
            provider: None,
        }
    }
    fn configure(db: &Db, models: &[DispatchModel]) {
        db.set_setting(&setting(TOOL), &serde_json::to_string(models).unwrap())
            .unwrap();
    }

    #[test]
    fn stale_checks_coalesce_and_manual_refresh_bypasses_only_the_age_limit() {
        let cache = Cache::default();
        let at = |age| {
            cache.samples.lock().unwrap().insert(
                TOOL.as_str(),
                Sample {
                    checked_at: Some(now_s() - age),
                    ..Default::default()
                },
            );
        };
        assert!(cache.begin(TOOL, false));
        assert!(!cache.begin(TOOL, true));
        at(0);
        assert!(!cache.begin(TOOL, false));
        assert!(cache.begin(TOOL, true));
        at(FRESH);
        assert!(cache.begin(TOOL, false));
        assert!(!cache.begin(TOOL, false));
    }

    #[test]
    fn only_antigravity_default_uses_a_fresh_positive_shared_balance() {
        use AgentTool::{Antigravity, Codex};
        let (_dir, db, _) = dispatch::tests::fixture();
        let check = |tool: AgentTool, row: &Quota, age: i64| {
            let sample = Sample {
                checked_at: Some(now_s() - age),
                rows: vec![row.clone()],
                ..Default::default()
            };
            db.model_cache
                .samples
                .lock()
                .unwrap()
                .insert(tool.as_str(), sample);
            report(&db, tool).unwrap()["choices"][0]["state"].clone()
        };
        let mut row = Quota {
            remaining_percent: Some(100.0),
            ..Default::default()
        };
        assert_eq!(check(Codex, &row, 0), "unknown");
        assert_eq!(check(Antigravity, &row, 0), "ready");
        assert_eq!(
            evidence(&db, Antigravity, "antigravity::custom"),
            State::Unknown
        );
        assert_eq!(check(Antigravity, &row, FRESH + 1), "unknown");
        row.reset_at = Some(now_s());
        assert_eq!(check(Antigravity, &row, 0), "unknown");
        row.reset_at = None;
        row.remaining_percent = Some(0.0);
        assert_eq!(check(Antigravity, &row, 0), "unknown");
        row.allowed = Some(true);
        assert_eq!(check(Codex, &row, 0), "ready");

        let mut units = Quota {
            remaining_count: Some(1),
            ..Default::default()
        };
        assert_eq!(check(Antigravity, &units, 0), "ready");
        units.allowed = Some(false);
        for tool in [Codex, Antigravity] {
            assert_eq!(check(tool, &units, 0), "unavailable");
            assert_eq!(check(tool, &units, FRESH + 1), "unknown");
        }
        units.model = Some("custom".into());
        assert_eq!(check(Antigravity, &units, 0), "unknown");
        assert_eq!(
            evidence(&db, Antigravity, "antigravity::custom"),
            State::Unavailable
        );
    }

    #[test]
    fn antigravity_default_accepts_verified_feedback_without_affecting_named_models() {
        use availability::{Fault, Observation};
        let (_dir, db, _) = dispatch::tests::fixture();
        let tool = AgentTool::Antigravity;
        db.write()
            .execute(
                "UPDATE sessions SET agent_tool='antigravity' WHERE id='x'",
                [],
            )
            .unwrap();
        let key = availability::key(tool, None, None);
        let observe = |native, signal: Observation| {
            observe_runtime(
                &db,
                "x",
                "test",
                signal.with_launch(Some(native), Some(&key)),
            )
            .unwrap();
        };
        let state = || report(&db, tool).unwrap()["choices"][0]["state"].clone();
        observe("stale", Observation::Success);
        assert_eq!(state(), "unknown");
        for fault in [Fault::Limit, Fault::Auth] {
            observe("nx", Observation::Failure(fault));
            assert_eq!(state(), "unavailable");
            assert_eq!(reason(&db, tool, "antigravity::custom").unwrap(), None);
            observe("nx", Observation::Success);
            assert_eq!(state(), "available");
        }
    }

    #[test]
    fn automatic_resume_preserves_only_eligible_launch_models() {
        use crate::agent_runtime::store::remember_launch;
        let (_dir, db, _) = dispatch::tests::fixture();
        let resume_key = || key(TOOL, &for_session(&db, TOOL, "x", "nx").unwrap());
        remember_launch(&db, "x", "nx", TOOL, "codex::legacy");
        assert_eq!(resume_key(), "codex::legacy");
        configure(&db, &[candidate("first"), candidate("second")]);
        assert_eq!(resume_key(), "codex::first");
        assert_eq!(
            reason(&db, TOOL, "codex::legacy").unwrap(),
            Some("model_disabled")
        );
        assert_eq!(
            reason(&db, TOOL, "codex::").unwrap(),
            Some("model_unverified")
        );
        remember_launch(&db, "x", "nx", TOOL, "codex::second");
        assert_eq!(resume_key(), "codex::second");
        assert_eq!(model(&db, TOOL).unwrap(), "codex::first");
        availability::record(&db.write(), "codex::second", availability::Fault::Limit).unwrap();
        assert_eq!(resume_key(), "codex::first");
        availability::clear(&db.write(), "codex::second").unwrap();
        configure(&db, &[candidate("first")]);
        assert_eq!(resume_key(), "codex::first");
    }

    #[test]
    fn synced_native_selection_supersedes_launch_and_never_crosses_sources() {
        let (dir, db, _) = dispatch::tests::fixture();
        let path = dir.path().join("rollout.jsonl");
        let write = |m: &str| {
            std::fs::write(
                &path,
                format!(
                    "{}\n{}\n",
                    json!({"type":"session_meta","payload":{"id":"nx"}}),
                    json!({"type":"turn_context","payload":{"model":m}})
                ),
            )
            .unwrap()
        };
        write("second");
        db.write()
            .execute(
                "UPDATE sessions SET source_path=? WHERE id='x'",
                [path.to_str().unwrap()],
            )
            .unwrap();
        agent_runtime::store::remember_launch(&db, "x", "nx", TOOL, "codex::first");
        configure(&db, &[candidate("first"), candidate("second")]);
        let mut s = db.get_session("x").unwrap().unwrap();
        let (runtime, changed) = resume_choice(&db, &s).unwrap();
        assert_eq!(runtime.model.as_deref(), Some("second"));
        assert!(!changed);
        write("retired");
        let source = crate::domain::SourceCursorUpdate {
            byte_offset: 42,
            ..Default::default()
        };
        db.model_cache.synced(&s, &source);
        s.source_byte_offset = 42;
        assert_eq!(history(&db, &s).as_deref(), Some("codex::retired"));
        let (runtime, changed) = resume_choice(&db, &s).unwrap();
        assert!(changed);
        assert_eq!(runtime.model.as_deref(), Some("first"));
        s.root_native_session_id = "replaced".into();
        assert_eq!(history(&db, &s), None);
        assert!(resume_choice(&db, &s).unwrap().1);
    }

    #[test]
    fn pi_selection_respects_provider_and_retains_existing_default_exclusions_until_replaced() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let pi = AgentTool::Pi;
        let named = |p: &str| DispatchModel {
            model: "vendor:x".into(),
            provider: Some(p.into()),
        };
        let a = named("a");
        let b = named("b");
        assert!(normalize(TOOL, &mut a.clone()).is_err());
        let blocked = availability::key(pi, Some("a"), Some("vendor:x"));
        let chosen = availability::key(pi, Some("b"), Some("vendor:x"));
        assert_eq!(label(&blocked).as_deref(), Some("a/vendor:x"));
        db.set_setting(&disabled_setting(pi), &serde_json::to_string(&[a]).unwrap())
            .unwrap();
        assert_eq!(reason(&db, pi, "pi::").unwrap(), Some("model_unverified"));
        assert_eq!(reason(&db, pi, &blocked).unwrap(), Some("model_disabled"));
        db.tx(|c| retire_legacy(c, pi, false)).unwrap();
        db.set_setting(&setting(pi), &serde_json::to_string(&[b]).unwrap())
            .unwrap();
        assert!(!has_exclusions(&db.read(), pi).unwrap());
        assert_eq!(model(&db, pi).unwrap(), chosen);
        assert_eq!(reason(&db, pi, &blocked).unwrap(), Some("model_disabled"));
        assert_eq!(
            reason(&db, pi, &availability::key(pi, None, Some("vendor:x"))).unwrap(),
            Some("model_disabled")
        );
        assert_eq!(
            reason(&db, pi, &availability::key(pi, None, Some("b/vendor:x"))).unwrap(),
            None
        );
    }

    #[test]
    fn pi_readiness_stays_with_the_model_and_tool_preference_is_separate() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let tool = AgentTool::Pi;
        db.set_setting(
            &setting(tool),
            &serde_json::to_string(&[candidate("one"), candidate("two")]).unwrap(),
        )
        .unwrap();
        db.model_cache.samples.lock().unwrap().insert(
            "pi",
            Sample {
                readiness: BTreeMap::from([("pi::one".into(), false), ("pi::two".into(), true)]),
                checked_at: Some(now_s()),
                ..Default::default()
            },
        );
        assert_eq!(model(&db, tool).unwrap(), "pi::two");
        assert_eq!(
            reason(&db, tool, "pi::one").unwrap(),
            Some("provider_auth_blocked")
        );
        db.set_setting("dispatch.tools", r#"["codex"]"#).unwrap();
        assert_eq!(
            reason(&db, tool, "pi::two").unwrap(),
            Some("tool_not_allowed")
        );
        assert_eq!(report(&db, tool).unwrap()["choices"][1]["state"], "ready");
    }

    #[test]
    fn automatic_resume_rechecks_choices_before_claim_without_resending_or_banning() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let result=task_space::write(&db,Some("s"),"task_assign",&json!({"task_id":"t","assignments":[{"instruction":"check","item_id":"i","project_id":"p"}]}),&new_id()).unwrap();
        test_bind(
            &db,
            result["assignments"][0]["message_id"].as_str().unwrap(),
            "x",
        )
        .unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        configure(&db, &[candidate("first"), candidate("second")]);
        availability::record(&db.write(), "codex::first", availability::Fault::Limit).unwrap();
        let registry = TerminalRegistry::new(None);
        assert!(matches!(
            resume(&db, &d),
            Err(crate::error::AppError::DispatchModelChanged)
        ));
        assert!(reselect_if_needed(&db, &d, &registry).unwrap());
        db.tx(|c| Order::load(c, &d.id)?.bind(c, "x", None, "codex::second"))
            .unwrap();
        assert!(!reselect_if_needed(&db, &d, &registry).unwrap());
        assert_eq!(resume(&db, &d).unwrap().model.as_deref(), Some("second"));
        availability::record(&db.write(), "codex::second", availability::Fault::Limit).unwrap();
        assert!(reselect_if_needed(&db, &d, &registry).unwrap());
        assert!(!reselect_if_needed(&db, &d, &registry).unwrap());
        let c = db.read();
        assert!(c.query_row("SELECT attempt=1 AND attempted_at IS NULL AND target_session_id='' AND (SELECT recipient_session_id IS NULL FROM mailbox_messages WHERE id=dispatches.message_id) FROM dispatches WHERE id=?", [&d.id],|r|r.get::<_,bool>(0)).unwrap());
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM dispatch_exclusions WHERE kind='session'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        drop(c);
        availability::clear(&db.write(), "codex::first").unwrap();
        db.tx(|c| Order::load(c, &d.id)?.bind(c, "x", None, "codex::first"))
            .unwrap();
        configure(&db, &[candidate("second")]);
        assert!(dispatch::reserve_native_resume(&db, &d).is_err());
        assert!(matches!(
            dispatch::claim(&db, &d, true),
            Err(crate::error::AppError::DispatchModelChanged)
        ));
        assert!(release_unattempted(&db, &d).unwrap());
        configure(&db, &[]);
        db.tx(|c| Order::load(c, &d.id)?.bind(c, "x", None, "codex::first"))
            .unwrap();
        dispatch::claim(&db, &d, true).unwrap();
        availability::record(&db.write(), "codex::first", availability::Fault::Limit).unwrap();
        assert!(!reselect_if_needed(&db, &d, &registry).unwrap());
        assert!(!release_unattempted(&db, &d).unwrap());
    }
}
