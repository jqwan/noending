//! The only persistent preference is the ordered, explicit list for each tool.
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
    if matches!(
        tool,
        AgentTool::Codex | AgentTool::Antigravity | AgentTool::ClaudeCode | AgentTool::Pi
    ) {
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
    matches!(tool, AgentTool::Codex | AgentTool::Antigravity)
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
    pub(super) fn succeeded(&self, key: &str) {
        let mut success = self.success.lock().unwrap();
        let now = now_s();
        success.retain(|_, at| *at > now - FRESH);
        success.insert(key.into(), now);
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
    let (rows, note) = match agent_runtime::quota::read(db, tool) {
        Ok(rows) if !rows.is_empty() => (rows, None),
        Ok(_) => (vec![], Some("当前配置未提供额度")),
        Err(_) => (vec![], Some("额度读取失败，按运行反馈判断")),
    };
    db.model_cache.samples.lock().unwrap().insert(
        tool.as_str(),
        Sample {
            rows,
            checked_at: Some(now_s()),
            note,
            refreshing: false,
        },
    );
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

// An exhausted-looking bar can coexist with paid credits. Never infer a
// rejection from a percentage, another bucket or a different provider.
fn evidence(db: &Db, tool: AgentTool, key: &str) -> Option<bool> {
    let sample = db.model_cache.sample(tool);
    let now = now_s();
    let success = db
        .model_cache
        .success
        .lock()
        .unwrap()
        .get(key)
        .copied()
        .filter(|at| (0..FRESH).contains(&(now - at)));
    if success.is_some() && success > sample.checked_at {
        return Some(true);
    }
    if sample
        .checked_at
        .is_some_and(|at| (0..FRESH).contains(&(now - at)))
    {
        let mut result = None;
        for q in &sample.rows {
            if q.reset_at.is_some_and(|at| at <= now) {
                continue;
            }
            let applies = match &q.model {
                Some(m) => availability::key(tool, None, Some(m)) == key,
                None => tool == AgentTool::Codex && key == availability::key(tool, None, None),
            };
            if applies {
                match q.allowed {
                    Some(false) => return Some(false),
                    Some(true) => result = Some(true),
                    None => {}
                }
            }
        }
        return result.or(success.map(|_| true));
    }
    success.map(|_| true)
}

pub(super) fn quota_block(db: &Db, tool: AgentTool, key: &str) -> Option<&'static str> {
    (evidence(db, tool, key) == Some(false)).then_some("model_blocked")
}

pub(super) fn reason(db: &Db, tool: AgentTool, key: &str) -> Result<Option<&'static str>> {
    Ok(availability_reason(&db.read(), tool, key)?.or_else(|| quota_block(db, tool, key)))
}

pub(crate) fn validate(db: &Db, tool: AgentTool, key: &str) -> Result<()> {
    if reason(db, tool, key)?.is_some() {
        return Err(crate::error::AppError::ToolUnavailable(
            "自动派工模型已不可用".into(),
        ));
    }
    Ok(())
}

// Return the first eligible choice, or the first blocked one so the existing
// wait path records its reason without launching anything.
pub(crate) fn preferred(db: &Db, tool: AgentTool) -> Result<Runtime> {
    let models = list(&db.read(), tool)?;
    let mut choices = options(db, tool, &models)?;
    for runtime in &choices {
        if reason(db, tool, &key(tool, runtime))?.is_none() {
            return Ok(runtime.clone());
        }
    }
    Ok(choices.remove(0))
}

fn report(db: &Db, agent: AgentTool) -> Result<Value> {
    let models = list(&db.read(), agent)?;
    let mut choices = vec![];
    for r in options(db, agent, &models)? {
        let k = key(agent, &r);
        let block = reason(db, agent, &k)?;
        let state = if block.is_some() {
            "unavailable"
        } else if evidence(db, agent, &k) == Some(true) {
            "available"
        } else {
            "unknown"
        };
        choices.push(json!({"model":r.model,"provider":r.provider,"state":state,"reason":block.map(status::reason)}));
    }
    let s = db.model_cache.sample(agent);
    let note = match agent {
        AgentTool::Pi => Some("按供应商运行反馈判断，无统一额度"),
        AgentTool::ClaudeCode => Some("按运行反馈判断，额度可在工具内用 /usage 查看"),
        _ if s.refreshing => Some("正在刷新额度"),
        _ if s
            .checked_at
            .is_some_and(|at| !(0..FRESH).contains(&(now_s() - at))) =>
        {
            Some("额度快照已过期")
        }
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
    report(db, agent)
}

// Only an unattempted automatic order may release its recipient. Keep the
// original letter, round and retry budget; a model change is not a worker fault.
pub(crate) fn reselect_if_needed(
    db: &Db,
    d: &Delivery,
    registry: &TerminalRegistry,
) -> Result<bool> {
    if !d.automatic {
        return Ok(false);
    }
    let tool = AgentTool::parse(&d.tool).ok_or_else(denied)?;
    let current = if let Some(live) = registry.for_session(&d.target_session_id) {
        registry
            .launch_runtime(&live.terminal_id)
            .unwrap_or_default()
    } else if !d.resumed {
        model(db, tool)?
    } else {
        return Ok(false);
    };
    if reason(db, tool, &current)?.is_none() {
        return Ok(false);
    }
    db.tx(|c|{
        if c.execute("UPDATE dispatches SET target_session_id='',tool='',native_id='',path_id='',terminal_id=NULL,
            model='',resumed=0,issue='',reason='',updated_at=?4
            WHERE id=?1 AND target_session_id=?2 AND message_id=?3 AND active=1 AND selection IS NOT NULL
              AND accepted_at IS NULL AND attempted_at IS NULL AND delivery='queued' AND NOT EXISTS(SELECT 1 FROM mailbox_messages WHERE reply_to=dispatches.message_id AND dispatch_late=0)",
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
    fn snapshot(db: &Db, allowed: Option<bool>, age: i64) {
        db.model_cache.samples.lock().unwrap().insert(
            "codex",
            Sample {
                checked_at: Some(now_s() - age),
                rows: vec![Quota {
                    remaining_percent: Some(0.0),
                    allowed,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
    }
    #[test]
    fn permission_is_scoped_fresh_and_independent_of_percentages() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let state = || report(&db, TOOL).unwrap()["choices"][0]["state"].clone();
        snapshot(&db, None, 0);
        assert_eq!(state(), "unknown");
        snapshot(&db, Some(true), 0);
        assert_eq!(state(), "available");
        snapshot(&db, Some(false), 0);
        assert_eq!(state(), "unavailable");
        assert_eq!(evidence(&db, TOOL, "codex::other"), None);
        db.model_cache.succeeded("codex::other");
        assert_eq!(evidence(&db, TOOL, "codex::other"), Some(true));
        snapshot(&db, Some(false), FRESH + 1);
        assert_eq!(state(), "unknown");
        assert!(!db.model_cache.sample(TOOL).refreshing);
        assert!(db.model_cache.begin(TOOL, false));
        assert!(!db.model_cache.begin(TOOL, true));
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
