//! Standalone tools use the same packaged shell, never an untrusted URL.
use serde_json::Value;
use tauri::{Emitter, Manager, Webview, WebviewUrl, WebviewWindowBuilder};

fn check(view: &Webview) -> Result<(), String> {
    let url = view.url().map_err(|e| e.to_string())?;
    if view.label() != view.window().label() || !crate::workbench::local(view.label(), &url) {
        return Err("仅限本机工作台".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn panel_runtime(webview: Webview, request: Value) -> Result<Value, String> {
    check(&webview)?;
    crate::panel_runtime::panel_runtime(request).await
}

#[tauri::command]
pub async fn panel_mcp(webview: Webview, request: Value) -> Result<Value, String> {
    check(&webview)?;
    crate::panel_mcp::panel_mcp(request).await
}

#[tauri::command]
pub async fn panel_window(
    webview: Webview,
    session_id: String,
    panel_id: String,
    open: bool,
) -> Result<bool, String> {
    check(&webview)?;
    if webview.label() != "main" {
        return Err("请在主窗口操作".into());
    }
    let app = webview.app_handle();
    let session = uuid::Uuid::parse_str(&session_id).map_err(|_| "会话 ID 无效")?;
    let panel = uuid::Uuid::parse_str(&panel_id).map_err(|_| "标签 ID 无效")?;
    let label = format!("panel-{panel}");
    if let Some(window) = app.get_webview_window(&label) {
        if open {
            window.unminimize().map_err(|e| e.to_string())?;
            window.set_focus().map_err(|e| e.to_string())?;
        }
        return Ok(true);
    }
    if !open {
        return Ok(false);
    }
    let url = WebviewUrl::App(format!("index.html#panel/{session}/{panel}").into());
    let window = WebviewWindowBuilder::new(app, label, url)
        .title("NoEnding · 工作台")
        .inner_size(980.0, 720.0)
        .min_inner_size(360.0, 280.0)
        .build()
        .map_err(|e| e.to_string())?;
    let handle = app.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            let _ = handle.emit_to("main", "panel-return", &panel_id);
        }
    });
    Ok(true)
}

// Report only the displayed tool ID. It is intentionally absent from disk,
// and never implies permission to read the tool's contents.
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};
static VISIBLE: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

#[tauri::command]
pub fn panel_visible(
    webview: Webview,
    session_id: String,
    panel_id: String,
    visible: bool,
) -> Result<(), String> {
    check(&webview)?;
    if webview.label() != "main" {
        return Err("仅主窗口上报标签".into());
    }
    let mut map = VISIBLE.lock().map_err(|e| e.to_string())?;
    if visible {
        map.insert(session_id, panel_id);
    } else if map.get(&session_id) == Some(&panel_id) {
        map.remove(&session_id);
    }
    Ok(())
}

pub(crate) fn selected(session: &str) -> Option<String> {
    VISIBLE.lock().ok()?.get(session).cloned()
}

pub(crate) fn clear() {
    if let Ok(mut map) = VISIBLE.lock() {
        map.clear();
    }
}

#[tauri::command]
pub fn panel_cite(
    webview: Webview,
    session_id: String,
    panel_id: String,
    text: String,
) -> Result<(), String> {
    check(&webview)?;
    let target = format!("panel/{session_id}/{panel_id}");
    let url = webview.url().map_err(|e| e.to_string())?;
    if webview.label() != format!("panel-{panel_id}")
        || url.fragment() != Some(&target)
        || text.len() > 16384
    {
        return Err("选区过长或来源与当前窗口不符".into());
    }
    let main = webview
        .app_handle()
        .get_webview_window("main")
        .ok_or("请打开 NoEnding 主窗口")?;
    main.emit(
        "panel-citation",
        serde_json::json!({"sessionId":session_id,"text":text}),
    )
    .map_err(|e| e.to_string())
}
