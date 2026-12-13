//! Read-only storage locations, taken from the active desktop process.
use crate::error::{other, Result};
use crate::workspace::home::WorkspaceSettings;
use tauri::{AppHandle, Manager};

#[tauri::command]
pub fn get_workspace_settings(
    app: AppHandle,
    state: tauri::State<super::AppState>,
) -> Result<WorkspaceSettings> {
    let mut settings = app
        .try_state::<WorkspaceSettings>()
        .ok_or_else(|| other("NoEnding Home 尚未初始化"))?
        .inner()
        .clone();
    if let Ok(Some(path)) = super::with_db(&state, |db| Ok(db.read().path().map(str::to_string))) {
        settings.db_path = path;
    }
    Ok(settings)
}
