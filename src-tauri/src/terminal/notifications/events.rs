//! Automatic delivery only. Actual user input and work orders still use the
//! terminal's normal editor. Never retry as keystrokes after an uncertain ACK.
use super::ReminderKind;
use crate::{
    adapters::codex::events::{Destination, Turn},
    domain::AgentTool,
    error::{other, Result},
    storage::Db,
    terminal::{
        activity::{ActivitySignal, ActivityState},
        identity, TerminalRecord, TerminalSummary,
    },
};
use std::{
    net::TcpStream,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::Manager;

pub(super) enum Route {
    Keyboard,
    Wait,
    Codex(Box<Turn>),
    Pi(TcpStream, String),
}

impl Route {
    pub(super) fn prepare(
        db: &Db,
        record: &Mutex<TerminalRecord>,
        summary: &TerminalSummary,
        session: &str,
        kind: ReminderKind<'_>,
    ) -> Result<Self> {
        if !matches!(kind, ReminderKind::Automatic | ReminderKind::Scheduled(..)) {
            return Ok(Self::Keyboard);
        }
        #[cfg(windows)]
        let (binding, id) = {
            let r = record.lock().unwrap();
            if !matches!(summary.agent, AgentTool::Codex | AgentTool::Pi)
                || r.windows_binding.is_none()
            {
                return Ok(Self::Keyboard);
            }
            let Some(b) = r.windows_binding.as_ref().and_then(|w| w.upgrade()) else {
                return Ok(Self::Wait);
            };
            if !b.matches(&r) || r.notification.queued_inputs != 0 || r.session_access.is_empty() {
                return Ok(Self::Wait);
            }
            let Some(id) = r.root_native_session_id.clone() else {
                return Ok(Self::Wait);
            };
            if summary.agent == AgentTool::Pi {
                return Ok(b.pi_inbox(&id).map_or(Self::Wait, |s| Self::Pi(s, id)));
            }
            let Some(server) = b.events.clone() else {
                return Ok(Self::Keyboard);
            };
            let Some(root) = b.native_root() else {
                return Ok(Self::Wait);
            };
            (Some((server, root.to_owned())), id)
        };
        #[cfg(target_os = "macos")]
        let (binding, id) = {
            let r = record.lock().unwrap();
            if r.identity_bridge.is_none()
                || !matches!(summary.agent, AgentTool::Codex | AgentTool::Pi)
            {
                return Ok(Self::Keyboard);
            }
            if r.notification.queued_inputs != 0 || r.session_access.is_empty() {
                return Ok(Self::Wait);
            }
            let Some(id) = r.root_native_session_id.clone() else {
                return Ok(Self::Wait);
            };
            if summary.agent == AgentTool::Pi {
                return Ok(
                    match r.identity_bridge.as_ref().and_then(|b| b.pi_inbox(&id)) {
                        Some(stream) => Self::Pi(stream, id),
                        None => Self::Wait,
                    },
                );
            }
            (
                r.restricted_identity
                    .as_ref()
                    .and_then(|i| i.events.clone()),
                id,
            )
        };
        let Some((socket, root)) = binding else {
            return Ok(Self::Keyboard);
        };
        let row = db
            .get_session(session)?
            .ok_or_else(|| other("会话已移除"))?;
        if row.is_archived() || row.agent != summary.agent || row.root_native_session_id != id {
            return Ok(Self::Wait);
        }
        let thread = uuid::Uuid::parse_str(&id).map_err(other)?;
        Ok(
            match Turn::prepare(
                #[cfg(target_os = "macos")]
                &socket,
                #[cfg(windows)]
                crate::adapters::codex::events::windows::Endpoint::Embedded(&socket),
                &root,
                thread,
                Path::new(&row.source_path),
            ) {
                Destination::Ready(turn) => Self::Codex(turn),
                _ => Self::Wait,
            },
        )
    }

    pub(super) fn submit(
        self,
        prompt: &str,
        record: &Arc<Mutex<TerminalRecord>>,
        summary: &TerminalSummary,
        app: Option<&tauri::AppHandle>,
    ) -> std::io::Result<bool> {
        match self {
            Self::Pi(inbox, native) => identity::submit_pi_event(inbox, &native, prompt),
            Self::Codex(client) => {
                let turn_id = client.submit(prompt).map_err(std::io::Error::other)?;
                // Tool-output turns skip UserPromptSubmit. Correlate their
                // later Stop hook without overwriting a faster callback.
                let mut r = record.lock().unwrap();
                if r.summary.live
                    && r.summary.identity_revision == summary.identity_revision
                    && r.summary.activity.revision == summary.activity.revision
                {
                    r.summary.activity.apply(&ActivitySignal {
                        state: ActivityState::Working,
                        turn_id: Some(turn_id.clone()),
                        starts_turn: true,
                    });
                    if let Some(app) = app {
                        watch_completion(app, record, r.summary.clone(), turn_id);
                    }
                }
                Ok(true)
            }
            _ => unreachable!("only native events reach this path"),
        }
    }
}

// Some Codex configurations omit Stop on tool-output turns. Never submit
// a second prompt to discover whether the first one finished.
fn watch_completion(
    app: &tauri::AppHandle,
    record: &Arc<Mutex<TerminalRecord>>,
    expected: TerminalSummary,
    turn: String,
) {
    let Some(session) = expected.session_id.clone() else {
        return;
    };
    let weak = Arc::downgrade(record);
    let app = app.clone();
    let current = |r: &TerminalRecord, expected: &TerminalSummary| {
        r.summary.live
            && r.summary.identity_revision == expected.identity_revision
            && r.summary.session_id == expected.session_id
            && r.summary.activity.revision == expected.activity.revision
            && r.summary.activity.state == ActivityState::Working
    };
    let _ = std::thread::Builder::new()
        .name("codex-event-completion".into())
        .spawn(move || {
            let mut delay = 2;
            loop {
                std::thread::sleep(Duration::from_secs(delay));
                delay = (delay + 2).min(10);
                let Some(record) = weak.upgrade() else { return };
                if !current(&record.lock().unwrap(), &expected) {
                    return;
                }
                let state = app.state::<crate::commands::AppState>();
                let Ok(Route::Codex(client)) = Route::prepare(
                    &state.db,
                    &record,
                    &expected,
                    &session,
                    ReminderKind::Automatic,
                ) else {
                    continue;
                };
                if !client.completed(&turn) {
                    return;
                }
                let mut r = record.lock().unwrap();
                if !current(&r, &expected)
                    || !r.summary.activity.apply(&ActivitySignal {
                        state: ActivityState::Completed,
                        turn_id: Some(turn),
                        starts_turn: false,
                    })
                {
                    return;
                }
                drop(r);
                let registry = app.state::<crate::terminal::TerminalRegistry>();
                registry.emit_activity();
                crate::commands::ingestion::enqueue(
                    &app,
                    crate::commands::ingestion::IngestScope::RefreshSession(session),
                );
                registry.kick_notifications(&expected.terminal_id);
                return;
            }
        });
}
