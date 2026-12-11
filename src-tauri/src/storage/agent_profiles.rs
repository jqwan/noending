//! Maps each agent project to the working directory created for it.
use crate::{domain::WorkspacePath, error::Result};
use rusqlite::{params, Connection, OptionalExtension};

pub fn path_for_project(conn: &Connection, project_id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT workspace_path_id FROM project_agents WHERE project_id=?1",
            [project_id],
            |row| row.get(0),
        )
        .optional()?)
}

pub(crate) fn registration_for_path(
    conn: &Connection,
    path: &str,
) -> Result<Option<(uuid::Uuid, String)>> {
    Ok(conn
        .query_row(
            "SELECT agent_id,project_id FROM project_agents WHERE workspace_path_id=?1",
            [path],
            |row| Ok((read_agent_id(row, 0)?, row.get(1)?)),
        )
        .optional()?)
}

pub(crate) fn read_agent_id(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<uuid::Uuid> {
    let value: String = row.get(index)?;
    uuid::Uuid::parse_str(&value).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub(crate) fn registration_for_project(
    conn: &Connection,
    project_id: &str,
) -> Result<Option<(uuid::Uuid, String)>> {
    Ok(conn
        .query_row(
            "SELECT agent_id,workspace_path_id FROM project_agents WHERE project_id=?1",
            [project_id],
            |row| Ok((read_agent_id(row, 0)?, row.get(1)?)),
        )
        .optional()?)
}

pub(crate) struct RegisteredAgent {
    pub id: uuid::Uuid,
    pub project_id: String,
    pub name: String,
    pub path: String,
    pub archived: bool,
}

pub(crate) fn registered_agents(
    conn: &Connection,
    include_archived: bool,
) -> Result<Vec<RegisteredAgent>> {
    let mut statement = conn.prepare(
        "SELECT p.id, p.name, wp.canonical_path, p.visibility='archived', a.agent_id FROM project_agents a
         JOIN projects p ON p.id=a.project_id
         JOIN workspace_paths wp ON wp.id=a.workspace_path_id
         WHERE ?1 OR p.visibility='normal'
         ORDER BY p.name COLLATE NOCASE, wp.canonical_path",
    )?;
    let rows = statement.query_map([include_archived], |row| {
        Ok(RegisteredAgent {
            id: read_agent_id(row, 4)?,
            project_id: row.get(0)?,
            name: row.get(1)?,
            path: row.get(2)?,
            archived: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn register(conn: &Connection, agent_id: uuid::Uuid, path: &WorkspacePath) -> Result<()> {
    if path.project_id == crate::workspace::project::SYSTEM_PROJECT_ID {
        return Err(crate::error::other("系统项目不能登记为智能体档案"));
    }
    conn.execute(
        "INSERT INTO project_agents(agent_id,project_id,workspace_path_id) VALUES(?1,?2,?3)",
        params![agent_id.to_string(), path.project_id, path.id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_agent_routes_include_archived_only_when_requested() {
        let conn = Connection::open_in_memory().unwrap();
        crate::storage::schema::open_or_create(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, visibility, created_at, updated_at) VALUES
                ('project-1', 'Active', 'normal', 'now', 'now'),
                ('project-2', 'Archived', 'archived', 'now', 'now'),
                ('project-3', 'Ordinary', 'normal', 'now', 'now');
             INSERT INTO workspace_paths (id, canonical_path, project_id) VALUES
                ('path-1', '/active-archive', 'project-1'),
                ('path-2', '/archived-archive', 'project-2');
             INSERT INTO project_agents (agent_id,project_id, workspace_path_id) VALUES
                ('9e97341a-6653-4147-a348-ec8e862bc61b','project-1', 'path-1'), ('cfcd5fde-077f-4209-b43b-f75ba7a30bd1','project-2', 'path-2');",
        )
        .unwrap();

        let active = registered_agents(&conn, false).unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].project_id, "project-1");
        assert!(!active[0].archived);

        let all = registered_agents(&conn, true).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].project_id, "project-2");
        assert_eq!(all[1].name, "Archived");
        assert_eq!(all[1].path, "/archived-archive");
        assert!(all[1].archived);
    }
}
