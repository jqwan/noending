//! Session lifecycle commands: Archive / Restore and the permanent LOCAL
//! deletion. Thin Tauri surface over `crate::lifecycle`,
//! which owns the rules. The frontend only ever submits session ids — never
//! paths, agent session ids or deletion targets, and there is no deletion job
//! to coordinate: preview is stateless, execute re-checks everything.

use tauri::State;

use crate::domain::Session;
use crate::error::Result;
use crate::lifecycle;

use super::{with_db, AppState};

#[tauri::command]
pub fn archive_session(
    state: State<AppState>,
    host: State<'_, crate::session_control::DesktopHost>,
    session_id: String,
) -> Result<Session> {
    let session = with_db(&state, |db| lifecycle::archive_session(db, &session_id))?;
    host.revoke_external_session(&session_id);
    Ok(session)
}

#[tauri::command]
pub fn approve_external_session(
    host: State<'_, crate::session_control::DesktopHost>,
    session_id: String,
    code: String,
) -> std::result::Result<(), String> {
    host.approve_external_session(&session_id, &code)
        .map_err(|error| error.message)
}

#[tauri::command]
pub fn revoke_external_session(
    host: State<'_, crate::session_control::DesktopHost>,
    session_id: String,
) {
    host.revoke_external_session(&session_id);
}

#[tauri::command]
pub fn approve_external_connector(
    host: State<'_, crate::session_control::DesktopHost>,
    code: String,
) -> std::result::Result<(), String> {
    host.approve_external_connector(&code)
        .map_err(|error| error.message)
}

#[tauri::command]
pub fn revoke_external_connector(host: State<'_, crate::session_control::DesktopHost>) {
    host.revoke_external_connector();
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
        #[cfg(target_os = "macos")]
        crate::external_session::trusted_launch::prepare_codex_config(&home)
            .map_err(|error| error.message)?;
        #[cfg(not(target_os = "macos"))]
        return Err("此系统暂未接入 Codex 桌面可信启动".into());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = home;
    host.set_codex_launch_enabled(enabled)
        .map_err(|error| error.message)?;
    host.codex_launch_status().map_err(|error| error.message)
}

#[tauri::command]
pub fn external_session_mcp_config(
    home: State<'_, crate::workspace::home::NoEndingHome>,
) -> Result<String> {
    let command = crate::cli::executable()?;
    let command = toml_edit::Value::from(command.to_string_lossy().into_owned());
    let home = toml_edit::Value::from(home.root_str());
    Ok(format!("[mcp_servers.noending_mailbox]\ncommand = {command}\nargs = [\"mcp\", \"serve\", \"--home\", {home}]\nenv = {{ NOENDING_EXTERNAL_HOST = \"codex\" }}\n"))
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
    host: State<'_, crate::session_control::DesktopHost>,
    session_id: String,
) -> Result<SessionDeleteResult> {
    let (result, ids) = terminal.with_session_removal(&session_id, || {
        with_db(&state, |db| {
            lifecycle::permanently_delete_session(db, &session_id)
        })
    })?;
    host.revoke_external_session(&session_id);
    Ok(SessionDeleteResult {
        outcome: result,
        terminal_ids: ids,
    })
}
