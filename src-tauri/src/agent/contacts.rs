//! Local directory projection. Neither the profile nor an outbound request
//! can publish a session, select a default, or supply a runtime state.
use super::profiles;
use crate::terminal::activity::{ActivityState, DispatchActivity};
use crate::{
    adapters::{antigravity, codex, AgentAdapter, ResumeRoute},
    domain::{AgentTool, Session, WorkspacePath},
    error::{AppError, Result},
    storage::Db,
    workspace::{home::NoEndingHome, path_identity_of},
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use uuid::Uuid;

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

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ContactState {
    Busy,
    Waiting,
    Idle,
    Running,
    #[serde(skip_deserializing)]
    NotRunning,
    External,
    Unknown,
}

impl From<ActivityState> for ContactState {
    fn from(state: ActivityState) -> Self {
        match state.dispatch_activity() {
            DispatchActivity::Ready => Self::Idle,
            DispatchActivity::Working => Self::Busy,
            DispatchActivity::Waiting => Self::Waiting,
            // A live process after interruption does not imply readiness.
            DispatchActivity::Unknown
            | DispatchActivity::Failed
            | DispatchActivity::Interrupted => Self::Running,
        }
    }
}

pub(crate) fn contact_state(
    session: &Session,
    terminals: Option<&[Value]>,
    observable: bool,
) -> ContactState {
    if let Some(t) = terminals
        .unwrap_or_default()
        .iter()
        .find(|t| t["live"] == true && t["session_id"] == session.id)
    {
        let activity: ActivityState =
            serde_json::from_value(t["activity"]["state"].clone()).unwrap_or_default();
        return activity.into();
    }
    // Writer presence does not establish whether the model is idle.
    if Uuid::parse_str(&session.root_native_session_id).is_err() {
        return ContactState::Unknown;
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
        _ => return ContactState::Unknown,
    };
    match loaded {
        Ok(true) => ContactState::External,
        Ok(false) if observable && terminals.is_some() => ContactState::NotRunning,
        _ => ContactState::Unknown,
    }
}

/// Only stable contact IDs are shared across projects. Project membership
/// for an agent also requires a currently valid registered archive or worktree.
pub(crate) fn project_contacts(db: &Db, home: &NoEndingHome, project: &str) -> Result<Vec<String>> {
    let conn = db.read();
    if let Some((_, path)) = profiles::registered_path_conn(&conn, project)? {
        let root = match profiles::validate_directory(home, &path) {
            Ok(root) => root,
            Err(AppError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Vec::new())
            }
            Err(e) => return Err(e),
        };
        return Ok(sessions(home, &conn, &path, &root)?
            .into_iter()
            .map(|s| s.id)
            .collect());
    }
    let mut q = conn.prepare(
        "SELECT s.id FROM sessions s JOIN project_session_membership m
        ON m.session_id=s.id WHERE m.project_id=? AND s.archived_at IS NULL",
    )?;
    let ids = q
        .query_map([project], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}
