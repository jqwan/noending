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
    model: String,
    provider: Option<String>,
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

fn normalize(tool: AgentTool, mut models: Vec<DispatchModel>) -> Result<Vec<DispatchModel>> {
    supported(tool)?;
    let mut seen = BTreeSet::new();
    for item in &mut models {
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
        if !seen.insert((item.provider.clone(), item.model.clone())) {
            return Err(other("请移除重复的候选模型"));
        }
    }
    Ok(models)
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
        Some(raw) => normalize(tool, serde_json::from_str(&raw)?),
        None => Ok(vec![]),
    }
}

pub(super) fn list(c: &Connection, tool: AgentTool) -> Result<Vec<DispatchModel>> {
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
        let qualified = |full: &DispatchModel, parts: &DispatchModel| {
            full.provider.is_none()
                && parts
                    .provider
                    .as_ref()
                    .is_some_and(|provider| full.model == format!("{provider}/{}", parts.model))
        };
        let allowed = selected.iter().any(|item| {
            *item == id || (tool == AgentTool::Pi && (qualified(item, &id) || qualified(&id, item)))
        });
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

pub(super) fn save(
    c: &Connection,
    tool: AgentTool,
    models: Vec<DispatchModel>,
    preserve_exclusions: bool,
) -> Result<()> {
    let models = normalize(tool, models)?;
    if !models.is_empty() || !preserve_exclusions {
        c.execute("DELETE FROM settings WHERE key=?", [disabled_setting(tool)])?;
    }
    if models.is_empty() {
        c.execute("DELETE FROM settings WHERE key=?", [setting(tool)])?;
    } else {
        c.execute(
            "INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![setting(tool), serde_json::to_string(&models)?],
        )?;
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
    Ok(models
        .iter()
        .map(|m| Runtime {
            model: Some(m.model.clone()),
            provider: m.provider.clone(),
            effort: None,
        })
        .collect())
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
        registry
            .launch_runtime(&live.terminal_id)
            .unwrap_or_default()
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
    } else if reason(db, tool, &current)?.is_none() {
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

pub(crate) fn resume(db: &Db, d: &Delivery) -> Result<Runtime> {
    let tool = AgentTool::parse(&d.tool).ok_or_else(denied)?;
    let runtime = for_session(db, tool, &d.target_session_id, &d.native_id)?;
    let chosen = key(tool, &runtime);
    if reason(db, tool, &chosen)?.is_some() {
        return Err(crate::error::AppError::DispatchModelChanged);
    }
    if db.write().execute("UPDATE dispatches SET model=?1 WHERE id=?2 AND target_session_id=?3 AND message_id=?4
        AND selection IS NOT NULL AND delivery='queued' AND attempted_at IS NULL AND active=1 AND resumed=0",
        params![chosen,d.id,d.target_session_id,d.message_id])?!=1{return Err(denied());}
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

/// A launch is only a hint for the same native session. Never infer a model
/// from conversation text or force an unknown default over an explicit choice.
pub(super) fn for_session(
    db: &Db,
    tool: AgentTool,
    session: &str,
    native: &str,
) -> Result<Runtime> {
    if let Some(raw) = agent_runtime::store::last_launch(db, session, native, tool)? {
        if let Some(m) = decode_model(&raw) {
            if reason(db, tool, &raw)?.is_none() && normalize(tool, vec![m.clone()]).is_ok() {
                return Ok(Runtime {
                    model: Some(m.model),
                    provider: m.provider,
                    effort: None,
                });
            }
        }
    }
    preferred(db, tool)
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
        db.tx(|c| save(c, TOOL, models.to_vec(), false)).unwrap();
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
    fn pi_selection_respects_provider_and_retains_existing_default_exclusions_until_replaced() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let pi = AgentTool::Pi;
        let named = |p: &str| DispatchModel {
            model: "vendor:x".into(),
            provider: Some(p.into()),
        };
        let a = named("a");
        let b = named("b");
        assert!(normalize(TOOL, vec![a.clone()]).is_err());
        assert!(normalize(pi, vec![a.clone(), named(" a ")]).is_err());
        let blocked = availability::key(pi, Some("a"), Some("vendor:x"));
        let chosen = availability::key(pi, Some("b"), Some("vendor:x"));
        assert_eq!(label(&blocked).as_deref(), Some("a/vendor:x"));
        db.set_setting(&disabled_setting(pi), &serde_json::to_string(&[a]).unwrap())
            .unwrap();
        db.tx(|c| save(c, pi, vec![], true)).unwrap();
        assert_eq!(reason(&db, pi, "pi::").unwrap(), Some("model_unverified"));
        assert_eq!(reason(&db, pi, &blocked).unwrap(), Some("model_disabled"));
        db.tx(|c| save(c, pi, vec![b], false)).unwrap();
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
        db.tx(|c| save(c, tool, vec![candidate("one"), candidate("two")], false))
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
        assert_eq!(resume(&db, &d).unwrap().model.as_deref(), Some("second"));
        let registry = TerminalRegistry::new(None);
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
