//! Effective object scopes for a verified session. All IDs come from current
//! workspace membership and effective appointments, never from request fields.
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
    chief: bool,
    project_leads: Ids,
    task_leads: Ids,
    // Terminal inspection and summary operations keep their narrower scope.
    base_projects: Ids,
    base_sessions: Ids,
    projects: Ids,
    readable_sessions: Ids,
    // Task details, linked projects, appointments and extraction stay scoped.
    tasks: Ids,
    // Active sessions can browse all tasks, including archived ones.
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
        let actor = db.get_session(session)?.ok_or_else(denied)?;
        let authority = agent::session_authority(db, home, &actor)?;
        let conn = db.read();
        let tx = conn.unchecked_transaction()?;
        let access = Self::from_snapshot(
            &tx,
            actor,
            authority.agent_id,
            authority.active_agent,
            authority.positions.iter(),
        )?;
        tx.commit()?;
        Ok(access)
    }

    // The caller already holds the team lock. Reuse its seats and SQLite
    // snapshot, so a concurrent reassignment cannot expose newly linked work.
    pub(crate) fn for_contacts(
        tx: &Connection,
        session: &str,
        team: &agent::Team,
    ) -> CliResult<Self> {
        let actor = Db::get_session_conn(tx, session)?.ok_or_else(denied)?;
        let id = agent::session_agent_id_conn(tx, session)?;
        let active = match id {
            Some(id) if !actor.is_archived() => agent::active_agent(tx, id)?,
            _ => false,
        };
        let positions = team
            .positions
            .iter()
            .filter(|p| active && id.is_some_and(|id| p.members.contains(&id)));
        Self::from_snapshot(tx, actor, id, active, positions)
    }

    fn from_snapshot<'a>(
        tx: &Connection,
        actor: crate::domain::Session,
        agent_id: Option<uuid::Uuid>,
        active_agent: bool,
        positions: impl Iterator<Item = &'a agent::TeamPosition>,
    ) -> CliResult<Self> {
        use agent::TeamPositionKind::*;
        let session = actor.id.as_str();
        let active = !actor.is_archived() && (agent_id.is_none() || active_agent);
        let mut access = Self {
            session: session.into(),
            agent_id,
            active_agent,
            own_project: actor.project_id,
            chief: false,
            project_leads: Ids::new(),
            task_leads: Ids::new(),
            base_projects: Ids::new(),
            projects: Ids::new(),
            base_sessions: Ids::new(),
            readable_sessions: Ids::new(),
            tasks: Ids::new(),
            active_session: active,
        };
        for position in positions {
            match (position.kind, position.target_id.clone()) {
                (Chief, _) => access.chief = true,
                (ProjectLead, Some(id)) => {
                    access.project_leads.insert(id);
                }
                (TaskLead, Some(id)) => {
                    access.task_leads.insert(id);
                }
                _ => {}
            }
        }
        let agent = agent_id.map(|id| id.to_string());
        let project_leads = serde_json::to_string(&access.project_leads)?;
        let task_leads = serde_json::to_string(&access.task_leads)?;
        // A profile project can only match its registered owner, even when an
        // administrative role can view every ordinary project.
        let projects = "SELECT p.id FROM projects p LEFT JOIN project_agents a ON a.project_id=p.id
              WHERE (a.agent_id=?1 AND p.id=?2) OR (a.project_id IS NULL AND
                (p.id=?2 OR ?3 OR p.id IN (SELECT value FROM json_each(?4))))";
        access.base_projects = ids(
            tx,
            projects,
            params![agent, access.own_project, false, project_leads],
        )?;
        access.projects = if active_agent {
            ids(
                tx,
                projects,
                params![agent, access.own_project, true, project_leads],
            )?
        } else {
            access.base_projects.clone()
        };
        let session_sql = "SELECT m.session_id FROM project_session_membership m
          WHERE m.project_id IN (SELECT value FROM json_each(?1))
          UNION SELECT ?2
          UNION SELECT m.session_id FROM collaboration_rooms r
          JOIN json_each(r.selected_members) choice
          JOIN project_session_membership m ON m.session_id=json_extract(choice.value,'$.session_id')
          WHERE r.task_id IN (SELECT value FROM json_each(?3))
            AND NOT EXISTS(SELECT 1 FROM project_agents a WHERE a.project_id=m.project_id)";
        access.base_sessions = ids(
            tx,
            session_sql,
            params![
                serde_json::to_string(&access.base_projects)?,
                session,
                task_leads
            ],
        )?;
        access.readable_sessions = if access.projects == access.base_projects {
            access.base_sessions.clone()
        } else {
            ids(
                tx,
                session_sql,
                params![
                    serde_json::to_string(&access.projects)?,
                    session,
                    task_leads
                ],
            )?
        };
        // Project history alone does not grant full task details.
        let task_projects = access.responsibility_projects();
        access.tasks = ids(tx, "SELECT w.id FROM workstreams w WHERE
                w.id IN (SELECT value FROM json_each(?1))
             OR EXISTS(SELECT 1 FROM workstream_projects p WHERE p.workstream_id=w.id AND p.project_id IN (SELECT value FROM json_each(?2)))
             OR (?3 AND NOT EXISTS(SELECT 1 FROM workstream_projects p WHERE p.workstream_id=w.id))
             OR EXISTS(SELECT 1 FROM collaboration_rooms r JOIN json_each(r.selected_members) m WHERE r.task_id=w.id AND json_extract(m.value,'$.session_id')=?4)",
            params![task_leads,serde_json::to_string(task_projects)?,access.chief,session])?;
        Ok(access)
    }
    pub(crate) fn is_chief(&self) -> bool {
        self.chief
    }
    pub(crate) fn responsible_agent_id(&self) -> Option<uuid::Uuid> {
        self.agent_id
            .filter(|_| !self.project_leads.is_empty() || !self.task_leads.is_empty())
    }
    pub(crate) fn leads_project(&self, id: &str) -> bool {
        self.project_leads.contains(id)
    }
    pub(crate) fn leads_task(&self, id: &str) -> bool {
        self.task_leads.contains(id)
    }
    pub(crate) fn project_read(&self, id: &str) -> bool {
        self.projects.contains(id)
    }
    pub(super) fn responsibility_projects(&self) -> &Ids {
        if self.chief {
            &self.projects
        } else {
            &self.base_projects
        }
    }
    pub(crate) fn task_details(&self, id: &str) -> bool {
        self.tasks.contains(id)
    }
    pub(crate) fn session_read(&self, id: &str) -> bool {
        self.readable_sessions.contains(id)
    }
    pub(crate) fn base_session_access(&self, id: &str) -> bool {
        self.base_sessions.contains(id)
    }
    pub(crate) fn summary_read(&self, kind: Kind, id: &str) -> bool {
        (kind == Kind::Task && self.active_session) || self.scoped_ids(kind).contains(id)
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
            Command::Show { kind, id } | Command::Summary { kind, id, .. } => {
                self.summary_read(*kind, id)
            }
            Command::Messages(r) => self.session_read(&r.id),
            Command::TaskProjects { id } => self.task_details(id),
            Command::Freshness {
                kind: Some(kind),
                id: Some(id),
            } => self.summary_read(*kind, id),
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
            Command::RoomResolve { task } => {
                let room = db.collaboration_room_by_task(task)?;
                match room {
                    None => self.task_details(task),
                    Some((room, _)) => self.room_member(db, &room.id, None)?,
                }
            }
            Command::RoomShow { room } => self.room_member(db, room, None)?,
            Command::RoomMessages { room, run, .. } => {
                self.room_history(db, room, run.as_deref())?
            }
            _ => true, // Other command families are checked by the service's mutation policy.
        };
        self.require(allowed)
    }
    pub(crate) fn can_extract(&self, kind: Kind, id: &str) -> bool {
        match kind {
            Kind::Project => self.base_projects.contains(id),
            Kind::Session => self.base_session_access(id),
            Kind::Task => self.leads_task(id) || (self.chief && self.task_details(id)),
        }
    }
    pub(crate) fn can_save_summary(&self, db: &Db, kind: Kind, id: &str) -> CliResult<bool> {
        Ok(match kind {
            Kind::Project => {
                self.base_projects.contains(id)
                    && (self.chief
                        || self.leads_project(id)
                        || (self.agent_id.is_some() && self.own_project.as_deref() == Some(id)))
            }
            Kind::Task => self.leads_task(id) || (self.chief && self.task_details(id)),
            Kind::Session => {
                let project = db.get_session(id)?.and_then(|s| s.project_id);
                self.base_session_access(id)
                    && (id == self.session
                        || self.chief
                        || project.as_deref().is_some_and(|p| {
                            self.leads_project(p)
                                || (self.agent_id.is_some()
                                    && self.own_project.as_deref() == Some(p))
                        }))
            }
        })
    }
    fn room_member(&self, db: &Db, room: &str, run: Option<&str>) -> CliResult<bool> {
        Ok(db.read().query_row(
            "SELECT EXISTS(SELECT 1 FROM collaboration_rooms r JOIN json_each(r.selected_members) m
               WHERE r.id=?1 AND json_extract(m.value,'$.session_id')=?2 AND ?3 IS NULL)
             OR EXISTS(SELECT 1 FROM collaboration_runs r JOIN collaboration_run_members m ON m.run_id=r.id
               WHERE r.room_id=?1 AND m.session_id=?2 AND r.id=?3)",
            params![room,self.session,run],|r|r.get(0))?)
    }
    // Decisions are shared with every active session. A citation into the
    // private room requires membership in the referenced run.
    pub(super) fn can_cite_room(&self, db: &Db, reference: &serde_json::Value) -> CliResult<bool> {
        let Some(room) = reference["room_id"].as_str() else {
            return Ok(reference["room_id"].is_null() && reference["message_seq"].is_null());
        };
        if reference["message_seq"].is_null() {
            return self.room_member(db, room, None);
        }
        let Some(seq) = reference["message_seq"].as_i64() else {
            return Ok(false);
        };
        Ok(db.read().query_row(
            "SELECT EXISTS(SELECT 1 FROM collaboration_messages m
              JOIN collaboration_run_members x ON x.run_id=m.run_id
              WHERE m.room_id=?1 AND m.seq=?2 AND x.session_id=?3)",
            params![room, seq, self.session],
            |r| r.get(0),
        )?)
    }
    fn room_history(&self, db: &Db, room: &str, run: Option<&str>) -> CliResult<bool> {
        if let Some(run) = run {
            return self.room_member(db, room, Some(run));
        }
        // Omitted run requests full room history. Only allow that if the
        // caller was admitted to every run; otherwise use the run-specific API.
        Ok(self.room_member(db,room,None)? && !db.read().query_row(
            "SELECT EXISTS(SELECT 1 FROM collaboration_runs r WHERE r.room_id=?1 AND NOT EXISTS(
                SELECT 1 FROM collaboration_run_members m WHERE m.run_id=r.id AND m.session_id=?2))",
            params![room,self.session],|r|r.get::<_,bool>(0))?)
    }
}
