//! The native event loop owns a single set of workers. The main WebView is a
//! disposable client: login can start without one, close detaches it, and a
//! later launch can recreate it without starting workers or issuing credentials.
mod instance;

use crate::{
    commands::{ingestion, AppState},
    error::{other, Result},
    platform::login,
    workspace::home::{NoEndingHome, StartupInputs},
};
use instance::Instance;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use tauri::{AppHandle, Manager, RunEvent, State};

const STOP_ON_CLOSE: &str = "stop-on-window-close";

pub(crate) struct Runtime {
    instance: Instance,
    keep_running: AtomicBool,
    showing: AtomicBool,
    stopping: AtomicBool,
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
}

#[tauri::command]
pub(crate) fn background_status(runtime: State<Runtime>) -> Result<BackgroundStatus> {
    Ok(BackgroundStatus {
        keep_running: runtime.keep_running.load(Ordering::Acquire),
        start_on_login: login::enabled()?,
        login_configurable: login::available(),
        development: cfg!(debug_assertions),
        version: env!("CARGO_PKG_VERSION"),
        pid: std::process::id(),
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

#[tauri::command]
pub(crate) fn background_quit(app: AppHandle) {
    app.exit(0);
}

pub(crate) fn prepare(
    quiet: bool,
) -> Result<Option<(crate::workspace::home::StartupOutcome, Runtime)>> {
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
            stopping: AtomicBool::new(false),
        },
    )))
}

fn show(app: &AppHandle) -> tauri::Result<()> {
    if app.state::<Runtime>().stopping.load(Ordering::Acquire) {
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
        if from_peer && result.is_ok() && !runtime.stopping.load(Ordering::Acquire) {
            runtime.instance.acknowledge();
        }
        runtime.showing.store(false, Ordering::Release);
        if let Err(error) = result {
            eprintln!("[noending] could not open window: {error}");
        }
    });
}

pub(crate) fn start(app: &AppHandle, quiet: bool) -> Result<()> {
    use tauri::{
        menu::{Menu, MenuItem, PredefinedMenuItem},
        tray::TrayIconBuilder,
    };
    let runtime = app.state::<Runtime>();
    runtime
        .keep_running
        .store(preference(&app.state::<NoEndingHome>())?, Ordering::Release);
    let open =
        MenuItem::with_id(app, "show-main", "打开 NoEnding", true, None::<&str>).map_err(other)?;
    let quit = MenuItem::with_id(app, "quit-service", "完全退出 NoEnding", true, None::<&str>)
        .map_err(other)?;
    let separator = PredefinedMenuItem::separator(app).map_err(other)?;
    let menu = Menu::with_items(app, &[&open, &separator, &quit]).map_err(other)?;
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
            "quit-service" => app.exit(0),
            _ => {}
        })
        .build(app)
        .map_err(other)?;
    eprintln!(
        "[noending] background service {} ready (quiet={quiet})",
        std::process::id()
    );
    if !quiet {
        show(app).map_err(other)?;
    }
    Ok(())
}

// Piggyback on the existing change watcher's tick, without another timer or
// a second scheduler. The ingestion coordinator coalesces work across clients.
pub(crate) fn ticker(app: AppHandle) -> impl FnMut() + Send {
    let mut checked = Instant::now();
    move || {
        let runtime = app.state::<Runtime>();
        if runtime.stopping.load(Ordering::Acquire) {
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

fn keep_alive(code: Option<i32>, enabled: bool, stopping: bool) -> bool {
    code.is_none() && enabled && !stopping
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
            if keep_alive(
                *code,
                runtime.keep_running.load(Ordering::Acquire),
                runtime.stopping.load(Ordering::Acquire),
            ) {
                api.prevent_exit();
            } else {
                runtime.stopping.store(true, Ordering::Release);
            }
        }
        RunEvent::Exit => runtime.stopping.store(true, Ordering::Release),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_last_window_close_can_be_prevented() {
        assert!(keep_alive(None, true, false));
        assert!(!keep_alive(None, false, false));
        assert!(!keep_alive(None, true, true));
        assert!(!keep_alive(Some(0), true, false));
        assert!(!keep_alive(Some(tauri::RESTART_EXIT_CODE), true, false));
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
