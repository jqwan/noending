//! Candidate models are ordered per tool. Only the preferences persist.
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

fn list(c: &Connection, tool: AgentTool) -> Result<Vec<DispatchModel>> {
    let raw: Option<String> = c
        .query_row(
            "SELECT value FROM settings WHERE key=?",
            [setting(tool)],
            |r| r.get(0),
        )
        .optional()?;
    match raw {
        Some(raw) => normalize(tool, serde_json::from_str(&raw)?),
        None => Ok(vec![]),
    }
}

pub(super) fn permits(c: &Connection, tool: AgentTool, key: &str) -> Result<bool> {
    let items = list(c, tool)?;
    Ok(items.is_empty()
        || items
            .iter()
            .any(|m| availability::key(tool, m.provider.as_deref(), Some(&m.model)) == key))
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
        *sample = snapshot;
    }
}

// The scheduler polls every two seconds. Defer just this unbound order until
// the first bounded probe returns. Other work and monitoring stay responsive.
pub(super) fn refreshing(db: &Arc<Db>, tool: AgentTool) -> bool {
    if !probeable(tool) {
        return false;
    }
    if db.model_cache.begin(tool, false) {
        let client = Arc::clone(db);
        if std::thread::Builder::new()
            .name("dispatch-quota".into())
            .spawn(move || probe(&client, tool))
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

pub(super) fn rank(db: &Db, tool: AgentTool, k: &str) -> Result<(State, usize)> {
    let index = list(&db.read(), tool)?
        .iter()
        .position(|m| availability::key(tool, m.provider.as_deref(), Some(&m.model)) == k);
    Ok((evidence(db, tool, k), index.unwrap_or(0)))
}

pub(crate) fn validate(db: &Db, tool: AgentTool, key: &str) -> Result<()> {
    if reason(db, tool, key)?.is_some() {
        return Err(crate::error::AppError::ToolUnavailable(
            "自动派工模型已不可用".into(),
        ));
    }
    Ok(())
}

// One ranking for the card and launch. Ties retain the user's model order.
// Keep a blocked first choice if all fail, so the wait path reports its cause.
fn evaluated(
    db: &Db,
    tool: AgentTool,
    models: &[DispatchModel],
) -> Result<Vec<(Runtime, State, Option<&'static str>)>> {
    // These keys come from the configured list. Checking membership again
    // for each row is quadratic and confuses tool preferences with health.
    let runtimes = options(db, tool, models)?;
    let c = db.read();
    let common = tool_block(&c, tool)?;
    runtimes
        .into_iter()
        .map(|runtime| {
            let k = key(tool, &runtime);
            let evidence = evidence(db, tool, &k);
            let block = common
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
        .min_by_key(|(_, state, _)| *state)
        .map(|(runtime, _, _)| runtime)
        .ok_or_else(denied)
}
fn report(db: &Db, agent: AgentTool) -> Result<Value> {
    let models = list(&db.read(), agent)?;
    let choices:Vec<_>=evaluated(db,agent,&models)?.into_iter().map(|(r,state,block)|{
        json!({"model":r.model,"provider":r.provider,"state":state,"reason":block.map(status::reason)})
    }).collect();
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
    Ok(
        json!({"agent":agent,"models":models,"choices":choices,"quotas":s.rows,"checked_at":s.checked_at,"note":note}),
    )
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
        if refresh && probeable(agent) && db.model_cache.begin(agent, true) {
            probe(&db, agent);
        }
        report(&db, agent)
    })
    .await?
}

#[tauri::command]
pub(crate) fn set_dispatch_models(
    state: tauri::State<'_, crate::commands::AppState>,
    agent: AgentTool,
    models: Vec<DispatchModel>,
) -> Result<Value> {
    let models = normalize(agent, models)?;
    let db = &state.db;
    if models.is_empty() {
        db.delete_setting(&setting(agent))?
    } else {
        db.set_setting(&setting(agent), &serde_json::to_string(&models)?)?
    }
    if agent == AgentTool::Pi {
        db.model_cache
            .samples
            .lock()
            .unwrap()
            .remove(agent.as_str());
    }
    report(db, agent)
}

// Only an unattempted automatic order may release its recipient. Keep the
// original letter, round and retry budget; a model change is not a worker fault.
pub(crate) fn reselect_if_needed(
    db: &Db,
    d: &Delivery,
    registry: &TerminalRegistry,
) -> Result<bool> {
    if !d.automatic || d.resumed {
        return Ok(false);
    }
    let tool = AgentTool::parse(&d.tool).ok_or_else(denied)?;
    let current = if let Some(live) = registry.for_session(&d.target_session_id) {
        registry
            .launch_runtime(&live.terminal_id)
            .unwrap_or_default()
    } else {
        model(db, tool)?
    };
    if reason(db, tool, &current)?.is_none() {
        return Ok(false);
    }
    db.tx(|c|{
        if c.execute("UPDATE dispatches SET target_session_id='',tool='',native_id='',path_id='',terminal_id=NULL,
            model='',resumed=0,issue='',reason='',updated_at=?4
            WHERE id=?1 AND target_session_id=?2 AND message_id=?3 AND active=1 AND selection IS NOT NULL
              AND resumed=0 AND accepted_at IS NULL AND attempted_at IS NULL AND delivery='queued' AND NOT EXISTS(SELECT 1 FROM mailbox_messages WHERE reply_to=dispatches.message_id AND dispatch_late=0)",
            params![d.id,d.target_session_id,d.message_id,now()])?==0 {return Ok(false)}
        if c.execute("UPDATE mailbox_messages SET recipient_session_id=NULL WHERE id=? AND recipient_session_id=? AND reply_to IS NULL AND read_at IS NULL",
            params![d.message_id,d.target_session_id])?!=1 {return Err(denied())}
        record(c,&d.id,"dispatch_delivery")?;
        Ok(true)
    })
}

pub(crate) fn resume(db: &Db, d: &Delivery) -> Result<Runtime> {
    let tool = AgentTool::parse(&d.tool).ok_or_else(denied)?;
    let runtime = preferred(db, tool)?;
    let chosen = key(tool, &runtime);
    validate(db, tool, &chosen)?;
    if db.write().execute("UPDATE dispatches SET model=?1 WHERE id=?2 AND target_session_id=?3 AND message_id=?4
        AND selection IS NOT NULL AND delivery='queued' AND attempted_at IS NULL AND active=1 AND resumed=0",
        params![chosen,d.id,d.target_session_id,d.message_id])?!=1{return Err(denied());}
    Ok(runtime)
}

pub(crate) fn label(raw: &str) -> Option<String> {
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
    let model = decode(model)?;
    Some(if let Some(provider) = decode(provider) {
        format!("{provider}/{model}")
    } else {
        model
    })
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
        assert!(db.model_cache.begin(Codex, false));
        assert!(!db.model_cache.begin(Codex, true));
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
    fn readiness_is_model_specific_and_a_recent_success_wins_until_a_failure() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let tool = AgentTool::Pi;
        db.set_setting(
            &setting(tool),
            r#"[{"model":"shared","provider":"a"},{"model":"shared","provider":"b"}]"#,
        )
        .unwrap();
        let pick = || key(tool, &preferred(&db, tool).unwrap());
        assert_eq!(pick(), "pi:a:shared");
        db.model_cache.samples.lock().unwrap().insert(
            "pi",
            Sample {
                readiness: BTreeMap::from([("pi:b:shared".into(), true)]),
                checked_at: Some(now_s()),
                ..Default::default()
            },
        );
        assert_eq!(pick(), "pi:b:shared");
        assert_eq!(report(&db, tool).unwrap()["choices"][1]["state"], "ready");
        db.model_cache.observed("pi:a:shared", true);
        assert_eq!(pick(), "pi:a:shared");
        db.model_cache.observed("pi:a:shared", false);
        assert_eq!(pick(), "pi:b:shared");
        db.model_cache
            .samples
            .lock()
            .unwrap()
            .get_mut("pi")
            .unwrap()
            .readiness
            .insert("pi:b:shared".into(), false);
        assert_eq!(
            reason(&db, tool, "pi:b:shared").unwrap(),
            Some("provider_auth_blocked")
        );
        assert_eq!(pick(), "pi:a:shared");
        db.set_setting("dispatch.tools", r#"["codex"]"#).unwrap();
        assert_eq!(
            reason(&db, tool, "pi:a:shared").unwrap(),
            Some("tool_not_allowed")
        );
        assert_eq!(report(&db, tool).unwrap()["choices"][0]["state"], "unknown");
    }

    #[test]
    fn explicit_order_only_falls_back_to_allowed_models_and_respects_provider() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let a = candidate("first");
        let b = candidate("second");
        assert!(normalize(TOOL, vec![a.clone(), candidate(" first ")]).is_err());
        let mut pi = candidate("vendor:x");
        pi.provider = Some("team".into());
        assert!(normalize(TOOL, vec![pi.clone()]).is_err());
        assert!(normalize(AgentTool::Pi, vec![pi]).is_ok());
        let pi_key = availability::key(AgentTool::Pi, Some("team"), Some("vendor:x"));
        assert_eq!(label(&pi_key).as_deref(), Some("team/vendor:x"));
        configure(&db, &[a, b]);
        assert_eq!(model(&db, TOOL).unwrap(), "codex::first");
        assert_eq!(
            reason(&db, TOOL, "codex::unknown").unwrap(),
            Some("model_not_allowed")
        );
        assert!(reason(&db, TOOL, "codex::second").unwrap().is_none());
        availability::record(&db.write(), "codex::first", availability::Fault::Limit).unwrap();
        assert_eq!(model(&db, TOOL).unwrap(), "codex::second");
        availability::record(&db.write(), "codex::second", availability::Fault::Limit).unwrap();
        assert!(validate(&db, TOOL, &model(&db, TOOL).unwrap()).is_err());
        db.delete_setting(&setting(TOOL)).unwrap();
        assert_eq!(model(&db, TOOL).unwrap(), "codex::");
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
        dispatch::claim(&db, &d, true).unwrap();
        availability::record(&db.write(), "codex::first", availability::Fault::Limit).unwrap();
        assert!(!reselect_if_needed(&db, &d, &registry).unwrap());
    }
}
