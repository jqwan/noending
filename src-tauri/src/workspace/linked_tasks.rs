//! Personal devices advertise only ordinary projects and opaque session bindings.
//! A Git match is a discovery hint. Only an explicit task link permits dispatch.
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
    other("permission_denied: 请核对个人互联、关联项目、在线状态和目标会话")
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
    projects: BTreeMap<String, Project>,
    sessions: BTreeMap<String, Candidate>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    name: String,
    repo: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    project: String,
    tool: String,
    binding: String,
}
fn binding(project: &str, tool: &str, native: &str, path: &str) -> String {
    hash(&format!("{project}\0{tool}\0{native}\0{path}"))
}
fn local_projects(c: &Connection) -> Result<BTreeMap<String, Project>> {
    let mut st=c.prepare("SELECT p.id,p.name,p.git_id FROM projects p WHERE p.visibility='normal' AND p.id!='noending-system' AND NOT EXISTS(SELECT 1 FROM project_agents a WHERE a.project_id=p.id)")?;
    let mut projects = BTreeMap::new();
    for row in st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })? {
        let (id, name, git) = row?;
        let repo = git
            .map(|g| git_identity_remote_url_conn(c, &g))
            .transpose()?
            .flatten()
            .as_deref()
            .and_then(origin);
        projects.insert(id, Project { name, repo });
    }
    Ok(projects)
}
fn directory(c: &Connection) -> Result<Directory> {
    let mut projects = local_projects(c)?;
    projects.retain(|id, _| uuid(id));
    let mut sessions = BTreeMap::new();
    let mut stmt=c.prepare("SELECT s.id,w.project_id,s.agent_tool,s.root_native_session_id,w.id FROM sessions s JOIN workspace_paths w ON w.id=s.workspace_path_id
 WHERE s.archived_at IS NULL AND s.agent_tool IN ('codex','pi','claude_code','antigravity') AND trim(s.root_native_session_id)!=''
 AND NOT EXISTS(SELECT 1 FROM dispatch_unmanaged u WHERE u.session_id=s.id)
 AND coalesce((SELECT value FROM settings WHERE key='plugins.noending.'||s.agent_tool),'enabled')='enabled'")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let (id, project, tool): (String, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
        if uuid(&id) && projects.contains_key(&project) {
            let binding = binding(
                &project,
                &tool,
                &r.get::<_, String>(3)?,
                &r.get::<_, String>(4)?,
            );
            sessions.insert(
                id,
                Candidate {
                    project,
                    tool,
                    binding,
                },
            );
        }
    }
    Ok(Directory {
        projects,
        sessions,
        automatic: false,
        session_exclusions: false,
    })
}
fn online(c: &Connection, link: &str) -> Result<(String, Directory)> {
    let (name,dir):(String,String)=c.query_row("SELECT name,directory FROM task_peer_cache WHERE link=? AND unixepoch()-seen BETWEEN 0 AND 15",[link],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or_else(denied)?;
    Ok((name, serde_json::from_str(&dir)?))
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
            out.push(json!({"id":format!("peer:{link}:{id}"),"name":p.name,"workspace":name,"matching_project_ids":matching}));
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
pub(crate) fn targets(c: &Connection, task: &str, address: &str, args: &Value) -> Result<Value> {
    linked(c, task, address)?;
    let (link, id) = parts(address)?;
    let (workspace, dir) = online(c, link)?;
    if !dir.projects.contains_key(id) {
        return Err(denied());
    }
    let offset = args["after"].as_u64().unwrap_or(0) as usize;
    let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 100) as usize;
    let mut items: Vec<_> = dir
        .sessions
        .iter()
        .filter(|(_, s)| s.project == id)
        .skip(offset)
        .take(limit + 1)
        .map(|(s, v)| json!({"session_id":format!("peer:{link}:{s}"),"tool":v.tool}))
        .collect();
    let cursor = (items.len() > limit).then(|| offset + limit);
    items.truncate(limit);
    Ok(
        json!({"project_id":address,"workspace":workspace,"items":items,"next_cursor":cursor,"paths":[]}),
    )
}
pub(crate) fn target(
    c: &Connection,
    task: &str,
    to: &str,
) -> Result<(String, String, String, String)> {
    let (link, id) = parts(to)?;
    let (_, dir) = online(c, link)?;
    let s = dir.sessions.get(id).ok_or_else(denied)?;
    let address = format!("peer:{link}:{}", s.project);
    linked(c, task, &address)?;
    Ok((address, s.tool.clone(), s.binding.clone(), String::new()))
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

pub(crate) fn automatic_project(
    c: &Connection,
    task: &str,
    project: &str,
    excluded: &[&str],
) -> Result<BTreeSet<String>> {
    linked(c, task, project)?;
    let (link, id) = parts(project)?;
    let (_, d) = online(c, link)?;
    let ids = excluded
        .iter()
        .map(|address| match parts(address) {
            Ok((peer, session)) if peer == link => Ok(session.to_owned()),
            _ => Err(other("invalid_arguments: 请使用目标设备的完整互联会话 ID")),
        })
        .collect::<Result<BTreeSet<_>>>()?;
    if !excluded.is_empty() && !d.session_exclusions {
        return Err(other("unsupported_target: 请升级对端后再按会话排除派工"));
    }
    if !d.automatic || !d.projects.contains_key(id) {
        return Err(other("unsupported_target: 请升级并连接对端后再自动派工"));
    }
    Ok(ids)
}
