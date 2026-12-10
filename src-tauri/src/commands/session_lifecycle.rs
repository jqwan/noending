//! Session lifecycle commands: Archive / Restore and the permanent LOCAL
//! deletion. Thin Tauri surface over `crate::lifecycle`,
//! which owns the rules. The frontend only ever submits session ids — never
//! paths, agent session ids or deletion targets, and there is no deletion job
//! to coordinate: preview is stateless, execute re-checks everything.

use tauri::State;

use crate::domain::{AgentTool, Session};
use crate::error::Result;
use crate::lifecycle;

use super::{with_db, AppState};

#[tauri::command]
pub fn archive_session(state: State<AppState>, session_id: String) -> Result<Session> {
    with_db(&state, |db| lifecycle::archive_session(db, &session_id))
}

#[tauri::command]
pub fn codex_launch_status(
    host: State<'_, crate::session_control::DesktopHost>,
) -> std::result::Result<crate::external_session::trusted_launch::LaunchStatus, String> {
    host.codex_launch_status().map_err(|error| error.message)
}

#[tauri::command]
pub fn set_codex_launch_enabled(
    home: State<'_, crate::workspace::home::NoEndingHome>,
    host: State<'_, crate::session_control::DesktopHost>,
    enabled: bool,
) -> std::result::Result<crate::external_session::trusted_launch::LaunchStatus, String> {
    if enabled {
        #[cfg(windows)]
        if crate::platform::windows_desktop::app_paths().is_empty() {
            return Err("未找到支持会话授权的 Windows 版 ChatGPT".into());
        }
        #[cfg(any(windows, target_os = "macos"))]
        crate::external_session::trusted_launch::prepare_codex_config(&home)
            .map_err(|error| error.message)?;
        #[cfg(not(any(windows, target_os = "macos")))]
        return Err("此系统暂未接入 Codex 桌面可信启动".into());
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = home;
    host.set_codex_launch_enabled(enabled)
        .map_err(|error| error.message)?;
    host.codex_launch_status().map_err(|error| error.message)
}

#[tauri::command]
pub fn desktop_launch_status(
    host: State<'_, crate::session_control::DesktopHost>,
    tool: AgentTool,
) -> std::result::Result<crate::external_session::trusted_launch::LaunchStatus, String> {
    let mut status = host
        .desktop_launch_status(tool)
        .map_err(|error| error.message)?;
    status.supported &= crate::adapters::adapter_for(tool).desktop_app_present();
    Ok(status)
}

#[tauri::command]
pub fn set_desktop_launch_enabled(
    #[allow(unused_variables)] home: State<'_, crate::workspace::home::NoEndingHome>,
    host: State<'_, crate::session_control::DesktopHost>,
    tool: AgentTool,
    enabled: bool,
) -> std::result::Result<crate::external_session::trusted_launch::LaunchStatus, String> {
    if !matches!(
        tool,
        AgentTool::Dsh
            | AgentTool::ZCode
            | AgentTool::Qoder
            | AgentTool::Antigravity
            | AgentTool::WorkBuddy
    ) {
        return Err("请使用应用专用的授权设置".into());
    }
    let status = desktop_launch_status(host.clone(), tool)?;
    if enabled {
        if !status.supported {
            return Err("此应用在本机未提供桌面会话授权".into());
        }
        #[cfg(windows)]
        if tool == AgentTool::Qoder {
            crate::platform::windows_desktop::qoder::prepare_config(&home)
                .map_err(|e| e.message)?;
        }
        #[cfg(target_os = "macos")]
        if tool == AgentTool::Dsh {
            crate::external_session::dsh_desktop::prepare_config()
                .map_err(|error| error.message)?;
        }
    }
    host.set_desktop_launch_enabled(tool, enabled)
        .map_err(|error| error.message)?;
    desktop_launch_status(host, tool)
}

#[tauri::command]
pub fn restore_session(state: State<AppState>, session_id: String) -> Result<Session> {
    with_db(&state, |db| lifecycle::restore_session(db, &session_id))
}

/// Stateless preview of the permanent LOCAL deletion: fresh ROOT
/// source verdict plus the counts. No job row, nothing to cancel.
#[tauri::command]
pub fn get_session_local_delete_preview(
    state: State<AppState>,
    session_id: String,
) -> Result<lifecycle::LocalDeletePreview> {
    with_db(&state, |db| {
        lifecycle::get_session_local_delete_preview(db, &session_id)
    })
}

#[derive(serde::Serialize)]
pub struct SessionDeleteResult {
    #[serde(flatten)]
    pub outcome: lifecycle::PermanentDeleteResult,
    pub terminal_ids: Vec<String>,
}

/// Execute the permanent LOCAL deletion. NoEnding data only — the
/// agent tool source availability only affects the confirmation copy. No code path
/// here can touch it: NoEnding never deletes agent tool-owned sources.
#[tauri::command]
pub fn permanently_delete_session(
    state: State<AppState>,
    terminal: State<'_, crate::terminal::TerminalRegistry>,
    session_id: String,
) -> Result<SessionDeleteResult> {
    let (result, ids) = terminal.with_session_removal(&session_id, || {
        with_db(&state, |db| {
            lifecycle::permanently_delete_session(db, &session_id)
        })
    })?;
    Ok(SessionDeleteResult {
        outcome: result,
        terminal_ids: ids,
    })
}
