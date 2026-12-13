//! NoEnding library crate — exposes the domain API to integration tests
//! and hosts the Tauri run() entry.

pub mod adapters;
pub mod agent;
pub mod agent_runtime;
mod background;
pub mod cli;
pub mod collaboration;
pub mod commands;
pub mod context;
pub mod domain;
pub mod error;
mod external_session;
pub mod ingestion;
pub mod launcher;
pub mod lifecycle;
pub mod mailbox;
mod mcp;
pub mod operations;
pub mod packages;
pub mod platform;
mod remote;
mod schedules;
pub mod search;
pub mod session_control;
pub mod skills;
pub mod storage;
pub mod sync;
pub mod terminal;
pub mod workspace;

use tauri::{Emitter, Manager};

pub fn run() {
    let quiet =
        std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(platform::login::ARG));
    // Take ownership before migrations, storage, host registration or any
    // scheduling. A peer activation never opens the database or a WebView.
    let owner = match background::prepare(quiet) {
        Ok(Some(owner)) => Ok(owner),
        Ok(None) => return,
        Err(error) => {
            eprintln!("[noending] {error}");
            if quiet {
                std::process::exit(1);
            }
            Err(error)
        }
    };
    #[cfg(target_os = "macos")]
    platform::login::ignore_saved_windows();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows[0].create = false;
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let (startup, runtime) = match owner {
                Ok(owner) => owner,
                Err(error) => {
                    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
                    let handle = app.handle().clone();
                    app.dialog().message(error.to_string()).title("无法启动 NoEnding")
                        .kind(MessageDialogKind::Error).show(move |_| handle.exit(1));
                    return Ok(());
                }
            };
            app.manage(runtime);
            app.manage(startup.settings());
            for note in &startup.notes {
                eprintln!("[noending] {note}");
            }
            let home = startup.home.clone();
            eprintln!(
                "[noending] home at {} ({})",
                home.root.display(),
                home.root_str()
            );
            app.manage(home.acquire_access()?);
            #[cfg(target_os = "macos")]
            terminal::clean_stale_credentials(&home);
            let db_path = home.db_path.clone();
            let db = storage::Db::open(&db_path)?;
            eprintln!("[noending] db at {}", db_path.display());

            // The physical layer behind the one `WorkspaceAttaching` door.
            // Managed as state for the commands, and registered for
            // ingestion, whose discovery resolves Session cwds through it.
            app.manage(home.clone());
            let layer = std::sync::Arc::new(workspace::wiring::WorkspaceLayer::new(&home));
            workspace::archive_paths::retire_legacy_project(&db)?;
            app.manage(layer.clone());
            let _ = workspace::session::register_workspace_attacher(std::sync::Arc::new(
                workspace::wiring::BackgroundWorkspaceAttacher(layer.clone()),
            ));
            app.manage(workspace::workstream::PathService::new(layer.clone()));

            // AppState MUST be managed before any background worker starts:
            // the ingestion worker resolves handle.state::<AppState>(), which
            // panics when the state has not been managed yet.
            app.manage(commands::AppState {
                db: std::sync::Arc::new(db),
                ingestion: Default::default(),
            });

            // Probes may each wait seconds for a CLI subprocess. Keep serving the
            // previous snapshot until the worker refreshes it.
            let (finished, detection) = tokio::sync::watch::channel(false);
            app.manage(commands::StartupToolDetection(detection));
            let probe_db = app.state::<commands::AppState>().db.clone();
            std::thread::spawn(move || {
                for agent in domain::AgentTool::all() {
                    if let Err(error) = commands::refresh_installation(&probe_db, *agent) {
                        eprintln!("[noending] {} detection failed: {error}", agent.display_name());
                    }
                }
                let _ = finished.send(true);
            });

            // Embedded terminal registry. The AppHandle rides inside so the
            // PTY reader/wait threads can emit to the webview without ever
            // touching app state from a thread.
            app.manage(terminal::TerminalRegistry::new(Some(app.handle().clone())));

            {
                let state = app.state::<commands::AppState>();
                app.state::<terminal::TerminalRegistry>()
                    .initialize_mailboxes(&state.db)?;
                let handle = app.handle().clone();
                let mailbox_handle = handle.clone();
                let host = session_control::DesktopHost::start_with_external_sessions(
                    &home,
                    state.db.clone(),
                    move |command, sender| session_control::dispatch(&handle, command, sender.as_deref()),
                    move || commands::notify_mailbox_changed(&mailbox_handle),
                )?;
                app.manage(host);
                #[cfg(target_os="macos")]
                {
                    let handle=app.handle().clone();
                    std::thread::spawn(move || handle.state::<session_control::DesktopHost>().refresh_desktop_configs());
                }
            }

            // Observe standalone CLI writes for binding, notifications and UI refresh.
            {
                let state = app.state::<commands::AppState>();
                let handle = app.handle().clone();
                let collaboration_cache =
                    std::sync::Mutex::new(std::collections::HashMap::<String, String>::new());
                let watcher = cli::watch_with_tick(state.db.clone(), &home, move || {
                    let state = handle.state::<commands::AppState>();
                    let registry = handle.state::<terminal::TerminalRegistry>();
                    registry.bind_discovered(&state.db);
                    registry.kick_notifications("");
                    if let Ok(mut cache) = collaboration_cache.lock() {
                        commands::collaboration::emit_external_changes(
                            &handle,
                            &state.db,
                            &mut cache,
                        );
                    }
                    let _ = handle.emit("cli-data-changed", ());
                }, background::ticker(app.handle().clone()));
                app.manage(watcher);
                app.state::<terminal::TerminalRegistry>()
                    .kick_notifications("");
            }

            {
                let state = app.state::<commands::AppState>();
                if let Err(error) = cli::executable()
                    .map_err(|error| error::other(error.to_string()))
                    .and_then(|executable| {
                        skills::prepare_noending_skill(&state.db, &home, &executable)
                    })
                {
                    eprintln!("[noending] NoEnding skill unavailable: {error}");
                }
                if let Err(error) = agent::retire_builtin_role_templates(&home) {
                    eprintln!("[noending] could not retire built-in role templates: {error}");
                }
                if let Err(error) = agent::prepare_preset_agent_templates(&home) {
                    eprintln!("[noending] could not prepare preset agent templates: {error}");
                }
                if let Err(error) = skills::Roots::current().and_then(|roots| {
                    agent::prepare_preset_profiles(&state.db, &home, &layer, &roots)
                }) {
                    eprintln!("[noending] could not prepare preset agents: {error}");
                }
                if let Err(error) = agent::refresh_archive_files(&state.db, &home) {
                    eprintln!("[noending] could not refresh agent archives: {error}");
                }
            }
            app.manage(schedules::Scheduler::start(app.handle().clone()));

            // Application Reconcile: at every startup, queue a background
            // ingestion pass (`ReconcileAll`). Ingestion never calls AI; the
            // UI is notified on completion. Runs on the coordinator's worker
            // thread, so the UI stays responsive.
            commands::ingestion::enqueue(
                &app.handle().clone(),
                commands::ingestion::IngestScope::ReconcileAll,
            );

            // Workspace Reconcile: Git detection on paths that so far exist
            // only as strings. It runs after ingestion is queued because a
            // Session's cwd is what tells us a directory is real, and it
            // re-observes per path instead of holding the DB lock across a
            // `git` call.
            {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    let state: tauri::State<commands::AppState> = handle.state();
                    let layer: tauri::State<std::sync::Arc<workspace::wiring::WorkspaceLayer>> =
                        handle.state();
                    let result = workspace::project::reconcile_background_workspace_paths(
                        &state.db,
                        &layer.projection(),
                    );
                    match result {
                        Ok(report) => {
                            let _ = handle.emit("workspace-reconcile-completed", ());
                            eprintln!(
                                "[workspace] reconciled {} paths, {} moved, {} discovered, {} failed",
                                report.scanned,
                                report.moved_paths,
                                report.discovered_paths.len(),
                                report.failed.len(),
                            );
                        }
                        Err(e) => eprintln!("[workspace] reconcile skipped: {e}"),
                    }
                });
            }

            let remote = remote::RemoteState::new(&home, &app.state::<commands::AppState>().db);
            app.manage(remote.clone());
            remote.restore_on_launch(app.handle().clone());
            #[cfg(target_os = "macos")]
            if let Err(error) = external_session::native_desktop::remember_service_desktop(&home) {
                eprintln!("[noending] managed MCP service launcher unavailable: {error}");
            }
            background::start(app.handle(), quiet)?;

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            background::background_status,
            background::take_background_settings_request,
            background::background_set_keep_running,
            background::background_set_start_on_login,
            background::background_restart,
            background::background_quit,
            commands::skills::list_skills,
            commands::skills::list_skill_catalog,
            commands::skills::get_skill_detail,
            commands::skills::register_skill_source,
            commands::skills::unregister_skill,
            commands::skills::enable_skill_all,
            commands::skills::disable_skill_all,
            commands::skills::skill_registration_preview,
            commands::skills::register_discovered_skill,
            commands::skills::enable_skill_projects,
            commands::skills::disable_skill_projects,
            commands::skills::skill_uninstall_preview,
            commands::skills::uninstall_skill,
            commands::packages::list_packages,
            commands::packages::get_package_detail,
            commands::packages::preview_import_package,
            commands::packages::install_local_package,
            commands::packages::install_local_marketplace,
            commands::packages::uninstall_package,
            commands::packages::enable_package,
            commands::packages::disable_package,
            // Projects derive membership from paths; lifecycle is user managed.
            commands::project::list_projects,
            commands::project::list_project_cards,
            commands::project::get_project_detail,
            commands::project::set_project_file_permissions,
            commands::project::get_project_file_roots,
            commands::project::list_project_files,
            commands::project::read_project_file,
            commands::project::get_project_file_revision,
            commands::project::locate_project_file,
            commands::project::refresh_project_paths,
            commands::project::rename_project,
            commands::project::add_project_path,
            commands::project::clean_missing_project_paths,
            commands::project::archive_project,
            commands::project::restore_project,
            commands::project::delete_project_permanently,
            commands::workspace::get_workspace_settings,
            commands::workspace::set_noending_home,
            commands::workstream::create_workstream,
            commands::workstream::probe_workspace_path,
            commands::workstream::list_recent_workspace_paths,
            commands::workstream::update_workstream,
            commands::workstream::list_workstream_cards,
            commands::workstream::set_workstream_projects,
            commands::workstream::archive_workstream,
            commands::workstream::restore_workstream,
            commands::workstream::delete_workstream_permanently,
            commands::get_default_tool,
            // Explicit summary reads and user-triggered extraction.
            commands::get_session_context,
            commands::workstream::list_task_items,
            commands::workstream::create_task_item,
            commands::workstream::update_task_item,
            commands::workstream::delete_task_item,
            commands::get_workstream_context_state,
            commands::get_project_context_state,
            commands::update_project_context,
            commands::regenerate_project_context,
            commands::update_session_context,
            commands::regenerate_session_context,
            commands::update_workstream_context,
            commands::regenerate_workstream_context,
            commands::open_context_extraction_logs,
            commands::open_remote_url,
            commands::open_path,
            commands::get_workstream_context,
            commands::session_workspace::list_sessions,
            commands::session_workspace::get_session_counts_by_tool,
            commands::session_workspace::get_tool_latest_activities,
            commands::session_workspace::get_session_terminal_states,
            commands::session_workspace::get_session_detail,
            commands::session_workspace::reveal_session_source,
            commands::session_workspace::get_session_messages,
            commands::session_workspace::get_session_message_context,
            commands::session_workspace::get_turn_intermediates,
            commands::session_workspace::get_session_user_message_marks,
            // Session Lifecycle: Trash / Restore and the
            // stateless permanent LOCAL deletion. The UI submits ids only.
            commands::session_lifecycle::archive_session,
            commands::session_lifecycle::desktop_launch_status,
            commands::session_lifecycle::restore_session,
            commands::session_lifecycle::get_session_local_delete_preview,
            commands::session_lifecycle::permanently_delete_session,
            commands::ingestion::reconcile_all,
            commands::ingestion::reconcile_source,
            commands::ingestion::reingest_source,
            commands::ingestion::refresh_session,
            commands::ingestion::app_foreground,
            commands::ingestion::get_ingestion_status,
            commands::get_operation_status,
            commands::list_ingest_sources,
            commands::add_ingest_source,
            commands::remove_ingest_source,
            commands::preview_new_session,
            commands::launch_embedded_resume,
            commands::launch_embedded_new,
            commands::continue_session_desktop,
            commands::terminal_list,
            commands::terminal_reconnect,
            commands::terminal_close,
            commands::read_clipboard_for_terminal,
            commands::write_clipboard_for_terminal,
            commands::terminal_attach,
            commands::terminal_activity_seen,
            commands::collaboration::collaboration_candidates,
        commands::collaboration::collaboration_room_coordinator,
        commands::collaboration::collaboration_member_wake,
        commands::collaboration::collaboration_room_get,
        commands::collaboration::collaboration_room_messages,
        commands::collaboration::collaboration_room_send,
        commands::collaboration::collaboration_room_start,
        commands::collaboration::collaboration_room_stop,
            schedules::preview_schedule,
            schedules::list_schedule_templates,
            schedules::save_schedule_template,
            schedules::delete_schedule_template,
            schedules::list_session_schedules,
            schedules::list_agent_heartbeats,
            schedules::save_session_schedule,
            schedules::set_session_schedule_enabled,
            schedules::trigger_session_schedule,
            schedules::delete_session_schedule,
            schedules::apply_schedule_template,
            schedules::publish_session_schedule,
        commands::mailbox_list,
        commands::get_session_mailbox_message,
            commands::terminal_management_hint,
            commands::mailbox_send,
            commands::send_summary_delegation,
            commands::latest_summary_delegation,
            commands::mailbox_edit,
            commands::mailbox_remind,
            commands::terminal_send_message,
            commands::terminal_notifications,
            commands::terminal_set_managed,
            commands::terminal_input,
            commands::terminal_cache_image,
            commands::terminal_acknowledge_output,
            commands::terminal_release_output,
            commands::terminal_resize,
            commands::lookup_navigation,
            commands::search_history_messages,
            commands::search_session_mailbox,
            commands::match_objects,
            commands::get_tool_status,
            commands::wait_for_startup_tool_detection,
            commands::redetect_tool,
            commands::get_tool_runtime_settings,
            commands::refresh_tool_runtime_options,
            commands::get_extraction_settings,
            commands::set_extraction_settings,
            commands::agent::create_agent_profile,
            commands::agent::update_agent_profile,
            commands::agent::prepare_agent_files,
            commands::agent::list_agent_templates,
            commands::agent::save_agent_template,
            commands::agent::delete_agent_template,
            commands::agent::list_role_templates,
            commands::agent::get_role_template,
            commands::agent::role_template_applications,
            commands::agent::save_role_template,
            commands::agent::delete_role_template,
            commands::agent::apply_role_template,
            commands::agent::list_teams,
            commands::agent::get_session_permissions,
            commands::agent::list_agent_board_profiles,
            commands::agent::list_team_agents,
            commands::agent::get_team,
            commands::agent::change_team,
            remote::peers::workspace_links,
            remote::peers::workspace_link_edit,
            remote::peers::workspace_link_candidates,
            remote::peers::workspace_mailbox,
            remote::peers::workspace_send,
            remote::remote_status,
            remote::remote_set_start_on_launch,
            remote::remote_start,
            remote::remote_stop,
            remote::remote_probe_tailscale,
            remote::remote_create_pairing,
            remote::remote_approve_pairing,
            remote::remote_cancel_pairing,
            remote::remote_revoke_device,
        ])
        .build(context)
        .expect("error while building tauri application")
        .run(|app, event| {
            background::on_event(app, &event);
            // Only a full runtime shutdown tears down the embedded agents.
            if let tauri::RunEvent::Exit = event {
                if let Some(remote) = app.try_state::<remote::RemoteState>() {
                    let _ = remote.stop();
                }
                if let Some(worker) = app.try_state::<schedules::Scheduler>() {
                    worker.shutdown();
                }
                if let Some(watcher) = app.try_state::<cli::ChangeWatcher>() {
                    watcher.shutdown();
                }
                if let Some(host) = app.try_state::<session_control::DesktopHost>() {
                    host.shutdown();
                }
                if let Some(registry) = app.try_state::<terminal::TerminalRegistry>() {
                    registry.kill_all();
                }
            }
        });
}
