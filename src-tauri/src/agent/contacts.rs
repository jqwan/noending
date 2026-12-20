//! Local directory projection. Neither the profile nor an outbound request
//! can publish a session, select a default, or supply a runtime state.
use super::{card, profiles, Agent, AgentCard};
use crate::{
    adapters::{antigravity, codex, AgentAdapter, ResumeRoute},
    cli::access::Access,
    domain::{AgentTool, Session, WorkspacePath},
    error::{AppError, Result},
    storage::Db,
    workspace::{home::NoEndingHome, path_identity_of, task_space},
};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use std::{collections::HashMap, path::Path};
use uuid::Uuid;

#[derive(Serialize)]
pub(crate) struct CardContact {
    session_id: String,
    tool: AgentTool,
    state: &'static str,
    last_activity_at: Option<String>,
    tasks: Vec<ContactTask>,
}

#[derive(Serialize)]
struct ContactTask {
    id: String,
    title: String,
    lead: bool,
    items: Vec<ContactItem>,
}

#[derive(Serialize)]
struct ContactItem {
    id: String,
    title: String,
    status: String,
}

pub(crate) fn valid_contact_directory(
    conn: &Connection,
    home: &NoEndingHome,
    session: &str,
) -> Result<bool> {
    let Some((cwd, path_id)) = conn
        .query_row(
            "SELECT s.cwd,s.workspace_path_id FROM sessions s
        JOIN project_agents a ON a.workspace_path_id=s.workspace_path_id
        JOIN projects p ON p.id=a.project_id
        JOIN workspace_paths w ON w.id=a.workspace_path_id AND w.project_id=a.project_id
        WHERE s.id=?1 AND s.archived_at IS NULL AND p.visibility='normal'",
            [session],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let Some(path) = crate::storage::workspace::get_workspace_path_conn(conn, &path_id)? else {
        return Ok(false);
    };
    Ok(profiles::validate_directory(home, &path)
        .is_ok_and(|root| contact_cwd_matches(cwd.as_deref(), &path_id, &root)))
}

// Validate each archive once per personal mailbox directory, then check each
// session's actual cwd against that same registration. Never expose the root.
pub(crate) struct ContactProfile {
    path: WorkspacePath,
    root: std::path::PathBuf,
    pub(crate) specialty: String,
}

impl ContactProfile {
    pub(crate) fn load(
        conn: &Connection,
        home: &NoEndingHome,
        path_id: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = crate::storage::workspace::get_workspace_path_conn(conn, path_id)? else {
            return Ok(None);
        };
        let Ok(root) = profiles::validate_directory(home, &path) else {
            return Ok(None);
        };
        let specialty = card::inspect(&root).1;
        Ok(Some(Self {
            path,
            root,
            specialty,
        }))
    }

    pub(crate) fn matches(&self, cwd: Option<&str>) -> bool {
        contact_cwd_matches(cwd, &self.path.id, &self.root)
    }
}

fn contact_cwd_matches(cwd: Option<&str>, path_id: &str, root: &Path) -> bool {
    cwd.is_none_or(|cwd| {
        path_identity_of(cwd).is_some_and(|id| {
            id == path_id || path_identity_of(&root.to_string_lossy()).as_ref() == Some(&id)
        })
    })
}

pub(super) fn sessions(
    conn: &Connection,
    path: &WorkspacePath,
    root: &Path,
) -> Result<Vec<Session>> {
    let mut rows = Db::sessions_for_path_conn(conn, &path.id)?;
    rows.retain(|s| {
        !s.is_archived()
            && s.project_id.as_deref() == Some(&path.project_id)
            && contact_cwd_matches(s.cwd.as_deref(), &path.id, root)
    });
    Ok(rows)
}

fn state(session: &Session, terminals: Option<&[Value]>, observable: bool) -> &'static str {
    if let Some(t) = terminals
        .unwrap_or_default()
        .iter()
        .find(|t| t["live"] == true && t["session_id"] == session.id)
    {
        return match t["activity"]["state"].as_str() {
            Some("working") => "busy",
            Some("waiting") => "waiting",
            Some("idle" | "completed" | "failed" | "interrupted") => "idle",
            _ => "running",
        };
    }
    // Writer presence does not establish whether the model is idle.
    if Uuid::parse_str(&session.root_native_session_id).is_err() {
        return "unknown";
    }
    let loaded = match session.agent {
        AgentTool::Codex => codex::inbox::loaded(session).map(|v| v.is_some()),
        AgentTool::Antigravity
            if matches!(
                antigravity::AntigravityAdapter.continue_route(session),
                ResumeRoute::Terminal
            ) =>
        {
            antigravity::cli_writer_active(session)
        }
        _ => return "unknown",
    };
    match loaded {
        Ok(true) => "external",
        Ok(false) if observable && terminals.is_some() => "not_running",
        _ => "unknown",
    }
}

fn work(
    conn: &Connection,
    access: &Access,
    path: &WorkspacePath,
    leads: Vec<(String, String)>,
) -> Result<HashMap<String, Vec<ContactTask>>> {
    // One query per card. Pending invitations are not work the recipient has taken on.
    let mut stmt = conn.prepare(
        "WITH owners(task_id,session_id) AS (
           SELECT json_extract(value,'$[0]'),json_extract(value,'$[1]') FROM json_each(?1)
         ), current_items AS (
           SELECT i.task_id,f.executor_id,i.id,i.title,f.status FROM task_item_flow f
           JOIN task_items i ON i.id=f.item_id JOIN sessions s ON s.id=f.executor_id
           WHERE s.workspace_path_id=?2 AND s.archived_at IS NULL
             AND f.status NOT IN ('completed','cancelled')
         ), work AS (
           SELECT * FROM owners UNION SELECT task_id,executor_id FROM current_items
         )
         SELECT work.session_id,w.id,w.title,o.session_id IS NOT NULL,i.id,i.title,i.status
         FROM work JOIN workstreams w ON w.id=work.task_id
         LEFT JOIN task_flow t ON t.task_id=w.id
         LEFT JOIN owners o ON o.task_id=w.id AND o.session_id=work.session_id
         LEFT JOIN current_items i ON i.task_id=w.id AND i.executor_id=work.session_id
         WHERE w.visibility='normal' AND coalesce(t.status,'pending') NOT IN ('completed','cancelled')
         ORDER BY work.session_id,w.updated_at DESC,w.id,i.id")?;
    let mut rows = stmt.query(rusqlite::params![serde_json::to_string(&leads)?, path.id])?;
    let mut result: HashMap<String, Vec<ContactTask>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(1)?;
        if !access.task_details(&id) {
            continue;
        }
        let tasks = result.entry(row.get(0)?).or_default();
        if tasks.last().is_none_or(|t| t.id != id) {
            tasks.push(ContactTask {
                id,
                title: row.get(2)?,
                lead: row.get(3)?,
                items: Vec::new(),
            });
        }
        if let Some(id) = row.get(4)? {
            tasks.last_mut().unwrap().items.push(ContactItem {
                id,
                title: row.get(5)?,
                status: row.get(6)?,
            });
        }
    }
    Ok(result)
}

pub(crate) fn public_card(
    db: &Db,
    home: &NoEndingHome,
    id: Uuid,
    caller: &str,
    snapshot: Option<&Value>,
) -> crate::cli::CliResult<Option<AgentCard>> {
    let guard = profiles::lock(home)?;
    let Some((project, path)) = profiles::project_archive_by_id(db, home, id)? else {
        return Ok(None);
    };
    if project.visibility != "normal" || project.id != path.project_id {
        return Ok(None);
    }
    let mut result = AgentCard {
        agent: Agent {
            id,
            name: project.name,
        },
        specialty: String::new(),
        revision: None,
        contacts: Vec::new(),
    };
    let root = match profiles::validate_directory(home, &path) {
        Ok(root) => root,
        Err(AppError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(result))
        }
        Err(e) => return Err(e.into()),
    };
    let (status, specialty) = card::inspect(&root);
    result.revision = status.revision;
    result.specialty = specialty;
    let team = super::list_teams_locked(db, home)?
        .teams
        .pop()
        .ok_or_else(crate::cli::access::denied)?;
    let (sessions, access, mut tasks) = {
        let conn = db.read();
        let tx = conn.unchecked_transaction()?;
        let sessions = sessions(&tx, &path, &root)?;
        if sessions.is_empty() {
            return Ok(Some(result));
        }
        let access = Access::for_contacts(&tx, caller, &team)?;
        let leads = task_space::lead_sessions(&tx, &team, id, home)?;
        let tasks = work(&tx, &access, &path, leads)?;
        tx.commit()?;
        (sessions, access, tasks)
    };
    drop(guard);
    let live = snapshot
        .and_then(|v| v["items"].as_array())
        .map(Vec::as_slice);
    for s in sessions {
        result.contacts.push(CardContact {
            state: state(&s, live, access.base_session_access(&s.id)),
            tool: s.agent,
            last_activity_at: s.last_activity_at.or(s.started_at),
            tasks: tasks.remove(&s.id).unwrap_or_default(),
            session_id: s.id,
        });
    }
    Ok(Some(result))
}
