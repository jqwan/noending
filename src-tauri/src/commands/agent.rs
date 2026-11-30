//! Agent profiles share the native launcher, task service and Skill scopes.
use super::{noending_home, run_on_blocking_worker, AppState};
use crate::{
    agent::{self, *},
    domain::Project,
    error::{other, Result},
};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;
fn home(app: &AppHandle) -> Result<crate::workspace::home::NoEndingHome> {
    noending_home(app).ok_or_else(|| other("NoEnding Home 未初始化"))
}
fn changed(app: &AppHandle) {
    let _ = app.emit("cli-data-changed", ());
}

#[tauri::command]
pub(crate) fn get_agent_heartbeat(
    state: State<AppState>,
    agent_id: Uuid,
) -> Result<Option<heartbeat::HeartbeatSchedule>> {
    heartbeat::get(&state.db, agent_id)
}

#[tauri::command]
pub(crate) async fn set_agent_heartbeat(
    app: AppHandle,
    agent_id: Uuid,
    settings: Option<heartbeat::HeartbeatSettings>,
) -> Result<Option<heartbeat::HeartbeatSchedule>> {
    use tauri::Manager;
    let home = home(&app)?;
    let handle = app.clone();
    let result = run_on_blocking_worker(move || {
        let db = &handle.state::<AppState>().db;
        handle.state::<heartbeat::HeartbeatWorker>().configure(
            db,
            &home,
            agent_id,
            settings,
            &handle.state::<crate::terminal::TerminalRegistry>(),
        )
    })
    .await??;
    let _ = app.emit("agent-heartbeat-changed", agent_id);
    Ok(result)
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
    revision: String,
    patch: AgentPatch,
) -> Result<ProjectAgent> {
    let home = home(&app)?;
    let db = state.db.clone();
    let result =
        run_on_blocking_worker(move || agent::update_profile(&db, &home, &id, &revision, patch))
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
pub fn list_role_templates(app: AppHandle) -> Result<RoleTemplateCatalog> {
    agent::list_role_templates(&home(&app)?)
}

#[tauri::command]
pub async fn get_role_template(app: AppHandle, id: String) -> Result<Option<RoleTemplate>> {
    let home = home(&app)?;
    run_on_blocking_worker(move || agent::get_role_template(&home, &id)).await?
}

#[tauri::command]
pub async fn role_template_applications(
    app: AppHandle,
    state: State<'_, AppState>,
    version: AgentRoleVersion,
) -> Result<RoleTemplateApplications> {
    let home = home(&app)?;
    let db = state.db.clone();
    run_on_blocking_worker(move || agent::role_template_applications(&db, &home, &version)).await?
}

#[tauri::command]
pub async fn save_role_template(
    app: AppHandle,
    state: State<'_, AppState>,
    input: RoleTemplateInput,
    version: Option<AgentRoleVersion>,
) -> Result<RoleTemplate> {
    change_roles(app, state, move |_, home| {
        agent::save_role_template(home, input, version)
    })
    .await
}

#[tauri::command]
pub async fn delete_role_template(
    app: AppHandle,
    state: State<'_, AppState>,
    version: AgentRoleVersion,
) -> Result<()> {
    change_roles(app, state, move |_, home| {
        agent::delete_role_template(home, version)
    })
    .await
}

#[tauri::command]
pub async fn apply_role_template(
    app: AppHandle,
    state: State<'_, AppState>,
    version: AgentRoleVersion,
    roles: Vec<RoleApplicationVersion>,
    team_roles: Vec<TeamRoleApplicationVersion>,
) -> Result<AgentRoleChange> {
    change_roles(app, state, move |db, home| {
        agent::apply_role_template(db, home, version, roles, team_roles)
    })
    .await
}

#[tauri::command]
pub async fn list_teams(app: AppHandle) -> Result<TeamCatalog> {
    let home = home(&app)?;
    run_on_blocking_worker(move || agent::list_teams(&home)).await?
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
pub(crate) fn list_team_agents(state: State<AppState>) -> Result<Vec<TeamAgent>> {
    agent::list_team_agents(&state.db)
}

#[tauri::command]
pub async fn get_team(app: AppHandle, id: String) -> Result<Option<Team>> {
    let home = home(&app)?;
    run_on_blocking_worker(move || agent::get_team(&home, &id)).await?
}

#[tauri::command]
pub async fn create_team(app: AppHandle, input: TeamInput) -> Result<Team> {
    let home = home(&app)?;
    run_on_blocking_worker(move || agent::create_team(&home, input)).await?
}

#[tauri::command]
pub async fn change_team(
    app: AppHandle,
    state: State<'_, AppState>,
    version: AgentRoleVersion,
    edit: TeamEdit,
) -> Result<Team> {
    let db = state.db.clone();
    let home = home(&app)?;
    run_on_blocking_worker(move || agent::change_team(&db, &home, version, edit)).await?
}

#[tauri::command]
pub async fn delete_team(app: AppHandle, version: AgentRoleVersion) -> Result<()> {
    let home = home(&app)?;
    run_on_blocking_worker(move || agent::delete_team(&home, version)).await?
}

#[tauri::command]
pub async fn change_agent_role(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
    edit: AgentRoleEdit,
) -> Result<AgentRoleChange> {
    change_roles(app, state, move |db, home| {
        agent::change_agent_role(db, home, &project_id, edit)
    })
    .await
}

async fn change_roles<T: Send + 'static>(
    app: AppHandle,
    state: State<'_, AppState>,
    change: impl FnOnce(&crate::storage::Db, &crate::workspace::home::NoEndingHome) -> Result<T>
        + Send
        + 'static,
) -> Result<T> {
    let home = home(&app)?;
    let db = state.db.clone();
    let result = run_on_blocking_worker(move || change(&db, &home)).await??;
    changed(&app);
    Ok(result)
}

#[tauri::command]
pub fn agent_mailbox_list(
    app: AppHandle,
    state: State<AppState>,
    agent_id: String,
    cursor: Option<i64>,
) -> Result<crate::storage::agent_mailbox::Page> {
    state.db.agent_mailbox_list(
        &home(&app)?,
        &agent_id,
        None,
        crate::storage::agent_mailbox::Filter::All,
        cursor,
        30,
    )
}

#[tauri::command]
pub fn agent_mailbox_read(
    app: AppHandle,
    state: State<AppState>,
    agent_id: String,
    message_id: String,
) -> Result<crate::storage::agent_mailbox::Message> {
    state
        .db
        .agent_mailbox_read(&home(&app)?, &agent_id, None, &message_id)
}

#[tauri::command]
pub fn agent_mailbox_send(
    app: AppHandle,
    state: State<AppState>,
    agent_id: String,
    body: String,
) -> Result<crate::storage::agent_mailbox::Message> {
    let saved = state
        .db
        .agent_mailbox_send(&home(&app)?, &agent_id, None, &body)?;
    changed(&app);
    Ok(saved)
}

#[tauri::command]
pub fn agent_mailbox_change(
    app: AppHandle,
    state: State<AppState>,
    agent_id: String,
    change: crate::storage::agent_mailbox::Change,
) -> Result<crate::storage::agent_mailbox::Message> {
    let saved = state
        .db
        .agent_mailbox_change(&home(&app)?, &agent_id, None, &change)?;
    changed(&app);
    Ok(saved)
}
