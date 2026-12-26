//! Agent profiles share the native launcher, task service and Skill scopes.
use super::{noending_home, run_on_blocking_worker, AppState};
use crate::{
    agent::{self, *},
    domain::Project,
    error::{other, Result},
};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
fn home(app: &AppHandle) -> Result<crate::workspace::home::NoEndingHome> {
    noending_home(app).ok_or_else(|| other("NoEnding Home 未初始化"))
}
fn changed(app: &AppHandle) {
    let _ = app.emit("cli-data-changed", ());
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_agent_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    layer: State<'_, Arc<crate::workspace::wiring::WorkspaceLayer>>,
    input: AgentCreate,
) -> Result<Project> {
    let home = home(&app)?;
    let db = state.db.clone();
    let layer = layer.inner().clone();
    let result =
        run_on_blocking_worker(move || agent::create_profile(&db, &home, &layer, input)).await??;
    changed(&app);
    Ok(result)
}
#[tauri::command]
pub async fn list_agent_templates(app: AppHandle) -> Result<AgentTemplateCatalog> {
    let home = home(&app)?;
    run_on_blocking_worker(move || agent::list_agent_templates(&home)).await?
}

#[tauri::command]
pub async fn save_agent_template(
    app: AppHandle,
    input: AgentTemplateInput,
    version: Option<AgentTemplateVersion>,
) -> Result<AgentTemplate> {
    let home = home(&app)?;
    run_on_blocking_worker(move || agent::save_agent_template(&home, input, version)).await?
}

#[tauri::command]
pub async fn delete_agent_template(app: AppHandle, version: AgentTemplateVersion) -> Result<()> {
    let home = home(&app)?;
    run_on_blocking_worker(move || agent::delete_agent_template(&home, version)).await?
}

#[tauri::command]
pub(crate) async fn list_agent_board_profiles(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<AgentBoardProfile>> {
    let home = home(&app)?;
    let db = state.db.clone();
    run_on_blocking_worker(move || agent::board_profiles(&db, &home)).await?
}
