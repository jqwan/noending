//! IngestionCoordinator — the one place background ingestion is queued.
//!
//! Ingestion is the ONLY automatic pipeline and it never calls AI. Tasks are
//! queued in memory (this process), merged when they cover the same scope, and
//! run on a single worker thread so a Source is never scanned twice at once.
//!
//! Triggers:
//! * App startup → `ReconcileAll`
//! * Windowless background service → periodic freshness check
//! * Return to foreground past the freshness threshold → `ReconcileAll`
//! * New native user input → incremental refresh of the bound Session
//! * Lifecycle/identity and turn completion notifications → exact native root
//!   (independent of global discovery)
//! * Visible working chat → refresh changed native history for that session only
//! * Resume launch success → `RefreshSession`
//! * Advanced maintenance page → `ReconcileAll` / `ReconcileSource` /
//!   `ReingestSource`
//!
//! Opening a static history page never triggers ingestion.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::error::Result;

use super::AppState;

/// Freshness threshold for the foreground trigger.
pub const FRESHNESS: Duration = Duration::from_secs(5 * 60);

/// What a task covers. Two tasks with the same scope merge; different scopes
/// (a partial reconcile vs. a forced re-ingest) never swallow each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestScope {
    ReconcileAll,
    ReconcileSource(String),
    RefreshSession(String),
    ReconcileNative {
        agent: crate::domain::AgentTool,
        native_id: String,
        source_path: Option<String>,
    },
    ReingestSource(String),
}

impl IngestScope {
    pub fn label(&self) -> String {
        match self {
            IngestScope::ReconcileAll => "reconcile_all".into(),
            IngestScope::ReconcileSource(id) => format!("reconcile_source:{id}"),
            IngestScope::RefreshSession(id) => format!("refresh_session:{id}"),
            IngestScope::ReconcileNative {
                agent, native_id, ..
            } => format!("reconcile_native:{}:{native_id}", agent.as_str()),
            IngestScope::ReingestSource(id) => format!("reingest_source:{id}"),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct IngestTaskStatus {
    pub scope: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub discovered: usize,
    pub messages: i64,
    pub error: Option<String>,
}

#[derive(Default)]
struct Inner {
    running: bool,
    active_scope: Option<IngestScope>,
    queue: Vec<IngestScope>,
    status: Option<IngestTaskStatus>,
    last_success: Option<Instant>,
}

/// In-memory queue + status. Registered once in `AppState`.
#[derive(Default)]
pub struct IngestionCoordinator {
    inner: Mutex<Inner>,
}

impl IngestionCoordinator {
    /// Merge duplicate scopes only. Exact refresh/native requests remain
    /// independent of a global discovery pass.
    fn enqueue(&self, scope: IngestScope) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let IngestScope::ReconcileNative {
            agent,
            native_id,
            source_path,
        } = &scope
        {
            let queued = inner.queue.iter_mut().find(|queued| {
                matches!(queued,
                IngestScope::ReconcileNative {agent: queued_agent, native_id: queued_id, ..}
                    if queued_agent == agent && queued_id == native_id)
            });
            if let Some(IngestScope::ReconcileNative {
                source_path: queued_path,
                ..
            }) = queued
            {
                // Codex may move to a new rollout while the worker is busy.
                // Keep one follow-up for this native root with its newest path.
                if source_path.is_some() {
                    *queued_path = source_path.clone();
                }
                return false;
            }
        }
        if inner.queue.contains(&scope) {
            // The queued task already belongs to the active worker. Returning
            // true here would start a second worker against the same queue.
            return false;
        }
        inner.queue.push(scope);
        if inner.running {
            false
        } else {
            inner.running = true;
            true
        }
    }

    fn next(&self) -> Option<IngestScope> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.queue.is_empty() {
            inner.running = false;
            inner.active_scope = None;
            return None;
        }
        let scope = inner.queue.remove(0);
        inner.active_scope = Some(scope.clone());
        inner.status = Some(IngestTaskStatus {
            scope: scope.label(),
            started_at: Some(crate::storage::now()),
            finished_at: None,
            discovered: 0,
            messages: 0,
            error: None,
        });
        Some(scope)
    }

    fn finish(
        &self,
        discovered: usize,
        messages: i64,
        error: Option<String>,
        is_full_reconcile: bool,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.active_scope = None;
        if let Some(status) = inner.status.as_mut() {
            status.finished_at = Some(crate::storage::now());
            status.discovered = discovered;
            status.messages = messages;
            status.error = error.clone();
        }
        if is_full_reconcile && error.is_none() {
            inner.last_success = Some(Instant::now());
        }
    }

    pub fn status(&self) -> Option<IngestTaskStatus> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        // Before the worker starts, or between two tasks, report the queued
        // scope rather than the previous completed task. Otherwise an immediate
        // UI refresh clears the busy state while work is still pending.
        if inner
            .status
            .as_ref()
            .is_none_or(|status| status.finished_at.is_some())
        {
            if let Some(scope) = inner.queue.first() {
                return Some(IngestTaskStatus {
                    scope: scope.label(),
                    started_at: None,
                    finished_at: None,
                    discovered: 0,
                    messages: 0,
                    error: None,
                });
            }
        }
        inner.status.clone()
    }

    /// Include queued desktop work before its ingestion function starts.
    pub fn operations(
        &self,
        db: &crate::storage::Db,
    ) -> Result<Vec<crate::operations::OperationStatus>> {
        use crate::operations::{OperationStatus as Status, State};
        let scopes = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut scopes: Vec<_> = inner
                .queue
                .iter()
                .cloned()
                .map(|s| (s, State::Queued))
                .collect();
            if let Some(scope) = &inner.active_scope {
                scopes.push((scope.clone(), State::Running));
            }
            scopes
        };
        scopes
            .into_iter()
            .map(|(scope, state)| {
                let mut status = match &scope {
                    IngestScope::ReconcileAll => Status::sync("all", "", None),
                    IngestScope::ReconcileSource(id) | IngestScope::ReingestSource(id) => {
                        Status::source(db, id, db.get_ingest_source(id)?.map(|s| s.agent))?
                    }
                    IngestScope::RefreshSession(id) => Status::sync("session", id, None),
                    IngestScope::ReconcileNative {
                        agent, native_id, ..
                    } => Status::native(db, *agent, native_id)?,
                };
                status.id = format!("desktop:{state:?}:{}", scope.label());
                status.state = state;
                Ok(status)
            })
            .collect()
    }

    /// True when the foreground-return trigger should start a reconcile.
    pub fn is_stale(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        match inner.last_success {
            Some(at) => at.elapsed() >= FRESHNESS,
            None => true,
        }
    }
}

/// Enqueue a task and, when the worker is idle, start it. Never blocks.
pub fn enqueue(app: &AppHandle, scope: IngestScope) {
    let should_spawn = {
        let state = app.state::<AppState>();
        state.ingestion.enqueue(scope)
    };
    if should_spawn {
        spawn_worker(app.clone());
    }
}

fn spawn_worker(app: AppHandle) {
    std::thread::spawn(move || {
        while let Some(scope) = {
            let state = app.state::<AppState>();
            state.ingestion.next()
        } {
            let (discovered, messages, error) = run_scope(&app, &scope);
            // Resolve pending terminals only by their prespecified or
            // agent tool-reported native identity after source ingestion.
            {
                let state = app.state::<AppState>();
                let _ = super::with_db(&state, |db| {
                    app.state::<crate::terminal::TerminalRegistry>()
                        .bind_discovered(db);
                    Ok(())
                });
            }
            {
                let state = app.state::<AppState>();
                state.ingestion.finish(
                    discovered,
                    messages,
                    error.clone(),
                    matches!(&scope, IngestScope::ReconcileAll),
                );
            }
            let _ = app.emit(
                "ingestion-completed",
                serde_json::json!({
                    "scope": scope.label(),
                    "discovered": discovered,
                    "messages": messages,
                    "error": error,
                }),
            );
        }
    });
}

fn run_scope(app: &AppHandle, scope: &IngestScope) -> (usize, i64, Option<String>) {
    let state = app.state::<AppState>();
    let notify = |s: &crate::domain::Session| {
        eprintln!(
            "[ingest] processing: {}",
            s.title.as_deref().unwrap_or("(untitled)")
        );
    };
    let result = match scope {
        IngestScope::ReconcileAll => crate::ingestion::reconcile_all_report(&state.db, &notify)
            .map(|report| {
                let error = (!report.failures.is_empty()).then(|| report.failures.join("; "));
                (report.discovered, report.messages, error)
            }),
        IngestScope::ReconcileSource(id) => match state.db.get_ingest_source(id) {
            Ok(Some(source)) => crate::ingestion::reconcile_source(&state.db, &source, &notify)
                .map(|(d, m)| (d, m, None)),
            Ok(None) => Ok((0, 0, None)),
            Err(e) => Err(e),
        },
        IngestScope::ReingestSource(id) => match state.db.get_ingest_source(id) {
            Ok(Some(source)) => crate::ingestion::reingest_source(&state.db, &source, &notify)
                .map(|(d, m)| (d, m, None)),
            Ok(None) => Ok((0, 0, None)),
            Err(e) => Err(e),
        },
        IngestScope::ReconcileNative {
            agent,
            native_id,
            source_path,
        } => crate::ingestion::reconcile_native(
            &state.db,
            *agent,
            native_id,
            source_path.as_deref(),
            &notify,
        )
        .map(|(d, m)| (d, m, None)),
        IngestScope::RefreshSession(id) => {
            crate::ingestion::refresh_session(&state.db, id).map(|n| (0usize, n, None))
        }
    };
    match result {
        Ok((d, m, error)) => (d, m, error),
        Err(e) => {
            eprintln!("[ingest] {} failed: {}", scope.label(), e);
            (0, 0, Some(e.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_sync_remains_visible_until_its_worker_finishes() {
        let root =
            std::env::temp_dir().join(format!("ne-queued-status-{}", crate::storage::new_id()));
        let db = crate::storage::Db::open(&root.join("test.db")).unwrap();
        let coordinator = IngestionCoordinator::default();
        assert!(coordinator.enqueue(IngestScope::RefreshSession("one".into())));
        assert!(!coordinator.enqueue(IngestScope::RefreshSession("two".into())));
        let statuses = coordinator.operations(&db).unwrap();
        assert_eq!(statuses.len(), 2);
        assert!(statuses
            .iter()
            .all(|s| s.state == crate::operations::State::Queued));
        coordinator.next().unwrap();
        assert!(coordinator
            .operations(&db)
            .unwrap()
            .iter()
            .any(|s| s.targets[0].id == "one" && s.state == crate::operations::State::Running));
        coordinator.finish(0, 0, Some("source missing".into()), false);
        let statuses = coordinator.operations(&db).unwrap();
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].targets[0].id, "two");
        coordinator.next().unwrap();
        coordinator.finish(0, 0, None, false);
        assert!(coordinator.operations(&db).unwrap().is_empty());
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn full_history_scan_never_swallows_native_binding_work() {
        let coordinator = IngestionCoordinator::default();
        let native = IngestScope::ReconcileNative {
            agent: crate::domain::AgentTool::Codex,
            native_id: "native".into(),
            source_path: None,
        };
        assert!(coordinator.enqueue(native.clone()));
        assert!(!coordinator.enqueue(IngestScope::RefreshSession("owned".into())));
        assert!(!coordinator.enqueue(IngestScope::ReconcileSource("custom".into())));
        assert!(!coordinator.enqueue(IngestScope::ReconcileAll));
        assert_eq!(coordinator.next(), Some(native));
        assert_eq!(
            coordinator.next(),
            Some(IngestScope::RefreshSession("owned".into()))
        );
        assert_eq!(
            coordinator.next(),
            Some(IngestScope::ReconcileSource("custom".into()))
        );
        assert_eq!(coordinator.next(), Some(IngestScope::ReconcileAll));
    }

    #[test]
    fn native_sync_bursts_keep_one_followup_with_the_latest_path_without_merging_other_sessions() {
        use crate::domain::AgentTool;
        let coordinator = IngestionCoordinator::default();
        let scope = |agent, native_id: &str, path: Option<&str>| IngestScope::ReconcileNative {
            agent,
            native_id: native_id.into(),
            source_path: path.map(str::to_owned),
        };
        assert!(coordinator.enqueue(scope(AgentTool::Codex, "thread", Some("old.jsonl"))));
        assert_eq!(
            coordinator.next(),
            Some(scope(AgentTool::Codex, "thread", Some("old.jsonl")))
        );
        // A notification arriving during the running pass must survive that pass.
        assert!(!coordinator.enqueue(scope(AgentTool::Codex, "thread", Some("old.jsonl"))));
        assert!(!coordinator.enqueue(scope(AgentTool::Codex, "thread", Some("new.jsonl"))));
        assert!(!coordinator.enqueue(scope(AgentTool::Codex, "thread", None)));
        assert!(!coordinator.enqueue(scope(
            AgentTool::Codex,
            "another-thread",
            Some("other.jsonl")
        )));
        assert!(!coordinator.enqueue(scope(AgentTool::Pi, "thread", Some("pi.jsonl"))));
        coordinator.finish(1, 2, None, false);
        assert_eq!(
            coordinator.next(),
            Some(scope(AgentTool::Codex, "thread", Some("new.jsonl")))
        );
        assert_eq!(
            coordinator.next(),
            Some(scope(
                AgentTool::Codex,
                "another-thread",
                Some("other.jsonl")
            ))
        );
        assert_eq!(
            coordinator.next(),
            Some(scope(AgentTool::Pi, "thread", Some("pi.jsonl")))
        );
        assert_eq!(coordinator.next(), None);
    }

    #[test]
    fn queued_sync_stays_busy_before_start_and_between_tasks() {
        let coordinator = IngestionCoordinator::default();
        assert!(coordinator.enqueue(IngestScope::ReconcileAll));
        let queued = coordinator.status().unwrap();
        assert_eq!(queued.scope, "reconcile_all");
        assert!(queued.started_at.is_none() && queued.finished_at.is_none());
        assert_eq!(coordinator.next(), Some(IngestScope::ReconcileAll));
        assert!(!coordinator.enqueue(IngestScope::ReconcileSource("custom".into())));
        assert!(!coordinator.enqueue(IngestScope::ReconcileSource("custom".into())));
        // A global scan cannot swallow an explicit source refresh.
        assert_eq!(coordinator.status().unwrap().scope, "reconcile_all");
        coordinator.finish(0, 0, None, true);
        let queued = coordinator.status().unwrap();
        assert_eq!(queued.scope, "reconcile_source:custom");
        assert!(queued.started_at.is_none() && queued.finished_at.is_none());
        assert_eq!(
            coordinator.next(),
            Some(IngestScope::ReconcileSource("custom".into()))
        );
        assert!(coordinator.status().unwrap().started_at.is_some());
        coordinator.finish(3, 7, None, true);
        assert!(
            coordinator.next().is_none(),
            "duplicate source requests merge"
        );
        let done = coordinator.status().unwrap();
        assert!(done.finished_at.is_some());
        assert_eq!((done.discovered, done.messages), (3, 7));
    }

    #[test]
    fn only_a_complete_full_reconcile_advances_freshness() {
        let coordinator = IngestionCoordinator::default();
        coordinator.finish(0, 0, None, false);
        assert!(
            coordinator.is_stale(),
            "a session refresh is not a full pass"
        );

        coordinator.finish(0, 0, Some("partial failure".into()), true);
        assert!(
            coordinator.is_stale(),
            "partial failures must remain retryable"
        );

        coordinator.finish(0, 0, None, true);
        assert!(!coordinator.is_stale());
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Incrementally synchronize every registered source.
#[tauri::command]
pub fn reconcile_all(app: AppHandle) -> Result<serde_json::Value> {
    enqueue(&app, IngestScope::ReconcileAll);
    Ok(serde_json::json!({ "queued": true }))
}

/// Advanced maintenance: reconcile one Source.
#[tauri::command]
pub fn reconcile_source(app: AppHandle, source_id: String) -> Result<serde_json::Value> {
    enqueue(&app, IngestScope::ReconcileSource(source_id));
    Ok(serde_json::json!({ "queued": true }))
}

/// Advanced maintenance: force a full re-scan of one Source.
#[tauri::command]
pub fn reingest_source(app: AppHandle, source_id: String) -> Result<serde_json::Value> {
    enqueue(&app, IngestScope::ReingestSource(source_id));
    Ok(serde_json::json!({ "queued": true }))
}

/// While a chat is open, hooks remain the primary signal. Check for writes
/// between hooks without repeatedly indexing an unchanged transcript. Native
/// databases can also change via their WAL without a change to the main file.
pub(crate) fn refresh_chat(app: &AppHandle, session: &crate::domain::Session) -> bool {
    use crate::domain::AgentTool;
    if session.is_archived() {
        return false;
    }
    if matches!(
        session.agent,
        AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Pi
    ) && std::fs::metadata(&session.source_path).is_ok_and(|file| {
        file.is_file()
            && file.len() == session.source_last_seen_size
            && file.len() == session.source_byte_offset
    }) {
        return false;
    }
    enqueue(app, IngestScope::RefreshSession(session.id.clone()));
    true
}

/// Single Session incremental sync: re-reads the session's member files.
#[tauri::command]
pub fn refresh_session(
    app: AppHandle,
    session_id: String,
    chat: Option<bool>,
) -> Result<serde_json::Value> {
    if chat == Some(true) {
        let state = app.state::<AppState>();
        let (queued, watching) = state
            .db
            .get_session(&session_id)?
            .map_or((false, false), |row| {
                #[cfg(any(target_os = "macos", windows))]
                let watching = app
                    .state::<crate::terminal::TerminalRegistry>()
                    .watch_chat(&app, &row);
                #[cfg(not(any(target_os = "macos", windows)))]
                let watching = false;
                (refresh_chat(&app, &row), watching)
            });
        return Ok(serde_json::json!({ "queued": queued, "watching": watching }));
    }
    enqueue(&app, IngestScope::RefreshSession(session_id));
    Ok(serde_json::json!({ "queued": true }))
}

/// Foreground-return hook: reconcile only when the last success is older than
/// the freshness threshold. Ordinary navigation must not call this.
#[tauri::command]
pub fn app_foreground(app: AppHandle, state: State<AppState>) -> Result<serde_json::Value> {
    if state.ingestion.is_stale() {
        enqueue(&app, IngestScope::ReconcileAll);
        Ok(serde_json::json!({ "queued": true }))
    } else {
        Ok(serde_json::json!({ "queued": false }))
    }
}

/// The last ingestion task's status, for the advanced maintenance page.
#[tauri::command]
pub fn get_ingestion_status(state: State<AppState>) -> Result<Option<IngestTaskStatus>> {
    Ok(state.ingestion.status())
}
