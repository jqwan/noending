//! Effective object scopes for a verified session. All IDs come from current
//! project registrations and task ownership, never from request fields.
use super::{
    service::{Command, Kind},
    CliError, CliResult,
};
use crate::{agent, storage::Db, workspace::home::NoEndingHome};
use rusqlite::{Connection, OptionalExtension, Params};
use std::collections::BTreeSet;

type Ids = BTreeSet<String>;

pub(crate) struct Access {
    pub(crate) session: String,
    pub(crate) agent_id: Option<uuid::Uuid>,
    #[cfg(test)]
    pub(crate) active_agent: bool,
    pub(crate) own_project: Option<String>,
    listed: Ids,
    launch_projects: Ids,
    base_sessions: Ids,
    tasks: Ids,
    pub(crate) managed: Ids,
    pub(crate) can_dispatch: bool,
    can_lead: bool,
    pub(crate) active_session: bool,
}

fn ids(conn: &Connection, sql: &str, bindings: impl Params) -> CliResult<Ids> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement.query_map(bindings, |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn denied() -> CliError {
    CliError::new("permission_denied", "当前会话没有此操作或对象的权限")
}

impl Access {
    pub(crate) fn load(db: &Db, home: &NoEndingHome, session: &str) -> CliResult<Self> {
        let conn = db.read();
        let tx = conn.unchecked_transaction()?;
        let access = Self::from_conn(&tx, home, session)?;
        tx.commit()?;
        Ok(access)
    }

    /// Read all associations in the caller's transaction, including on replay.
    pub(crate) fn from_conn(
        tx: &Connection,
        home: &NoEndingHome,
        session: &str,
    ) -> CliResult<Self> {
        let actor = Db::get_session_conn(tx, session)?.ok_or_else(denied)?;
        let agent_id = agent::session_agent_id_conn(tx, session)?;
        let active_agent = match agent_id {
            Some(id) if !actor.is_archived() => {
                agent::active_agent(tx, id)? && agent::valid_contact_directory(tx, home, session)?
            }
            _ => false,
        };
        let own_project = actor.project_id.clone();
        let ordinary = ids(
            tx,
            "SELECT p.id FROM projects p WHERE p.visibility='normal' AND p.id!='noending-system'
            AND NOT EXISTS(SELECT 1 FROM project_agents a WHERE a.project_id=p.id)",
            [],
        )?;
        let listed = ids(
            tx,
            "SELECT id FROM projects WHERE id!='noending-system'",
            [],
        )?;
        let bound =
            own_project.as_ref().is_some_and(|p| ordinary.contains(p)) && agent_id.is_none();
        let unbound = own_project.is_none()
            && agent_id.is_none()
            && crate::workspace::task_space::unbound_session(tx, session)?;
        let active_session = !actor.is_archived() && (active_agent || bound || unbound);
        let can_lead =
            active_session && crate::workspace::task_space::session_enabled(tx, session)?;
        // Terminal visibility and mail sender details stay in the caller's project.
        let mut base_sessions = Ids::from([session.to_owned()]);
        if active_session {
            if let Some(project) = &own_project {
                base_sessions.extend(ids(
                    tx,
                    "SELECT session_id FROM project_session_membership WHERE project_id=?1",
                    [project],
                )?);
            }
        }
        let mut tasks = Ids::new();
        let mut managed = Ids::new();
        let mut can_dispatch = false;
        if can_lead {
            let mut stmt = tx.prepare(
                "SELECT w.id,w.visibility='normal',w.lead_session_id IS ?1,w.status='active'
                 FROM workstreams w",
            )?;
            let mut rows = stmt.query([session])?;
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                if r.get::<_, bool>(1)? {
                    let lead = r.get::<_, bool>(2)?;
                    if lead {
                        can_dispatch |= r.get::<_, bool>(3)?;
                        managed.insert(id.clone());
                    }
                }
                tasks.insert(id);
            }
        }
        let mut launch_projects = Ids::new();
        if active_session {
            launch_projects.extend(own_project.iter().cloned());
        }
        if !managed.is_empty() {
            launch_projects.extend(ids(
                tx,
                "SELECT DISTINCT l.project_id FROM workstream_projects l
                 JOIN workstreams w ON w.id=l.workstream_id
                 JOIN projects p ON p.id=l.project_id
                 WHERE w.id IN (SELECT value FROM json_each(?1)) AND w.status='active'
                   AND p.visibility='normal' AND p.id!='noending-system'",
                [serde_json::to_string(&managed)?],
            )?);
        }
        Ok(Self {
            launch_projects,
            session: session.into(),
            agent_id,
            #[cfg(test)]
            active_agent,
            own_project,
            active_session,
            listed: if active_session { listed } else { Ids::new() },
            base_sessions,
            tasks,
            managed,
            can_dispatch,
            can_lead,
        })
    }

    pub(super) fn listed_projects(&self) -> &Ids {
        &self.listed
    }
    pub(crate) fn can_lead(&self) -> bool {
        self.can_lead
    }
    pub(crate) fn can_launch_in(&self, project: &str) -> bool {
        self.launch_projects.contains(project)
    }
    pub(crate) fn manages_task(&self, id: &str) -> bool {
        self.managed.contains(id)
    }
    pub(crate) fn task_details(&self, id: &str) -> bool {
        self.tasks.contains(id)
    }
    pub(crate) fn base_session_access(&self, id: &str) -> bool {
        self.base_sessions.contains(id)
    }

    pub(super) fn base_sessions(&self) -> &Ids {
        &self.base_sessions
    }

    pub(super) fn history_read(&self, db: &Db, id: &str) -> CliResult<bool> {
        if !self.active_session {
            return Ok(false);
        }
        if self.session == id {
            return Ok(true);
        }
        let project = db
            .read()
            .query_row(
                "SELECT project_id FROM project_session_membership WHERE session_id=?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(project.is_some_and(|p| self.listed.contains(&p)))
    }

    pub(crate) fn require(&self, allowed: bool) -> CliResult<()> {
        if allowed {
            Ok(())
        } else {
            Err(denied())
        }
    }
    pub(super) fn check_read(&self, db: &Db, command: &Command) -> CliResult<()> {
        let allowed = match command {
            Command::Show { kind, id }
            | Command::Freshness {
                kind: Some(kind),
                id: Some(id),
            } => match kind {
                Kind::Project => self.listed.contains(id),
                Kind::Session => self.history_read(db, id)?,
                Kind::Task => self.task_details(id),
            },
            Command::Messages(r) => self.history_read(db, &r.id)?,
            _ => true,
        };
        self.require(allowed)
    }
}
