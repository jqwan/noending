//! Task lifecycle and project membership.
//!
//! Visibility (`normal | archived`) is independent of task progress. Archive/restore
//! preserve projects and items. Permanent deletion requires
//! archive state, removes task-owned data, and preserves sessions
//! and physical paths. Project membership does not import sessions or copy paths.

use super::task_flow;
use serde::Serialize;

use crate::domain::*;
use crate::error::{other, Result};
use crate::storage::workstream_projects::purge_workstream_data_conn;
use crate::storage::{new_id, now, Db};

use super::WorkspaceAttaching;

/// Managed Tauri state carrying the one runtime implementation of
/// [`WorkspaceAttaching`] (`workspace::wiring::WorkspaceLayer`).
///
/// Path probing and launcher commands reuse this shared workspace service.
pub struct PathService {
    attaching: std::sync::Arc<dyn WorkspaceAttaching + Send + Sync>,
}

impl PathService {
    pub fn new(attaching: std::sync::Arc<dyn WorkspaceAttaching + Send + Sync>) -> Self {
        Self { attaching }
    }

    pub fn attaching(&self) -> &dyn WorkspaceAttaching {
        &*self.attaching
    }
}

// Creation and project membership
pub fn create_workstream(
    db: &Db,
    title: &str,
    description: &str,
    project_ids: &[String],
) -> Result<Workstream> {
    crate::storage::ensure_not_empty("任务标题", title)?;
    let task = Workstream {
        id: new_id(),
        title: title.trim().into(),
        description: description.trim().into(),
        visibility: "normal".into(),
        created_at: now(),
        updated_at: now(),
    };
    db.tx(|tx| {
        crate::storage::upsert_workstream_conn(tx, &task)?;
        crate::storage::workstream_projects::set_projects_conn(tx, &task.id, project_ids)?;
        task_flow::record_at(tx, &task.id, None, "task_create", &task.updated_at)?;
        Ok(())
    })?;
    Ok(task)
}
pub fn set_workstream_projects(db: &Db, id: &str, projects: &[String]) -> Result<()> {
    db.tx(|tx| {
        task_flow::writable(tx, id)?;
        if crate::storage::workstream_projects::set_projects_conn(tx, id, projects)? {
            task_flow::revoke(tx, id, "项目关联已变化")?;
        }
        task_flow::touch(tx, id)
    })
}

// Archive state

/// Archive preserves projects and items.
///
/// Absolute, not a toggle: a retry or double click must not quietly
/// un-archive the Workstream.
pub fn archive_workstream(db: &Db, workstream_id: &str) -> Result<Workstream> {
    db.tx(|tx| {
        let mut w = crate::storage::get_workstream_conn(tx, workstream_id)?
            .ok_or_else(|| other("任务不存在"))?;
        if w.visibility == workstream_visibility::ARCHIVED {
            return Ok(w);
        }
        task_flow::revoke(tx, workstream_id, "任务已归档")?;
        w.visibility = workstream_visibility::ARCHIVED.into();
        w.updated_at = now();
        crate::storage::upsert_workstream_conn(tx, &w)?;
        task_flow::record_at(tx, workstream_id, None, "task_archive", &w.updated_at)?;
        Ok(w)
    })
}

/// Unarchive without changing task data or associations.
pub fn restore_workstream(db: &Db, id: &str) -> Result<Workstream> {
    edit_fields(db, id, None, None, true)
}
pub fn update_workstream_fields(
    db: &Db,
    id: &str,
    title: Option<&str>,
    description: Option<&str>,
) -> Result<Workstream> {
    if title.is_none() && description.is_none() {
        return Err(other("需要提供任务标题或说明"));
    }
    if let Some(title) = title {
        crate::storage::ensure_not_empty("任务标题", title)?;
    }
    edit_fields(db, id, title, description, false)
}

fn edit_fields(
    db: &Db,
    id: &str,
    title: Option<&str>,
    description: Option<&str>,
    restore: bool,
) -> Result<Workstream> {
    db.tx(|tx| {
        let mut w =
            crate::storage::get_workstream_conn(tx, id)?.ok_or_else(|| other("任务不存在"))?;
        if title.is_some_and(|t| t.trim() != w.title)
            || description.is_some_and(|d| d != w.description)
        {
            task_flow::revoke(tx, id, "任务要求已变化")?;
        }
        if let Some(title) = title {
            w.title = title.trim().into();
        }
        if let Some(description) = description {
            w.description = description.into();
        }
        if restore {
            if w.visibility == workstream_visibility::NORMAL {
                return Ok(w);
            }
            w.visibility = workstream_visibility::NORMAL.into();
        } else {
            task_flow::writable(tx, id)?;
        }
        w.updated_at = now();
        crate::storage::upsert_workstream_conn(tx, &w)?;
        let kind = if restore {
            "task_restore"
        } else {
            "task_update"
        };
        task_flow::record_at(tx, id, None, kind, &w.updated_at)?;
        Ok(w)
    })
}

/// Save the desktop edit form atomically. Only explicit project edits
/// affect membership; a stale form cannot reverse an archive.
pub fn update_with_associations(
    db: &Db,
    payload: &Workstream,
    projects: Option<&[String]>,
) -> Result<()> {
    crate::storage::ensure_not_empty("任务标题", &payload.title)?;
    db.tx(|tx| {
        let mut task = crate::storage::get_workstream_conn(tx, &payload.id)?
            .ok_or_else(|| other("任务不存在"))?;
        if payload.visibility != task.visibility {
            return Err(other(
                "归档与恢复请用 archive_workstream / restore_workstream",
            ));
        }
        task_flow::writable(tx, &task.id)?;
        let fields_changed =
            task.title != payload.title.trim() || task.description != payload.description;
        task.title = payload.title.trim().into();
        task.description = payload.description.clone();
        task.updated_at = now();
        crate::storage::upsert_workstream_conn(tx, &task)?;
        let projects_changed = match projects {
            Some(projects) => {
                crate::storage::workstream_projects::set_projects_conn(tx, &task.id, projects)?
            }
            None => false,
        };
        if fields_changed || projects_changed {
            task_flow::revoke(tx, &task.id, "任务要求或项目关联已变化")?;
        }
        task_flow::record_at(tx, &task.id, None, "task_update", &task.updated_at)?;
        Ok(())
    })
}

/// The only irreversible action in this module, and the reason it is gated on
/// `archived`: the user must have already moved the Workstream out of the way,
/// and the recycle bin is where "delete for real" is offered.
pub fn delete_workstream_permanently(db: &Db, workstream_id: &str) -> Result<()> {
    db.tx(|tx| {
        let w = crate::storage::get_workstream_conn(tx, workstream_id)?
            .ok_or_else(|| other("任务不存在"))?;
        if w.visibility != workstream_visibility::ARCHIVED {
            return Err(other("只能永久删除已归档任务"));
        }
        purge_workstream_data_conn(tx, workstream_id)
    })
}

// Projections

/// A task's explicit project associations, without directory snapshots or roles.
#[derive(Debug, Clone, Serialize)]
pub struct WorkstreamProject {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_agent: bool,
    pub id: Id,
    pub name: String,
}

pub fn projects_for_workstream(db: &Db, workstream_id: &str) -> Result<Vec<WorkstreamProject>> {
    projects_for_workstream_conn(&db.read(), workstream_id)
}

pub(super) fn projects_for_workstream_conn(
    c: &rusqlite::Connection,
    workstream_id: &str,
) -> Result<Vec<WorkstreamProject>> {
    let mut local = c.prepare(
        "SELECT p.id,p.name,a.project_id IS NOT NULL
        FROM workstream_projects w JOIN projects p ON p.id=w.project_id
        LEFT JOIN project_agents a ON a.project_id=p.id
        WHERE w.workstream_id=?1 ORDER BY p.updated_at DESC,p.id",
    )?;
    let mut result = local
        .query_map([workstream_id], |r| {
            Ok(WorkstreamProject {
                id: r.get(0)?,
                name: r.get(1)?,
                workspace: None,
                is_agent: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // The last advertised project kind is display metadata, never dispatch authority.
    let mut stmt = c.prepare(r#"SELECT p.project_id,p.name,p.workspace,
        coalesce(json_extract(c.directory,'$.projects."' || substr(p.project_id,length('peer:' || c.link || ':')+1) || '".is_agent'),0)
        FROM task_peer_projects p LEFT JOIN task_peer_cache c
          ON p.project_id LIKE 'peer:' || c.link || ':%'
        WHERE p.workstream_id=? ORDER BY p.name,p.project_id"#)?;
    for row in stmt.query_map([workstream_id], |r| {
        Ok(WorkstreamProject {
            id: r.get(0)?,
            name: r.get(1)?,
            workspace: r.get(2)?,
            is_agent: r.get(3)?,
        })
    })? {
        result.push(row?);
    }
    Ok(result)
}
