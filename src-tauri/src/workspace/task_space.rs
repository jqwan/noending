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
mod hints;
mod letters;
mod mutations;
mod projection;
pub(crate) use projection::{card, overview, shared_conn, Card};
#[cfg(test)]
mod tests;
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
/// The project link alone is not proof of an agent session. Recheck the
/// active profile and the concrete session directory, including worktrees.
pub(crate) fn agent_project_for_session(c: &Connection, s: &str) -> Result<Option<String>> {
    let Some(id) = agent::session_agent_id_conn(c, s)? else {
        return Ok(None);
    };
    let (project, archive): (String, String) = c.query_row(
        "SELECT a.project_id,w.canonical_path FROM project_agents a
         JOIN workspace_paths w ON w.id=a.workspace_path_id WHERE a.agent_id=?1",
        [id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let Some(home) = agent::registered_home(c, &archive) else {
        return Ok(None);
    };
    Ok(
        (agent::active_agent(c, id)? && agent::valid_contact_directory(c, &home, s)?)
            .then_some(project),
    )
}
/// Only a genuinely unattached session is eligible. A dangling workspace ID,
/// an archived project or an invalid profile is never an unbound session.
pub(crate) fn unbound_session(c: &Connection, s: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=? AND archived_at IS NULL
       AND workspace_path_id IS NULL AND trim(root_native_session_id)!='')",
        [s],
        |r| r.get(0),
    )?)
}

pub(crate) fn can_read_task_conn(c: &Connection, s: &str, id: &str) -> Result<bool> {
    Ok(valid_lead(c, s)?
        && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM workstreams WHERE id=?)",
            [id],
            |r| r.get(0),
        )?)
}

fn session_project(c: &Connection, session: &str) -> Result<Option<String>> {
    match ordinary_project(c, session)? {
        Some(project) => Ok(Some(project)),
        None => agent_project_for_session(c, session),
    }
}

// An ordinary lead is a specific live session, never an agent with a missing identity.
pub(super) fn ordinary_project(c: &Connection, s: &str) -> Result<Option<String>> {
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
/// The ability to lead is independent of the host's terminal or wake support.
pub(crate) fn session_enabled(c: &Connection, s: &str) -> Result<bool> {
    let tool = c
        .query_row(
            "SELECT agent_tool FROM sessions WHERE id=? AND archived_at IS NULL
        AND trim(root_native_session_id)!=''",
            [s],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    match tool.as_deref().and_then(crate::domain::AgentTool::parse) {
        Some(tool) => crate::packages::official::enabled_conn(c, tool),
        None => Ok(false),
    }
}

/// Task membership controls discovery and automatic dispatch, not who can lead.
fn valid_lead(c: &Connection, lead: &str) -> Result<bool> {
    Ok(session_enabled(c, lead)?
        && (unbound_session(c, lead)? || session_project(c, lead)?.is_some()))
}

pub(crate) fn can_manage_task_conn(c: &Connection, s: &str, id: &str) -> Result<bool> {
    let current: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM workstreams WHERE id=? AND lead_session_id=? AND visibility='normal')",
        params![id,s], |r| r.get(0))?;
    Ok(current && valid_lead(c, s)?)
}
pub(crate) fn read(db: &Db, session: Option<&str>, name: &str, args: &Value) -> Result<Value> {
    let mut result = projection::read(db, session, name, args)?;
    if session.is_some() {
        match name {
            "task_get" if result["can_manage"] == true => {
                result["hint"] = hints::next(&result).into()
            }
            "task_list" if result["items"].as_array().is_some_and(Vec::is_empty) => {
                if let Some(hint) = hints::empty_list(args) {
                    result["hint"] = hint.into();
                }
            }
            _ => {}
        }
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
    let digest = Sha256::digest(serde_json::to_vec(&(name, args))?);
    let actor = session.unwrap_or("");
    let operation = format!("task:{name}");
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let previous = tx
        .query_row(
            "SELECT digest,subject,result FROM cli_requests WHERE actor=? AND request_id=?",
            params![actor, request_id],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    if let Some((old, task, body)) = previous {
        if old != digest.as_slice() {
            return Err(other("request_conflict: 同一请求号不能用于不同的操作"));
        }
        if let Some(body) = body {
            let task = task.ok_or_else(denied)?;
            if let Some(s) = session {
                if !can_read_task_conn(&tx, s, &task)? {
                    return Err(denied());
                }
            }
            let value: Value = serde_json::from_str(&body)?;
            return value.get("Ok").cloned().ok_or_else(denied);
        }
        // Only CLI/MCP can enter here with an in-flight, exclusively held
        // reservation. A desktop retry cannot reuse a retired request.
        if session.is_none() {
            return Err(other("request_interrupted: 原任务请求已结束"));
        }
    }
    // Resolve a private question only after checking request replay, in the
    // same transaction that checks the current lead and appends the answer.
    let resolved;
    let args = if name == "task_append" && !args["reply_to"].is_null() {
        resolved = assignments::resolve_help(&tx, session.ok_or_else(denied)?, args)?;
        &resolved
    } else {
        args
    };
    let task = if name == "task_create" {
        new_id()
    } else {
        field(args, "task_id")?.to_owned()
    };
    let mut result = mutations::apply(&tx, &task, session, name, args)?;
    let configure = super::task_development::configure_task(&tx, &task, name, args)?;
    result["task_id"] = json!(task);
    if let Some(lead) = session {
        if can_manage_task_conn(&tx, lead, &task)? {
            result["hint"] = hints::after_write(&tx, &task, lead, name)?.into();
        }
    }
    if configure {
        result["hint"] = json!("用 task_get 核对开发目录后开始工作。");
    }
    let rows=tx.execute("INSERT INTO cli_requests(request_id,actor,operation,digest,subject,result) VALUES (?,?,?,?,?,?)
        ON CONFLICT(actor,request_id) DO UPDATE SET subject=excluded.subject,result=excluded.result
        WHERE cli_requests.digest=excluded.digest AND cli_requests.operation=excluded.operation AND cli_requests.result IS NULL",
        params![request_id,actor,operation,digest.as_slice(),task,serde_json::to_string(&json!({"Ok":result}))?])?;
    if rows != 1 {
        return Err(other("request_conflict: 同一请求号不能用于不同的操作"));
    }
    tx.commit()?;
    drop(writer);
    if configure {
        // The scheduler also drains pending work after a process restart.
        if let Err(e) = super::task_development::prepare_pending(db, Some(&task)) {
            eprintln!("[task worktree] pending: {e}");
        }
        let snapshots = super::task_development::snapshot(&db.read(), &task, true)?;
        if !snapshots.is_empty() {
            result["development"] = Value::Array(
                snapshots
                    .into_iter()
                    .map(|row| row.resolve(false))
                    .collect(),
            );
            result["hint"] = json!("仅在 development 已就绪的目录开发。");
            db.write().execute("UPDATE cli_requests SET result=? WHERE actor=? AND request_id=? AND digest=? AND subject=?",
                params![serde_json::to_string(&json!({"Ok":result}))?,actor,request_id,digest.as_slice(),task])?;
        }
    }
    Ok(result)
}
