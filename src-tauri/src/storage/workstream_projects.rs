//! Project membership for tasks.
use crate::{
    domain::*,
    error::{other, Result},
};
use rusqlite::{params, Connection};

pub fn project_ids_for_workstream(conn: &Connection, id: &str) -> Result<Vec<String>> {
    let mut st = conn.prepare(
        "SELECT project_id FROM workstream_projects WHERE workstream_id=?1 UNION ALL SELECT project_id FROM task_peer_projects WHERE workstream_id=?1 ORDER BY project_id",
    )?;
    let rows = st.query_map([id], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// Return whether membership changed, so the caller can retire active rounds
/// in this transaction without revoking work on a reorder or a retry.
pub fn set_projects_conn(conn: &Connection, id: &str, projects: &[String]) -> Result<bool> {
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
    for project in target.iter().filter(|p| !p.starts_with("peer:")) {
        if project == "noending-system" {
            return Err(other("任务不能关联系统项目"));
        }
        let row = super::workspace::get_project_conn(conn, project)?
            .ok_or_else(|| other("项目不存在"))?;
        if row.visibility != "normal" && !previous.contains(project) {
            return Err(other("不能关联已归档的项目"));
        }
    }
    if previous == target {
        return Ok(false);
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
    Ok(true)
}
pub fn workstreams_for_project(conn: &Connection, id: &str) -> Result<Vec<Workstream>> {
    let mut st=conn.prepare("SELECT w.* FROM workstreams w JOIN workstream_projects p ON p.workstream_id=w.id WHERE p.project_id=?1 ORDER BY w.updated_at DESC,w.id")?;
    let rows = st.query_map([id], super::row_workstream)?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub fn purge_workstream_data_conn(conn: &Connection, id: &str) -> Result<()> {
    // The project retains any unmerged directories as normal linked paths.
    conn.execute(
        "DELETE FROM item_worktrees WHERE origin='' AND item_id IN
        (SELECT id FROM task_items WHERE task_id=?1)",
        [id],
    )?;
    conn.execute("DELETE FROM workstreams WHERE id=?1", [id])?;
    Ok(())
}
