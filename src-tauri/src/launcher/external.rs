use super::*;
use crate::workspace::home::NoEndingHome;
use tauri::Manager;

static OPEN: std::sync::Mutex<Option<std::collections::HashMap<String, PathBuf>>> =
    std::sync::Mutex::new(None);
pub(crate) fn require_not_started(id: &str) -> Result<()> {
    let mut open = OPEN.lock().map_err(|_| other("外部启动状态不可用"))?;
    let active = open.get_or_insert_with(Default::default);
    active.retain(|_, p| p.exists());
    if active.contains_key(id) {
        return Err(crate::error::AppError::SessionOccupied(
            "原会话已在系统终端启动",
        ));
    }
    Ok(())
}
pub(crate) fn launch_with_identity(
    db: &Db,
    prepared: &PreparedLaunch,
    workspace: &LaunchWorkspace,
    registry: &crate::terminal::TerminalRegistry,
) -> Result<(LaunchResult, Option<String>)> {
    let resolution = recompute_launch_cwd(db, prepared)?;
    let (fingerprint, _) = compute_state_fingerprint_with_runtime(
        db,
        &prepared.mode,
        prepared.session_id.as_deref(),
        prepared.agent,
        workspace,
        &resolution,
        prepared.runtime_override.as_ref(),
    )?;
    if fingerprint != prepared.state_fingerprint {
        return Err(other("启动计划已变化，请重试"));
    }
    let adapter = crate::adapters::adapter_for(prepared.agent);
    if !adapter.has_terminal_cli() {
        return Err(other("该运行工具不支持系统终端"));
    }
    let install = resolve_install(db, prepared.agent)?;
    let mut runtime = prepared.runtime.exec_options();
    let initial = prepared
        .initial_message
        .as_deref()
        .map(message::prepare)
        .transpose()?;
    runtime.initial_message = initial.as_ref().map(|m| m.text.clone());
    let cwd = prepared.cwd.as_deref().map(std::path::Path::new);
    let reservation;
    let cmd = if let Some(id) = prepared.session_id.as_deref() {
        let session = db.get_session(id)?.ok_or_else(|| other("会话不存在"))?;
        availability::validate_resume_session(&session)?;
        if !matches!(
            adapter.continue_route(&session),
            crate::adapters::ResumeRoute::Terminal
        ) {
            return Err(other("该会话格式不支持系统终端续接"));
        }
        registry.bind_discovered(db);
        reservation = Some(registry.reserve_resume(id)?);
        if crate::adapters::codex::inbox::loaded(&session)?.is_some()
            || crate::adapters::antigravity::cli_writer_active(&session)?
        {
            return Err(crate::error::AppError::SessionOccupied(
                "原会话已在外部工具中打开",
            ));
        }
        #[cfg(target_os = "macos")]
        if crate::external_session::claude_loaded(&session) {
            return Err(crate::error::AppError::SessionOccupied(
                "原 Claude 会话已打开",
            ));
        }
        if matches!(session.agent, AgentTool::Pi | AgentTool::ClaudeCode) {
            let writers = crate::platform::work_presence::Writers::inspect(registry)?;
            if writers.busy(&session) {
                return Err(crate::error::AppError::SessionOccupied(
                    "原会话已由其他进程使用",
                ));
            }
        }
        adapter.build_resume_message_command(
            &install,
            &runtime,
            &session.root_native_session_id,
            cwd,
            Some(&session.source_path),
            initial.as_ref().map(|m| m.text.as_str()),
        )?
    } else {
        reservation = None;
        runtime.root_session_id = adapter.supports_prespecified_session_id().then(new_id);
        adapter.build_new_command(&install, &runtime, cwd)?
    };
    let mut display = cmd.clone();
    if initial.is_some() {
        if let Some(last) = display.args.last_mut() {
            *last = "[首条消息]".into();
        }
    }
    let files = initial.and_then(|m| m.file).into_iter().collect();
    let mut open = OPEN.lock().map_err(|_| other("外部启动状态不可用"))?;
    let active = open.get_or_insert_with(Default::default);
    active.retain(|_, file| file.exists());
    if prepared
        .session_id
        .as_ref()
        .is_some_and(|id| active.contains_key(id))
    {
        return Err(crate::error::AppError::SessionOccupied(
            "原会话已在系统终端启动",
        ));
    }
    let home = NoEndingHome::new(
        workspace
            .home_root
            .as_deref()
            .ok_or_else(|| other("工作区未初始化"))?,
        None,
    )
    .ok_or_else(|| other("工作区目录无效"))?;
    let marker = crate::platform::launcher::open_terminal(&cmd, files, &home)?;
    if let Some(id) = &prepared.session_id {
        active.insert(id.clone(), marker);
    }
    drop(reservation);
    Ok((
        LaunchResult {
            launched_via: "system terminal".into(),
            command_line: display.display(),
            note: "已在系统终端启动。".into(),
            terminal_id: None,
        },
        runtime.root_session_id,
    ))
}

#[tauri::command(async)]
pub fn launch_external_new(
    app: tauri::AppHandle,
    agent: String,
    cwd: Option<String>,
    initial_message: Option<String>,
    runtime: Option<AgentRuntimeOverrides>,
) -> Result<LaunchResult> {
    let state = app.state::<crate::commands::AppState>();
    let registry = app.state::<crate::terminal::TerminalRegistry>();
    let tool = AgentTool::parse(&agent).ok_or_else(|| other("未知运行工具"))?;
    let workspace = crate::commands::launch_workspace(&app);
    let mut prepared = SessionLauncher.prepare_new_with_runtime_in(
        &state.db,
        tool,
        cwd.as_deref(),
        &workspace,
        runtime.as_ref(),
    )?;
    prepared.initial_message = initial_message.filter(|s| !s.trim().is_empty());
    #[cfg(any(windows, target_os = "macos"))]
    crate::terminal::directory_confirmation::confirm_desktop(&app, &state.db, &prepared)?;
    launch_with_identity(&state.db, &prepared, &workspace, &registry).map(|v| v.0)
}

#[tauri::command(async)]
pub fn launch_external_resume(app: tauri::AppHandle, session_id: String) -> Result<LaunchResult> {
    launch_external_resume_with_origin(app, session_id, true)
}
pub(crate) fn launch_external_resume_with_origin(
    app: tauri::AppHandle,
    session_id: String,
    user_initiated: bool,
) -> Result<LaunchResult> {
    let state = app.state::<crate::commands::AppState>();
    let registry = app.state::<crate::terminal::TerminalRegistry>();
    let workspace = crate::commands::launch_workspace(&app);
    let prepared = SessionLauncher.prepare_resume_in(&state.db, &session_id, &workspace)?;
    #[cfg(any(windows, target_os = "macos"))]
    if user_initiated {
        crate::terminal::directory_confirmation::confirm_desktop(&app, &state.db, &prepared)?;
    }
    let result = launch_with_identity(&state.db, &prepared, &workspace, &registry)?.0;
    crate::commands::ingestion::enqueue(
        &app,
        crate::commands::ingestion::IngestScope::RefreshSession(session_id),
    );
    Ok(result)
}

pub(crate) fn start_with_binding(
    app: &tauri::AppHandle,
    options: &crate::session_control::StartSession,
) -> Result<serde_json::Value> {
    let state = app.state::<crate::commands::AppState>();
    let registry = app.state::<crate::terminal::TerminalRegistry>();
    let tool = AgentTool::parse(&options.tool).ok_or_else(|| other("未知运行工具"))?;
    let workspace = crate::commands::launch_workspace(app);
    let mut prepared = SessionLauncher.prepare_new_with_runtime_in(
        &state.db,
        tool,
        options.cwd.as_deref(),
        &workspace,
        options.runtime.as_ref(),
    )?;
    prepared.initial_message = Some(options.message.clone());
    let (launch, native) = launch_with_identity(&state.db, &prepared, &workspace, &registry)?;
    // Only MCP New reaches this point. A successful spawn must not be
    // retried if recording its title intent fails. Never guess a native ID.
    if let (Some(native), Some(cwd)) = (native.as_deref(), prepared.cwd.as_deref()) {
        if let Err(error) = state.db.expect_random_session_title(tool, native, cwd) {
            eprintln!("[launcher] system terminal session title: {error}");
        }
    }
    Ok(
        serde_json::json!({"launch":launch,"session_id":null,"native_session_id":native,"tool":tool,"binding":if native.is_some(){"pending"}else{"unknown"}}),
    )
}
