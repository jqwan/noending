//! Project membership for tasks.
use crate::{
    domain::*,
    error::{other, Result},
};
use rusqlite::{params, Connection, OptionalExtension};

pub fn project_ids_for_workstream(conn: &Connection, id: &str) -> Result<Vec<String>> {
    let mut st = conn.prepare(
        "SELECT project_id FROM workstream_projects WHERE workstream_id=?1 UNION ALL SELECT project_id FROM task_peer_projects WHERE workstream_id=?1 ORDER BY project_id",
    )?;
    let rows = st.query_map([id], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}
/// The binding is the privacy boundary, even when the agent is archived or
/// its directory is missing. Never infer it from the current lead.
pub(crate) fn agent_project_for_task(conn: &Connection, task: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT a.project_id FROM workstream_projects wp
        JOIN project_agents a ON a.project_id=wp.project_id
        WHERE wp.workstream_id=?",
            [task],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn initial_projects_conn(
    conn: &Connection,
    id: &str,
    projects: &[String],
) -> Result<()> {
    write_projects(conn, id, projects, true)
}
pub fn set_projects_conn(conn: &Connection, id: &str, projects: &[String]) -> Result<()> {
    write_projects(conn, id, projects, false)
}
fn write_projects(conn: &Connection, id: &str, projects: &[String], creating: bool) -> Result<()> {
    if super::get_workstream_conn(conn, id)?.is_none() {
        return Err(other("任务不存在"));
    }
    if !projects.iter().any(|p| !p.starts_with("peer:")) {
        return Err(other("invalid_arguments: 任务至少需要关联一个本地项目"));
    }
    let previous = project_ids_for_workstream(conn, id)?;
    let mut target = projects.to_vec();
    target.sort();
    target.dedup();
    let mut internal = None;
    for project in target.iter().filter(|p| !p.starts_with("peer:")) {
        if project == "noending-system" {
            return Err(other("任务不能关联系统项目"));
        }
        let row = super::workspace::get_project_conn(conn, project)?
            .ok_or_else(|| other("项目不存在"))?;
        if super::agent_profiles::path_for_project(conn, project)?.is_some() {
            if target.len() != 1 {
                return Err(other(
                    "invalid_arguments: 关联智能体项目时不能同时选择其他项目",
                ));
            }
            if row.visibility != "normal" && !previous.contains(project) {
                return Err(other("不能关联已归档的智能体项目"));
            }
            internal = Some(project.as_str());
        }
    }
    if (!creating || !previous.is_empty())
        && agent_project_for_task(conn, id)?.as_deref() != internal
    {
        return Err(other(
            "invalid_arguments: 不能在共享任务和智能体内部任务之间转换，也不能更换所属智能体",
        ));
    }
    if previous == target {
        return Ok(());
    }
    conn.execute(
        "DELETE FROM workstream_projects WHERE workstream_id=?1",
        [id],
    )?;
    crate::workspace::linked_tasks::set_projects(conn, id, &target)?;
    for project in target.iter().filter(|p| !p.starts_with("peer:")) {
        conn.execute(
            "INSERT OR IGNORE INTO workstream_projects(workstream_id,project_id) VALUES (?1,?2)",
            params![id, project],
        )?;
    }
    Ok(())
}
pub fn workstreams_for_project(conn: &Connection, id: &str) -> Result<Vec<Workstream>> {
    let mut st=conn.prepare("SELECT w.* FROM workstreams w JOIN workstream_projects p ON p.workstream_id=w.id WHERE p.project_id=?1 ORDER BY w.updated_at DESC,w.id")?;
    let rows = st.query_map([id], super::row_workstream)?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub fn purge_workstream_data_conn(conn: &Connection, id: &str) -> Result<()> {
    conn.execute("DELETE FROM workstreams WHERE id=?1", [id])?;
    Ok(())
}
