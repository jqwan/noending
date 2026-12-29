//! The receiving workspace alone resolves project orders to local sessions.
//! An unbound order has no mailbox recipient and cannot be claimed by guessing its ID.
use super::*;
use crate::workspace::{home::NoEndingHome, linked_tasks, task_space};
use crate::{domain::AgentTool, terminal::TerminalRegistry};
use std::collections::BTreeSet;
use tauri::{AppHandle, Manager};

pub(crate) mod availability;
pub(crate) mod models;
mod monitor;
pub(crate) mod status;
pub(crate) mod tools;
pub(crate) use monitor::{follow_recovery, observe_runtime, Monitor};

// The single-session projection uses an empty scope. Selection also applies
// the exclusions of the actual task and the independent-review constraint.
const CANDIDATE_BLOCK: &str = "CASE
 WHEN EXISTS(SELECT 1 FROM item_worktrees WHERE root_id=w.id) OR EXISTS(SELECT 1 FROM task_worktrees WHERE root_id=w.id AND owned=1) THEN 'temporary_worktree'
 WHEN EXISTS(SELECT 1 FROM dispatch_unmanaged u WHERE u.session_id=s.id) THEN 'unmanaged'
 WHEN EXISTS(SELECT 1 FROM dispatches x WHERE x.target_session_id=s.id AND x.active=1) THEN 'active_order'
 WHEN EXISTS(SELECT 1 FROM dispatches x WHERE x.target_session_id=s.id
   AND x.delivery IN ('uncertain','delivered') AND x.stop_verified=0) THEN 'unverified_stop'
 WHEN EXISTS(SELECT 1 FROM dispatch_exclusions e WHERE e.subject=s.id AND e.kind='session'
   AND (e.scope=?1 OR e.scope='') AND (e.expires IS NULL OR e.expires>unixepoch())) THEN 'session_blocked'
 END";

fn denied() -> crate::error::AppError {
    other("permission_denied: 项目未关联、设备离线或会话已变化")
}
// Local orders require a current association. A peer order has no local
// task row and is validated against this device's project and identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Ordinary,
    Agent,
}
fn project_scope(c: &Connection, task: Option<&str>, project: &str) -> Result<Scope> {
    let agent = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM project_agents a WHERE a.project_id=p.id)
         FROM projects p WHERE p.id=?1 AND p.visibility='normal' AND p.id!='noending-system'
         AND (?2 IS NULL OR EXISTS(SELECT 1 FROM workstream_projects
              WHERE workstream_id=?2 AND project_id=p.id))",
            params![project, task],
            |r| r.get::<_, bool>(0),
        )
        .optional()?
        .ok_or_else(denied)?;
    Ok(if agent { Scope::Agent } else { Scope::Ordinary })
}

pub(super) fn check_bound_session(
    c: &Connection,
    task: Option<&str>,
    project: &str,
    session: &str,
) -> Result<()> {
    let current = match project_scope(c, task, project)? {
        Scope::Agent => task_space::agent_project_for_session(c, session)?,
        Scope::Ordinary => task_space::ordinary_project(c, session)?,
    };
    if current.as_deref() != Some(project) {
        return Err(denied());
    }
    Ok(())
}

fn validate(c: &Connection, task: &str, item: &str, lead: &str) -> Result<()> {
    if !task_space::can_manage_task_conn(c, lead, task)?
        || !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM workstreams w JOIN task_items i ON w.id=i.task_id
         WHERE w.id=? AND w.status='active' AND w.visibility='normal'
         AND i.id=? AND i.status IN ('pending','active'))",
            params![task, item],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(denied());
    }
    Ok(())
}

// Freeze the accepted participants when the lead requests the review. A
// returned round always goes back to the same worker as its original round.
// Count that original once, so rework cannot turn a reviewer into a developer.
fn participants(c: &Connection, task: &str, project: &str) -> Result<BTreeSet<String>> {
    let mut q = c.prepare(
        "SELECT DISTINCT d.target_session_id FROM dispatches d
         WHERE d.task_id=? AND d.target_session_id!=''
           AND (d.accepted_at IS NOT NULL OR d.review_reply_id IS NOT NULL)
           AND coalesce(json_extract(d.selection,'$.independent_review'),0)=0
           AND NOT EXISTS (SELECT 1 FROM dispatches prev WHERE prev.item_id=d.item_id
             AND prev.round=d.round-1 AND prev.approved=0 AND prev.target_session_id=d.target_session_id)"
    )?;
    // Only the receiving device's own session IDs may travel on its link.
    let device = project.rsplit_once(':').map(|(prefix, _)| prefix);
    let mut ids = BTreeSet::new();
    for row in q.query_map([task], |r| r.get::<_, String>(0))? {
        let address = row?;
        match (device, address.rsplit_once(':')) {
            (Some(link), Some((owner, id))) if owner == link => {
                ids.insert(id.to_owned());
            }
            (None, None) => {
                ids.insert(address);
            }
            _ => {}
        }
    }
    Ok(ids)
}

pub(super) fn selection(
    c: &Connection,
    task: &str,
    item: &str,
    lead: &str,
    project: &str,
    tool: Option<&str>,
    independent_review: bool,
) -> Result<Selection> {
    validate(c, task, item, lead)?;
    if tool.is_some_and(|t| !matches!(t, "codex" | "claude_code" | "pi" | "antigravity")) {
        return Err(other("unsupported_target: 此工具不支持自动派工"));
    }
    let exclude_session_ids = if independent_review {
        participants(c, task, project)?
    } else {
        Default::default()
    };
    if project.starts_with("peer:") {
        linked_tasks::automatic_project(c, task, project, !exclude_session_ids.is_empty())?;
    } else {
        project_scope(c, Some(task), project)?;
    }
    Ok(Selection {
        tool: tool.unwrap_or_default().into(),
        independent_review,
        exclude_session_ids,
        remote_task_id: None,
    })
}

// NULL selects a named session. Even an unrestricted automatic order
// keeps a non-null selector when a worker has been bound or must be replaced.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct Selection {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) independent_review: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tool: String,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub exclude_session_ids: BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_task_id: Option<String>,
}
impl Selection {
    pub fn encode(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }
}
impl rusqlite::types::FromSql for Selection {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        serde_json::from_str(value.as_str()?)
            .map_err(|e| rusqlite::types::FromSqlError::Other(Box::new(e)))
    }
}

struct Order {
    id: String,
    project: String,
    task: Option<String>,
    item: Option<String>,
    lead: String,
    link: String,
    scope: String,
    selection: Selection,
    // An unbound retry retains only the tool whose launch failed. Binding
    // the next recipient replaces it. No session or other order is penalized.
    failed_tool: Option<AgentTool>,
    mid: String,
}
impl Order {
    fn load(c: &Connection, id: &str) -> Result<Self> {
        c.query_row("SELECT d.project_id,d.task_id,d.item_id,d.sender_session_id,d.workspace_id,d.exclusion_scope,d.selection,d.message_id,
 CASE WHEN d.delivery='queued' AND d.attempt=2 THEN d.tool ELSE '' END
 FROM dispatch_state d
 WHERE d.id=? AND d.active=1 AND d.target_session_id='' AND d.selection IS NOT NULL AND d.project_id NOT LIKE 'peer:%'",
 [id],|r|Ok(Self{id:id.into(),project:r.get(0)?,task:r.get(1)?,item:r.get(2)?,lead:r.get(3)?,link:r.get(4)?,scope:r.get(5)?,selection:r.get(6)?,mid:r.get(7)?,failed_tool:AgentTool::parse(&r.get::<_,String>(8)?)})).optional()?.ok_or_else(denied)
    }
    fn valid(&self, c: &Connection) -> Result<()> {
        project_scope(c, self.task.as_deref(), &self.project)?;
        if let (Some(task), Some(item)) = (&self.task, &self.item) {
            validate(c, task, item, &self.lead)?;
            let row = Db::get_session_conn(c, &self.lead)?.ok_or_else(denied)?;
            if !crate::packages::official::enabled_conn(c, row.agent)? {
                return Err(denied());
            }
        } else if !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_peer_cache WHERE link=? AND unixepoch()-seen BETWEEN 0 AND 15)",
            [&self.link], |r| r.get::<_,bool>(0),
        )? {
            return Err(denied());
        }
        Ok(())
    }
    fn candidates(&self, c: &Connection) -> Result<Vec<String>> {
        Ok(self
            .scan(c, |_, _| {})?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    fn scan(
        &self,
        c: &Connection,
        mut skip: impl FnMut(String, String),
    ) -> Result<Vec<(String, AgentTool)>> {
        // Local review and peer confirmation both establish a verified stop. Losing
        // sight of an order (even a replied one) never proves that it stopped.
        let mut verified = std::collections::HashSet::new();
        let scope = project_scope(c, self.task.as_deref(), &self.project)?;
        if scope == Scope::Agent {
            // A matching project ID alone cannot establish a valid agent
            // identity. Use the same verified population as the target picker.
            visit_targets(
                c,
                TargetScope::Local {
                    lead: &self.lead,
                    project: Some(&self.project),
                },
                |row| {
                    verified.insert(row.id);
                    true
                },
            )?;
        }
        let mut q = c.prepare(&format!(
            "SELECT s.id, {CANDIDATE_BLOCK}, s.agent_tool
 FROM sessions s JOIN workspace_paths w ON w.id=s.workspace_path_id
 WHERE w.project_id=?2 AND s.id!=?3 AND s.archived_at IS NULL AND trim(s.root_native_session_id)!=''
 AND s.agent_tool IN ('codex','claude_code','pi','antigravity') AND (?4='' OR s.agent_tool=?4)
 ORDER BY random()"
        ))?;
        let mut rows = q.query(params![
            &self.scope,
            self.project,
            self.lead,
            self.selection.tool
        ])?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            if self.selection.exclude_session_ids.contains(&id) {
                skip(id, "excluded_this_round".into());
            } else if let Some(reason) = row.get(1)? {
                skip(id, reason);
            } else if scope == Scope::Agent && !verified.contains(&id) {
                skip(id, "agent_session_unavailable".into());
            } else {
                let tool = AgentTool::parse(&row.get::<_, String>(2)?).ok_or_else(denied)?;
                if Some(tool) == self.failed_tool {
                    skip(id, "tool_launch_failed".into());
                } else {
                    ids.push((id, tool));
                }
            }
        }
        Ok(ids)
    }
    fn bind(
        &self,
        c: &Connection,
        session: &str,
        terminal: Option<&str>,
        model: &str,
    ) -> Result<()> {
        self.valid(c)?;
        let fresh = terminal.is_some();
        if fresh {
            check_bound_session(c, self.task.as_deref(), &self.project, session)?;
        }
        if self.selection.exclude_session_ids.contains(session)
            || (!fresh && !self.candidates(c)?.iter().any(|s| s == session))
        {
            return Err(denied());
        }
        let row = Db::get_session_conn(c, session)?.ok_or_else(denied)?;
        let tool = row.agent.as_str();
        // The launch has already carried this order. A concurrent cooldown
        // must not orphan it between spawn and identity confirmation.
        if !fresh {
            require_available(c, row.agent, model)?;
        }
        let path = row.workspace_path_id.as_deref().ok_or_else(denied)?;
        if row.is_archived()
            || row.root_native_session_id.is_empty()
            || session == self.lead
            || (!self.selection.tool.is_empty() && self.selection.tool != tool)
            || unmanaged(c, session)?
            || !crate::packages::official::enabled_conn(c, row.agent)?
            || !c.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_paths WHERE id=? AND project_id=?)",
                params![path, self.project],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(denied());
        }
        let n=c.execute("UPDATE dispatches SET target_session_id=?2,tool=?3,native_id=?4,path_id=?5,updated_at=?6,reason='',
 delivery='queued',terminal_id=?7,model=?9,issue=''
 WHERE id=?1 AND active=1 AND target_session_id='' AND message_id=?8
 AND ((?7 IS NULL AND attempted_at IS NULL AND delivery='queued') OR
 (?7 IS NOT NULL AND delivery='sending' AND tool=?3 AND path_id=?5 AND terminal_id=?7))
 AND NOT EXISTS(SELECT 1 FROM dispatches x WHERE x.active=1 AND x.target_session_id=?2)",
 params![self.id,session,tool,row.root_native_session_id,path,now(),terminal,self.mid,model])?;
        if n != 1 {
            return Err(denied());
        }
        if c.execute(
            "UPDATE mailbox_messages SET recipient_session_id=?1
             WHERE id=?2 AND reply_to IS NULL AND sender_session_id=?3
               AND recipient_session_id IS NULL AND read_at IS NULL",
            params![session, self.mid, self.lead],
        )? != 1
        {
            return Err(denied());
        }
        record(c, &self.id, "dispatch_bound")
    }
}
fn blocked(c: &Connection, kind: &str, subject: &str) -> Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_exclusions WHERE kind=? AND subject=? AND scope='' AND expires>unixepoch())",params![kind,subject],|r|r.get(0))?)
}
#[cfg(test)]
fn model(db: &Db, tool: AgentTool) -> Result<String> {
    Ok(models::key(tool, &models::preferred(db, tool)?))
}

// Reuse, resume, cold launch and the final transactional bind all consult the
// same local policy. Tool installation cooldowns remain distinct from faults.
fn availability_reason(c: &Connection, tool: AgentTool, key: &str) -> Result<Option<&'static str>> {
    if key.split(':').next() != Some(tool.as_str()) {
        return Ok(Some("runtime_identity_changed"));
    }
    if !tools::permits(c, tool)? {
        return Ok(Some("tool_not_allowed"));
    }
    if let Some(block) = models::policy_block(c, tool, key)? {
        return Ok(Some(block));
    }
    if let Some(reason) = tool_block(c, tool)? {
        return Ok(Some(reason));
    }
    model_fault(c, key)
}

fn tool_block(c: &Connection, tool: AgentTool) -> Result<Option<&'static str>> {
    if !crate::packages::official::enabled_conn(c, tool)? {
        return Ok(Some("plugin_disabled"));
    }
    let enabled: Option<String> = c
        .query_row(
            "SELECT value FROM settings WHERE key=?1",
            [format!("agent_tool.launch.{}.enabled", tool.as_str())],
            |r| r.get(0),
        )
        .optional()?;
    if enabled.as_deref() == Some("false") {
        return Ok(Some("tool_disabled"));
    }
    if blocked(c, "tool", tool.as_str())? {
        return Ok(Some("tool_blocked"));
    }
    Ok(None)
}

fn model_fault(c: &Connection, key: &str) -> Result<Option<&'static str>> {
    Ok(availability::blocked(c, key)?.map(|fault| match fault {
        availability::Fault::Limit => "model_blocked",
        availability::Fault::Auth => "provider_auth_blocked",
        availability::Fault::Network => "network_cooldown",
    }))
}

fn require_available(c: &Connection, tool: AgentTool, key: &str) -> Result<()> {
    if availability_reason(c, tool, key)?.is_some() {
        return Err(crate::error::AppError::ToolUnavailable(
            "运行工具或模型暂不可用".into(),
        ));
    }
    Ok(())
}

type Check<T> = std::result::Result<T, &'static str>;

fn check_resume(
    registry: &TerminalRegistry,
    s: &crate::domain::Session,
    writers: &mut Option<Option<crate::platform::work_presence::Writers>>,
) -> Check<()> {
    if uuid::Uuid::parse_str(&s.root_native_session_id).is_err() {
        return Err("invalid_native_id");
    }
    let busy = match s.agent {
        AgentTool::Codex => {
            if std::path::Path::new(&s.source_path)
                .components()
                .any(|part| part.as_os_str() == "archived_sessions")
            {
                return Err("codex_native_archived");
            }
            if !crate::terminal::codex_work_source(
                std::path::Path::new(&s.source_path),
                &s.root_native_session_id,
            ) {
                return Err("codex_source_unavailable");
            }
            crate::adapters::codex::inbox::loaded(s)
                .map_err(|_| "writer_unknown")?
                .is_some()
        }
        AgentTool::Antigravity => {
            crate::adapters::antigravity::cli_writer_active(s).map_err(|_| "writer_unknown")?
        }
        AgentTool::ClaudeCode | AgentTool::Pi => writers
            .get_or_insert_with(|| crate::platform::work_presence::Writers::inspect(registry).ok())
            .as_ref()
            .ok_or("writer_unknown")?
            .busy(s),
        _ => return Err("unsupported_tool"),
    };
    if busy {
        return Err("writer_busy");
    }
    Ok(())
}

fn worker_model(
    db: &Db,
    registry: &TerminalRegistry,
    s: &crate::domain::Session,
) -> Check<(String, bool, bool)> {
    let (key, replace, live) = if let Some(terminal) = registry.for_session(&s.id) {
        registry.automatic_readiness(&s.id)?;
        (
            models::live_key(db, registry, &terminal)
                .map_err(|_| "runtime_unknown")?
                .ok_or("runtime_unknown")?,
            false,
            true,
        )
    } else {
        let (runtime, replace) = models::resume_choice(db, s).map_err(|_| "model_unavailable")?;
        (models::key(s.agent, &runtime), replace, false)
    };
    if let Some(reason) = models::reason(db, s.agent, &key).map_err(|_| "availability_unknown")? {
        return Err(reason);
    }
    Ok((key, replace, live))
}

fn verify_worker(
    db: &Db,
    registry: &TerminalRegistry,
    s: &crate::domain::Session,
    live: bool,
    writers: &mut Option<Option<crate::platform::work_presence::Writers>>,
) -> Check<()> {
    if registry.has_live(&s.id) != live {
        return Err("runtime_identity_changed");
    }
    if live {
        registry.automatic_readiness(&s.id)
    } else {
        check_resume(registry, s, writers)?;
        crate::schedules::require_terminal(db, &s.id).map_err(|_| "resume_unavailable")
    }
}

fn check_worker(
    db: &Db,
    registry: &TerminalRegistry,
    s: &crate::domain::Session,
    writers: &mut Option<Option<crate::platform::work_presence::Writers>>,
) -> Check<String> {
    let (key, _, live) = worker_model(db, registry, s)?;
    verify_worker(db, registry, s, live, writers)?;
    Ok(key)
}

#[derive(Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Rank {
    replacement: bool,
    priority: usize,
    closed: bool,
}

fn rank(
    rows: &[tools::Choice],
    tool: AgentTool,
    key: &str,
    replacement: bool,
    live: bool,
) -> Option<Rank> {
    let priority = rows.iter().position(|r| r.matches(tool, key))?;
    Some(Rank {
        replacement,
        priority,
        closed: !live,
    })
}

type Skipped = std::collections::BTreeMap<String, String>;

fn log_skips(monitor: &mut Monitor, dir: &std::path::Path, order: &Order, skipped: &Skipped) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    if skipped.is_empty() {
        monitor.last_skips.remove(&order.id);
        return;
    }
    let at = chrono::Utc::now();
    // The same waiting order can be scanned every two seconds. Keep only a
    // fingerprint of the sorted reasons, and retry failed writes next pass.
    let mut hash = DefaultHasher::new();
    skipped.hash(&mut hash);
    let stamp = (at.date_naive(), hash.finish());
    if monitor.last_skips.get(&order.id) == Some(&stamp) {
        return;
    }
    // Local identifiers and fixed reason codes only. Do not forward peer diagnostics.
    if crate::diagnostic_log::append_record(
        &dir.join("dispatch"),
        at.date_naive(),
        &json!({"at":at.to_rfc3339(),"dispatch_id":order.id,"message_id":order.mid,"skipped":skipped}),
    ).is_ok() {
        monitor.last_skips.insert(order.id.clone(), stamp);
    }
}

fn select(app: &AppHandle, db: &Db, order: &Order, monitor: &mut Monitor) -> Result<Option<bool>> {
    let mut skipped = Skipped::new();
    let result = select_worker(app, db, order, &mut skipped);
    if let Some(home) = crate::commands::noending_home(app) {
        log_skips(monitor, &home.logs_dir, order, &skipped);
    }
    result
}

fn select_worker(
    app: &AppHandle,
    db: &Db,
    order: &Order,
    skipped: &mut Skipped,
) -> Result<Option<bool>> {
    let registry = app.state::<TerminalRegistry>();
    let candidates = {
        let c = db.read();
        order.valid(&c)?;
        order.scan(&c, |id, reason| {
            skipped.insert(id, reason);
        })?
    };
    let rows = tools::priority(db, &order.selection.tool, order.failed_tool)?;
    let client = app.state::<crate::commands::AppState>();
    let mut ranked = Vec::new();
    for (id, agent) in candidates {
        if !rows.iter().any(|r| r.agent == agent) {
            skipped.insert(id, "tool_not_allowed".into());
            continue;
        }
        let Some(s) = db.get_session(&id)? else {
            skipped.insert(id, "session_missing".into());
            continue;
        };
        match worker_model(db, &registry, &s) {
            Ok((key, replace, live)) => {
                if let Some(rank) = rank(&rows, agent, &key, replace, live) {
                    ranked.push((rank, s, key));
                } else {
                    skipped.insert(id, "model_disabled".into());
                }
            }
            Err(reason) => {
                skipped.insert(id, reason.into());
            }
        }
    }
    // Stable sort preserves the random order from SQL for exact ties. Defer
    // external process and installation checks until a candidate can win.
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    let mut writers = None;
    for (rank, s, key) in ranked {
        if let Err(reason) = verify_worker(db, &registry, &s, !rank.closed, &mut writers) {
            skipped.insert(s.id, reason.into());
            continue;
        }
        if models::refreshing(app, &client.db, s.agent) {
            return Ok(None);
        }
        if let Err(error) = db.tx(|c| order.bind(c, &s.id, None, &key)) {
            if matches!(error, crate::error::AppError::ToolUnavailable(_)) {
                skipped.insert(s.id, "runtime_unavailable".into());
                continue;
            }
            skipped.insert(s.id, "binding_failed".into());
            return Err(error);
        }
        return Ok(Some(true));
    }
    Ok(Some(false))
}

// Resolve the registered physical directory before reserving the launch. Do not
// hold a database guard across resolve_archive, which reads the profile itself.
fn reserve_launch(
    db: &Db,
    home: &NoEndingHome,
    o: &Order,
    tool: &str,
    key: &str,
) -> Result<crate::domain::WorkspacePath> {
    use crate::storage::agent_profiles::registration_for_project;
    use crate::workspace::{is_within, path_identity_of, resolver::physical_directory};
    let agent = AgentTool::parse(tool).ok_or_else(denied)?;
    require_available(&db.read(), agent, key)?;
    let registration = registration_for_project(&db.read(), &o.project)?;
    let lead = if o.task.is_some() {
        db.get_session(&o.lead)?.and_then(|s| s.workspace_path_id)
    } else {
        None
    };
    let mut paths = db.list_workspace_paths_for_project(&o.project)?;
    paths.sort_by_key(|p| {
        (
            Some(&p.id) != lead.as_ref(),
            registration.as_ref().is_some_and(|(_, root)| root != &p.id),
            p.canonical_path.len(),
            p.id.clone(),
        )
    });
    let archives = crate::agent::directory(home);
    let archives = archives.to_string_lossy();
    let physical_archives = physical_directory(&archives);
    for path in paths {
        if super::super::item_worktrees::managed(&db.read(), &path.id)? {
            continue;
        }
        let dir = std::path::Path::new(&path.canonical_path);
        if !dir.is_absolute() || !dir.is_dir() {
            continue;
        }
        let Some(actual) = physical_directory(&path.canonical_path) else {
            continue;
        };
        if path_identity_of(&actual).as_ref() != Some(&path.id) {
            continue;
        }
        if let Some((owner, root_id)) = &registration {
            if crate::agent::resolve_archive(db, home, &o.project, &actual)? != Some(*owner) {
                continue;
            }
            // A registered contact directory need not be a Git worktree.
            // Only the archive and its verified checkouts can start a new agent.
            if &path.id != root_id {
                let root = crate::agent::directory(home).join(owner.to_string());
                if !dir
                    .canonicalize()
                    .is_ok_and(|checkout| crate::workspace::archive_git::linked(&root, &checkout))
                {
                    continue;
                }
            }
        } else if is_within(&path.canonical_path, &archives)
            || physical_archives
                .as_ref()
                .is_some_and(|root| is_within(&actual, root))
        {
            continue;
        }
        db.tx(|c| {
            o.valid(c)?;
            require_available(c,agent,key)?;
            if registration_for_project(c, &o.project)? != registration {
                return Err(denied());
            }
            let n = c.execute(
                "UPDATE dispatches SET delivery='sending',attempted_at=?2,updated_at=?2,
                 tool=?3,path_id=?4,model=?6,reason='等待启动及身份绑定',issue=''
                 WHERE active=1 AND id=?1 AND delivery='queued' AND attempted_at IS NULL AND target_session_id=''
                 AND EXISTS(SELECT 1 FROM workspace_paths WHERE id=?4 AND project_id=dispatches.project_id AND canonical_path=?5)",
                params![o.id, now(), tool, path.id, path.canonical_path, key],
            )?;
            if n != 1 {
                return Err(denied());
            }
            record(c, &o.id, "dispatch_delivery")
        })?;
        return Ok(path);
    }
    Err(crate::error::AppError::DirectoryUnavailable(
        "没有可用项目目录".into(),
    ))
}

// Do not enter the sending state until a launchable tool is found. Remember
// a temporary model block only if no other permitted tool can run.
enum Launch {
    Ready(AgentTool, crate::agent_runtime::AgentRuntimeOverrides),
    Pending(bool),
    Failed(&'static str),
}
fn choose_launch(
    db: &Db,
    o: &Order,
    mut probe: impl FnMut(AgentTool) -> bool,
    mut installed: impl FnMut(AgentTool) -> Result<bool>,
) -> Result<Launch> {
    let mut waiting = None;
    let mut failure = issue::TOOL;
    let allowed = tools::priority(db, &o.selection.tool, o.failed_tool)?;
    if allowed.is_empty() {
        if !o.selection.tool.is_empty() {
            return Ok(Launch::Failed(issue::NOT_ALLOWED));
        }
        if o.failed_tool.is_none() {
            return Ok(Launch::Failed(issue::NO_TOOLS));
        }
    }
    for row in allowed {
        let agent = row.agent;
        let runtime = match row.selected() {
            Some(m) => m.runtime(),
            None => match crate::agent_runtime::runtime_overrides_for_launch(db, agent) {
                Ok(runtime) => runtime,
                Err(_) => {
                    failure = issue::CONFIG;
                    continue;
                }
            },
        };
        let k = models::key(agent, &runtime);
        let block = models::reason(db, agent, &k)?;
        if let Some(reason) = block {
            if matches!(reason, "model_disabled" | "model_unverified") {
                failure = issue::MODEL_DISABLED;
            }
            if matches!(
                reason,
                "model_blocked" | "provider_auth_blocked" | "network_cooldown"
            ) {
                waiting.get_or_insert((agent, k));
            }
            continue;
        }
        if !installed(agent)? {
            continue;
        }
        if probe(agent) {
            return Ok(Launch::Pending(false));
        }
        return Ok(Launch::Ready(agent, runtime));
    }
    if let Some((agent, k)) = waiting {
        return Ok(Launch::Pending(
            wait_for_cooldown(db, o, agent, &k)?.unwrap_or(false),
        ));
    }
    Ok(Launch::Failed(failure))
}

fn installed(db: &Db, tool: AgentTool) -> Result<bool> {
    match crate::launcher::resolve_install(db, tool) {
        Ok(_) => Ok(true),
        Err(crate::error::AppError::ToolUnavailable(_)) => {
            db.write().execute(
                "INSERT OR REPLACE INTO dispatch_exclusions VALUES('','tool',?,unixepoch()+60)",
                [tool.as_str()],
            )?;
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

// Only an automatic, unattempted letter can wait for a cooldown. The unchanged
// case performs no writes or task records, and never consumes a launch slot.
fn wait_for_cooldown(db: &Db, o: &Order, agent: AgentTool, key: &str) -> Result<Option<bool>> {
    db.tx(|c| {
        let reason = match availability_reason(c, agent, key)?
            .or_else(|| models::quota_block(db, agent, key))
        {
            Some("model_blocked") => issue::LIMIT,
            Some("provider_auth_blocked") => issue::AUTH,
            Some("network_cooldown") => issue::NETWORK,
            _ => return Ok(None),
        };
        let old:Option<(String,String)>=c.query_row(
            "SELECT issue,reason FROM dispatches WHERE id=?1 AND active=1 AND selection IS NOT NULL
             AND target_session_id='' AND delivery='queued' AND attempted_at IS NULL",
            [&o.id], |r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((issue, prior)) = old else {
            return Ok(None);
        };
        if issue == reason && prior == reason {
            return Ok(Some(false));
        }
        c.execute(
            "UPDATE dispatches SET issue=?2,reason=?2,updated_at=?3 WHERE id=?1",
            params![o.id, reason, now()],
        )?;
        record(c, &o.id, "dispatch_issue")?;
        Ok(Some(true))
    })
}

fn start(
    app: &AppHandle,
    db: &Db,
    o: &Order,
    agent: AgentTool,
    runtime: crate::agent_runtime::AgentRuntimeOverrides,
) -> Result<()> {
    let key = models::key(agent, &runtime);
    let tool = agent.as_str();
    let home = crate::commands::noending_home(app).ok_or_else(denied)?;
    // Settings or quota changed since selection. No reservation yet, so the
    // next pass can choose again without spending the worker retry.
    if models::reason(db, agent, &key)?.is_some() {
        return Ok(());
    }
    let path = match reserve_launch(db, &home, o, tool, &key) {
        Err(crate::error::AppError::ToolUnavailable(_)) => return Ok(()),
        path => path?,
    };
    let result = crate::commands::launch_embedded_new_with_origin(
        app.clone(),
        app.state(),
        app.state(),
        tool.into(),
        Some(path.canonical_path),
        Some(prompt()),
        Some(runtime),
        false,
    );
    match result {
        Ok(launch) => {
            let id = launch.terminal_id.ok_or_else(|| other("无法确认启动"))?;
            db.write().execute(
                "UPDATE dispatches SET terminal_id=?2 WHERE id=?1 AND terminal_id IS NULL
                 AND active=1 AND target_session_id='' AND delivery='sending'",
                params![o.id, id],
            )?;
            Ok(())
        }
        Err(crate::error::AppError::AgentLaunchUncertain(_)) => dispatch_uncertain(db, &o.id),
        Err(error) => {
            if issue::common(&error).is_some() {
                return reject_launch(db, &o.id, &error, true);
            }
            // No terminal identity was bound. Even if an orphan process saw
            // the wake signal it has no recipient row and cannot claim work.
            db.tx(|c| {
                reject(
                    c,
                    &o.id,
                    Failure::Worker("新建会话失败，未绑定接收方"),
                    true,
                )
            })?;

            Ok(())
        }
    }
}

/// Only the workspace owning the destination can certify a pre-submit failure.
/// Changing an unclaimed target never makes an attempted letter executable twice.
enum Failure {
    Worker(&'static str),
    Shared(&'static str),
    Runtime(&'static str),
}

fn reject(c: &Connection, id: &str, failure: Failure, unbound: bool) -> Result<()> {
    let row = c.query_row(
        "SELECT d.exclusion_scope,d.attempt,d.target_session_id,d.message_id,
                d.selection IS NOT NULL,d.resumed,d.tool,coalesce(json_extract(d.selection,'$.tool'),'')
         FROM dispatch_state d
         WHERE d.id=?1 AND d.active=1 AND d.accepted_at IS NULL AND d.feedback='none'
           AND d.project_id NOT LIKE 'peer:%' AND (
             (d.delivery='queued' AND d.attempted_at IS NULL)
             OR (?2 AND d.target_session_id='' AND d.delivery='sending' AND d.terminal_id IS NULL))",
        params![id,unbound], |r| Ok((r.get::<_,String>(0)?, r.get::<_,i64>(1)?,
            r.get::<_,String>(2)?, r.get::<_,String>(3)?, r.get::<_,bool>(4)?, r.get::<_,bool>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?))
    ).optional()?;
    let Some((scope, attempt, to, mid, automatic, resumed, tool, pin)) = row else {
        return Ok(());
    };
    let runtime = matches!(failure, Failure::Runtime(_));
    let issue = match failure {
        Failure::Runtime(reason) if !resumed => {
            if !automatic || !pin.is_empty() || attempt != 1 || !tools::has_alternative(c, &tool)? {
                return fail(c, id, reason);
            }
            reason
        }
        Failure::Shared(reason) if !resumed => return fail(c, id, reason),
        Failure::Worker(reason) if automatic => reason,
        _ => return Ok(()),
    };
    if !runtime && !to.is_empty() {
        c.execute(
            "INSERT OR REPLACE INTO dispatch_exclusions(scope,kind,subject) VALUES(?,'session',?)",
            params![scope, to],
        )?;
    }
    if attempt == 1 {
        if !to.is_empty() && c.execute(
            "UPDATE mailbox_messages SET recipient_session_id=NULL WHERE id=? AND recipient_session_id=? AND reply_to IS NULL AND read_at IS NULL",
            params![mid,to],
        )? != 1 {
            return Err(denied());
        }
        c.execute(
            "UPDATE dispatches SET target_session_id='',tool=CASE WHEN ?3 THEN tool ELSE '' END,model='',path_id='',native_id='',
             delivery='queued',resumed=0,attempted_at=NULL,updated_at=?2,reason='明确未送达，重新分配一次',
             attempt=2,issue='',terminal_id=NULL WHERE id=?1",
            params![id, now(),runtime],
        )?;
        record(c, id, "dispatch_retry")
    } else {
        fail(c, id, issue)
    }
}

fn fail(c: &Connection, id: &str, reason: &str) -> Result<()> {
    c.execute(
        "UPDATE dispatches SET active=0,delivery='failed',issue=?2,reason=?2,updated_at=?3 WHERE id=?1",
        params![id, reason, now()],
    )?;
    record(c, id, "dispatch_delivery")
}

fn blocked_launch(db: &Db, id: &str, reason: &'static str, unbound: bool) -> Result<()> {
    db.tx(|c| reject(c, id, Failure::Shared(reason), unbound))
}

pub(crate) fn unsubmitted(db: &Db, id: &str) -> Result<()> {
    retry_worker(db, id, "无法向候选会话安全投递")
}

fn retry_worker(db: &Db, id: &str, reason: &'static str) -> Result<()> {
    db.tx(|c| reject(c, id, Failure::Worker(reason), false))
}

fn reject_launch(db: &Db, id: &str, error: &crate::error::AppError, unbound: bool) -> Result<()> {
    let reason = issue::common(error).ok_or_else(denied)?;
    if matches!(
        error,
        crate::error::AppError::ToolUnavailable(_) | crate::error::AppError::ToolConfiguration(_)
    ) {
        db.tx(|c| reject(c, id, Failure::Runtime(reason), unbound))
    } else {
        blocked_launch(db, id, reason, unbound)
    }
}

/// Called only when no prompt has been submitted or reserved.
pub(crate) fn launch_failed(db: &Db, id: &str, e: &crate::error::AppError) -> Result<()> {
    if issue::common(e).is_some() {
        return reject_launch(db, id, e, false);
    }
    let reason = match e {
        crate::error::AppError::SessionOccupied(_) => "会话已被占用",
        crate::error::AppError::TerminalAwaitingIdentity => "原终端未就绪",
        _ => "会话启动失败",
    };
    retry_worker(db, id, reason)
}

/// Only the scheduler may call this after observing that the exact reserved
/// terminal exited. The order has no attempted write, so its original letter
/// can move once without ever becoming actionable for the old recipient.
pub(crate) fn stopped_unsubmitted(db: &Db, id: &str, session: &str) -> Result<bool> {
    db.tx(|c| {
        let pending: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM dispatches d
             WHERE d.id=?1 AND d.target_session_id=?2 AND d.active=1 AND d.delivery='queued'
               AND d.attempted_at IS NULL AND d.resumed=1 AND d.selection IS NOT NULL
               AND d.accepted_at IS NULL)",
            params![id, session],
            |r| r.get(0),
        )?;
        if !pending {
            return Ok(false);
        }
        c.execute(
            "INSERT OR REPLACE INTO dispatch_exclusions(scope,kind,subject,expires)
            VALUES('','session',?1,unixepoch()+86400)",
            [session],
        )?;
        reject(
            c,
            id,
            Failure::Worker("无提示续接已退出，确认未写入"),
            false,
        )?;
        Ok(true)
    })
}

pub(crate) fn plan(app: &AppHandle, db: &Db, monitor: &mut Monitor) -> Result<bool> {
    let registry = app.state::<TerminalRegistry>();
    let terminals = registry.list();
    let ids = {
        let c = db.read();
        let mut stmt=c.prepare("SELECT d.id,d.terminal_id,julianday(d.updated_at)<=julianday('now','-90 seconds') FROM dispatches d
 WHERE d.selection IS NOT NULL AND d.active=1 AND d.target_session_id='' AND d.project_id NOT LIKE 'peer:%'
 AND NOT EXISTS (SELECT 1 FROM item_worktrees wt WHERE wt.message_id=d.message_id AND wt.state!='ready')
 AND (d.task_id IS NOT NULL OR EXISTS(SELECT 1 FROM task_peer_cache p WHERE p.link=d.workspace_id AND unixepoch()-p.seen BETWEEN 0 AND 15))
 AND (d.delivery='sending' OR (d.delivery='queued' AND d.attempted_at IS NULL))
 ORDER BY d.delivery DESC,d.issue IN (?1,?2,?3),d.updated_at,d.rowid LIMIT 32")?;
        let rows = stmt.query_map(params![issue::LIMIT, issue::AUTH, issue::NETWORK], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut changed = false;
    // Bound diagnostics to this pass (at most 32 orders).
    monitor
        .last_skips
        .retain(|id, _| ids.iter().any(|(current, _, _)| current == id));
    let mut launches = 0;
    for (id, terminal, expired) in ids {
        let o = match Order::load(&db.read(), &id) {
            Ok(o) => o,
            Err(_) => continue,
        };
        if let Some(tid) = terminal {
            let current = terminals.iter().find(|t| t.terminal_id == tid);
            if let Some(t) = current.filter(|t| t.live) {
                if let Some(session) = &t.session_id {
                    if let Some(key) = registry.launch_runtime(&tid) {
                        if db.tx(|c| o.bind(c, session, Some(&tid), &key)).is_ok() {
                            changed = true;
                            continue;
                        }
                    }
                }
            }
            if current.is_some_and(|t| !t.live && t.session_id.is_none()) {
                // A stopped, never-bound process had no recipient row.
                db.tx(|c| {
                    c.execute(
                        "UPDATE dispatches SET terminal_id=NULL WHERE id=?1 AND terminal_id=?2
                        AND active=1 AND target_session_id='' AND delivery='sending'",
                        params![id, tid],
                    )?;
                    reject(c, &id, Failure::Worker("新建会话失败，未绑定接收方"), true)
                })?;
                changed = true;
            } else if expired || current.is_some_and(|t| !t.live) {
                dispatch_uncertain(db, &id)?;
                changed = true;
            }
            continue;
        }
        let _permit = crate::background::begin_terminal(Some(app))?;
        match select(app, db, &o, monitor) {
            Ok(None) => continue,
            Ok(Some(true)) => changed = true,
            Err(_) => {
                unsubmitted(db, &id)?;
                changed = true
            }
            Ok(Some(false)) => {
                let client = app.state::<crate::commands::AppState>();
                let (agent, runtime) = match choose_launch(
                    db,
                    &o,
                    |a| models::refreshing(app, &client.db, a),
                    |a| installed(db, a),
                )? {
                    Launch::Ready(agent, runtime) => (agent, runtime),
                    Launch::Pending(updated) => {
                        changed |= updated;
                        continue;
                    }
                    Launch::Failed(reason) => {
                        blocked_launch(db, &id, reason, false)?;
                        changed = true;
                        continue;
                    }
                };
                if launches >= 4 {
                    continue;
                }
                fallback(db, &o, || start(app, db, &o, agent, runtime))?;
                launches += 1;
                changed = true;
            }
        }
    }
    Ok(changed)
}

// All project types exhaust existing candidates before launching a new session.
fn fallback(db: &Db, o: &Order, launch: impl FnOnce() -> Result<()>) -> Result<()> {
    // A cold launch carries the prompt before the session has an identity.
    // The checkout may have changed while the order waited for a model.
    let ready = crate::workspace::item_worktrees::check(&db.read(), &o.mid);
    match ready {
        Err(crate::error::AppError::WorktreeUnavailable(reason)) => {
            crate::workspace::item_worktrees::fail_unattempted(db, &o.mid, &reason)?;
            return Ok(());
        }
        other => other?,
    }
    if let Err(error) = launch() {
        let pending: bool = db
            .read()
            .query_row(
                "SELECT delivery='sending' FROM dispatches WHERE id=?",
                [&o.id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false);
        if pending {
            dispatch_uncertain(db, &o.id)?
        } else {
            blocked_launch(
                db,
                &o.id,
                issue::common(&error).unwrap_or("没有可用的工具或安全项目目录"),
                false,
            )?;
        }
    }
    Ok(())
}

fn dispatch_uncertain(db: &Db, id: &str) -> Result<()> {
    db.tx(|c|{
 transitions(c,"UPDATE dispatches SET delivery='uncertain',reason='无法核实新会话身份',updated_at=?2 WHERE id=?1 AND active=1 AND delivery='sending' RETURNING id",params![id,now()])?;
 Ok(())
 })
}

/// A read by the authenticated recipient is the acknowledgement. Desktop
/// previews and list/wait calls never use this path.
#[cfg(test)]
pub(crate) fn acknowledge(db: &Db, session: &str, mid: &str) -> Result<bool> {
    db.tx(|c| acknowledge_in(c, session, mid))
}

pub(crate) fn acknowledge_in(c: &Connection, session: &str, mid: &str) -> Result<bool> {
    if !super::actionable(c, session, mid)? {
        return Ok(false);
    }
    let accepted = c
        .query_row(
            "UPDATE dispatches SET accepted_at=?2,last_progress=?2,issue='',delivery='delivered',
         updated_at=?2,confirmed_at=coalesce(confirmed_at,?2),reason='',proof='收件会话已核验原信'
         WHERE message_id=?1 AND accepted_at IS NULL RETURNING id,selection IS NULL",
            params![mid, now()],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()?;
    if let Some((id, named)) = accepted {
        if named {
            c.execute(
                "DELETE FROM dispatch_exclusions WHERE scope='' AND kind='session' AND subject=?",
                [session],
            )?;
        }
        record(c, &id, "dispatch_accepted")?;
    }
    Ok(true)
}

#[cfg(test)]
pub(crate) fn test_bind(db: &Db, mid: &str, to: &str) -> Result<()> {
    db.tx(|c| {
        let id: String =
            c.query_row("SELECT id FROM dispatches WHERE message_id=?", [mid], |r| {
                r.get(0)
            })?;
        let worker = Db::get_session_conn(c, to)?.ok_or_else(denied)?;
        Order::load(c, &id)?.bind(c, to, None, &availability::key(worker.agent, None, None))
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{dispatch, task_space};
    pub(super) fn send(db: &Db, item: &str) -> Value {
        let args = json!({"task_id":"t","assignments":[{"instruction":"check","item_id":item,"project_id":"p"}]});
        let r = task_space::write(db, Some("s"), "task_assign", &args, &new_id()).unwrap();
        let order = r["assignments"][0].clone();
        assert_eq!(order["automatic"], true, "{r}");
        order
    }
    fn mid(order: &Value) -> &str {
        order["message_id"].as_str().unwrap()
    }
    fn mails(db: &Db, order: &Value) -> i64 {
        db.read()
            .query_row(
                "SELECT count(*) FROM mailbox_messages WHERE id=? AND recipient_session_id IS NOT NULL",
                [mid(order)],
                |r| r.get(0),
            )
            .unwrap()
    }
    #[test]
    fn invalidated_checkout_stops_before_launch_without_penalizing_candidates() {
        use crate::workspace::item_worktrees;
        let (_dir, db, repo) = item_worktrees::tests::setup();
        let args = json!({"task_id":"t","assignments":[{"item_id":"i","project_id":"p","instruction":"work","isolated":true}]});
        let result = task_space::write(&db, Some("s"), "task_assign", &args, &new_id()).unwrap();
        let id = result["assignments"][0]["dispatch_id"].as_str().unwrap();
        let order = Order::load(&db.read(), id).unwrap();
        item_worktrees::tick(&db, &TerminalRegistry::new(None)).unwrap();
        let info = item_worktrees::info(&db.read(), &order.mid)
            .unwrap()
            .unwrap();
        let path = std::path::Path::new(info["path"].as_str().unwrap());
        let moved = path.with_file_name("moved");
        std::fs::rename(path, &moved).unwrap();
        fallback(&db, &order, || {
            panic!("a lost checkout must never start a worker")
        })
        .unwrap();
        assert!(db.read().query_row("SELECT active=0 AND attempt=1 AND delivery='failed' AND issue=? AND attempted_at IS NULL FROM dispatches",[issue::WORKTREE],|r|r.get::<_,bool>(0)).unwrap());
        assert!(moved.is_dir() && repo.is_dir());
        assert!(dispatch::next(&db).unwrap().is_none());
    }

    #[test]
    fn agent_automatic_work_revalidates_existing_siblings_on_retry_claim_and_read() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let task = task_space::write(
            &db,
            Some("s"),
            "task_create",
            &json!({
                "title":"内部","items":[{"title":"核对"}]
            }),
            &new_id(),
        )
        .unwrap();
        let send = |project: &str| {
            let args = json!({"task_id":task["id"],"assignments":[{
                "project_id":project,"instruction":"复核","item_id":task["items"][0]["id"]
            }]});
            task_space::write(&db, Some("s"), "task_assign", &args, &new_id()).unwrap()
                ["assignments"][0]
                .clone()
        };
        assert!(send("p")["error"].is_string());
        assert!(send("peer:external:p")["error"].is_string());
        assert_eq!(project_scope(&db.read(), None, "a").unwrap(), Scope::Agent);
        let o = send("a");
        assert_eq!(o["automatic"], true, "{o}");
        let id = o["dispatch_id"].as_str().unwrap();
        let load = || Order::load(&db.read(), id).unwrap();
        let order = load();
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,workspace_path_id,cwd,source_kind,source_path)
            SELECT 's3','codex','ns3',workspace_path_id,'/wrong','test','/s3' FROM sessions WHERE id='s2'",[]).unwrap();
        assert_eq!(order.candidates(&db.read()).unwrap(), ["s2"]);
        for wrong in ["s", "s3", "x"] {
            assert!(test_bind(&db, mid(&o), wrong).is_err());
        }
        test_bind(&db, mid(&o), "s2").unwrap();
        unsubmitted(&db, id).unwrap();
        assert_eq!(mails(&db, &o), 0);
        assert!(load().candidates(&db.read()).unwrap().is_empty());
        let restore = || {
            db.write()
                .execute(
                    "UPDATE sessions SET cwd=(SELECT cwd FROM sessions WHERE id='s') WHERE id='s3'",
                    [],
                )
                .unwrap()
        };
        restore();
        assert_eq!(load().candidates(&db.read()).unwrap(), ["s3"]);
        test_bind(&db, mid(&o), "s3").unwrap();
        let delivery = dispatch::next(&db).unwrap().unwrap();
        let invalidate = || {
            db.write()
                .execute("UPDATE sessions SET cwd='/wrong' WHERE id='s3'", [])
                .unwrap()
        };
        invalidate();
        assert!(dispatch::claim(&db, &delivery, false).is_err());
        restore();
        dispatch::claim(&db, &delivery, false).unwrap();
        invalidate();
        assert!(dispatch::verify_submission(&db, &delivery).is_err());
        assert!(!acknowledge(&db, "s3", mid(&o)).unwrap());
        restore();
        assert!(acknowledge(&db, "s3", mid(&o)).unwrap());
        let mail = db.mailbox_read("s3", mid(&o)).unwrap();
        assert_eq!(mail.fields.subject.as_deref(), Some("内部 · 核对"));
        assert_eq!(mail.body, "复核");
    }

    #[test]
    fn agent_fallback_requires_a_registered_archive_and_rechecks_the_new_session() {
        let (dir, db, _) = dispatch::tests::fixture();
        let home =
            NoEndingHome::new(dir.path().canonicalize().unwrap().to_str().unwrap(), None).unwrap();
        db.write()
            .execute("UPDATE sessions SET archived_at='x' WHERE id='s2'", [])
            .unwrap();
        let create = json!({"title":"internal","items":[{"title":"review"}]});
        let task = task_space::write(&db, Some("s"), "task_create", &create, &new_id()).unwrap();
        let args = json!({"task_id":task["id"],"assignments":[{
            "item_id":task["items"][0]["id"],"project_id":"a","instruction":"verify"
        }]});
        let sent = task_space::write(&db, Some("s"), "task_assign", &args, &new_id()).unwrap();
        let order = &sent["assignments"][0];
        let id = order["dispatch_id"].as_str().unwrap();
        let o = Order::load(&db.read(), id).unwrap();
        assert!(o.candidates(&db.read()).unwrap().is_empty());
        let archive = db.get_session("s").unwrap().unwrap().cwd.unwrap();
        let stray = home.root.join("stray");
        std::fs::create_dir(&stray).unwrap();
        crate::storage::workspace::insert_workspace_path_conn(
            &db.write(),
            stray.to_str().unwrap(),
            "a",
        )
        .unwrap();
        let moved = dir.path().join("moved");
        std::fs::rename(&archive, &moved).unwrap();
        assert!(matches!(
            reserve_launch(&db, &home, &o, "codex", "codex:test"),
            Err(crate::error::AppError::DirectoryUnavailable(_))
        ));
        std::fs::rename(&moved, &archive).unwrap();
        fallback(&db, &o, || {
            let path = reserve_launch(&db, &home, &o, "codex", "codex:test")?;
            assert_eq!(path.canonical_path, archive);
            Ok(())
        })
        .unwrap();
        assert!(reserve_launch(&db, &home, &o, "codex", "codex:test").is_err());
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,workspace_path_id,cwd,source_kind,source_path)
            SELECT 'fresh','codex','fresh',workspace_path_id,'/wrong','test','/new' FROM sessions WHERE id='s'",[]).unwrap();
        db.write()
            .execute("UPDATE dispatches SET terminal_id='mock' WHERE id=?", [id])
            .unwrap();
        let bind = |terminal| db.tx(|c| o.bind(c, "fresh", Some(terminal), "codex:test"));
        assert!(bind("mock").is_err());
        db.write()
            .execute("UPDATE sessions SET cwd=? WHERE id='fresh'", [archive])
            .unwrap();
        assert!(bind("wrong").is_err());
        assert_eq!(mails(&db, order), 0);
        bind("mock").unwrap();
        assert_eq!(mails(&db, order), 1);
        assert!(acknowledge(&db, "fresh", mid(order)).unwrap());
    }

    #[test]
    fn agent_fallback_prefers_the_leads_checkout_only_with_reciprocal_git_evidence() {
        let (dir, db, _) = dispatch::tests::fixture();
        let home =
            NoEndingHome::new(dir.path().canonicalize().unwrap().to_str().unwrap(), None).unwrap();
        let archive = db.get_session("s").unwrap().unwrap().cwd.unwrap();
        let external = tempfile::tempdir().unwrap();
        // Workspace registration normalizes Windows verbatim paths before deriving the ID.
        let tree = std::path::PathBuf::from(
            crate::workspace::resolver::physical_directory(external.path().to_str().unwrap())
                .unwrap(),
        );
        let admin = std::path::Path::new(&archive).join(".git/worktrees/test");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}", admin.display())).unwrap();
        std::fs::write(admin.join("commondir"), "../..").unwrap();
        let member = crate::storage::workspace::insert_workspace_path_conn(
            &db.write(),
            tree.to_str().unwrap(),
            "a",
        )
        .unwrap();
        db.write()
            .execute(
                "UPDATE sessions SET workspace_path_id=?,cwd=? WHERE id='s'",
                params![member, tree.to_str()],
            )
            .unwrap();
        db.write()
            .execute("UPDATE sessions SET archived_at='x' WHERE id='s2'", [])
            .unwrap();
        let create = json!({"title":"Review","items":[{"title":"first"},{"title":"second"}]});
        let task = task_space::write(&db, Some("s"), "task_create", &create, &new_id()).unwrap();
        let reserve = |index: usize| {
            let args = json!({"task_id":task["id"],"assignments":[{
                "item_id":task["items"][index]["id"],"project_id":"a","instruction":"verify"
            }]});
            let sent = task_space::write(&db, Some("s"), "task_assign", &args, &new_id()).unwrap();
            let id = sent["assignments"][0]["dispatch_id"].as_str().unwrap();
            let o = Order::load(&db.read(), id).unwrap();
            reserve_launch(&db, &home, &o, "codex", "codex:test")
                .unwrap()
                .canonical_path
        };
        assert_eq!(reserve(0), archive);
        std::fs::write(admin.join("gitdir"), tree.join(".git").to_str().unwrap()).unwrap();
        assert_eq!(reserve(1), tree.to_str().unwrap());
    }

    #[test]
    fn ordinary_fallback_needs_a_real_project_directory_outside_archives() {
        let (dir, db, _) = dispatch::tests::fixture();
        let root = dir.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        let sent = send(&db, "i");
        let o = Order::load(&db.read(), sent["dispatch_id"].as_str().unwrap()).unwrap();
        let reserved = crate::agent::directory(&home).join("unregistered");
        let project = home.root.join("project");
        std::fs::create_dir(&reserved).unwrap();
        for path in [&reserved, &project] {
            crate::storage::workspace::insert_workspace_path_conn(
                &db.write(),
                path.to_str().unwrap(),
                "p",
            )
            .unwrap();
        }
        assert!(reserve_launch(&db, &home, &o, "codex", "codex:test").is_err());
        std::fs::create_dir(&project).unwrap();
        let path = reserve_launch(&db, &home, &o, "codex", "codex:test").unwrap();
        assert_eq!(path.canonical_path, project.to_str().unwrap());
    }

    #[test]
    fn named_workers_receive_the_same_subject_across_projects_and_devices() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let task = task_space::write(
            &db,
            Some("s"),
            "task_create",
            &json!({
                "title":"协作任务","items":[{"title":"外部"},{"title":"内部"},{"title":"远程"}]
            }),
            &new_id(),
        )
        .unwrap();
        let link = new_id();
        let remote = new_id();
        let directory =
            json!({"projects":{},"sessions":{&remote:{"project":"","tool":"codex","binding":"b"}}});
        db.write().execute("INSERT INTO task_peer_cache(link,grant_id,name,seen,revision,directory) VALUES(?,'grant','remote',unixepoch(),'1',?)",params![link,directory.to_string()]).unwrap();
        let assign = |index: usize, to: &str| {
            let args = json!({"task_id":task["id"],"assignments":[{
                "item_id":task["items"][index]["id"], "session_id":to, "instruction":"只检查版本"
            }]});
            let order = task_space::write(&db, Some("s"), "task_assign", &args, &new_id()).unwrap()
                ["assignments"][0]
                .clone();
            assert!(order["message_id"].is_string(), "{order}");
            order
        };
        let external = assign(0, "x");
        let internal = assign(1, "s2");
        let peer = assign(2, &format!("peer:{link}:{remote}"));
        for (o, subject) in [(&external, "协作任务 · 外部"), (&peer, "协作任务 · 远程")]
        {
            let (body, fields): (String, Option<String>) = db
                .read()
                .query_row(
                    "SELECT body,headers FROM mailbox_messages WHERE id=?",
                    [mid(o)],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(body, "只检查版本");
            assert_eq!(
                serde_json::from_str::<Value>(&fields.unwrap()).unwrap()["subject"],
                subject
            );
        }
        for delivery in dispatch::pending(&db).unwrap() {
            dispatch::claim(&db, &delivery, false).unwrap();
            dispatch::finish(&db, &delivery.id, "delivered", "test").unwrap();
        }
        assert!(acknowledge(&db, "x", mid(&external)).unwrap());
        let mail = db.mailbox_read("x", mid(&external)).unwrap();
        assert_eq!(mail.body, "只检查版本");
        assert_eq!(mail.fields.subject.as_deref(), Some("协作任务 · 外部"));
        assert_eq!(
            task_space::read(&db, Some("x"), "task_get", &json!({"task_id":task["id"]})).unwrap()
                ["can_manage"],
            false
        );
        let reply = db
            .reply_feedback(
                "x",
                mid(&external),
                "版本已核对",
                Some(crate::mailbox::Feedback::Review),
            )
            .unwrap();
        assert_eq!(reply.recipient_session_id, "s");
        assert_eq!(
            task_space::read(&db, Some("x"), "task_get", &json!({"task_id":task["id"]})).unwrap()
                ["can_manage"],
            false
        );
        let mail = db.mailbox_read("s2", mid(&internal)).unwrap();
        assert_eq!(mail.fields.subject.as_deref(), Some("协作任务 · 内部"));
    }

    #[test]
    fn closed_workers_skip_process_inspection_during_runtime_cooldown() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let registry = TerminalRegistry::new(None);
        let mut session = db.get_session("x").unwrap().unwrap();
        session.agent = AgentTool::Pi;
        session.root_native_session_id = new_id();
        let key = model(&db, session.agent).unwrap();
        availability::record(&db.write(), &key, availability::Fault::Network).unwrap();
        let mut writers = None;
        let result = check_worker(&db, &registry, &session, &mut writers);
        assert!(writers.is_none(), "an unavailable runtime cannot resume");
        assert_eq!(result, Err("network_cooldown"));
        availability::clear(&db.write(), &key).unwrap();
        // An unknown writer must still prevent resume after recovery.
        assert_eq!(
            check_worker(&db, &registry, &session, &mut Some(None)),
            Err("writer_unknown")
        );
    }

    #[test]
    fn closed_codex_candidates_require_a_matching_plain_or_compressed_head() {
        let (dir, db, _) = dispatch::tests::fixture();
        let registry = TerminalRegistry::new(None);
        let mut s = db.get_session("x").unwrap().unwrap();
        let id = new_id();
        s.root_native_session_id = id.clone();
        let stem = format!("rollout-2026-09-26T16-29-12-{id}");
        for (subdir, name) in [
            ("sessions/2026/09/26", stem.clone()),
            ("archived_sessions", format!("{stem}_{}", new_id())),
        ] {
            let archived = subdir == "archived_sessions";
            let unavailable = if archived {
                "codex_native_archived"
            } else {
                "codex_source_unavailable"
            };
            let path = dir.path().join(subdir).join(format!("{name}.jsonl"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let zst = path.with_extension("jsonl.zst");
            std::fs::write(&zst, b"compressed").unwrap();
            s.source_path = zst.to_string_lossy().into_owned();
            assert_eq!(check_resume(&registry, &s, &mut None), Err(unavailable));
            for thread in [new_id(), id.clone()] {
                let meta = json!({"type":"session_meta","payload":{"id":thread}}).to_string();
                std::fs::write(&zst, zstd::encode_all(meta.as_bytes(), 1).unwrap()).unwrap();
                assert_eq!(crate::terminal::codex_work_source(&zst, &id), thread == id);
                assert_eq!(
                    check_resume(&registry, &s, &mut None),
                    if archived {
                        Err("codex_native_archived")
                    } else if thread == id {
                        Ok(())
                    } else {
                        Err("codex_source_unavailable")
                    }
                );
            }
            s.source_path = path.to_string_lossy().into_owned();
            assert_eq!(check_resume(&registry, &s, &mut None), Err(unavailable));
            std::fs::write(&path, b"head").unwrap();
            assert!(crate::terminal::codex_work_source(&path, &id));
            assert_eq!(
                check_resume(&registry, &s, &mut None),
                if archived {
                    Err("codex_native_archived")
                } else {
                    Ok(())
                }
            );
            assert!(!crate::terminal::codex_work_source(&path, &new_id()));
        }
    }
    #[test]
    fn every_tool_binds_only_matching_sessions_and_claims_a_resume_once() {
        for tool in ["codex", "claude_code", "pi", "antigravity"] {
            let (_dir, db, _) = dispatch::tests::fixture();
            db.write()
                .execute(
                    "UPDATE sessions SET agent_tool=?1,root_native_session_id=?2,source_kind=CASE WHEN ?1='antigravity' THEN 'antigravity_cli_conversation' ELSE source_kind END WHERE id='x'",
                    params![tool, new_id()],
                )
                .unwrap();
            let args = json!({"task_id":"t","assignments":[{"instruction":"check","item_id":"i","project_id":"p","tool":tool}]});
            let r = task_space::write(&db, Some("s"), "task_assign", &args, &new_id()).unwrap();
            let o = &r["assignments"][0];
            let order = Order::load(&db.read(), o["dispatch_id"].as_str().unwrap()).unwrap();
            assert_eq!(order.candidates(&db.read()).unwrap(), ["x"]);
            db.tx(|c| order.bind(c, "x", None, tool)).unwrap();
            assert_eq!(mails(&db, o), 1);
            let d = dispatch::next(&db).unwrap().unwrap();
            assert_eq!(d.message_id, mid(o));
            assert_eq!(d.tool, tool);
            db.write()
                .execute(
                    "DELETE FROM workstream_projects WHERE workstream_id='t'",
                    [],
                )
                .unwrap();
            assert!(dispatch::claim(&db, &d, true).is_err());
            db.write()
                .execute("INSERT INTO workstream_projects VALUES('t','p')", [])
                .unwrap();
            dispatch::claim(&db, &d, true).unwrap();
            dispatch::verify_submission(&db, &d).unwrap();
            assert!(dispatch::claim(&db, &d, true).is_err());
            assert!(dispatch::pending(&db).unwrap().is_empty());
            dispatch::finish(&db, &d.id, "uncertain", "lost").unwrap();
            unsubmitted(&db, &d.id).unwrap();
            assert!(dispatch::pending(&db).unwrap().is_empty());
            assert_eq!(mails(&db, o), 1);
        }
    }
    #[test]
    fn project_assignment_validates_each_target_and_reserves_before_delivery() {
        let (_dir, db, _) = dispatch::tests::fixture();
        for invalid in [
            json!({"project_id":"q"}),
            json!({"session_id":"x","project_id":"p"}),
            json!({"session_id":"x","tool":"codex"}),
            json!({"session_id":"x","independent_review":true}),
            json!({"project_id":"p","independent_review":"true"}),
            json!({"project_id":"p","exclude_session_ids":["x"]}),
            json!({"project_id":"p","tool":"bad"}),
            json!({}),
        ] {
            let mut x = invalid;
            x["item_id"] = json!("i");
            x["instruction"] = json!("check");
            let res = task_space::write(
                &db,
                Some("s"),
                "task_assign",
                &json!({"task_id":"t","assignments":[x]}),
                &new_id(),
            )
            .unwrap();
            assert!(res["assignments"][0]["error"].is_string(), "{res}")
        }
        let o = send(&db, "i");
        let j = send(&db, "j");
        assert!(dispatch::pending(&db).unwrap().is_empty());
        assert!(test_bind(&db, mid(&o), "y").is_err());
        test_bind(&db, mid(&o), "x").unwrap();
        assert!(test_bind(&db, mid(&j), "x").is_err());
        assert_eq!(dispatch::pending(&db).unwrap().len(), 1);
        assert_eq!(mails(&db, &o), 1);
        assert!(db.mailbox_arrivals(0).unwrap().is_empty());
    }
    #[test]
    fn unverified_delivery_blocks_reuse_even_when_the_peer_order_disappears() {
        let (dir, db, _) = dispatch::tests::fixture();
        let first = send(&db, "i");
        test_bind(&db, mid(&first), "x").unwrap();
        let next = send(&db, "j");
        let order = Order::load(&db.read(), next["dispatch_id"].as_str().unwrap()).unwrap();
        let private: String = db
            .read()
            .query_row(
                "SELECT body FROM mailbox_messages WHERE id=?",
                [&order.mid],
                |r| r.get(0),
            )
            .unwrap();
        let scan = || {
            let mut skipped = Skipped::new();
            let ids = order
                .scan(&db.read(), |id, reason| {
                    skipped.insert(id, reason);
                })
                .unwrap();
            (ids, skipped)
        };
        let active = scan().1;
        assert_eq!(active["x"], "active_order");
        let mut monitor = Monitor::default();
        log_skips(&mut monitor, dir.path(), &order, &active);
        let update = |set: &str| {
            assert_eq!(
                db.write()
                    .execute(
                        &format!("UPDATE dispatches SET {set} WHERE message_id=?"),
                        [mid(&first)]
                    )
                    .unwrap(),
                1
            );
        };
        update("active=0,delivery='delivered',closure='ended'");
        let (ids, skipped) = scan();
        assert!(ids.is_empty(), "a local order still requires proof");
        assert_eq!(skipped["x"], "unverified_stop");
        log_skips(&mut monitor, dir.path(), &order, &skipped);
        log_skips(&mut monitor, dir.path(), &order, &scan().1);
        let entry = std::fs::read_dir(dir.path().join("dispatch"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let log = std::fs::read_to_string(entry.path()).unwrap();
        assert_eq!(
            log.lines().count(),
            2,
            "log changes, not every scheduler pass"
        );
        let record: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
        assert_eq!(record["message_id"], mid(&next));
        assert_eq!(record["dispatch_id"], order.id);
        assert_eq!(record["skipped"], json!({"x":"unverified_stop"}));
        assert!(!record.to_string().contains(&private));
        update("task_id=NULL,item_id=NULL,sender_session_id='peer:l:s',delivery='uncertain'");
        assert_eq!(scan().1["x"], "unverified_stop");
        update("closure='superseded'");
        assert_eq!(scan().1["x"], "unverified_stop");
        update("delivery='delivered',closure=NULL");
        assert_eq!(scan().1["x"], "unverified_stop");
        update("closure='ended'");
        assert_eq!(scan().1["x"], "unverified_stop");
        update("verified_stop='peer_confirmed'");
        assert_eq!(scan().0, [("x".into(), AgentTool::Codex)]);
        // An unrelated active order still takes priority over the old peer reply.
        test_bind(&db, mid(&next), "x").unwrap();
        assert_eq!(scan().1["x"], "active_order");
    }

    #[test]
    fn independent_review_skips_accepted_workers_only_and_keeps_the_rule_on_retry() {
        let (_dir, db, _) = dispatch::tests::fixture();
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,workspace_path_id,source_kind,source_path) VALUES('z','codex','nz','p','test','/z')",[]).unwrap();
        let issue = |to: &str| {
            let args = json!({"task_id":"t","assignments":[{"item_id":"i","session_id":to,"instruction":"work"}]});
            task_space::write(&db, Some("s"), "task_assign", &args, &new_id()).unwrap()
                ["assignments"][0]
                .clone()
        };
        let stop = |order: &Value| {
            task_space::write(
                &db,
                Some("s"),
                "task_stop",
                &json!({"task_id":"t",
                "dispatch_id":order["dispatch_id"],"verified_stop":"checked"}),
                &new_id(),
            )
            .unwrap();
        };
        // A cancelled assignment never made z a participant.
        stop(&issue("z"));
        let dev = issue("x");
        let delivery = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &delivery, false).unwrap();
        assert!(acknowledge(&db, "x", mid(&dev)).unwrap());
        stop(&dev);
        let args = json!({"task_id":"t","assignments":[
            {"instruction":"check","item_id":"i","project_id":"p","tool":"codex","independent_review":true},
            {"instruction":"check","item_id":"j","project_id":"p","independent_review":false}
        ]});
        let key = new_id();
        let write = || task_space::write(&db, Some("s"), "task_assign", &args, &key).unwrap();
        let batch = write();
        assert_eq!(write(), batch);
        let review = &batch["assignments"][0];
        let other = &batch["assignments"][1];
        let id = review["dispatch_id"].as_str().unwrap();
        let pool = || {
            let c = db.read();
            Order::load(&c, id).unwrap().candidates(&c).unwrap()
        };
        let registry = TerminalRegistry::new(None);
        Monitor::default()
            .poll(&db, &registry.list(), &Default::default())
            .unwrap();
        assert_eq!(pool(), ["z"]);
        assert!(test_bind(&db, mid(review), "x").is_err());
        assert_eq!(mails(&db, review), 0);
        test_bind(&db, mid(review), "z").unwrap();
        unsubmitted(&db, id).unwrap();
        Monitor::default()
            .poll(&db, &registry.list(), &Default::default())
            .unwrap();
        assert!(pool().is_empty());
        assert!(test_bind(&db, mid(review), "x").is_err());

        test_bind(&db, mid(other), "x").unwrap();
        stop(review);
        stop(other);
        let next = send(&db, "i");
        test_bind(&db, mid(&next), "x").unwrap();
    }

    #[test]
    fn a_reviewer_can_review_again_after_return_and_approval() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let write = |op: &str, args: Value| {
            task_space::write(&db, Some("s"), op, &args, &new_id()).unwrap()
        };
        let review = |item: &str| {
            let batch = write(
                "task_assign",
                json!({"task_id":"t","assignments":[{
                    "item_id":item, "instruction":"check", "project_id":"p", "independent_review":true
                }]}),
            );
            test_bind(&db, mid(&batch["assignments"][0]), "x").unwrap();
        };
        review("i");
        for approved in [false, true] {
            let d = dispatch::next(&db).unwrap().unwrap();
            assert_eq!(d.target_session_id, "x");
            dispatch::claim(&db, &d, false).unwrap();
            let reply = db
                .report_for_test(
                    "x",
                    &d.message_id,
                    "verified",
                    crate::mailbox::Feedback::Review,
                )
                .unwrap();
            write(
                "task_review",
                json!({"task_id":"t","item_id":"i","reply_id":reply.id,
                "approved":approved,"text":(!approved).then_some("recheck")}),
            );
        }
        review("j");
    }

    #[test]
    fn cold_launch_skips_missing_and_limited_tools_but_waits_if_only_cooldowns_remain() {
        use AgentTool::*;
        let (_dir, db, _) = dispatch::tests::fixture();
        db.set_setting("dispatch.tools", r#"["codex","pi"]"#)
            .unwrap();
        let item = send(&db, "i");
        let order = Order::load(&db.read(), item["dispatch_id"].as_str().unwrap()).unwrap();
        let choose = |missing| choose_launch(&db, &order, |_| false, |a| Ok(a != missing)).unwrap();
        db.set_setting("dispatch.tools", "[]").unwrap();
        assert!(matches!(choose(Dsh), Launch::Failed(issue::NO_TOOLS)));
        db.set_setting("dispatch.tools", r#"["codex","pi"]"#)
            .unwrap();
        assert!(matches!(choose(Codex), Launch::Ready(Pi, _)));
        assert!(matches!(choose(Dsh), Launch::Ready(Codex, _)));
        availability::record(&db.write(), "codex::", availability::Fault::Network).unwrap();
        assert!(matches!(choose(Dsh), Launch::Ready(Pi, _)));
        availability::record(&db.write(), "pi::", availability::Fault::Network).unwrap();
        assert!(matches!(choose(Dsh), Launch::Pending(true)));
        assert!(matches!(choose(Dsh), Launch::Pending(false)));
        assert_eq!(mails(&db, &item), 0);
        availability::clear(&db.write(), "pi::").unwrap();
        assert!(matches!(choose(Dsh), Launch::Ready(Pi, _)));
        assert!(db
            .read()
            .query_row(
                "SELECT active AND attempt=1 AND attempted_at IS NULL FROM dispatches",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap());
    }

    #[test]
    fn failed_tool_releases_only_an_unwritten_letter_once_and_never_excludes_its_session() {
        use crate::error::AppError;
        let (_dir, db, _) = dispatch::tests::fixture();
        db.set_setting("dispatch.tools", r#"["codex","pi"]"#)
            .unwrap();
        let item = send(&db, "i");
        test_bind(&db, mid(&item), "x").unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        launch_failed(&db, &d.id, &AppError::ToolUnavailable("private".into())).unwrap();
        let order = Order::load(&db.read(), &d.id).unwrap();
        assert_eq!(mails(&db, &item), 0);
        assert_eq!(order.mid, mid(&item));
        assert_eq!(order.failed_tool, Some(AgentTool::Codex));
        assert!(order.candidates(&db.read()).unwrap().is_empty());
        assert!(matches!(
            choose_launch(&db, &order, |_| false, |_| Ok(true)).unwrap(),
            Launch::Ready(AgentTool::Pi, _)
        ));
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,workspace_path_id,source_kind,source_path) VALUES('other','pi','np','p','test','/np')",[]).unwrap();
        db.tx(|c| order.bind(c, "other", None, "pi::")).unwrap();
        launch_failed(&db, &d.id, &AppError::ToolConfiguration("private".into())).unwrap();
        assert!(db.read().query_row("SELECT active=0 AND delivery='failed' AND attempt=2 AND round=1 AND issue=? FROM dispatches",[issue::CONFIG],|r|r.get::<_,bool>(0)).unwrap());
        test_bind(&db, mid(&send(&db, "j")), "x").unwrap();
    }

    #[test]
    fn directory_and_pinned_runtime_failures_retire_one_order_without_excluding_the_worker() {
        use crate::error::AppError;
        for (error, cause) in [
            (AppError::DirectoryConfirmationRequired, "工作目录未受信任"),
            (
                AppError::DirectoryUnavailable("private path".into()),
                "项目工作目录不可用",
            ),
            (AppError::DirectoryRefused, "运行工具拒绝信任工作目录"),
            (
                AppError::ToolUnavailable("private path".into()),
                "运行工具不可用",
            ),
            (
                AppError::ToolConfiguration("private config".into()),
                "运行工具配置不可用",
            ),
        ] {
            let (_dir, db, _) = dispatch::tests::fixture();
            let order = send(&db, "i");
            db.write()
                .execute(
                    "UPDATE dispatches SET selection=json_set(selection,'$.tool','codex')",
                    [],
                )
                .unwrap();
            test_bind(&db, mid(&order), "x").unwrap();
            let d = dispatch::next(&db).unwrap().unwrap();
            launch_failed(&db, &d.id, &error).unwrap();
            Monitor::default()
                .poll(&db, &[], &Default::default())
                .unwrap();
            assert!(dispatch::pending(&db).unwrap().is_empty());
            assert!(db.mailbox_read("x", mid(&order)).is_err());
            assert!(dispatch::alerts::sweep(&db).unwrap());
            assert!(!dispatch::alerts::sweep(&db).unwrap());
            let page = crate::mailbox::receive::batch(&db, "s", "alert").unwrap();
            assert_eq!(page["items"][0]["type"], "dispatch_alert");
            assert_eq!(
                page["items"][0]["body"],
                format!("T · I · 投递失败 · {cause}")
            );
            let detail =
                task_space::read(&db, Some("s"), "task_get", &json!({"task_id":"t"})).unwrap();
            let round = &detail["dispatches"][0];
            assert_eq!(round["attempt"], 1);
            assert_eq!(round["delivery"], "failed");
            assert_eq!(round["issue"], cause);
            // Reusing the same worker on another item must remain possible.
            let next = send(&db, "j");
            test_bind(&db, mid(&next), "x").unwrap();
            let next = dispatch::next(&db).unwrap().unwrap();
            dispatch::claim(&db, &next, false).unwrap();
            launch_failed(&db, &next.id, &error).unwrap();
            assert_eq!(
                db.read()
                    .query_row(
                        "SELECT delivery FROM dispatches WHERE id=?",
                        [&next.id],
                        |r| r.get::<_, String>(0)
                    )
                    .unwrap(),
                "sending"
            );
        }
    }

    #[test]
    fn blocked_new_launch_does_not_create_a_second_terminal() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let order = send(&db, "i");
        let id = order["dispatch_id"].as_str().unwrap();
        db.write()
            .execute(
                "UPDATE dispatches SET delivery='sending',attempted_at=? WHERE id=?",
                params![now(), id],
            )
            .unwrap();
        blocked_launch(
            &db,
            id,
            issue::common(&crate::error::AppError::DirectoryRefused).unwrap(),
            true,
        )
        .unwrap();
        let view = task_space::read(&db, Some("s"), "task_get", &json!({"task_id":"t"})).unwrap();
        assert_eq!(view["dispatches"][0]["delivery"], "failed");
        assert_eq!(view["dispatches"][0]["attempt"], 1);
        assert_eq!(mails(&db, &order), 0);
    }

    #[test]
    fn definite_failure_rebinds_the_same_letter_once_and_excludes_the_previous_worker() {
        let (_dir, db, _) = dispatch::tests::fixture();
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,workspace_path_id,source_kind,source_path) VALUES('z','codex','nz','p','test','/z')",[]).unwrap();
        let o = send(&db, "i");
        let id = o["dispatch_id"].as_str().unwrap();
        let letter = || {
            db.read()
                .query_row(
                    "SELECT seq,body FROM mailbox_messages WHERE id=? AND reply_to IS NULL",
                    [mid(&o)],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
                )
                .unwrap()
        };
        let original = letter();
        assert_eq!(mails(&db, &o), 0);
        test_bind(&db, mid(&o), "x").unwrap();
        unsubmitted(&db, id).unwrap();
        assert_eq!(mails(&db, &o), 0);
        assert!(test_bind(&db, mid(&o), "x").is_err());
        test_bind(&db, mid(&o), "z").unwrap();
        assert_eq!(letter(), original);
        assert!(db.mailbox_read("x", mid(&o)).is_err());
        unsubmitted(&db, id).unwrap();
        assert_eq!(mails(&db, &o), 0);
        assert_eq!(letter(), original);
        assert_eq!(
            db.read()
                .query_row(
                    "SELECT count(*) FROM dispatch_exclusions WHERE scope='t' AND kind='session'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            2
        );
        let t = task_space::read(&db, Some("s"), "task_get", &json!({"task_id":"t"})).unwrap();
        let d = &t["dispatches"][0];
        assert_eq!(d["delivery"], "failed");
        assert_eq!(d["attempt"], 2);
        assert_eq!(d["active"], false);
        assert_eq!(t["dispatches"].as_array().unwrap().len(), 1);
    }
    #[test]
    fn stopped_prompt_free_resume_retries_only_before_any_attempt_and_bans_old_worker() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let order = send(&db, "i");
        test_bind(&db, mid(&order), "x").unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::reserve_native_resume(&db, &d).unwrap();
        assert!(!stopped_unsubmitted(&db, &d.id, "y").unwrap());
        assert!(stopped_unsubmitted(&db, &d.id, "x").unwrap());
        assert!(!stopped_unsubmitted(&db, &d.id, "x").unwrap());
        let (target, attempt): (String, i64) = db
            .read()
            .query_row(
                "SELECT d.target_session_id,d.attempt FROM dispatches d WHERE d.id=?",
                [&d.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((target, attempt), (String::new(), 2));
        assert!(blocked(&db.read(), "session", "x").unwrap());
    }
    #[test]
    fn only_verified_original_read_acknowledges_and_uncertainty_never_retries() {
        let (dir, db, _) = dispatch::tests::fixture();
        let o = send(&db, "i");
        test_bind(&db, mid(&o), "x").unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &d, false).unwrap();
        dispatch::finish(&db, &d.id, "uncertain", "test").unwrap();
        unsubmitted(&db, &d.id).unwrap();
        assert_eq!(mails(&db, &o), 1);
        assert!(!acknowledge(&db, "y", mid(&o)).unwrap());
        let stamp = || {
            db.read()
                .query_row(
                    "SELECT accepted_at FROM dispatches WHERE id=?",
                    [&d.id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .unwrap()
        };
        db.mailbox_read("x", mid(&o)).unwrap();
        assert!(stamp().is_none());
        let home =
            crate::workspace::home::NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        assert!(crate::mailbox::read_with_context(&db, &home, "x", mid(&o)).is_err());
        assert!(stamp().is_none());
        let mail = crate::mailbox::receive::batch(&db, "x", "order").unwrap();
        assert_eq!(mail["items"][0]["type"], "assignment");
        let accepted = stamp().unwrap();
        assert_eq!(
            mail,
            crate::mailbox::receive::batch(&db, "x", "order").unwrap()
        );
        assert!(acknowledge(&db, "x", mid(&o)).unwrap());
        assert_eq!(stamp(), Some(accepted));
        assert!(dispatch::pending(&db).unwrap().is_empty());
        assert_eq!(
            db.read()
                .query_row("SELECT delivery FROM dispatches WHERE id=?", [&d.id], |r| r
                    .get::<_, String>(0))
                .unwrap(),
            "delivered"
        );
    }
    #[test]
    fn pending_cooldowns_are_idempotent_and_never_reassign_attempted_work() {
        for fault in [
            availability::Fault::Limit,
            availability::Fault::Auth,
            availability::Fault::Network,
        ] {
            let (dir, db, _) = dispatch::tests::fixture();
            let home =
                NoEndingHome::new(dir.path().canonicalize().unwrap().to_str().unwrap(), None)
                    .unwrap();
            let project = home.root.join("project");
            std::fs::create_dir(&project).unwrap();
            crate::storage::workspace::insert_workspace_path_conn(
                &db.write(),
                project.to_str().unwrap(),
                "p",
            )
            .unwrap();
            let first = send(&db, "i");
            let id = first["dispatch_id"].as_str().unwrap();
            let order = Order::load(&db.read(), id).unwrap();
            let key = "codex:provider-a:model-one";
            let acknowledge = || {
                let task =
                    task_space::read(&db, Some("s"), "task_get", &json!({"task_id":"t"})).unwrap();
                task_space::write(&db, Some("s"), "task_update", &json!({
                    "task_id":"t","version":task["version"],"reviewed_through":task["activity_cursor"]
                }), &new_id()).unwrap();
            };
            let pending = || {
                task_space::read(
                    &db,
                    Some("s"),
                    "task_list",
                    &json!({"mine":true,"pending_changes":true}),
                )
                .unwrap()["items"][0]["id"]
                    == "t"
            };
            acknowledge();
            assert!(!pending());
            availability::record(&db.write(), key, fault).unwrap();
            assert_eq!(
                wait_for_cooldown(&db, &order, AgentTool::Codex, key).unwrap(),
                Some(true)
            );
            assert!(pending(), "cooldown is a new change for the lead");
            acknowledge();
            let changes = db.write().total_changes();
            assert_eq!(
                wait_for_cooldown(&db, &order, AgentTool::Codex, key).unwrap(),
                Some(false)
            );
            assert_eq!(db.write().total_changes(), changes);
            assert!(!pending(), "unchanged cooldown must stay acknowledged");
            let next = send(&db, "j");
            let next = Order::load(&db.read(), next["dispatch_id"].as_str().unwrap()).unwrap();
            db.tx(|c| next.bind(c, "x", None, "codex:provider-b:model-two"))
                .unwrap();
            availability::clear(&db.write(), key).unwrap();
            assert_eq!(
                wait_for_cooldown(&db, &order, AgentTool::Codex, key).unwrap(),
                None
            );
            acknowledge();
            reserve_launch(&db, &home, &order, "codex", key).unwrap();
            assert!(pending(), "resuming allocation clears the cooldown");
            availability::record(&db.write(), key, fault).unwrap();
            assert_eq!(
                wait_for_cooldown(&db, &order, AgentTool::Codex, key).unwrap(),
                None
            );
            assert_eq!(
                db.read()
                    .query_row(
                        "SELECT delivery,attempt FROM dispatches WHERE id=?1",
                        [id],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                    )
                    .unwrap(),
                ("sending".into(), 1)
            );
        }
    }

    #[test]
    fn cooldown_blocks_new_work_but_preserves_an_already_started_order() {
        for fresh in [false, true] {
            for fault in [
                availability::Fault::Limit,
                availability::Fault::Auth,
                availability::Fault::Network,
            ] {
                let (dir, db, _) = dispatch::tests::fixture();
                let sent = send(&db, "i");
                let id = sent["dispatch_id"].as_str().unwrap();
                if fresh {
                    db.write().execute("UPDATE dispatches SET tool='codex',path_id='p',attempted_at='x',delivery='sending',terminal_id='new' WHERE id=?1",[id]).unwrap();
                }
                let order = Order::load(&db.read(), id).unwrap();
                let key = "codex:provider-a:model-one";
                availability::record(&db.write(), key, fault).unwrap();
                if fresh {
                    db.tx(|c| order.bind(c, "x", Some("new"), key)).unwrap();
                    assert_eq!(mails(&db, &sent), 1);
                    assert!(dispatch::next(&db).unwrap().is_none());
                    continue;
                }
                let terminal = None;
                assert!(matches!(
                    db.tx(|c| order.bind(c, "x", terminal, key)),
                    Err(crate::error::AppError::ToolUnavailable(_))
                ));
                let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
                assert!(matches!(
                    reserve_launch(&db, &home, &order, "codex", key),
                    Err(crate::error::AppError::ToolUnavailable(_))
                ));
                assert_eq!(mails(&db, &sent), 0);
                assert_eq!(
                    db.read()
                        .query_row(
                            "SELECT target_session_id FROM dispatches WHERE id=?1",
                            [id],
                            |r| r.get::<_, String>(0)
                        )
                        .unwrap(),
                    ""
                );
                availability::clear(&db.write(), key).unwrap();
                db.tx(|c| order.bind(c, "x", terminal, key)).unwrap();
                assert_eq!(mails(&db, &sent), 1);
            }
        }
    }

    #[test]
    fn new_work_requires_the_exact_terminal_and_path_before_any_read() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let o = send(&db, "i");
        let id = o["dispatch_id"].as_str().unwrap();
        db.write().execute_batch("UPDATE dispatches SET tool='codex',path_id='p',attempted_at='x',delivery='sending',terminal_id='a'").unwrap();
        let order = Order::load(&db.read(), id).unwrap();
        assert!(db
            .tx(|c| order.bind(c, "x", Some("b"), "codex:openai:test"))
            .is_err());
        assert!(db
            .tx(|c| order.bind(c, "y", Some("a"), "codex:openai:test"))
            .is_err());
        assert_eq!(mails(&db, &o), 0);
        db.tx(|c| order.bind(c, "x", Some("a"), "codex:openai:test"))
            .unwrap();
        assert!(acknowledge(&db, "x", mid(&o)).unwrap());
        observe_runtime(&db, "x", "another", Some(availability::Fault::Limit)).unwrap();
        assert!(!blocked(&db.read(), "model", "codex:openai:test").unwrap());
        observe_runtime(&db, "x", "a", Some(availability::Fault::Limit)).unwrap();
        assert!(blocked(&db.read(), "model", "codex:openai:test").unwrap());
        assert!(!blocked(&db.read(), "model", "codex:openai:other").unwrap());
    }
}
