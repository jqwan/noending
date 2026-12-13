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
#[tauri::command(rename_all = "snake_case")]
pub async fn update_agent_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    revision: Option<String>,
    patch: AgentPatch,
) -> Result<ProjectAgent> {
    let home = home(&app)?;
    let db = state.db.clone();
    let result = run_on_blocking_worker(move || {
        agent::update_profile(&db, &home, &id, revision.as_deref(), patch)
    })
    .await??;
    changed(&app);
    Ok(result)
}
#[tauri::command(rename_all = "snake_case")]
pub async fn prepare_agent_files(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<ProjectAgent> {
    let home = home(&app)?;
    let db = state.db.clone();
    let result =
        run_on_blocking_worker(move || agent::prepare_profile_files(&db, &home, &id)).await??;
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

/// A desktop user may inspect a session's effective role sources. This command
/// returns role metadata, never another session's credential.
#[tauri::command]
pub async fn get_session_permissions(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
) -> Result<serde_json::Value> {
    let home = home(&app)?;
    let db = state.db.clone();
    run_on_blocking_worker(move || {
        use serde_json::json;
        let session = db.get_session(&session_id)?.ok_or_else(|| other("会话不存在"))?;
        let agent_id = agent::session_agent_id(&db, &session_id)?;
        let (labels,roles) = agent::session_appointments(&db, &home, &session, agent_id)?;
        let has = |kind| roles.iter().any(|role| role.kind == kind);
        let history = if has(TeamPositionKind::TaskLead) || has(TeamPositionKind::ProjectLead) { "assigned" }
            else if session.project_id.is_some() { "project" } else { "self" };
        let positions: Vec<_> = roles.iter().map(|p| json!({"id":p.role.version.id,
            "kind":p.kind,"name":p.role.content.name,"target_id":p.target_id})).collect();
        Ok(json!({"session_id":session_id,"project_id":session.project_id,"agent_id":agent_id,
            "labels":labels,"history_scope":history, "summary_workspace":has(TeamPositionKind::Chief),"positions":positions}))
    }).await?
}

#[tauri::command]
pub async fn list_teams(app: AppHandle, state: State<'_, AppState>) -> Result<TeamCatalog> {
    let home = home(&app)?;
    let db = state.db.clone();
    run_on_blocking_worker(move || agent::list_teams(&db, &home)).await?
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

#[tauri::command]
pub(crate) async fn list_team_agents(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<TeamAgent>> {
    let home = home(&app)?;
    let db = state.db.clone();
    run_on_blocking_worker(move || agent::list_team_agents(&db, &home)).await?
}

#[tauri::command]
pub async fn get_team(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<Team>> {
    let home = home(&app)?;
    let db = state.db.clone();
    run_on_blocking_worker(move || agent::get_team(&db, &home, &id)).await?
}

#[tauri::command]
pub async fn change_team(
    app: AppHandle,
    state: State<'_, AppState>,
    version: RoleVersion,
    edit: TeamEdit,
) -> Result<Team> {
    let db = state.db.clone();
    let home = home(&app)?;
    let team =
        run_on_blocking_worker(move || agent::change_team(&db, &home, version, edit)).await??;
    changed(&app);
    Ok(team)
}
