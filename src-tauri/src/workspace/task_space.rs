//! Shared task boundary. Actors are supplied only by the verified transport.
use super::{dispatch, task_flow};
use crate::{
    agent,
    error::{other, Result},
    storage::{new_id, now, workstream_projects::set_projects_conn, Db},
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
mod assignments;
pub(crate) mod documents;
mod hints;
mod mutations;
mod projection;
pub(crate) use projection::{card, overview, shared_conn, Card};
#[cfg(test)]
mod tests;
pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS task_documents (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
    creator TEXT,
    version INTEGER NOT NULL CHECK(version>0),
    UNIQUE(task_id,id)
);
CREATE TABLE IF NOT EXISTS task_document_versions (
    task_id TEXT NOT NULL,
    document_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version>0),
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    item_ids TEXT NOT NULL CHECK(json_valid(item_ids) AND json_type(item_ids)='array'),
    author TEXT,
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY(task_id,document_id,version),
    FOREIGN KEY(task_id,document_id) REFERENCES task_documents(task_id,id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS task_space_requests (
    request_id TEXT NOT NULL,
    actor TEXT NOT NULL,
    task_id TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
    digest TEXT NOT NULL,
    result TEXT NOT NULL CHECK(json_valid(result)),
    PRIMARY KEY(actor,request_id)
);
";

fn denied() -> crate::error::AppError {
    other("permission_denied: 当前会话没有此操作或对象的权限")
}
fn stale() -> crate::error::AppError {
    other("version_conflict: 版本已变化，请重新核对")
}
fn invalid() -> crate::error::AppError {
    other("invalid_state: 当前状态不允许此操作")
}
fn field<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    a[k].as_str()
        .filter(|x| !x.trim().is_empty())
        .ok_or_else(|| other(format!("缺少有效的 {k}")))
}
fn local_agent(c: &Connection, s: &str) -> Result<Option<String>> {
    let Some(id) = agent::session_agent_id_conn(c, s)? else {
        return Ok(None);
    };
    let Some(home) = c
        .path()
        .and_then(|p| crate::storage::storage_home_root(std::path::Path::new(p)))
        .and_then(|p| p.to_str())
        .and_then(|p| super::home::NoEndingHome::new(p, None))
    else {
        return Ok(None);
    };
    let valid = agent::valid_contact_directory(c, &home, s)?;
    Ok((valid && agent::active_agent(c, id)?).then(|| id.to_string()))
}
pub(crate) fn can_read_task_conn(c: &Connection, s: &str, id: &str) -> Result<bool> {
    let agent = local_agent(c, s)?.is_some();
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM workstreams w WHERE w.id=?1 AND (?2 OR EXISTS(
 SELECT 1 FROM sessions s JOIN project_session_membership m ON s.id=m.session_id
 JOIN projects p ON p.id=m.project_id JOIN workstream_projects wp ON wp.project_id=p.id
 WHERE s.id=?3 AND s.archived_at IS NULL AND wp.workstream_id=w.id AND p.visibility='normal'
 AND p.id!='noending-system' AND NOT EXISTS(SELECT 1 FROM project_agents a WHERE a.project_id=p.id))))",
 params![id,agent,s],|r|r.get(0))?)
}
// An ordinary lead is a specific live session, never an agent with a missing identity.
fn ordinary_project(c: &Connection, s: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT p.id FROM sessions s JOIN project_session_membership m ON m.session_id=s.id
        JOIN projects p ON p.id=m.project_id WHERE s.id=? AND s.archived_at IS NULL
        AND p.visibility='normal' AND p.id!='noending-system'
        AND NOT EXISTS(SELECT 1 FROM project_agents a WHERE a.project_id=p.id)",
        [s],
        |r| r.get(0),
    )
    .optional()?)
}
fn valid_lead(c: &Connection, task: &str, owner: Option<&str>, lead: &str) -> Result<bool> {
    if let Some(owner) = owner {
        return Ok(local_agent(c, lead)?.as_deref() == Some(owner));
    }
    let Some(project) = ordinary_project(c, lead)? else {
        return Ok(false);
    };
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM workstream_projects WHERE workstream_id=? AND project_id=?)",
        params![task, project],
        |r| r.get(0),
    )?)
}
pub(crate) fn can_manage_task_conn(c: &Connection, s: &str, id: &str) -> Result<bool> {
    let owner = c.query_row("SELECT owner_agent_id FROM workstreams WHERE id=? AND lead_session_id=? AND visibility='normal'",
        params![id,s],|r|r.get::<_,Option<String>>(0)).optional()?;
    match owner {
        Some(agent) => valid_lead(c, id, agent.as_deref(), s),
        None => Ok(false),
    }
}
fn doc_args(args: &Value, kind: &str) -> Result<Value> {
    let mut a = args.clone();
    let o = a.as_object_mut().ok_or_else(invalid)?;
    o.remove("task_id");
    o.insert("kind".into(), kind.into());
    Ok(a)
}
pub(crate) fn read(db: &Db, session: Option<&str>, name: &str, args: &Value) -> Result<Value> {
    let mut result = projection::read(db, session, name, args)?;
    if name == "task_get" && session.is_some() && result["can_manage"] == true {
        result["hint"] = hints::next(&result, result["reconcile_pending"][0].is_object()).into();
    }
    Ok(result)
}
pub(crate) fn write(
    db: &Db,
    session: Option<&str>,
    name: &str,
    args: &Value,
    request_id: &str,
) -> Result<Value> {
    if request_id.trim().is_empty() || request_id.len() > 160 || !args.is_object() {
        return Err(other("任务请求无效"));
    }
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&(name, args))?));
    let actor = session.unwrap_or("");
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let previous = tx
        .query_row(
            "SELECT task_id,digest,result FROM task_space_requests WHERE actor=? AND request_id=?",
            params![actor, request_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    if let Some((task, old, body)) = previous {
        if let Some(s) = session {
            if !can_read_task_conn(&tx, s, &task)? {
                return Err(denied());
            }
        }
        if old != digest {
            return Err(other("request_conflict: 同一请求号不能用于不同的操作"));
        }
        return Ok(serde_json::from_str(&body)?);
    }
    let task = if name == "task_create" {
        new_id()
    } else {
        field(args, "task_id")?.to_owned()
    };
    let mut result = mutations::apply(&tx, &task, session, name, args)?;
    result["task_id"] = json!(task);
    if let Some(lead) = session {
        if can_manage_task_conn(&tx, lead, &task)? {
            result["hint"] = hints::after_write(&tx, &task, lead, name)?.into();
        }
    }
    tx.execute("INSERT INTO task_space_requests(request_id,actor,task_id,digest,result) VALUES (?,?,?,?,?)",params![request_id,actor,task,digest,serde_json::to_string(&result)?])?;
    tx.commit()?;
    Ok(result)
}
