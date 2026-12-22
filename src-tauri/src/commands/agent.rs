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

/// Display the same live scope enforced by CLI and MCP.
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
    let a = crate::cli::access::Access::load(db, home, session_id)
        .map_err(|_| other("无法读取当前会话权限"))?;
    let project = a
        .own_project
        .as_deref()
        .map(|id| db.get_project(id))
        .transpose()?
        .flatten();
    let (history, tasks) = if a.active_agent {
        ("ordinary_projects", "workspace")
    } else if a.own_project.as_ref().is_some_and(|id| a.project_read(id)) {
        ("project", "project")
    } else if a.can_lead() {
        ("self", "self")
    } else {
        ("self", "none")
    };
    let mut info = crate::cli::authority::collaboration_capabilities(db, &a)?;
    info["session_id"] = json!(session_id);
    info["agent_id"] = json!(a.agent_id);
    info["project_id"] = json!(a.own_project);
    info["project_name"] = json!(project.map(|p| p.name));
    info["history_scope"] = json!(history);
    info["task_scope"] = json!(if a.can_lead() { tasks } else { "none" });
    info["mailbox_scope"] = json!("self");
    Ok(info)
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

#[test]
fn permission_card_and_history_agree_for_an_agent_and_after_archival() {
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
    let path_id = agent::archive_path_id(&home, agent).unwrap();
    db.write()
        .execute(
            "INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES(?1,?2,'profile')",
            [&path_id, profile.to_str().unwrap()],
        )
        .unwrap();
    db.write().execute("INSERT INTO project_agents(agent_id,project_id,workspace_path_id) VALUES(?1,'profile',?2)",
        [agent.to_string(),path_id.clone()]).unwrap();
    db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
        VALUES ('review','codex','review','jsonl','review',?1,?2)",[&path_id,profile.to_str().unwrap()]).unwrap();

    let inspect = |id| session_permissions(&db, &home, id).unwrap();
    assert_eq!(inspect("s")["history_scope"], "project");
    assert_eq!(inspect("s")["can_lead"], true);
    assert_eq!(inspect("s")["can_dispatch"], false);
    assert_eq!(inspect("s")["supports_instruction"], true);
    assert_eq!(inspect("s")["supports_auto_resume"], false);
    assert_eq!(inspect("alone")["can_lead"], true);
    assert_eq!(inspect("alone")["supports_instruction"], true);
    assert_eq!(inspect("alone")["supports_auto_assign"], false);
    assert_eq!(inspect("s")["supports_auto_assign"], true);
    assert_eq!(inspect("alone")["task_scope"], "self");
    assert_eq!(inspect("alone")["can_dispatch"], false);
    assert_eq!(inspect("alone")["history_scope"], "self");
    db.write().execute_batch("
        INSERT INTO projects(id,name,created_at,updated_at) VALUES ('noending-system','system','now','now');
        INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES ('extra','/extra','profile'), ('system','/system','noending-system');
        INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
            VALUES ('extra','codex','extra','jsonl','extra','extra'), ('system','codex','system','jsonl','system','system');
        INSERT INTO workstreams(id, title, status, created_at, updated_at,lead_session_id)
            VALUES('t','owned','active','now','now','alone');
        INSERT INTO workstream_projects(workstream_id,project_id) VALUES('t','work');
    ").unwrap();
    for id in ["extra", "system"] {
        let card = inspect(id);
        assert_eq!(card["can_lead"], false);
        assert_eq!(card["task_scope"], "none");
        assert_eq!(card["supports_instruction"], false);
    }
    let standalone = || Access::load(&db, &home, "alone").unwrap();
    assert!(standalone().can_launch_in("work"));
    assert_eq!(inspect("alone")["can_dispatch"], true);
    assert!(inspect("alone").get("managed_tasks").is_none());
    db.set_setting("plugins.noending.codex", "disabled")
        .unwrap();
    assert!(!standalone().can_launch_in("work"));
    assert!(!standalone().manages_task("t"));
    assert_eq!(inspect("alone")["can_lead"], false);
    assert_eq!(inspect("s")["supports_instruction"], false);
    assert_eq!(inspect("review")["task_scope"], "none");
    assert_eq!(inspect("s")["plugin_enabled"], false);
    db.set_setting("plugins.noending.codex", "enabled").unwrap();
    assert!(standalone().manages_task("t"));
    let card = inspect("review");
    assert_eq!(card["project_name"], "Reviewer");
    assert_eq!(card["supports_instruction"], true);
    assert_eq!(card["supports_auto_assign"], false);
    assert_eq!(card["history_scope"], "ordinary_projects");
    assert_eq!(card["can_lead"], true);
    assert!(card.get("positions").is_none());
    let access = Access::load(&db, &home, "review").unwrap();
    assert!(access.session_read("s"));
    assert!(!access.session_read("alone"));
    assert!(access.base_session_access("s"));

    crate::lifecycle::archive_session(&db, "review").unwrap();
    let card = inspect("review");
    assert_eq!(card["history_scope"], "self");
    assert_eq!(card["can_lead"], false);
    assert_eq!(card["can_dispatch"], false);
    assert!(!Access::load(&db, &home, "review")
        .unwrap()
        .session_read("s"));
}
