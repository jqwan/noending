//! Tauri command surface — the Application Domain API the UI talks to.
//!
//! The Project / Workstream / Session-command areas are sibling modules
//! (`project`, `workstream`, `session_workspace`, `workspace`) so their
//! boundaries stay explicit; this file owns the shared state and helpers the
//! submodules borrow.

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::domain::*;
use crate::error::{other, Result};
use crate::storage::Db;

pub mod agent;
pub mod collaboration;
pub mod ingestion;
pub mod packages;
pub mod project;
pub mod session_lifecycle;
pub mod session_workspace;
pub mod skills;
pub mod workspace;
pub mod workstream;

pub use workstream::workstream_cards;

pub struct AppState {
    /// The store owns its own concurrency (one writer + a WAL reader), so the
    /// UI's reads never queue behind a background reconcile's writes. Arc'd
    /// because `Db` is deliberately not `Clone`: async commands move a handle
    /// onto the blocking worker (`run_on_blocking_worker`), which needs 'static.
    pub db: std::sync::Arc<Db>,
    /// The one place background ingestion is queued. Never calls AI.
    pub ingestion: ingestion::IngestionCoordinator,
}

pub(crate) fn with_db<T>(state: &AppState, f: impl FnOnce(&Db) -> Result<T>) -> Result<T> {
    f(&state.db)
}

/// The Home the app is actually running on, for the few commands that need it.
pub(crate) fn noending_home(app: &AppHandle) -> Option<crate::workspace::home::NoEndingHome> {
    app.try_state::<crate::workspace::home::NoEndingHome>()
        .map(|h| h.inner().clone())
}

/// Bind prepare and launch to the same data root.
pub(crate) fn launch_workspace(app: &AppHandle) -> crate::launcher::LaunchWorkspace {
    noending_home(app)
        .map(|h| crate::launcher::LaunchWorkspace::from_home(&h))
        .unwrap_or_default()
}

// ---------------- Default agent tool ----------------

const DEFAULT_TOOL_KEY: &str = "launcher.default_tool";

#[tauri::command]
pub fn get_default_tool(state: State<AppState>) -> Result<Option<String>> {
    with_db(&state, |db| {
        Ok(default_tool_of(db)?.map(|a| a.as_str().to_string()))
    })
}

/// Settings → Default agent tool. Resolution order: the user's explicit choice
/// stays authoritative even when currently undetected (the UI warns instead
/// of silently substituting); without an explicit choice we fall back to the
/// first detected agent; with no detected agent at all the default is None
/// and New actions render disabled instead of failing at launch.
/// Storage errors propagate — a broken DB must not masquerade as "no agent".
pub fn default_tool_of(db: &Db) -> Result<Option<AgentTool>> {
    if let Some(v) = db.get_setting(DEFAULT_TOOL_KEY)? {
        if let Some(a) = AgentTool::parse(&v) {
            return Ok(Some(a));
        }
    }
    for a in AgentTool::all() {
        if db.get_installation(*a)?.is_some() {
            return Ok(Some(*a));
        }
    }
    Ok(None)
}

/// Startup detection snapshot (ExecutableResolver refresh): a successful
/// resolve upserts the cached installation, a failed one DELETES the row —
/// a CLI that disappeared must stop being reported as detected and stop
/// being auto-selected as default agent.
pub fn record_installation_probe(
    db: &Db,
    agent: AgentTool,
    resolved: Option<crate::platform::exec_resolver::AgentToolInstallation>,
) -> Result<()> {
    match resolved {
        Some(install) => db.save_installation(&install),
        None => db.delete_installation(agent),
    }
}

pub struct StartupToolDetection(pub tokio::sync::watch::Receiver<bool>);

#[tauri::command]
pub async fn wait_for_startup_tool_detection(state: State<'_, StartupToolDetection>) -> Result<()> {
    // A window mounted after completion observes the same result.
    let mut receiver = state.0.clone();
    receiver
        .wait_for(|finished| *finished)
        .await
        .map_err(|_| other("启动工具检测已中断"))?;
    Ok(())
}

pub(crate) fn refresh_installation(db: &Db, agent: AgentTool) -> Result<()> {
    // A manual re-detection must not be overwritten by an older in-flight probe.
    static PROBE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = PROBE.lock().unwrap_or_else(|e| e.into_inner());
    let start = std::time::Instant::now();
    let resolved = crate::platform::exec_resolver::resolve(agent).ok();
    eprintln!(
        "[noending] CLI probe {}: {} ms, detected={}",
        agent.as_str(),
        start.elapsed().as_millis(),
        resolved.is_some()
    );
    record_installation_probe(db, agent, resolved)
}

// ---------------- Explicit Context update ----------------

/// Read the Session's summary + pending state. A pure read: no ingestion, no AI.
#[tauri::command]
pub fn get_session_context(
    state: State<AppState>,
    session_id: String,
) -> Result<crate::context::SessionContextView> {
    with_db(&state, |db| {
        crate::context::session_context_view(db, &session_id)
    })
}

/// Read the Workstream's Context + revision + pending state. Pure read.
#[tauri::command]
pub fn get_workstream_context_state(
    state: State<AppState>,
    workstream_id: String,
) -> Result<crate::context::WorkstreamContextView> {
    with_db(&state, |db| {
        crate::context::workstream_context_view(db, &workstream_id)
    })
}

/// ONE user action → AT MOST ONE agent tool invocation → one new Session Context.
/// Returns `updated`, `skipped` or `no_change`; a stale snapshot is an error.
///
/// Async on purpose: the model call blocks for up to the configured CLI
/// timeout, so the body goes through [`run_on_blocking_worker`] and the UI
/// thread stays responsive (same seam as `refresh_tool_runtime_options`).
#[tauri::command]
pub async fn update_session_context(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
) -> Result<crate::context::SessionUpdateOutcome> {
    let db = state.inner().db.clone();
    let home = noending_home(&app);
    run_on_blocking_worker(move || crate::context::update_session(&db, &session_id, home.as_ref()))
        .await
        .and_then(|outcome| outcome)
}

/// Rebuild the summary from all current messages, ignoring the existing summary.
#[tauri::command]
pub async fn regenerate_session_context(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
) -> Result<crate::context::SessionUpdateOutcome> {
    let db = state.inner().db.clone();
    let home = noending_home(&app);
    run_on_blocking_worker(move || {
        crate::context::regenerate_session(&db, &session_id, home.as_ref())
    })
    .await
    .and_then(|outcome| outcome)
}

/// ONE user action → AT MOST ONE agent tool invocation → every affected Session Context AND
/// the task summary, committed atomically.
#[tauri::command]
pub async fn update_workstream_context(
    app: AppHandle,
    state: State<'_, AppState>,
    workstream_id: String,
) -> Result<crate::context::WorkstreamUpdateOutcome> {
    let db = state.inner().db.clone();
    let home = noending_home(&app);
    run_on_blocking_worker(move || {
        crate::context::update_workstream(db.as_ref(), &workstream_id, home.as_ref())
    })
    .await
    .and_then(|outcome| outcome)
}

/// Regenerate the task summary without supplying its current summary.
#[tauri::command]
pub async fn regenerate_workstream_context(
    app: AppHandle,
    state: State<'_, AppState>,
    workstream_id: String,
) -> Result<crate::context::WorkstreamUpdateOutcome> {
    let db = state.db.clone();
    let home = noending_home(&app);
    run_on_blocking_worker(move || {
        crate::context::regenerate_workstream(&db, &workstream_id, home.as_ref())
    })
    .await?
}

/// Project summary reads never ingest or invoke an agent tool.
#[tauri::command]
pub fn get_project_context_state(
    state: State<AppState>,
    project_id: String,
) -> Result<crate::context::ProjectContextView> {
    with_db(&state, |db| {
        crate::context::project_context_view(db, &project_id)
    })
}
#[tauri::command]
pub async fn update_project_context(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
) -> Result<crate::context::ProjectUpdateOutcome> {
    let db = state.db.clone();
    let home = noending_home(&app);
    run_on_blocking_worker(move || crate::context::update_project(&db, &project_id, home.as_ref()))
        .await?
}
#[tauri::command]
pub async fn regenerate_project_context(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
) -> Result<crate::context::ProjectUpdateOutcome> {
    let db = state.db.clone();
    let home = noending_home(&app);
    run_on_blocking_worker(move || {
        crate::context::regenerate_project(&db, &project_id, home.as_ref())
    })
    .await?
}

/// Open the active Home's summary extraction log folder.
#[tauri::command]
pub fn open_context_extraction_logs(app: AppHandle) -> Result<()> {
    let home = noending_home(&app).ok_or_else(|| other("NoEnding Home 尚未初始化"))?;
    let path = crate::context::diagnostics::log_dir(&home);
    std::fs::create_dir_all(&path)?;
    crate::platform::paths::open_directory(&path)
}

/// Open a remote repository URL in the default browser. The platform layer
/// only passes http/https through; the frontend normalizes scp/ssh spellings
/// to https before it gets here.
#[tauri::command]
pub fn open_remote_url(url: String) -> Result<()> {
    crate::platform::paths::open_url(&url)
}

/// Open a directory in the system file manager, or locate a file if the path is a file.
#[tauri::command]
pub fn open_path(path: String) -> Result<()> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(crate::error::other("路径不能为空"));
    }
    let expanded = crate::platform::paths::expand_tilde(trimmed);
    let p = std::path::Path::new(&expanded);
    if !p.exists() {
        return Err(crate::error::other(format!("路径不存在：{}", p.display())));
    }
    if p.is_file() {
        crate::platform::paths::reveal_file(p)
    } else {
        crate::platform::paths::open_directory(p)
    }
}

// ---------------- Task detail ----------------

#[derive(Serialize)]
pub struct WorkstreamContext {
    pub workstream: Workstream,
    pub projects: Vec<crate::workspace::workstream::WorkstreamProject>,
}

#[tauri::command]
pub fn get_workstream_context(
    state: State<AppState>,
    workstream_id: String,
) -> Result<WorkstreamContext> {
    with_db(&state, |db| {
        Ok(WorkstreamContext {
            workstream: db
                .get_workstream(&workstream_id)?
                .ok_or_else(|| other("任务不存在"))?,
            projects: crate::workspace::workstream::projects_for_workstream(db, &workstream_id)?,
        })
    })
}

// ---------------- Launcher ----------------

#[tauri::command]
pub fn preview_new_session(
    app: AppHandle,
    state: State<AppState>,
    agent: String,
    cwd: Option<String>,
    runtime: Option<crate::agent_runtime::AgentRuntimeOverrides>,
) -> Result<crate::launcher::CwdResolution> {
    let agent = AgentTool::parse(&agent).ok_or_else(|| other("未知 运行工具"))?;
    let launcher = crate::launcher::SessionLauncher;
    let workspace = launch_workspace(&app);
    let prepared = with_db(&state, |db| {
        launcher.prepare_new_with_runtime_in(
            db,
            agent,
            cwd.as_deref(),
            &workspace,
            runtime.as_ref(),
        )
    })?;
    Ok(prepared.cwd_resolution)
}

/// The agent-icon continue button: open the session in its desktop app, no
/// preview. The desktop route is the format's own fact (`desktop_resume_route`)
/// — formats without one refuse here; the button is disabled for them and this
/// is the backstop. Trash is the hard gate; source availability does not
/// matter (the desktop app reads its own store, not our transcript).
#[tauri::command]
pub async fn continue_session_desktop(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    session_id: String,
    on_restart_prompt: tauri::ipc::Channel<serde_json::Value>,
) -> Result<Option<crate::adapters::DesktopResume>> {
    let (session, route) = with_db(&state, |db| {
        let session = db
            .get_session(&session_id)?
            .ok_or_else(|| other("Session 不存在"))?;
        if session.is_archived() {
            return Err(other("会话已在已归档，无法继续；请先恢复会话"));
        }
        if let Some(cwd) = session.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
            if !crate::launcher::is_usable_directory(cwd) {
                return Err(other(format!(
                    "原工作目录不存在或当前不可用（{cwd}），无法继续该会话"
                )));
            }
        }
        let route = crate::adapters::adapter_for(session.agent).desktop_resume_route(&session);
        Ok((session, route))
    })?;
    match route {
        crate::adapters::ResumeRoute::Desktop(open) => {
            let agent = session.agent;
            #[cfg(target_os = "macos")]
            let handoff_note = {
                let home = app
                    .state::<crate::workspace::home::NoEndingHome>()
                    .inner()
                    .clone();
                run_on_blocking_worker(move || {
                    crate::terminal::native_history::prepare_desktop(&home, &session)
                })
                .await??
            };
            let opened =
                open_desktop_session(&app, &window, agent, open, on_restart_prompt).await?;
            #[cfg(target_os = "macos")]
            let opened = opened.map(|mut result| {
                if let Some(note) = handoff_note {
                    result.note = format!("{} {note}", result.note);
                }
                result
            });
            if opened.is_some() {
                ingestion::enqueue(&app, ingestion::IngestScope::RefreshSession(session_id));
            }
            Ok(opened)
        }
        crate::adapters::ResumeRoute::Terminal => Err(other("该会话格式没有桌面端打开方式")),
        crate::adapters::ResumeRoute::Refused(reason) => Err(other(reason)),
    }
}

async fn open_desktop_session(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
    agent: AgentTool,
    open: crate::adapters::DesktopResume,
    on_restart_prompt: tauri::ipc::Channel<serde_json::Value>,
) -> Result<Option<crate::adapters::DesktopResume>> {
    #[cfg(target_os = "macos")]
    if let Ok(runtime) = crate::external_session::ExternalHost::for_tool(agent) {
        use crate::{
            platform::trusted_desktop::{self, RestartChoice},
            session_control::DesktopHost,
        };

        let _opening = trusted_desktop::begin_open(runtime)?;
        let host = app.state::<DesktopHost>();
        let status = host
            .desktop_launch_status(agent)
            .map_err(|error| other(error.message))?;
        let name = runtime.app_name();
        let open_without_authorization = |error: crate::error::AppError| {
            crate::platform::launcher::open_uri(&open.uri)?;
            Ok(Some(crate::adapters::DesktopResume {
                uri: open.uri.clone(),
                note: format!("已正常打开 {name}。桌面会话授权未建立。{error}"),
            }))
        };
        if runtime.uses_native_launch() {
            if !runtime.accepts_native_uri(&open.uri) {
                crate::platform::launcher::open_uri(&open.uri)?;
                return Ok(Some(open));
            }
            let handle = app.clone();
            let uri = open.uri.clone();
            let launched = run_on_blocking_worker(move || {
                objc2::rc::autoreleasepool(|_| {
                    handle
                        .state::<DesktopHost>()
                        .open_native_desktop(runtime, &uri)
                        .map_err(|error| other(error.message))
                })
            })
            .await?;
            let launched = match launched {
                Ok(launched) => launched,
                Err(error) => return open_without_authorization(error),
            };
            if launched != Some(true) {
                crate::platform::launcher::open_uri(&open.uri)?;
            }
            let note = match (status.enabled, launched) {
                (true, Some(_)) => {
                    format!("{}。首次调用 {name} 信箱工具时核验会话授权", open.note)
                }
                (true, None) => {
                    format!("已打开 {name}。请先正常退出 {name}，再从 NoEnding 打开以建立会话授权")
                }
                _ => open.note,
            };
            return Ok(Some(crate::adapters::DesktopResume { note, ..open }));
        }
        if status.restart_needed {
            let target_uri = open.uri.clone();
            let candidate = run_on_blocking_worker(move || {
                objc2::rc::autoreleasepool(|_| {
                    trusted_desktop::restart_candidate(runtime, &target_uri)
                })
            })
            .await??;
            if let Some(candidate) = candidate.filter(|app| {
                !app.isTerminated()
                    && host
                        .desktop_launch_status(agent)
                        .is_ok_and(|status| status.restart_needed)
            }) {
                match trusted_desktop::confirm_restart(runtime, window, &on_restart_prompt).await {
                    RestartChoice::Cancel => return Ok(None),
                    RestartChoice::Continue => {}
                    RestartChoice::Restart => {
                        if host
                            .desktop_launch_status(agent)
                            .map_err(|error| other(error.message))?
                            .restart_needed
                        {
                            let home = app
                                .state::<crate::workspace::home::NoEndingHome>()
                                .inner()
                                .clone();
                            if let Err(error) = run_on_blocking_worker(move || {
                                runtime.prepare_mailbox_config(&home)
                            })
                            .await?
                            {
                                return open_without_authorization(error);
                            }
                            trusted_desktop::quit_if_current(runtime, &candidate).await?;
                        }
                    }
                }
            }
        }
        let handle = app.clone();
        let uri = open.uri.clone();
        let launch_result = run_on_blocking_worker(move || {
            let host = handle.state::<DesktopHost>();
            let launch = host
                .desktop_launch_status(agent)
                .map_err(|error| other(error.message))?;
            objc2::rc::autoreleasepool(|_| {
                trusted_desktop::open(
                    runtime,
                    &uri,
                    &handle.state::<crate::workspace::home::NoEndingHome>(),
                    launch.enabled.then_some(|| {
                        host.issue_desktop_launch_key(agent)
                            .map_err(|error| other(error.message))
                    }),
                )
            })
        })
        .await?;
        let (key, result) = match launch_result {
            Ok(launch) => launch,
            Err(error) if status.enabled => return open_without_authorization(error),
            Err(error) => return Err(error),
        };
        let opened = result
            .await
            .unwrap_or_else(|_| Err(other("未收到 macOS 的打开结果")));
        if let Err(error) = opened {
            if let Some(key) = &key {
                host.discard_desktop_launch_key(agent, key)
                    .map_err(|cleanup| {
                        other(format!("{error}。清理启动凭证失败：{}", cleanup.message))
                    })?;
            }
            return Err(error);
        }
        let note = host
            .desktop_launch_status(agent)
            .ok()
            .filter(|launch| launch.enabled)
            .map(|launch| {
                let name = runtime.app_name();
                let opened = if launch.connected {
                    format!("已打开 {name}，已有连接器完成登记")
                } else if key.is_some() {
                    format!("已打开 {name}，连接器将在首次使用 NoEnding 功能时登记会话授权")
                } else {
                    format!("已在 {name} 中打开")
                };
                if runtime != crate::external_session::ExternalHost::Codex {
                    format!("{opened}。请在应用中选择要继续的会话")
                } else {
                    opened
                }
            });
        return Ok(Some(crate::adapters::DesktopResume {
            note: note.unwrap_or(open.note),
            ..open
        }));
    }
    #[cfg(windows)]
    if agent == AgentTool::Codex || (agent == AgentTool::Qoder && open.uri == "qoder://") {
        let handle = app.clone();
        match run_on_blocking_worker(move || {
            handle
                .state::<crate::session_control::DesktopHost>()
                .open_windows_desktop(agent)
        })
        .await?
        {
            Ok(Some(note)) => return Ok(Some(crate::adapters::DesktopResume { note, ..open })),
            Ok(None) => {}
            Err(error) => {
                crate::platform::launcher::open_uri(&open.uri)?;
                return Ok(Some(crate::adapters::DesktopResume {
                    note: format!("{}。桌面会话授权未建立。{}", open.note, error.message),
                    ..open
                }));
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, window, agent, on_restart_prompt);
    crate::platform::launcher::open_uri(&open.uri)?;
    Ok(Some(open))
}

/// Resume this session in the embedded terminal if it has no live terminal.
#[tauri::command]
pub fn launch_embedded_resume(
    app: AppHandle,
    state: State<AppState>,
    terminal: State<'_, crate::terminal::TerminalRegistry>,
    session_id: String,
) -> Result<crate::launcher::LaunchResult> {
    launch_embedded_resume_with_origin(app, state, terminal, session_id, true)
}

pub(crate) fn launch_embedded_resume_with_origin(
    app: AppHandle,
    state: State<AppState>,
    terminal: State<'_, crate::terminal::TerminalRegistry>,
    session_id: String,
    user_initiated: bool,
) -> Result<crate::launcher::LaunchResult> {
    let launcher = crate::launcher::SessionLauncher;
    let workspace = launch_workspace(&app);
    let mut prepared = with_db(&state, |db| {
        launcher.prepare_resume_in(db, &session_id, &workspace)
    })?;
    if terminal.has_live(&session_id) {
        return Err(other(
            "该会话已有运行中的内嵌终端；等它退出后可以再次启动，或改用外部终端",
        ));
    }
    if prepared.desktop_open.is_some() {
        prepared.desktop_open = None;
    }
    prepared.embedded = true;

    let embedded = crate::launcher::EmbeddedSpawn {
        user_initiated,
        reconnect: None,
        registry: &terminal,
        spawn: crate::terminal::spawn_embedded,
    };
    let result = with_db(&state, |db| {
        launcher.launch_prepared_in(db, &prepared, &workspace, Some(&embedded))
    })?;
    ingestion::enqueue(&app, ingestion::IngestScope::RefreshSession(session_id));
    Ok(result)
}

/// The New-session page's direct entry: prepare + launch an embedded NEW
/// session in ONE step. The spawned terminal starts UNBOUND — the session
/// does not exist until the TUI writes its file and ingestion discovers it,
/// at which point an exact native identity binds the terminal
/// and the board's pseudo-row becomes a real session. agent tool lifecycle
/// notifications enqueue ingestion for that agent tool; spawning the terminal
/// itself does not enqueue a full reconcile.
#[tauri::command]
pub fn launch_embedded_new(
    app: AppHandle,
    state: State<AppState>,
    terminal: State<'_, crate::terminal::TerminalRegistry>,
    agent: String,
    cwd: Option<String>,
    initial_message: Option<String>,
    runtime: Option<crate::agent_runtime::AgentRuntimeOverrides>,
) -> Result<crate::launcher::LaunchResult> {
    launch_embedded_new_with_origin(
        app,
        state,
        terminal,
        agent,
        cwd,
        initial_message,
        runtime,
        true,
    )
}

pub(crate) fn launch_embedded_new_with_origin(
    app: AppHandle,
    state: State<AppState>,
    terminal: State<'_, crate::terminal::TerminalRegistry>,
    agent: String,
    cwd: Option<String>,
    initial_message: Option<String>,
    runtime: Option<crate::agent_runtime::AgentRuntimeOverrides>,
    user_initiated: bool,
) -> Result<crate::launcher::LaunchResult> {
    let agent = agent_of(&agent)?;
    let launcher = crate::launcher::SessionLauncher;
    let workspace = launch_workspace(&app);
    let mut prepared = with_db(&state, |db| {
        launcher.prepare_new_with_runtime_in(
            db,
            agent,
            cwd.as_deref(),
            &workspace,
            runtime.as_ref(),
        )
    })?;
    prepared.embedded = true;
    prepared.initial_message = initial_message.filter(|message| !message.trim().is_empty());

    let embedded = crate::launcher::EmbeddedSpawn {
        user_initiated,
        reconnect: None,
        registry: &terminal,
        spawn: crate::terminal::spawn_embedded,
    };
    with_db(&state, |db| {
        launcher.launch_prepared_in(db, &prepared, &workspace, Some(&embedded))
    })
}

/// Retained embedded terminals (including exited), newest first, with each
/// bound session's display title joined in (a DB lookup the registry never
/// does). Consumers refresh on `terminals-changed` — never on a timer.
#[tauri::command]
pub fn terminal_list(
    state: State<AppState>,
    terminal: State<'_, crate::terminal::TerminalRegistry>,
) -> Result<Vec<crate::terminal::TerminalSummary>> {
    let mut summaries = terminal.list();
    if summaries.iter().any(|t| t.session_id.is_some()) {
        with_db(&state, |db| {
            for t in &mut summaries {
                if let Some(session_id) = &t.session_id {
                    if let Ok(Some(session)) = db.get_session(session_id) {
                        t.session_title = session.title;
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(summaries)
}

// ---------------- Clipboard paste → terminal ----------------

/// Read non-empty clipboard text natively to avoid duplicate WebView pastes.
/// Image clipboard handling belongs to the agent tool TUI.
#[tauri::command]
pub fn read_clipboard_for_terminal() -> Result<Option<String>> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| other(format!("读取剪贴板失败: {e}")))?;
    Ok(clipboard.get_text().ok().filter(|text| !text.is_empty()))
}

/// Windows terminal copy should not depend on WebView clipboard permission.
#[tauri::command]
pub fn write_clipboard_for_terminal(text: String) -> Result<()> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| other(format!("写入剪贴板失败: {e}")))?;
    clipboard
        .set_text(text)
        .map_err(|e| other(format!("写入剪贴板失败: {e}")))
}

// ---------------- Embedded terminal (terminal subpage) ----------------
//
// The PTYs themselves are created by `launch_prepared`'s embedded spawn step
// (`crate::terminal::spawn_embedded`); these four commands are the attach /
// detach protocol the frontend terminal subpage speaks. The registry is the
// source of truth — the subpage is a view, not a process owner.

pub(crate) fn wake_mailbox_terminal(app: &AppHandle, session: &str, automatic: bool) -> Result<()> {
    let state = app.state::<AppState>();
    let terminal = app.state::<crate::terminal::TerminalRegistry>();
    if terminal.for_session(session).is_some() {
        return Ok(());
    }
    let unread = state.db.mailbox_unread(session)?;
    if unread == 0 && automatic {
        return Ok(());
    }
    resume_in_background(
        app,
        session,
        (unread > 0).then_some(crate::terminal::notifications::INCOMING_MAIL_REMINDER),
        automatic,
    )?;
    Ok(())
}

pub(crate) fn resume_in_background(
    app: &AppHandle,
    session: &str,
    prompt: Option<&str>,
    managed_on_start: bool,
) -> Result<String> {
    let state = app.state::<AppState>();
    let terminal = app.state::<crate::terminal::TerminalRegistry>();
    let launcher = crate::launcher::SessionLauncher;
    let workspace = launch_workspace(app);
    let target = state
        .db
        .get_session(session)?
        .ok_or_else(|| other("会话不存在"))?;
    if crate::launcher::availability::system_session(
        &state.db,
        &app.state::<crate::workspace::home::NoEndingHome>(),
        &target,
    )? {
        return Err(other("请从系统项目手动继续此会话"));
    }
    let mut prepared = launcher.prepare_resume_in(&state.db, session, &workspace)?;
    prepared.desktop_open = None;
    prepared.embedded = true;
    prepared.initial_message = prompt.map(str::to_owned);
    let embedded = crate::launcher::EmbeddedSpawn {
        user_initiated: false,
        registry: &terminal,
        reconnect: None,
        spawn: if managed_on_start {
            crate::terminal::spawn_managed_embedded
        } else {
            crate::terminal::spawn_embedded
        },
    };
    launcher
        .launch_prepared_in(&state.db, &prepared, &workspace, Some(&embedded))?
        .terminal_id
        .ok_or_else(|| other("未获得会话终端"))
}

/// Explicitly restart the agent tool for the terminal's current, verified Session.
/// Prepare validates archive/source/runtime state before touching the old PTY.
#[tauri::command]
pub fn terminal_reconnect(
    app: AppHandle,
    state: State<AppState>,
    terminal: State<'_, crate::terminal::TerminalRegistry>,
    terminal_id: String,
    session_id: String,
) -> Result<crate::launcher::LaunchResult> {
    let expected = terminal.attach(&terminal_id)?.summary;
    let bound_session_id = expected
        .session_id
        .as_deref()
        .ok_or_else(|| other("终端尚未绑定会话，暂时无法重新连接"))?;
    if bound_session_id != session_id {
        return Err(other("终端已切换会话，请重试"));
    }
    let launcher = crate::launcher::SessionLauncher;
    let workspace = launch_workspace(&app);
    let result = with_db(&state, |db| {
        let mut prepared = launcher.prepare_resume_in(db, &session_id, &workspace)?;
        prepared.desktop_open = None;
        prepared.embedded = true;
        let embedded = crate::launcher::EmbeddedSpawn {
            user_initiated: true,
            registry: &terminal,
            reconnect: Some(&expected),
            spawn: crate::terminal::spawn_embedded,
        };
        launcher.launch_prepared_in(db, &prepared, &workspace, Some(&embedded))
    })?;
    ingestion::enqueue(
        &app,
        ingestion::IngestScope::RefreshSession(session_id.to_owned()),
    );
    Ok(result)
}

/// The sidebar 运行中 item's explicit close: kill the child and drop the
/// record outright. Return its current identity so a switch while the close
/// request was pending cannot navigate back to an obsolete Session.
#[tauri::command]
pub fn terminal_close(
    terminal: State<'_, crate::terminal::TerminalRegistry>,
    terminal_id: String,
) -> Result<crate::terminal::TerminalSummary> {
    terminal
        .close(&terminal_id)
        .ok_or_else(|| other("终端不存在或已关闭"))
}

#[tauri::command]
pub fn terminal_activity_seen(
    terminal: State<'_, crate::terminal::TerminalRegistry>,
    terminal_id: String,
    revision: u64,
) {
    terminal.mark_activity_seen(&terminal_id, revision);
}

#[tauri::command]
pub fn terminal_attach(
    state: State<AppState>,
    terminal: State<'_, crate::terminal::TerminalRegistry>,
    terminal_id: String,
    consumer_id: Option<String>,
) -> Result<crate::terminal::TerminalSnapshot> {
    let mut snapshot = match consumer_id.as_deref() {
        Some(consumer) => terminal.attach_output(&terminal_id, consumer)?,
        None => terminal.attach(&terminal_id)?,
    };
    if let Some(session_id) = &snapshot.summary.session_id {
        if let Some(session) = with_db(&state, |db| db.get_session(session_id))? {
            snapshot.summary.session_title = session.title;
        }
    }
    Ok(snapshot)
}

#[tauri::command]
pub fn terminal_input(
    state: State<'_, crate::terminal::TerminalRegistry>,
    terminal_id: String,
    data: String,
    binary: Option<bool>,
    input_revision: u64,
) -> Result<()> {
    state.write_guarded(&terminal_id, &data, binary.unwrap_or(false), input_revision)
}

#[tauri::command]
pub async fn terminal_cache_image(
    app: AppHandle,
    terminal_id: String,
    image: crate::terminal::images::ClipboardImage,
) -> Result<String> {
    run_on_blocking_worker(move || {
        app.state::<crate::terminal::TerminalRegistry>()
            .cache_image(&terminal_id, image)
            .map_err(|e| other(e.message))
    })
    .await?
}

#[tauri::command]
pub fn terminal_acknowledge_output(
    state: State<'_, crate::terminal::TerminalRegistry>,
    terminal_id: String,
    offset: u64,
    consumer_id: String,
) {
    state.acknowledge_output(&terminal_id, &consumer_id, offset);
}

#[tauri::command]
pub fn terminal_release_output(
    state: State<'_, crate::terminal::TerminalRegistry>,
    terminal_id: String,
    consumer_id: String,
) {
    state.release_output(&terminal_id, &consumer_id);
}

#[tauri::command]
pub fn terminal_resize(
    state: State<'_, crate::terminal::TerminalRegistry>,
    terminal_id: String,
    cols: u16,
    rows: u16,
) -> Result<()> {
    state.resize(&terminal_id, cols, rows)
}

// ---------------- Ingest sources ----------------

#[derive(Serialize)]
pub struct IngestSourceView {
    #[serde(flatten)]
    pub source: IngestSource,
    /// Whether the directory currently exists on disk (UI hint only).
    pub exists: bool,
}

fn source_view(src: IngestSource) -> IngestSourceView {
    let exists = std::path::Path::new(&src.path).is_dir();
    IngestSourceView {
        source: src,
        exists,
    }
}

#[tauri::command]
pub fn list_ingest_sources(state: State<AppState>) -> Result<Vec<IngestSourceView>> {
    with_db(&state, |db| {
        Ok(db
            .list_ingest_sources()?
            .into_iter()
            .map(|src| IngestSourceView {
                exists: std::path::Path::new(&src.path).is_dir(),
                source: src,
            })
            .collect())
    })
}

/// Add a custom scan root for an agent. The path is scanned recursively
/// with that agent's session-file rules. Registration includes it in sync.
#[tauri::command]
pub fn add_ingest_source(
    state: State<AppState>,
    agent: String,
    path: String,
) -> Result<IngestSourceView> {
    let agent = AgentTool::parse(&agent).ok_or_else(|| other("未知 运行工具"))?;
    crate::storage::ensure_not_empty("数据源路径", &path)?;
    let expanded = crate::platform::paths::expand_tilde(&path);
    let canonical = expanded.to_string_lossy().to_string();
    if !expanded.is_dir() {
        return Err(other(format!("目录不存在: {}", canonical)));
    }
    with_db(&state, |db| {
        let src = db.add_ingest_source(agent, &canonical)?;
        Ok(source_view(src))
    })
}

#[tauri::command]
pub fn remove_ingest_source(state: State<AppState>, source_id: String) -> Result<()> {
    with_db(&state, |db| db.remove_ingest_source(&source_id))
}

// ---------------- Search / misc ----------------

#[tauri::command]
pub async fn match_objects(
    state: State<'_, AppState>,
    kind: crate::search::objects::ObjectKind,
    query: String,
    candidate_ids: Vec<String>,
) -> Result<Vec<String>> {
    let db = state.db.clone();
    run_on_blocking_worker(move || {
        crate::search::objects::matching_ids(&db, kind, &query, &candidate_ids)
    })
    .await?
}

#[tauri::command]
pub async fn lookup_navigation(
    app: AppHandle,
    state: State<'_, AppState>,
    query: String,
) -> Result<crate::search::navigation::NavigationResults> {
    let db = state.db.clone();
    let home = noending_home(&app);
    run_on_blocking_worker(move || {
        let roots = crate::skills::Roots::current().ok();
        crate::search::navigation::lookup_with_context(&db, &query, roots.as_ref(), home.as_ref())
    })
    .await?
}

#[tauri::command]
pub async fn search_history_messages(
    state: State<'_, AppState>,
    query: String,
    session_id: Option<String>,
) -> Result<crate::search::messages::MessageSearchResults> {
    let db = state.db.clone();
    run_on_blocking_worker(move || {
        crate::search::messages::history(&db, &query, session_id.as_deref())
    })
    .await?
}

#[tauri::command]
pub async fn search_session_mailbox(
    state: State<'_, AppState>,
    session_id: String,
    query: String,
) -> Result<crate::search::messages::MessageSearchResults> {
    let db = state.db.clone();
    run_on_blocking_worker(move || crate::search::messages::mailbox(&db, &session_id, &query))
        .await?
}

/// Presence-aware surface label for Settings: what this agent tool's Continue can
/// target on THIS machine. A desktop surface counts only while the app is
/// installed — an uninstalled app must not be advertised.
pub fn surface_of(agent: AgentTool) -> &'static str {
    let adapter = crate::adapters::adapter_for(agent);
    let desktop = adapter.desktop_app_present();
    match (adapter.has_terminal_cli(), desktop) {
        (true, true) => "both",
        (true, false) => "tui_cli",
        (false, true) => "desktop",
        (false, false) => "none",
    }
}

#[tauri::command]
pub fn get_tool_status(state: State<AppState>) -> Result<serde_json::Value> {
    let mut out = serde_json::Map::new();
    for agent in AgentTool::all() {
        let install = with_db(&state, |db| db.get_installation(*agent))?;
        let surface = surface_of(*agent);
        // 设置页按启动面分组：能力是适配器的静态事实，在场是本机状态——
        // 两者分开给，未安装的桌面应用也要列出来（标「未安装」）。
        let adapter = crate::adapters::adapter_for(*agent);
        let desktop_app = adapter.desktop_app_name();
        out.insert(
            agent.as_str().to_string(),
            serde_json::json!({
                "name": agent.display_name(),
                "detected": install.is_some(),
                "executable": install.as_ref().map(|i| i.executable_path.clone()),
                "version": install.as_ref().and_then(|i| i.version.clone()),
                "surface": surface,
                "terminal_cli": adapter.has_terminal_cli(),
                "launch_enabled": crate::agent_runtime::store::launch_enabled(&state.db, *agent)?,
                "desktop_app": desktop_app,
                "desktop_app_present": adapter.desktop_app_present(),
            }),
        );
    }
    Ok(serde_json::Value::Object(out))
}

#[tauri::command]
pub async fn redetect_tool(
    state: State<'_, AppState>,
    agent: String,
) -> Result<AgentRuntimeSettings> {
    let agent = agent_of(&agent)?;
    let db = state.db.clone();
    run_on_blocking_worker(move || {
        refresh_installation(&db, agent)?;
        runtime_settings(&db, agent)
    })
    .await?
}

// ---------------- agent tool Runtime Configuration ----------------

/// What Settings → Agents renders for one agent tool: install state plus the
/// override surface.
///
/// `models` is empty in this payload: discovery spawns the agent tool CLI, so it
/// only ever runs through `refresh_tool_runtime_options`. A failed or absent
/// catalog never hides the saved override.
#[derive(Serialize)]
pub struct AgentRuntimeSettings {
    pub agent: AgentTool,
    pub detected: bool,
    pub executable: Option<String>,
    pub version: Option<String>,
    /// 桌面端 / TUI·CLI / 两者：本机在场感知的 surface 标签。
    pub surface: &'static str,
    pub overrides: crate::agent_runtime::AgentRuntimeOverrides,
    pub capabilities: crate::agent_runtime::AgentRuntimeCapabilities,
    pub models: Vec<crate::agent_runtime::ModelOption>,
    pub model_source: &'static str,
    pub effort_levels: Vec<String>,
    pub warnings: Vec<String>,
}

fn agent_of(s: &str) -> Result<AgentTool> {
    AgentTool::parse(s).ok_or_else(|| other(format!("未知 运行工具: {}", s)))
}

fn runtime_settings(db: &Db, agent: AgentTool) -> Result<AgentRuntimeSettings> {
    let install = db.get_installation(agent)?;
    Ok(AgentRuntimeSettings {
        agent,
        detected: install.is_some(),
        executable: install.as_ref().map(|i| i.executable_path.clone()),
        version: install.as_ref().and_then(|i| i.version.clone()),
        surface: surface_of(agent),
        overrides: crate::agent_runtime::get_runtime_overrides(db, agent)?,
        capabilities: crate::agent_runtime::capabilities_of(agent),
        models: vec![],
        model_source: "not_loaded",
        effort_levels: crate::agent_runtime::discovery::effort_levels_for(agent),
        warnings: vec![],
    })
}

#[tauri::command]
pub fn get_tool_runtime_settings(
    state: State<AppState>,
    agent: String,
) -> Result<AgentRuntimeSettings> {
    let agent = agent_of(&agent)?;
    with_db(&state, |db| runtime_settings(db, agent))
}

/// Run a blocking closure on Tauri's blocking worker pool. The one door every
/// potentially-slow (CLI-spawning) command body goes through; the join error
/// folds into the app error type.
pub(crate) async fn run_on_blocking_worker<T, F>(f: F) -> Result<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| other(format!("后台任务失败: {e}")))
}

/// The blocking-worker seam behind `refresh_tool_runtime_options`:
/// the CLI probe (`codex debug models` / `pi --list-models`, up to
/// DISCOVERY_TIMEOUT_SECS) must run on a blocking worker thread, never on the
/// async command thread or the Tauri main thread. Split out as a named helper
/// so the threading property is testable without a Tauri harness.
pub(crate) async fn discover_runtime_options_async(
    agent: AgentTool,
) -> Result<crate::agent_runtime::AgentRuntimeDiscovery> {
    run_on_blocking_worker(move || crate::agent_runtime::discover_runtime_options(agent)).await
}

/// Advisory only: fetch the agent tool's model catalog. Runs with no DB lock held
/// and cannot fail a launch — the caller renders `warnings` and falls back to
/// agent tool default plus custom input. Explicit
/// user action only — opening Settings never reaches this command.
#[tauri::command]
pub async fn refresh_tool_runtime_options(
    agent: String,
) -> Result<crate::agent_runtime::AgentRuntimeDiscovery> {
    let agent = agent_of(&agent)?;
    discover_runtime_options_async(agent).await
}

#[tauri::command]
pub fn get_extraction_settings(
    state: State<AppState>,
) -> Result<crate::sync::extractor::ExtractionSettings> {
    with_db(
        &state,
        crate::sync::extractor::ExtractionSettings::from_settings,
    )
}

#[tauri::command]
pub async fn set_extraction_settings(
    state: State<'_, AppState>,
    settings: crate::sync::extractor::ExtractionSettings,
) -> Result<crate::sync::extractor::ExtractionSettings> {
    let db = state.db.clone();
    run_on_blocking_worker(move || settings.save(&db)).await?
}

// ---------------- Agent ----------------

/// The async seam test: the refresh command's blocking CLI probe must run on
/// a blocking worker, never on the calling thread, and the seam must deliver
/// a usable discovery for an agent whose catalog is static (no CLI spawn at
/// all).
#[cfg(test)]
mod agent_runtime_refresh_seam_tests {
    use super::*;

    #[test]
    fn blocking_work_runs_on_a_worker_not_the_calling_thread() {
        let caller = std::thread::current().id();
        let worker =
            tauri::async_runtime::block_on(run_on_blocking_worker(|| std::thread::current().id()))
                .unwrap();
        assert_ne!(
            caller, worker,
            "spawn_blocking must move work off the calling thread"
        );
    }

    #[test]
    fn async_seam_returns_discovery_without_a_cli_spawn() {
        // Claude Code's catalog is suggested (static): the seam is exercised
        // end to end without spawning any CLI — safe in CI on both platforms.
        let discovery =
            tauri::async_runtime::block_on(discover_runtime_options_async(AgentTool::ClaudeCode))
                .unwrap();
        assert_eq!(discovery.model_source, "suggested");
        assert!(!discovery.models.is_empty());
        assert!(discovery.warnings.is_empty());
    }

    #[test]
    fn open_path_rejects_empty_and_nonexistent_paths() {
        let err = open_path("".to_string()).unwrap_err();
        assert!(err.to_string().contains("路径不能为空"));

        let err2 = open_path("   ".to_string()).unwrap_err();
        assert!(err2.to_string().contains("路径不能为空"));

        let err3 =
            open_path("/path/that/definitely/does/not/exist/noending_test_12345".to_string())
                .unwrap_err();
        assert!(err3.to_string().contains("路径不存在"));
    }

    /// Only the rejection side is tested here: a passing URL would really
    /// launch the user's browser. The pass-through is one `run_opener` call.
    #[test]
    fn open_remote_url_only_passes_http_schemes() {
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ssh://git@example.com/repo.git",
            "   ",
            "",
        ] {
            let err = open_remote_url(bad.to_string()).unwrap_err();
            assert!(err.to_string().contains("http"), "{bad}: {err}");
        }
    }
}

#[tauri::command]
pub fn mailbox_list(
    state: State<AppState>,
    session: String,
    filter: String,
    cursor: Option<i64>,
    limit: usize,
) -> Result<crate::storage::mailbox::MailboxPage> {
    state
        .db
        .mailbox_list_latest(&session, &filter, cursor, limit)
}

#[tauri::command]
pub async fn get_session_mailbox_message(
    state: State<'_, AppState>,
    session_id: String,
    message_id: String,
) -> Result<crate::storage::mailbox::MailboxMessage> {
    let db = state.db.clone();
    run_on_blocking_worker(move || db.mailbox_read_with_sender(&session_id, &message_id)).await?
}

#[tauri::command]
pub(crate) async fn send_summary_delegation(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: String,
    target: String,
    mode: crate::context::interactive::Mode,
    recipient: String,
) -> Result<()> {
    let db = state.db.clone();
    run_on_blocking_worker(move || {
        crate::context::delegation::send(&db, &kind, &target, mode, &recipient)
    })
    .await??;
    notify_mailbox_changed(&app);
    Ok(())
}

#[tauri::command]
pub(crate) async fn latest_summary_delegation(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: String,
    target: String,
) -> Result<Option<crate::context::delegation::Status>> {
    let home = noending_home(&app).ok_or_else(|| other("NoEnding Home 未初始化"))?;
    let db = state.db.clone();
    run_on_blocking_worker(move || crate::context::delegation::latest(&db, &home, &kind, &target))
        .await?
}

pub(crate) fn notify_mailbox_changed(app: &AppHandle) {
    let _ = app.emit("mailbox-changed", ());
    app.state::<crate::terminal::TerminalRegistry>()
        .kick_notifications("");
}

#[tauri::command]
pub fn mailbox_send(
    app: AppHandle,
    state: State<AppState>,
    session: String,
    body: String,
) -> Result<crate::storage::mailbox::MailboxMessage> {
    let m = state.db.mailbox_send(&session, None, &body)?;
    notify_mailbox_changed(&app);
    Ok(m)
}
#[tauri::command]
pub fn terminal_notifications(
    terminal: State<crate::terminal::TerminalRegistry>,
    terminal_id: String,
) -> Result<crate::terminal::notifications::NotificationSnapshot> {
    terminal.notification_state(&terminal_id)
}
#[tauri::command]
pub fn terminal_set_managed(
    state: State<AppState>,
    terminal: State<crate::terminal::TerminalRegistry>,
    terminal_id: String,
    identity_revision: u64,
    managed: bool,
) -> Result<crate::terminal::notifications::NotificationSnapshot> {
    terminal.set_managed(&state.db, &terminal_id, identity_revision, managed)
}
#[tauri::command]
pub async fn terminal_send_message(
    app: AppHandle,
    terminal_id: String,
    identity_revision: u64,
    body: String,
    delivery: crate::terminal::messaging::MessageDelivery,
) -> Result<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        app.state::<crate::terminal::TerminalRegistry>()
            .send_terminal_message(&state.db, &terminal_id, identity_revision, &body, delivery)
    })
    .await
    .map_err(|_| other("提交消息失败"))?
}
#[tauri::command]
pub fn mailbox_remind(app: AppHandle, terminal_id: String) -> Result<()> {
    app.state::<crate::terminal::TerminalRegistry>()
        .request_reminder(&terminal_id)
}
#[tauri::command]
pub fn mailbox_edit(
    app: AppHandle,
    state: State<AppState>,
    terminal_id: String,
    identity_revision: u64,
    message_id: String,
    revision: i64,
    body: Option<String>,
) -> Result<Option<crate::storage::mailbox::MailboxMessage>> {
    app.state::<crate::terminal::TerminalRegistry>()
        .edit_mailbox(
            &state.db,
            &terminal_id,
            identity_revision,
            &message_id,
            revision,
            body.as_deref(),
        )
}

#[tauri::command]
pub fn terminal_management_hint(state: State<AppState>, skip: Option<bool>) -> Result<bool> {
    if let Some(skip) = skip {
        state.db.set_setting(
            "mailbox.skip_notification_hint",
            if skip { "true" } else { "false" },
        )?;
    }
    Ok(state
        .db
        .get_setting("mailbox.skip_notification_hint")?
        .as_deref()
        == Some("true"))
}

#[tauri::command]
pub fn get_operation_status(
    state: State<AppState>,
) -> Result<Vec<crate::operations::OperationStatus>> {
    let mut operations = crate::operations::list(&state.db)?;
    operations.extend(state.ingestion.operations(&state.db)?);
    Ok(operations)
}
