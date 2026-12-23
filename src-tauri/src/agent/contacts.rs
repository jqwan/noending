//! Local directory projection. Neither the profile nor an outbound request
//! can publish a session, select a default, or supply a runtime state.
use super::{profiles, Agent, AgentCard};
use crate::{
    adapters::{antigravity, codex, AgentAdapter, ResumeRoute},
    cli::access::Access,
    domain::{AgentTool, Session, WorkspacePath},
    error::{AppError, Result},
    storage::Db,
    workspace::{home::NoEndingHome, path_identity_of},
};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use uuid::Uuid;

#[derive(Serialize)]
pub(crate) struct CardContact {
    session_id: String,
    tool: AgentTool,
    state: &'static str,
    last_activity_at: Option<String>,
}

pub(crate) fn valid_contact_directory(
    conn: &Connection,
    home: &NoEndingHome,
    session: &str,
) -> Result<bool> {
    let Some((cwd, path_id)) = conn
        .query_row(
            "SELECT s.cwd,s.workspace_path_id FROM sessions s
         JOIN workspace_paths w ON w.id=s.workspace_path_id
         JOIN projects p ON p.id=w.project_id
         WHERE s.id=?1 AND s.archived_at IS NULL AND p.visibility='normal' AND s.cwd IS NOT NULL",
            [session],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(false);
    };
    Ok(ContactProfile::load(conn, home, &path_id)?
        .is_some_and(|profile| profile.matches(Some(&cwd))))
}

// Validate each member directory once per personal mailbox directory, then check each
// session's actual cwd against that same registration. Never expose the root.
pub(crate) struct ContactProfile {
    path: WorkspacePath,
    root: std::path::PathBuf,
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
        let Some((owner, archive)) = profiles::registered_path_conn(conn, &path.project_id)? else {
            return Ok(None);
        };
        if archive.id != profiles::archive_path_id(home, owner)? {
            return Ok(None);
        }
        let Ok(root) = profiles::validate_directory(home, &archive) else {
            return Ok(None);
        };
        let root = if archive.id == path.id {
            root
        } else {
            let Some(actual) = profiles::validate_member_path(home, &path, &archive, &root) else {
                return Ok(None);
            };
            actual
        };
        Ok(Some(Self { path, root }))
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
    home: &NoEndingHome,
    conn: &Connection,
    path: &WorkspacePath,
    root: &Path,
) -> Result<Vec<Session>> {
    let mut rows = Vec::new();
    for member in
        crate::storage::workspace::list_workspace_paths_for_project_conn(conn, &path.project_id)?
    {
        let target = if member.id == path.id {
            root.to_owned()
        } else {
            let Some(actual) = profiles::validate_member_path(home, &member, path, root) else {
                continue;
            };
            actual
        };
        rows.extend(
            Db::sessions_for_path_conn(conn, &member.id)?
                .into_iter()
                .filter(|s| {
                    !s.is_archived()
                        && s.project_id.as_deref() == Some(&path.project_id)
                        && (member.id == path.id || s.cwd.is_some())
                        && contact_cwd_matches(s.cwd.as_deref(), &member.id, &target)
                }),
        );
    }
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
        #[cfg(target_os = "macos")]
        AgentTool::ClaudeCode if crate::external_session::claude_loaded(session) => Ok(true),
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
        contacts: Vec::new(),
    };
    let root = match profiles::validate_directory(home, &path) {
        Ok(root) => root,
        Err(AppError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(result))
        }
        Err(e) => return Err(e.into()),
    };
    let (sessions, access) = {
        let conn = db.read();
        let tx = conn.unchecked_transaction()?;
        let sessions = sessions(home, &tx, &path, &root)?;
        if sessions.is_empty() {
            return Ok(Some(result));
        }
        let access = Access::from_conn(&tx, home, caller)?;
        tx.commit()?;
        (sessions, access)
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
            session_id: s.id,
        });
    }
    Ok(Some(result))
}
