//! The native event loop owns a single set of workers. The main WebView is a
//! disposable client: login can start without one, close detaches it, and a
//! later launch can recreate it without starting workers or issuing credentials.
mod instance;
mod lifecycle;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::LAUNCHED;
pub(crate) mod recovery;
mod restart;
pub(crate) mod service;
mod settings_link;
pub(crate) mod upgrade;
pub(crate) use instance::handoff_lock_path;
pub(crate) use lifecycle::{begin_terminal, hold_reply};

use crate::{
    commands::{ingestion, AppState},
    error::{other, Result},
    platform::login,
    workspace::home::{NoEndingHome, StartupInputs},
};
use instance::Instance;
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use tauri::{AppHandle, Manager, RunEvent, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const STOP_ON_CLOSE: &str = "stop-on-window-close";

pub(crate) struct Runtime {
    instance: Instance,
    keep_running: AtomicBool,
    showing: AtomicBool,
    confirming: AtomicBool,
    settings_link: settings_link::Links,
    settings_pending: AtomicBool,
    lifecycle: std::sync::Arc<lifecycle::Lifecycle>,
    restoring: recovery::Restoring,
    program: restart::Program,
}

// Keep the desktop's control setting in the protected runtime directory.
// Even a project granted direct database access must not change this flag.
fn preference(home: &NoEndingHome) -> Result<bool> {
    Ok(!home.runtime_dir.join(STOP_ON_CLOSE).try_exists()?)
}

fn set_preference(home: &NoEndingHome, enabled: bool) -> Result<()> {
    use std::{fs, io::ErrorKind};
    let path = home.runtime_dir.join(STOP_ON_CLOSE);
    match if enabled {
        fs::remove_file(&path)
    } else {
        fs::File::create_new(&path).map(drop)
    } {
        Ok(()) => Ok(()),
        Err(e) if enabled && e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) if !enabled && e.kind() == ErrorKind::AlreadyExists && path.is_file() => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[derive(serde::Serialize)]
pub(crate) struct BackgroundStatus {
    keep_running: bool,
    start_on_login: bool,
    login_configurable: bool,
    development: bool,
    version: &'static str,
    pid: u32,
    build_id: &'static str,
    terminals: usize,
    terminal_ids: BTreeSet<String>,
    recovery_failures: Vec<serde_json::Value>,
    ready: bool,
}

#[tauri::command]
pub(crate) fn background_status(
    app: AppHandle,
    runtime: State<Runtime>,
) -> Result<BackgroundStatus> {
    let (terminal_ids, _) = terminal_snapshot(&app)?;
    Ok(BackgroundStatus {
        keep_running: runtime.keep_running.load(Ordering::Acquire),
        start_on_login: login::enabled()?,
        login_configurable: login::available(),
        development: cfg!(debug_assertions),
        version: env!("CARGO_PKG_VERSION"),
        pid: std::process::id(),
        build_id: service::build_id(),
        terminals: terminal_ids.len(),
        terminal_ids,
        recovery_failures: recovery::failures(&app.state::<AppState>().db)?,
        ready: runtime.lifecycle.ready(),
    })
}

#[tauri::command]
pub(crate) fn background_set_keep_running(
    home: State<NoEndingHome>,
    runtime: State<Runtime>,
    enabled: bool,
) -> Result<()> {
    set_preference(&home, enabled)?;
    runtime.keep_running.store(enabled, Ordering::Release);
    Ok(())
}

#[tauri::command]
pub(crate) fn background_set_start_on_login(enabled: bool) -> Result<()> {
    login::set(enabled)
}

// Listen first and then consume on mount, so a newly created WebView
// cannot miss the request even if it was still loading when we emitted it.
#[tauri::command]
pub(crate) fn take_background_settings_request(app: AppHandle) -> bool {
    app.state::<Runtime>()
        .settings_pending
        .swap(false, Ordering::AcqRel)
}

fn open_settings(app: &AppHandle) {
    use tauri::Emitter;
    let runtime = app.state::<Runtime>();
    if !runtime.lifecycle.ready() {
        return;
    }
    runtime.settings_pending.store(true, Ordering::Release);
    request_open(app, false);
    let _ = app.emit_to("main", "background-settings-requested", ());
}

#[tauri::command]
pub(crate) fn background_quit(
    app: AppHandle,
    restore: bool,
    confirmed_terminals: BTreeSet<String>,
) -> Result<()> {
    let _reply = hold_reply();
    schedule_exit(&app, ExitRequest::Quit(confirmed_terminals, restore))
}

pub(crate) fn ready(app: &AppHandle) -> bool {
    app.try_state::<Runtime>()
        .is_some_and(|r| r.lifecycle.ready())
}

pub(crate) fn stopping(app: &AppHandle) -> bool {
    app.try_state::<Runtime>()
        .is_some_and(|r| r.lifecycle.stopping())
}

fn terminal_snapshot(app: &AppHandle) -> Result<(BTreeSet<String>, usize)> {
    app.try_state::<crate::terminal::TerminalRegistry>()
        .ok_or_else(|| other("内嵌终端尚未就绪。"))?
        .terminal_snapshot()
}

pub(crate) fn live_terminals(app: &AppHandle) -> usize {
    terminal_snapshot(app).unwrap_or_default().0.len()
}

pub(crate) fn busy_reason(app: &AppHandle) -> Option<String> {
    let runtime = app.try_state::<Runtime>()?;
    if runtime.lifecycle.launching() {
        return Some("内嵌终端正在启动或接收输入，请稍后重试。".into());
    }
    match terminal_snapshot(app) {
        Ok((_, 0)) => None,
        Ok((_, busy)) => Some(lifecycle::terminal_busy(busy)),
        Err(error) => Some(error.to_string()),
    }
}

fn alert(app: &AppHandle, message: impl ToString) {
    app.dialog()
        .message(message.to_string())
        .title("NoEnding 后台")
        .kind(MessageDialogKind::Warning)
        .show(|_| {});
}

enum ExitRequest {
    Stop,
    Restart,
    // Desktop confirmations also pin the reviewed terminal set.
    ConfirmedRestart(BTreeSet<String>),
    Quit(BTreeSet<String>, bool),
}

impl ExitRequest {
    fn blocking_terminals(&self, live: &BTreeSet<String>, busy: usize) -> Result<usize> {
        match self {
            Self::Stop | Self::Restart => Ok(busy),
            Self::ConfirmedRestart(confirmed) | Self::Quit(confirmed, _)
                if live.is_subset(confirmed) =>
            {
                Ok(0)
            }
            Self::ConfirmedRestart(_) | Self::Quit(_, _) => {
                Err(other("有新的内嵌终端正在运行，请重新确认。"))
            }
        }
    }
}

fn schedule_exit(app: &AppHandle, request: ExitRequest) -> Result<()> {
    let runtime = app
        .try_state::<Runtime>()
        .ok_or_else(|| other("后台未运行。"))?;
    let drain = runtime.lifecycle.drain(|| {
        let (live, busy) = terminal_snapshot(app)?;
        request.blocking_terminals(&live, busy)
    })?;
    let candidate = if matches!(
        request,
        ExitRequest::Restart | ExitRequest::ConfirmedRestart(_)
    ) {
        let home = app
            .try_state::<NoEndingHome>()
            .ok_or_else(|| other("工作区尚未就绪。"))?;
        let quiet = app.get_webview_window("main").is_none();
        Some(runtime.program.stage(&home, quiet)?)
    } else {
        None
    };
    let restore = !matches!(request, ExitRequest::Quit(_, false));
    let wait = lifecycle::wait_before_exit();
    let app = app.clone();
    std::thread::Builder::new()
        .name("background-exit".into())
        .spawn(move || {
            wait();
            if let Err(err) = recovery::save(&app, restore, None) {
                drop(drain);
                alert(&app, err);
                return;
            }
            if let Some(candidate) = candidate {
                if let Err(e) = candidate.commit() {
                    let _ = recovery::save(&app, false, None);
                    drop(drain);
                    alert(&app, e);
                    return;
                }
            }
            app.state::<crate::terminal::TerminalRegistry>()
                .interrupt_before_exit();
            drain.commit();
            app.exit(0);
        })?;
    Ok(())
}

pub(crate) fn request_stop(app: &AppHandle) -> Result<()> {
    schedule_exit(app, ExitRequest::Stop)
}

pub(crate) fn request_restart(app: &AppHandle) -> Result<()> {
    schedule_exit(app, ExitRequest::Restart)
}

#[tauri::command]
pub(crate) async fn background_restart(
    app: AppHandle,
    confirmed_terminals: BTreeSet<String>,
) -> Result<()> {
    let _reply = hold_reply();
    tauri::async_runtime::spawn_blocking(move || {
        schedule_exit(&app, ExitRequest::ConfirmedRestart(confirmed_terminals))
    })
    .await
    .map_err(other)?
}

fn confirm_exit(app: &AppHandle, restart: bool) {
    let runtime = app.state::<Runtime>();
    if !runtime.lifecycle.ready() || runtime.confirming.swap(true, Ordering::AcqRel) {
        return;
    }
    let handle = app.clone();
    let app_for_dialog = app.clone();
    let (title, action, message, confirmed) = {
        let live = match terminal_snapshot(app) {
            Ok((live, _)) => live,
            Err(err) => {
                runtime.confirming.store(false, Ordering::Release);
                alert(app, err);
                return;
            }
        };
        let mut message = String::new();
        if !live.is_empty() {
            message = format!(
                "重启将结束 {} 个内嵌终端，中断正在执行的操作，未发送的草稿可能丢失。重启后恢复工作中和等待输入的会话。\n\n",
                live.len()
            );
        }
        message.push_str("会话记录会保留。来信唤醒、定时指令和远程联机会短暂停顿。");
        if restart {
            ("重启后台？", "确认重启", message, live)
        } else {
            (
                "完全退出 NoEnding？",
                "确认退出",
                "正在运行的内嵌终端将结束。退出后可选择下次是否恢复工作中和等待输入的会话。".into(),
                live,
            )
        }
    };
    app.dialog()
        .message(message)
        .title(title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            action.into(),
            "取消".into(),
        ))
        .show(move |accepted| {
            handle
                .state::<Runtime>()
                .confirming
                .store(false, Ordering::Release);
            if !accepted {
                return;
            }
            if restart {
                let ids = confirmed;
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(err) = schedule_exit(&handle, ExitRequest::ConfirmedRestart(ids)) {
                        alert(&handle, err);
                    }
                });
            } else {
                let quit = move |restore| {
                    if let Err(e) = background_quit(handle.clone(), restore, confirmed) {
                        alert(&handle, e);
                    }
                };
                if live_terminals(&app_for_dialog) > 0 {
                    app_for_dialog
                        .dialog()
                        .message("下次启动时恢复工作中和等待输入的会话？")
                        .buttons(MessageDialogButtons::OkCancelCustom(
                            "恢复".into(),
                            "不恢复".into(),
                        ))
                        .show(quit);
                } else {
                    quit(false)
                }
            }
        });
}

pub(crate) fn prepare(
    quiet: bool,
) -> Result<Option<(crate::workspace::home::StartupOutcome, Runtime)>> {
    if service::in_terminal() {
        return Err(other(service::terminal_denied()));
    }
    // Older installed connectors also start this exact executable with
    // --background. Detach here, before acquiring a lease or starting WebKit.
    // A staged restart already has an independent owner and needs its pipes.
    #[cfg(target_os = "macos")]
    if quiet && std::env::args_os().nth(2).is_none() && !restart::is_child() {
        macos::launch_background()?;
        return Ok(None);
    }
    let _ = service::build_id();
    let program = restart::Program::capture()?;
    let Some((startup, instance)) = instance::prepare(&StartupInputs::from_environment(), quiet)?
    else {
        return Ok(None);
    };
    Ok(Some((
        startup,
        Runtime {
            instance,
            keep_running: AtomicBool::new(false),
            showing: AtomicBool::new(false),
            confirming: AtomicBool::new(false),
            settings_link: Default::default(),
            settings_pending: AtomicBool::new(false),
            lifecycle: Default::default(),
            restoring: Default::default(),
            program,
        },
    )))
}

fn show(app: &AppHandle) -> tauri::Result<()> {
    if app.state::<Runtime>().lifecycle.stopping() {
        return Ok(());
    }
    let window = match app.get_webview_window("main") {
        Some(window) => window,
        None => {
            let config = &app.config().app.windows[0];
            let window = tauri::WebviewWindowBuilder::from_config(app, config)?.build()?;
            #[cfg(target_os = "macos")]
            crate::platform::webview::prefer_native_refresh_rate(&window);
            eprintln!(
                "[noending] main window attached to service {}",
                std::process::id()
            );
            window
        }
    };
    #[cfg(target_os = "macos")]
    app.show()?;
    window.show()?;
    if window.is_minimized()? {
        window.unminimize()?;
    }
    window.set_focus()
}

// WebView2 creation in a synchronous event handler can deadlock. Serialize
// opens from the tray, Dock and other builds on a separate thread.
fn request_open(app: &AppHandle, from_peer: bool) {
    let runtime = app.state::<Runtime>();
    if runtime.showing.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let result = show(&app);
        let runtime = app.state::<Runtime>();
        if from_peer && result.is_ok() && !runtime.lifecycle.stopping() {
            runtime.instance.acknowledge();
        }
        runtime.showing.store(false, Ordering::Release);
        if let Err(error) = result {
            eprintln!("[noending] could not open window: {error}");
        }
    });
}

pub(crate) fn prepare_ui(app: &AppHandle, quiet: bool) -> Result<()> {
    use tauri::{
        menu::{Menu, MenuItem, PredefinedMenuItem},
        tray::TrayIconBuilder,
    };
    let runtime = app.state::<Runtime>();
    runtime
        .keep_running
        .store(preference(&app.state::<NoEndingHome>())?, Ordering::Release);
    let open = MenuItem::with_id(app, "show-main", "打开", true, None::<&str>).map_err(other)?;
    let quit = MenuItem::with_id(app, "quit-service", "退出", true, None::<&str>).map_err(other)?;
    let restart =
        MenuItem::with_id(app, "restart-service", "重启", true, None::<&str>).map_err(other)?;
    let separator = PredefinedMenuItem::separator(app).map_err(other)?;
    let menu = Menu::with_items(app, &[&open, &separator, &restart, &quit]).map_err(other)?;
    let icon = app
        .default_window_icon()
        .ok_or_else(|| other("缺少应用图标"))?;
    TrayIconBuilder::with_id("noending-background")
        .tooltip(if cfg!(debug_assertions) {
            "NoEnding · 开发版"
        } else {
            "NoEnding"
        })
        .icon(icon.clone())
        .menu(&menu)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show-main" => request_open(app, false),
            "restart-service" => confirm_exit(app, true),
            "quit-service" => confirm_exit(app, false),
            _ => {}
        })
        .build(app)
        .map_err(other)?;
    if !quiet {
        show(app).map_err(other)?;
    }
    Ok(())
}

fn retire_storage_links(home: &NoEndingHome) -> Result<()> {
    // The app can be updated without the installer. Update existing commands
    // (including disabled hosts) before their old executable path disappears.
    #[cfg(target_os = "macos")]
    if home.root.join("data").is_symlink()
        && !crate::external_session::native_desktop::refresh_managed_profiles(home)
            .map_err(|error| other(error.to_string()))?
    {
        return Err(other("连接器配置未能全部更新，暂时保留原目录链接。"));
    }
    crate::workspace::vault::retire_links(home)
}

pub(crate) fn start(app: &AppHandle, quiet: bool) -> Result<()> {
    if !upgrade::database::trial() {
        prepare_ui(app, quiet)?;
    }
    // Trial startup has committed at this point. Retire the previous
    // release's links before restoring terminals or acquiring their ACLs.
    if !cfg!(debug_assertions) {
        let home = app.state::<NoEndingHome>();
        if let Err(error) = retire_storage_links(&home) {
            eprintln!("[noending] previous storage entries retained: {error}");
        }
    }
    let runtime = app.state::<Runtime>();
    // Publish the restore set before the first dispatch monitor pass.
    let recovery = recovery::start(app, None);
    runtime.lifecycle.started();
    app.state::<crate::terminal::TerminalRegistry>()
        .kick_notifications("");
    if let Err(err) = recovery {
        alert(app, err);
    }
    eprintln!(
        "[noending] background service {} ready (quiet={quiet})",
        std::process::id()
    );
    Ok(())
}

// Piggyback on the existing change watcher's tick, without another timer or
// a second scheduler. The ingestion coordinator coalesces work across clients.
pub(crate) fn ticker(app: AppHandle) -> impl FnMut() + Send {
    let mut checked = Instant::now();
    move || {
        let runtime = app.state::<Runtime>();
        if runtime.lifecycle.stopping() {
            return;
        }
        if runtime.instance.requested() {
            request_open(&app, true);
        }
        if checked.elapsed() >= ingestion::FRESHNESS {
            checked = Instant::now();
            if app.get_webview_window("main").is_none()
                && app.state::<AppState>().ingestion.is_stale()
            {
                ingestion::enqueue(&app, ingestion::IngestScope::ReconcileAll);
            }
        }
    }
}

pub(crate) fn on_event(app: &AppHandle, event: &RunEvent) {
    let Some(runtime) = app.try_state::<Runtime>() else {
        return;
    };
    match event {
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => request_open(app, false),
        RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Destroyed,
            ..
        } if label == "main" => {
            #[cfg(windows)]
            app.state::<crate::terminal::TerminalRegistry>()
                .detach_window();
            eprintln!("[noending] main window detached");
        }
        RunEvent::ExitRequested { code, api, .. } => {
            if runtime
                .lifecycle
                .keep_alive(*code, runtime.keep_running.load(Ordering::Acquire))
            {
                api.prevent_exit();
            } else {
                runtime.lifecycle.exit();
            }
        }
        RunEvent::Exit => runtime.lifecycle.exit(),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_confirmation_pins_the_reviewed_terminal_set() {
        let life = std::sync::Arc::<lifecycle::Lifecycle>::default();
        life.started();
        let live = BTreeSet::from(["active".to_string()]);
        let check = |request: ExitRequest| life.drain(|| request.blocking_terminals(&live, 1));
        assert!(check(ExitRequest::Stop).is_err());
        assert!(check(ExitRequest::Restart).is_err());
        assert!(check(ExitRequest::ConfirmedRestart(BTreeSet::new())).is_err());
        let replaced = BTreeSet::from(["previous".to_string()]);
        assert!(check(ExitRequest::ConfirmedRestart(replaced)).is_err());
        assert!(life.ready());
        let pending = check(ExitRequest::ConfirmedRestart(live.clone())).unwrap();
        assert!(!life.ready());
        assert!(check(ExitRequest::ConfirmedRestart(live.clone())).is_err());
        drop(pending);
        assert!(life.ready());
    }

    #[test]
    fn keeping_the_backend_is_default_on_and_can_be_disabled_per_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        assert!(preference(&home).unwrap());
        set_preference(&home, false).unwrap();
        set_preference(&home, false).unwrap();
        assert!(!preference(&home).unwrap());
        let other = NoEndingHome::new(dir.path().join("other").to_str().unwrap(), None).unwrap();
        assert!(preference(&other).unwrap());
        set_preference(&home, true).unwrap();
        set_preference(&home, true).unwrap();
        assert!(preference(&home).unwrap());
    }
}
