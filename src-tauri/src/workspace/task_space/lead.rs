//! The task's notification session is explicit. A user's other configuration
//! edits leave it unchanged, and an explicit null in the history clears it.
use super::*;
use crate::cli::authority::task_manager_session;
use uuid::Uuid;

const LAST_BINDING: &str = "FROM workstreams w JOIN task_activities a ON a.id=(
    SELECT id FROM task_activities
    WHERE task_id=w.id AND kind='configure' AND json_type(data,'$.lead_session_id') IS NOT NULL
    ORDER BY id DESC LIMIT 1)";

fn desktop_label(conn: &Connection, session: &str) -> Result<String> {
    let (name, tool): (String, String) = conn.query_row(
        "SELECT p.name,s.agent_tool FROM sessions s
         JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id
         JOIN projects p ON p.id=a.project_id WHERE s.id=?1",
        [session],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let tool = crate::domain::AgentTool::parse(&tool)
        .map(|t| t.display_name())
        .unwrap_or(&tool);
    Ok(format!("{name} · {tool} · {:.8}", session))
}

pub(super) type Binding = (String, String);

pub(super) fn binding(conn: &Connection, task: &str) -> Result<Option<Binding>> {
    Ok(conn.query_row(
        &format!("SELECT json_extract(a.data,'$.lead_session_id'),json_extract(a.data,'$.lead_agent_id')
         {LAST_BINDING} WHERE w.id=?1 AND json_type(a.data,'$.lead_session_id')='text'"), [task],
        |r| Ok((r.get(0)?, r.get(1)?))
    ).optional()?)
}

pub(super) fn valid(
    home: &NoEndingHome,
    team: Option<&agent::Team>,
    binding: &Binding,
    conn: &Connection,
    task: &str,
) -> Result<bool> {
    let Some(team) = team else { return Ok(false) };
    let (id, owner) = binding;
    Ok(
        agent::session_agent_id_conn(conn, id)?.is_some_and(|a| a.to_string() == *owner)
            && task_manager_session(conn, team, id, task)?
            && agent::valid_contact_directory(conn, home, id)?,
    )
}

pub(super) fn project(
    home: &NoEndingHome,
    team: Option<&agent::Team>,
    binding: Option<Binding>,
    conn: &Connection,
    task: &str,
    result: &mut Value,
    desktop: bool,
) -> Result<()> {
    result["lead_session_id"] = Value::Null;
    let Some(binding) = binding else {
        return Ok(());
    };
    if !valid(home, team, &binding, conn, task)? {
        result["lead_unavailable"] = json!(true);
        return Ok(());
    }
    let (id, _) = binding;
    if desktop {
        result["lead_session_label"] = json!(desktop_label(conn, &id)?);
    }
    result["lead_session_id"] = json!(id);
    Ok(())
}

// Trusted desktop only. A CLI session must never get a candidate's private title.
pub(super) fn candidates(
    home: &NoEndingHome,
    team: Option<&agent::Team>,
    conn: &Connection,
    task: &str,
) -> Result<Value> {
    task_flow::writable(conn, task)?;
    let mut values = Vec::new();
    if let Some(team) = team {
        let mut statement = conn.prepare(
            "SELECT s.id FROM sessions s
            JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id
            JOIN projects p ON p.id=a.project_id
            WHERE s.archived_at IS NULL AND p.visibility='normal'
            ORDER BY p.name,s.agent_tool,s.id",
        )?;
        for row in statement.query_map([], |r| r.get::<_, String>(0))? {
            let id = row?;
            if task_manager_session(conn, team, &id, task)?
                && agent::valid_contact_directory(conn, home, &id)?
            {
                let label = desktop_label(conn, &id)?;
                values.push(json!({"id":id,"label":label}));
            }
        }
    }
    Ok(json!({"sessions":values}))
}

// Called while the team is locked. Look up the last explicit change before
// filtering by owner, so a transfer or clear cannot revive an older contact.
pub(crate) fn lead_sessions(
    conn: &Connection,
    team: &agent::Team,
    agent: Uuid,
    home: &NoEndingHome,
) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT w.id,json_extract(a.data,'$.lead_session_id')
        {LAST_BINDING} JOIN task_flow f ON f.task_id=w.id
        WHERE w.visibility='normal' AND f.status NOT IN ('completed','cancelled')
        AND json_extract(a.data,'$.lead_agent_id')=?1
        ORDER BY w.updated_at DESC,w.id"
    ))?;
    let owner = agent.to_string();
    let mut pairs = Vec::new();
    for row in stmt.query_map([&owner], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (task, id) = row?;
        if valid(home, Some(team), &(id.clone(), owner.clone()), conn, &task)? {
            pairs.push((task, id));
        }
    }
    Ok(pairs)
}

// Revalidate while the notification is still queued. Do not touch unread
// mail or re-route it to a different session when responsibility changes.
pub(crate) fn reminder_targets(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    tasks: &std::collections::BTreeSet<String>,
) -> Result<std::collections::BTreeSet<String>> {
    let _guard = agent::lock(home)?;
    let team = agent::list_teams_locked(db, home)?;
    let conn = db.read();
    let mut keep = std::collections::BTreeSet::new();
    for task in tasks {
        if let Some(owner) = binding(&conn, task)? {
            if owner.0 == session && valid(home, team.teams.first(), &owner, &conn, task)? {
                keep.insert(task.clone());
            }
        }
    }
    Ok(keep)
}
