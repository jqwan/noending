//! Workstream commands and the card projection.
//!
//! Explicit project memberships and archive state land here.
//! `workstream_cards` is the Home/Sidebar projection, and
//! `commands.rs` re-exports it so existing tests keep their path.
//!
//! Every command here is a thin door: it takes the arguments, then calls
//! `workspace::workstream`, which holds the policy and is testable against a
//! temp DB with a scripted [`crate::workspace::WorkspaceAttaching`]. No
//! invariant is implemented twice.

use serde::Serialize;
use tauri::State;

use crate::domain::*;
use crate::error::Result;
use crate::storage::Db;
use crate::workspace::workstream::{self};

use super::{with_db, AppState};

// ---------------- Workstreams ----------------

/// Read-only probe for the path picker's feedback line: what would happen if
/// this string were attached as a working path, and which Project it would
/// project onto. Advisory only — the attacher decides at create time.
#[tauri::command]
pub async fn probe_workspace_path(
    state: State<'_, AppState>,
    layer: State<'_, std::sync::Arc<crate::workspace::wiring::WorkspaceLayer>>,
    path: String,
) -> Result<crate::workspace::probe::PathProbe> {
    let db = state.db.clone();
    let layer = layer.inner().clone();
    super::run_on_blocking_worker(move || {
        let projection = layer.projection();
        crate::workspace::probe::probe_workspace_path(
            &db,
            projection.observer(),
            projection.policy(),
            &path,
        )
    })
    .await?
}

/// The path picker's "recent / known directories" candidates, ranked by recent
/// session activity. Pure reads; nothing here creates a WorkspacePath.
#[tauri::command]
pub fn list_recent_workspace_paths(
    state: State<AppState>,
    layer: State<'_, std::sync::Arc<crate::workspace::wiring::WorkspaceLayer>>,
    limit: Option<usize>,
) -> Result<Vec<crate::workspace::probe::RecentWorkspacePath>> {
    let projection = layer.projection();
    with_db(&state, |db| {
        crate::workspace::probe::list_recent_workspace_paths(
            db,
            projection.policy(),
            limit.unwrap_or(8).clamp(1, 50),
        )
    })
}

#[tauri::command]
pub fn delete_workstream_permanently(state: State<AppState>, workstream_id: String) -> Result<()> {
    with_db(&state, |db| {
        workstream::delete_workstream_permanently(db, &workstream_id)
    })
}

/// Card view for Home and task lists.
#[derive(Serialize)]
pub struct WorkstreamCardView {
    #[serde(flatten)]
    pub workstream: Workstream,
    pub projects: Vec<workstream::WorkstreamProject>,
    /// Latest task change.
    pub last_activity_at: Option<String>,
    #[serde(flatten)]
    pub flow: crate::workspace::task_space::Card,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub development: Vec<serde_json::Value>,
}

pub(crate) fn later_ts(a: &Option<String>, b: &Option<String>) -> Option<String> {
    let key = |s: &String| {
        chrono::DateTime::parse_from_rfc3339(s)
            .map(|t| t.with_timezone(&chrono::Utc))
            .ok()
    };
    match (a, b) {
        (None, x) | (x, None) => x.clone(),
        (Some(x), Some(y)) => {
            let (xt, yt) = (key(x), key(y));
            match (xt, yt) {
                (Some(xt), Some(yt)) => {
                    if yt > xt {
                        Some(y.clone())
                    } else {
                        Some(x.clone())
                    }
                }
                // unparseable timestamps fall back to string order
                _ => {
                    if y.as_str() > x.as_str() {
                        Some(y.clone())
                    } else {
                        Some(x.clone())
                    }
                }
            }
        }
    }
}

#[tauri::command]
pub async fn list_workstream_cards(state: State<'_, AppState>) -> Result<Vec<WorkstreamCardView>> {
    let db = state.db.clone();
    super::run_on_blocking_worker(move || workstream_cards(&db)).await?
}

/// Compose card views from task and item activity.
/// Also the testable core of `list_workstream_cards`.
pub fn workstream_cards(db: &Db) -> Result<Vec<WorkstreamCardView>> {
    let mut cards = Vec::new();
    for w in db.list_workstreams(None)? {
        let projects = workstream::projects_for_workstream(db, &w.id)?;
        // Item state, dispatch feedback and activity must describe the same snapshot.
        let conn = db.read();
        let tx = conn.unchecked_transaction()?;
        let item_activity: Option<String> = tx.query_row(
            "SELECT MAX(updated_at) FROM task_items WHERE task_id=?1",
            [&w.id],
            |r| r.get(0),
        )?;
        // The sort falls back to updated_at for tasks without work activity.
        let (flow, latest) = crate::workspace::task_space::card(&tx, &w.id)?;
        let last_activity_at = later_ts(&item_activity, &latest);
        let directories = crate::workspace::task_development::snapshot(&tx, &w.id, true)?;
        drop(tx);
        drop(conn);
        cards.push(WorkstreamCardView {
            development: directories
                .into_iter()
                .map(|row| row.resolve(false))
                .collect(),
            flow,
            projects,
            last_activity_at,
            workstream: w,
        });
    }
    cards.sort_by(|a, b| {
        let key = |c: &WorkstreamCardView| {
            c.last_activity_at
                .as_deref()
                .or(Some(c.workstream.updated_at.as_str()))
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        };
        key(b).cmp(&key(a))
    });
    Ok(cards)
}

#[tauri::command]
pub async fn task_read(
    state: State<'_, AppState>,
    name: String,
    args: serde_json::Value,
) -> Result<serde_json::Value> {
    let db = state.db.clone();
    super::run_on_blocking_worker(move || {
        crate::workspace::task_space::read(&db, None, &name, &args)
    })
    .await?
}
#[tauri::command]
pub async fn task_write(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    name: String,
    args: serde_json::Value,
    request_id: String,
) -> Result<serde_json::Value> {
    use tauri::Emitter;
    let db = state.db.clone();
    let result = super::run_on_blocking_worker(move || {
        crate::workspace::task_space::write(&db, None, &name, &args, &request_id)
    })
    .await??;
    let _ = app.emit("tasks-changed", ());
    if result["handoff_sent"] == true
        || result["development"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["state"] == "blocked"))
    {
        super::notify_mailbox_changed(&app);
    }
    Ok(result)
}

#[tauri::command]
pub fn task_projects(state: State<AppState>) -> Result<Vec<serde_json::Value>> {
    crate::workspace::linked_tasks::projects(&state.db.read())
}

#[derive(Serialize)]
pub struct SessionTaskWorkItem {
    pub id: String,
    pub title: String,
    pub status: String,
    pub blocked: bool,
    pub activity_status: Option<String>,
    pub dispatch_id: Option<String>,
}

#[derive(Serialize)]
pub struct SessionTaskWork {
    pub task_id: String,
    pub title: String,
    pub status: String,
    pub role: String,
    pub items: Vec<SessionTaskWorkItem>,
}

#[tauri::command]
pub fn session_task_work(
    state: State<AppState>,
    session_id: String,
) -> Result<Vec<SessionTaskWork>> {
    with_db(&state, |db| session_task_work_for(db, &session_id))
}

pub fn session_task_work_for(db: &Db, session_id: &str) -> Result<Vec<SessionTaskWork>> {
    use std::collections::HashMap;

    let conn = db.read();
    let query = format!(
        "SELECT task_id,title,status,role,item_id,item_title,item_status,blocked,dispatch_id,activity_status
         FROM (
           SELECT w.id AS task_id,w.title,w.status,'lead' AS role,i.id AS item_id,
                  i.title AS item_title,i.status AS item_status,i.blocked,NULL AS dispatch_id,
                  CASE WHEN i.status='review' THEN '待验收' WHEN i.blocked THEN '受阻' END AS activity_status,
                  w.updated_at AS sort_at
           FROM workstreams w
           LEFT JOIN {} i ON i.task_id=w.id AND i.status IN ('pending','active','review')
           WHERE w.lead_session_id=?1 AND w.visibility='normal'
             AND w.status NOT IN ('completed','cancelled')
           UNION ALL
           SELECT w.id,w.title,w.status,'worker',i.id,i.title,i.status,i.blocked,d.id,
                  CASE WHEN i.status='review' THEN '待验收'
                       WHEN i.blocked THEN '受阻'
                       WHEN d.feedback='superseded' THEN '待核实停止'
                       WHEN d.delivery='uncertain' THEN '送达待核实'
                       WHEN d.accepted_at IS NOT NULL THEN '已接单'
                       ELSE '待接单' END,w.updated_at
           FROM dispatch_state d
           JOIN {} i ON i.id=d.item_id AND i.task_id=d.task_id AND i.status IN ('pending','active','review')
           JOIN workstreams w ON w.id=d.task_id
           WHERE d.target_session_id=?1 AND d.active=1 AND d.stop_verified=0
             AND d.delivery IN ('delivered','uncertain') AND w.visibility='normal'
             AND w.status NOT IN ('completed','cancelled')
         ) ORDER BY sort_at DESC,task_id,role,item_id",
        crate::workspace::task_flow::ITEMS,
        crate::workspace::task_flow::ITEMS,
    );
    let mut stmt = conn.prepare(&query)?;
    let mut rows = stmt.query([session_id])?;
    let mut result: Vec<SessionTaskWork> = Vec::new();
    let mut positions = HashMap::new();
    while let Some(row) = rows.next()? {
        let task_id: String = row.get(0)?;
        let title: String = row.get(1)?;
        let status: String = row.get(2)?;
        let role: String = row.get(3)?;
        let key = (task_id.clone(), role.clone());
        let index = *positions.entry(key).or_insert_with(|| {
            result.push(SessionTaskWork {
                task_id,
                title,
                status,
                role,
                items: Vec::new(),
            });
            result.len() - 1
        });
        if let Some(id) = row.get::<_, Option<String>>(4)? {
            result[index].items.push(SessionTaskWorkItem {
                id,
                title: row.get(5)?,
                status: row.get(6)?,
                blocked: row.get::<_, Option<bool>>(7)?.unwrap_or(false),
                dispatch_id: row.get(8)?,
                activity_status: row.get(9)?,
            });
        }
    }
    Ok(result)
}

#[cfg(test)]
mod session_task_work_tests {
    use super::*;

    #[test]
    fn lists_current_lead_tasks_and_live_assignments_only() {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("tasks.db")).unwrap();
        db.write()
            .execute_batch(
                "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES
                   ('lead','codex','lead-native','test','test'),
                   ('other','codex','other-native','test','test'),
                   ('worker','codex','worker-native','test','test');
                 INSERT INTO workstreams(id,title,lead_session_id,visibility,status,created_at,updated_at) VALUES
                   ('lead-task','负责工作','lead','normal','active','1','3'),
                   ('run-task','执行工作','other','normal','active','1','2'),
                   ('closed-task','结束工作','other','normal','completed','1','4');
                 INSERT INTO task_items(id,task_id,title,status,created_at,updated_at) VALUES
                   ('lead-item','lead-task','待办事项','pending','1','1'),
                   ('run-item','run-task','执行事项','active','1','1'),
                   ('help-item','run-task','受阻事项','active','1','1'),
                   ('review-item','run-task','验收事项','active','1','1'),
                   ('closed-item','closed-task','已结束事项','active','1','1');
                 INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,target_session_id,
                   project_id,native_id,tool,path_id,message_id,delivery,active,created_at,updated_at) VALUES
                   ('run-dispatch','run-task','run-item',1,'workspace','other','worker','','native','codex','path','letter','delivered',1,'1','1'),
                   ('help-dispatch','run-task','help-item',1,'workspace','other','worker','','native','codex','path','00000000-0000-4000-8000-000000000011','delivered',1,'1','1'),
                   ('review-dispatch','run-task','review-item',1,'workspace','other','worker','','native','codex','path','00000000-0000-4000-8000-000000000012','delivered',1,'1','1'),
                   ('closed-dispatch','closed-task','closed-item',1,'workspace','other','worker','','native','codex','path','closed-letter','delivered',0,'1','1');
                 INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,feedback,reply_to,dispatch_late,created_at) VALUES
                   ('00000000-0000-4000-8000-000000000021','other','worker','需要帮助','blocked','00000000-0000-4000-8000-000000000011',0,'1'),
                   ('00000000-0000-4000-8000-000000000022','other','worker','已完成','review','00000000-0000-4000-8000-000000000012',0,'2');
                 UPDATE dispatches SET accepted_at='1' WHERE id IN ('run-dispatch','help-dispatch','review-dispatch');",
            )
            .unwrap();

        let worker = session_task_work_for(&db, "worker").unwrap();
        assert_eq!(worker.len(), 1);
        assert_eq!(worker[0].task_id, "run-task");
        assert_eq!(worker[0].role, "worker");
        assert_eq!(
            worker[0]
                .items
                .iter()
                .find(|item| item.id == "run-item")
                .unwrap()
                .activity_status
                .as_deref(),
            Some("已接单")
        );
        assert_eq!(
            worker[0]
                .items
                .iter()
                .find(|item| item.id == "help-item")
                .unwrap()
                .activity_status
                .as_deref(),
            Some("受阻")
        );
        assert_eq!(
            worker[0]
                .items
                .iter()
                .find(|item| item.id == "review-item")
                .unwrap()
                .activity_status
                .as_deref(),
            Some("待验收")
        );

        let lead = session_task_work_for(&db, "lead").unwrap();
        assert_eq!(lead.len(), 1);
        assert_eq!(lead[0].task_id, "lead-task");
        assert_eq!(lead[0].role, "lead");
        assert_eq!(lead[0].items[0].id, "lead-item");
    }
}
