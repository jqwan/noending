//! Effective object scopes for a verified session. All IDs come from current
//! project registrations and task ownership, never from request fields.
use super::{
    service::{Command, Kind},
    CliError, CliResult,
};
use crate::{agent, storage::Db, workspace::home::NoEndingHome};
use rusqlite::{params, Connection, Params};
use std::collections::BTreeSet;

type Ids = BTreeSet<String>;

pub(crate) struct Access {
    pub(crate) session: String,
    pub(crate) agent_id: Option<uuid::Uuid>,
    pub(crate) active_agent: bool,
    pub(crate) own_project: Option<String>,
    ordinary: Ids,
    launch_projects: Ids,
    projects: Ids,
    readable_sessions: Ids,
    tasks: Ids,
    editable: Ids,
    pub(crate) managed: Ids,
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
        let bound =
            own_project.as_ref().is_some_and(|p| ordinary.contains(p)) && agent_id.is_none();
        let active_session = !actor.is_archived()
            && (active_agent || bound || (own_project.is_none() && agent_id.is_none()));
        let mut projects = Ids::new();
        if active_agent {
            projects.clone_from(&ordinary);
        }
        if active_session && (bound || active_agent) {
            projects.extend(own_project.iter().cloned());
        }
        let mut readable_sessions = ids(
            tx,
            "SELECT m.session_id FROM project_session_membership m
            WHERE m.project_id IN (SELECT value FROM json_each(?1))",
            [serde_json::to_string(&projects)?],
        )?;
        readable_sessions.insert(session.to_owned());
        let mut tasks = Ids::new();
        let mut editable = Ids::new();
        let mut managed = Ids::new();
        if !projects.is_empty() {
            let mut stmt = tx.prepare(
                "SELECT w.id,w.visibility='normal',
                coalesce(w.owner_agent_id IS ?3 AND w.lead_session_id=?4,0)
                FROM workstreams w WHERE ?1 OR EXISTS(SELECT 1 FROM workstream_projects p
                    WHERE p.workstream_id=w.id AND p.project_id=?2)",
            )?;
            let mut rows = stmt.query(params![
                active_agent,
                own_project,
                agent_id.map(|a| a.to_string()),
                session
            ])?;
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                if r.get::<_, bool>(1)? {
                    if r.get::<_, bool>(2)? {
                        managed.insert(id.clone());
                    }
                    editable.insert(id.clone());
                }
                tasks.insert(id);
            }
        }
        let launch_projects = if active_agent {
            ordinary.clone()
        } else if !managed.is_empty() {
            ids(tx,"SELECT DISTINCT l.project_id FROM workstream_projects l JOIN workstreams w ON w.id=l.workstream_id
                WHERE w.id IN (SELECT value FROM json_each(?)) AND w.status='active'",
                [serde_json::to_string(&managed)?])?
                .intersection(&ordinary).cloned().collect()
        } else {
            Ids::new()
        };
        Ok(Self {
            launch_projects,
            session: session.into(),
            agent_id,
            active_agent,
            own_project,
            active_session,
            ordinary: if active_session && (bound || active_agent) {
                ordinary
            } else {
                Ids::new()
            },
            projects,
            readable_sessions,
            tasks,
            editable,
            managed,
        })
    }

    /// Listing basic ordinary project metadata does not authorize reading its history.
    pub(crate) fn ordinary_projects(&self) -> &Ids {
        &self.ordinary
    }
    pub(crate) fn project_read(&self, id: &str) -> bool {
        self.projects.contains(id)
    }
    pub(crate) fn can_lead(&self) -> bool {
        self.active_agent
            || self
                .own_project
                .as_ref()
                .is_some_and(|id| self.ordinary.contains(id))
    }
    pub(crate) fn can_launch_in(&self, project: &str) -> bool {
        self.launch_projects.contains(project)
    }
    pub(crate) fn manages_task(&self, id: &str) -> bool {
        self.managed.contains(id)
    }
    pub(crate) fn can_edit_documents(&self, id: &str) -> bool {
        self.editable.contains(id)
    }
    pub(crate) fn task_details(&self, id: &str) -> bool {
        self.tasks.contains(id)
    }
    pub(crate) fn session_read(&self, id: &str) -> bool {
        self.readable_sessions.contains(id)
    }
    pub(crate) fn base_session_access(&self, id: &str) -> bool {
        self.session_read(id)
    }
    pub(crate) fn summary_read(&self, kind: Kind, id: &str) -> bool {
        kind != Kind::Project && self.scoped_ids(kind).contains(id)
    }
    pub(super) fn scoped_ids(&self, kind: Kind) -> &Ids {
        match kind {
            Kind::Project => &self.projects,
            Kind::Session => &self.readable_sessions,
            Kind::Task => &self.tasks,
        }
    }
    pub(super) fn raw_sessions(&self) -> &Ids {
        &self.readable_sessions
    }
    pub(crate) fn require(&self, allowed: bool) -> CliResult<()> {
        if allowed {
            Ok(())
        } else {
            Err(denied())
        }
    }
    pub(crate) fn check_read(
        &self,
        db: &Db,
        home: &NoEndingHome,
        command: &Command,
    ) -> CliResult<()> {
        let allowed = match command {
            Command::Show { kind, id } => self.scoped_ids(*kind).contains(id),
            Command::Summary { kind, id, .. } => self.summary_read(*kind, id),
            Command::Messages(r) => self.session_read(&r.id),
            Command::Freshness {
                kind: Some(kind),
                id: Some(id),
            } => self.scoped_ids(*kind).contains(id),
            Command::Freshness {
                kind: None,
                id: None,
            } => true, // Defaults to the caller in Service.
            Command::ExtractionContext { kind, id, .. } => self.can_extract(*kind, id),
            Command::ReadExtraction { context_id, .. }
            | Command::SubmitExtraction { context_id, .. } => {
                return crate::context::interactive::check_access(
                    db,
                    home,
                    context_id,
                    self,
                    matches!(command, Command::SubmitExtraction { .. }),
                )
            }
            _ => true, // Other command families are checked by the service's mutation policy.
        };
        self.require(allowed)
    }
    pub(crate) fn can_extract(&self, kind: Kind, id: &str) -> bool {
        self.active_session
            && match kind {
                Kind::Project => false,
                Kind::Session => self.session_read(id) && (self.active_agent || id == self.session),
                Kind::Task => self.manages_task(id),
            }
    }
    pub(crate) fn can_save_summary(&self, _db: &Db, kind: Kind, id: &str) -> CliResult<bool> {
        Ok(self.can_extract(kind, id))
    }
}
