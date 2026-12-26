//! Personal devices advertise active projects and opaque session bindings.
//! Project links constrain automatic dispatch. Explicit orders bind one exact session.
mod progress;
mod sync;
use crate::{
    error::{other, Result},
    storage::{workspace::git_identity_remote_url_conn, Db},
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
pub(crate) use sync::{accept, export, invalidate, stop_checks, Update};

fn denied() -> crate::error::AppError {
    other("permission_denied: 请核对个人互联、在线状态与派工目标")
}
fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
fn uuid(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok_and(|id| !id.is_nil() && id.to_string() == s)
}
fn parts(address: &str) -> Result<(&str, &str)> {
    address
        .strip_prefix("peer:")
        .and_then(|s| s.split_once(':'))
        .filter(|(l, id)| uuid(l) && uuid(id))
        .ok_or_else(denied)
}
fn origin(raw: &str) -> Option<String> {
    let u = if raw.contains("://") {
        url::Url::parse(raw).ok()?
    } else {
        let (host, path) = raw.split_once(':')?;
        if host.contains('/') || host.len() < 2 {
            return None;
        }
        url::Url::parse(&format!("ssh://{host}/{path}")).ok()?
    };
    if !matches!(u.scheme(), "https" | "http" | "ssh" | "git") {
        return None;
    }
    let host = u.host_str()?.to_ascii_lowercase();
    let path = u.path().trim_matches('/').trim_end_matches(".git");
    if path.is_empty() {
        return None;
    }
    let port = u.port().filter(|p| !(*p == 22 && u.scheme() == "ssh"));
    Some(hash(&format!("{host}:{port:?}/{path}")))
}
#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Directory {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    automatic: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    session_exclusions: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    supplements: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    answers: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    isolated_worktrees: bool,
    projects: BTreeMap<String, Project>,
    sessions: BTreeMap<String, Candidate>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_agent: bool,
    name: String,
    repo: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    // An unbound session has an empty project ID.
    project: String,
    tool: String,
    binding: String,
}
fn binding(project: &str, tool: &str, native: &str, path: &str) -> String {
    hash(&format!("{project}\0{tool}\0{native}\0{path}"))
}
fn local_projects(c: &Connection) -> Result<BTreeMap<String, Project>> {
    let mut st=c.prepare("SELECT p.id,p.name,p.git_id,EXISTS(SELECT 1 FROM project_agents a WHERE a.project_id=p.id) FROM projects p WHERE p.visibility='normal' AND p.id!='noending-system'")?;
    let mut projects = BTreeMap::new();
    for row in st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, bool>(3)?,
        ))
    })? {
        let (id, name, git, is_agent) = row?;
        let repo = git
            .map(|g| git_identity_remote_url_conn(c, &g))
            .transpose()?
            .flatten()
            .as_deref()
            .and_then(origin);
        projects.insert(
            id,
            Project {
                name,
                repo,
                is_agent,
            },
        );
    }
    Ok(projects)
}
fn directory(c: &Connection) -> Result<Directory> {
    let mut projects = local_projects(c)?;
    projects.retain(|id, _| uuid(id));
    let mut sessions = BTreeMap::new();
    super::dispatch::visit_targets(c, super::dispatch::TargetScope::Peer, |row| {
        if uuid(&row.id) {
            let project = row.project_id.unwrap_or_default();
            let tool = row.agent.as_str();
            let binding = binding(
                &project,
                tool,
                &row.root_native_session_id,
                row.workspace_path_id.as_deref().unwrap_or_default(),
            );
            sessions.insert(
                row.id,
                Candidate {
                    project: if projects.contains_key(&project) {
                        project
                    } else {
                        String::new()
                    },
                    tool: tool.to_owned(),
                    binding,
                },
            );
        }
        true
    })?;
    Ok(Directory {
        projects,
        sessions,
        automatic: false,
        session_exclusions: false,
        supplements: false,
        answers: false,
        isolated_worktrees: false,
    })
}
fn online(c: &Connection, link: &str) -> Result<(String, Directory)> {
    let (name,dir):(String,String)=c.query_row("SELECT name,directory FROM task_peer_cache WHERE link=? AND unixepoch()-seen BETWEEN 0 AND 15",[link],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or_else(denied)?;
    Ok((name, serde_json::from_str(&dir)?))
}
pub(crate) fn workspaces(c: &Connection) -> Result<Vec<Value>> {
    let mut stmt = c.prepare("SELECT link,name FROM task_peer_cache WHERE unixepoch()-seen BETWEEN 0 AND 15 ORDER BY name,link")?;
    let values = stmt.query_map([], |r| {
        Ok(json!({"workspace_id":r.get::<_, String>(0)?,"workspace":r.get::<_, String>(1)?}))
    })?;
    Ok(values.collect::<rusqlite::Result<_>>()?)
}
pub(crate) fn projects(c: &Connection) -> Result<Vec<Value>> {
    let local = local_projects(c)?;
    let mut st=c.prepare("SELECT link FROM task_peer_cache WHERE unixepoch()-seen BETWEEN 0 AND 15 ORDER BY name,link")?;
    let mut out = vec![];
    for link in st.query_map([], |r| r.get::<_, String>(0))? {
        let link = link?;
        let (name, dir) = online(c, &link)?;
        for (id, p) in dir.projects {
            let matching: Vec<_> = local
                .iter()
                .filter(|(_, l)| p.repo.is_some() && p.repo == l.repo)
                .map(|(id, _)| id)
                .collect();
            out.push(json!({"id":format!("peer:{link}:{id}"),"name":p.name,"is_agent":p.is_agent,"workspace":name,"workspace_id":link,"matching_project_ids":matching}));
        }
    }
    Ok(out)
}
pub(crate) fn set_projects(c: &Connection, task: &str, ids: &[String]) -> Result<()> {
    let mut keep = vec![];
    for address in ids.iter().filter(|s| s.starts_with("peer:")) {
        let (link, id) = parts(address)?;
        keep.push(address);
        if c.query_row("SELECT EXISTS(SELECT 1 FROM task_peer_projects WHERE workstream_id=? AND project_id=?)",params![task,address],|r|r.get::<_,bool>(0))?{continue}
        let (workspace, dir) = online(c, link)?;
        let p = dir.projects.get(id).ok_or_else(denied)?;
        c.execute("INSERT INTO task_peer_projects(workstream_id,project_id,name,workspace) VALUES(?,?,?,?)",params![task,address,p.name,workspace])?;
    }
    c.execute("DELETE FROM task_peer_projects WHERE workstream_id=? AND project_id NOT IN(SELECT value FROM json_each(?))",params![task,serde_json::to_string(&keep)?])?;
    Ok(())
}
fn linked(c: &Connection, task: &str, address: &str) -> Result<()> {
    if !c.query_row("SELECT EXISTS(SELECT 1 FROM task_peer_projects l JOIN workstreams t ON t.id=l.workstream_id WHERE t.id=? AND l.project_id=? AND t.status='active' AND t.visibility='normal')",params![task,address],|r|r.get::<_,bool>(0))?{return Err(denied())}
    Ok(())
}
pub(crate) fn targets(c: &Connection, address: &str, args: &Value) -> Result<Value> {
    let (link, project) = match (address, args["workspace_id"].as_str()) {
        ("", Some(link)) if uuid(link) => (link, None),
        (_, None) => {
            let (link, id) = parts(address)?;
            (link, Some(id))
        }
        _ => return Err(denied()),
    };
    let (workspace, dir) = online(c, link)?;
    if project.is_some_and(|id| !dir.projects.contains_key(id)) {
        return Err(denied());
    }
    let offset = args["after"].as_u64().unwrap_or(0) as usize;
    let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 100) as usize;
    let mut items: Vec<_> = dir
        .sessions
        .iter()
        .filter(|(_, s)| project.is_none_or(|p| s.project == p))
        .skip(offset)
        .take(limit + 1)
        .map(|(s, v)| {
            let project_id = (!v.project.is_empty()).then(|| format!("peer:{link}:{}", v.project));
            json!({"session_id":format!("peer:{link}:{s}"),"tool":v.tool,"project_id":project_id})
        })
        .collect();
    let cursor = (items.len() > limit).then(|| offset + limit);
    items.truncate(limit);
    Ok(
        json!({"project_id":project.map(|_| address),"workspace_id":link,"workspace":workspace,"items":items,"next_cursor":cursor}),
    )
}
pub(crate) fn target(c: &Connection, to: &str) -> Result<(String, String, String, String)> {
    let (link, id) = parts(to)?;
    let (_, dir) = online(c, link)?;
    let s = dir.sessions.get(id).ok_or_else(denied)?;
    // Keep the link prefix for transport, even if there is no public project.
    let address = format!("peer:{link}:{}", s.project);
    Ok((address, s.tool.clone(), s.binding.clone(), String::new()))
}

// Only a remote original has no local recipient. Its private outbox travels
// with that exact order, including after reconnect, never as ordinary mail.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Supplement {
    id: String,
    to: String,
    body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at: Option<String>,
}

pub(crate) fn append(
    c: &Connection,
    original: &str,
    target: &str,
    id: &str,
    body: &str,
    answer_to: Option<&str>,
) -> Result<()> {
    let (link, to) = parts(target)?;
    let (_, dir) = online(c, link)?;
    if !dir.supplements || (answer_to.is_some() && !dir.answers) {
        return Err(other("invalid_state: 对端暂不支持追加工作信，请先升级两端"));
    }
    if !dir.sessions.contains_key(to) || !current_round(c, link, original)? {
        return Err(denied());
    }
    let mut letter = json!({"id":id,"to":to,"body":body,"created_at":crate::storage::now()});
    if let Some(question) = answer_to {
        letter["answer_to"] = json!(question);
    }
    let changed = c.execute(
        "UPDATE mailbox_messages SET headers=json_insert(
      json_insert(coalesce(headers,'{}'),'$.supplements',json('[]')),
      '$.supplements[#]',json(?2)) WHERE id=?1 AND recipient_session_id IS NULL",
        params![original, serde_json::to_string(&letter)?],
    )?;
    if changed != 1 {
        return Err(denied());
    }
    Ok(())
}

pub(crate) fn reply_route(
    c: &Connection,
    link: &str,
    id: &str,
    from: &str,
    to: &str,
) -> Result<bool> {
    if !parts(from).is_ok_and(|(l, _)| l == link) {
        return Ok(false);
    }
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM dispatches WHERE task_id IS NOT NULL AND message_id=? AND target_session_id=? AND sender_session_id=? AND attempted_at IS NOT NULL)",params![id,from,to],|r|r.get(0))?)
}

// The remote inbox may still have an old order after this owner has
// ended it. Recheck at receipt, inside the same transaction as insertion.
pub(crate) fn feedback_allowed(
    c: &Connection,
    link: &str,
    id: &str,
    from: &str,
    to: &str,
) -> Result<bool> {
    Ok(reply_route(c, link, id, from, to)? && current_round(c, link, id)?)
}

// Progress, delivery receipts and work feedback must still match an active
// round. Only project-based selection depends on a current project link.
pub(super) fn current_round(c: &Connection, link: &str, id: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM dispatches d
        JOIN workstreams w ON w.id=d.task_id JOIN task_items i ON i.id=d.item_id
        WHERE d.message_id=?1 AND d.active=1 AND d.project_id LIKE ?2 AND d.attempted_at IS NOT NULL
        AND (d.selection IS NULL OR EXISTS(SELECT 1 FROM task_peer_projects p
            WHERE p.workstream_id=w.id AND p.project_id=d.project_id))
        AND d.proof!='peer_conflict' AND d.delivery IN ('sending','queued','delivered','uncertain')
        AND w.lead_session_id=d.sender_session_id AND w.status='active' AND w.visibility='normal'
        AND i.status IN ('pending','active'))",
        params![id, format!("peer:{link}:%")],
        |r| r.get(0),
    )?)
}

pub(crate) fn automatic_project(
    c: &Connection,
    task: &str,
    project: &str,
    needs_exclusions: bool,
) -> Result<()> {
    linked(c, task, project)?;
    let (link, id) = parts(project)?;
    let (_, d) = online(c, link)?;
    if needs_exclusions && !d.session_exclusions {
        return Err(other("unsupported_target: 请升级对端后再派发独立复核"));
    }
    if !d.automatic || !d.projects.contains_key(id) {
        return Err(other("unsupported_target: 请升级并连接对端后再自动派工"));
    }
    Ok(())
}

/// Resolve a peer project or exact session to one local repository identity.
/// An unavailable capability never falls back to an ordinary dispatch.
pub(crate) fn isolation_source(c: &Connection, address: &str) -> Result<String> {
    let (link, id) = parts(address)?;
    let (_, dir) = online(c, link)?;
    if !dir.isolated_worktrees {
        return Err(other(
            "unsupported_target: 请升级并连接对端后再派发隔离事项",
        ));
    }
    let project = dir
        .projects
        .get(id)
        .or_else(|| {
            dir.sessions
                .get(id)
                .and_then(|s| dir.projects.get(&s.project))
        })
        .ok_or_else(denied)?;
    let repo = project
        .repo
        .as_ref()
        .ok_or_else(|| other("invalid_state: 对端项目没有可匹配的仓库"))?;
    let matching: Vec<_> = local_projects(c)?
        .into_iter()
        .filter(|(_, local)| local.repo.as_ref() == Some(repo))
        .map(|(id, _)| id)
        .collect();
    match matching.as_slice() {
        [id] => Ok(id.clone()),
        _ => Err(other("invalid_state: 隔离派工需要唯一匹配的本地仓库项目")),
    }
}
