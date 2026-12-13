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
    run_on_blocking_worker(move || session_permissions(&db, &home, &session_id)).await?
}

fn session_permissions(
    db: &crate::storage::Db,
    home: &crate::workspace::home::NoEndingHome,
    session_id: &str,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let session = db
        .get_session(session_id)?
        .ok_or_else(|| other("会话不存在"))?;
    let authority = agent::session_authority(db, home, &session)?;
    let project = match session.project_id.as_deref() {
        Some(id) => db.get_project(id)?,
        None => None,
    };
    // A secondary or stale path inside a profile does not confer its identity.
    let ordinary = match &project {
        Some(p) => crate::storage::agent_profiles::path_for_project(&db.read(), &p.id)?.is_none(),
        None => false,
    };
    let history = if authority.active_agent {
        "ordinary_projects"
    } else if authority.agent_id.is_some() {
        "profile"
    } else if ordinary {
        "project"
    } else {
        "self"
    };
    let positions: Vec<_> = authority.positions.iter().map(|p| json!({
        "id":p.role.version.id, "kind":p.kind,"name":p.role.content.name,"target_id":p.target_id
    })).collect();
    Ok(json!({
        "session_id":session_id, "agent_id":authority.agent_id,
        "project_id":session.project_id, "project_name":project.map(|p|p.name),
        "history_scope":history, "task_execution":!session.is_archived()
            && (authority.agent_id.is_none() || authority.active_agent),
        "labels":authority.labels, "positions":positions
    }))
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

#[test]
fn permission_card_and_history_agree_for_an_unappointed_agent_and_after_archival() {
    use crate::{cli::access::Access, storage::Db, workspace::home::NoEndingHome};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let agent = uuid::Uuid::new_v4();
    let profile = agent::directory(&home).join(agent.to_string());
    std::fs::create_dir_all(&profile).unwrap();
    db.write().execute_batch("
        INSERT INTO projects(id,name,created_at,updated_at) VALUES
            ('work','NoEnding','now','now'),('profile','Reviewer','now','now');
        INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES ('work','/project','work');
        INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
            VALUES ('s','codex','s','jsonl','s','work'),('alone','codex','alone','jsonl','alone',NULL);
    ").unwrap();
    db.write().execute("INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES('profile',?1,'profile')",
        [profile.to_str().unwrap()]).unwrap();
    db.write().execute("INSERT INTO project_agents(agent_id,project_id,workspace_path_id) VALUES(?1,'profile','profile')",
        [agent.to_string()]).unwrap();
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
        VALUES ('review','codex','review','jsonl','review','profile')",[]).unwrap();

    let inspect = |id| session_permissions(&db, &home, id).unwrap();
    assert_eq!(inspect("s")["history_scope"], "project");
    assert_eq!(inspect("alone")["history_scope"], "self");
    let card = inspect("review");
    assert_eq!(card["project_name"], "Reviewer");
    assert_eq!(card["history_scope"], "ordinary_projects");
    assert_eq!(card["task_execution"], true);
    assert_eq!(card["positions"], serde_json::json!([]));
    let access = Access::load(&db, &home, "review").unwrap();
    assert!(access.session_read("s"));
    assert!(!access.session_read("alone"));
    assert!(!access.base_session_access("s"));

    crate::lifecycle::archive_session(&db, "review").unwrap();
    let card = inspect("review");
    assert_eq!(card["history_scope"], "profile");
    assert_eq!(card["task_execution"], false);
    assert!(!Access::load(&db, &home, "review")
        .unwrap()
        .session_read("s"));
}
