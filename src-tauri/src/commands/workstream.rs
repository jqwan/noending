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

use rusqlite::OptionalExtension;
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
    /// Latest summary or task item activity.
    pub last_activity_at: Option<String>,
    #[serde(flatten)]
    pub flow: crate::workspace::task_space::Card,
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
pub fn list_workstream_cards(state: State<AppState>) -> Result<Vec<WorkstreamCardView>> {
    with_db(&state, workstream_cards)
}

/// Compose card views from tasks, summaries and items.
/// Also the testable core of `list_workstream_cards`.
pub fn workstream_cards(db: &Db) -> Result<Vec<WorkstreamCardView>> {
    let mut cards = Vec::new();
    for w in db.list_workstreams(None)? {
        let projects = workstream::projects_for_workstream(db, &w.id)?;
        // Item state, dispatch feedback and activity must describe the same snapshot.
        let conn = db.read();
        let tx = conn.unchecked_transaction()?;
        let summary_activity: Option<String> = tx
            .query_row(
                "SELECT updated_at FROM workstream_context_state WHERE workstream_id=?1",
                [&w.id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let item_activity: Option<String> = tx.query_row(
            "SELECT MAX(updated_at) FROM task_items WHERE task_id=?1",
            [&w.id],
            |r| r.get(0),
        )?;
        // The sort falls back to updated_at for tasks without work activity.
        let (flow, latest) = crate::workspace::task_space::card(&tx, &w.id)?;
        let last_activity_at = later_ts(&later_ts(&summary_activity, &item_activity), &latest);
        cards.push(WorkstreamCardView {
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
pub fn task_read(
    state: State<AppState>,
    name: String,
    args: serde_json::Value,
) -> Result<serde_json::Value> {
    crate::workspace::task_space::read(&state.db, None, &name, &args)
}
#[tauri::command]
pub fn task_write(
    app: tauri::AppHandle,
    state: State<AppState>,
    name: String,
    args: serde_json::Value,
    request_id: String,
) -> Result<serde_json::Value> {
    use tauri::Emitter;
    let result = crate::workspace::task_space::write(&state.db, None, &name, &args, &request_id)?;
    let _ = app.emit("tasks-changed", ());
    Ok(result)
}

#[tauri::command]
pub fn task_projects(state: State<AppState>) -> Result<Vec<serde_json::Value>> {
    crate::workspace::linked_tasks::projects(&state.db.read())
}
