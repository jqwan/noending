//! Automatic events and work orders for verified native workers.
//! Never retry as keystrokes after an uncertain ACK.
use super::ReminderKind;
use crate::{
    adapters::codex::events::{Destination, Outcome, Turn},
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

// Selection only inspects the pinned endpoint. Route::prepare checks the
// actual server, loaded thread, idle status and rollout before claiming.
fn pi_channel(r: &TerminalRecord, native: &str) -> Option<TcpStream> {
    #[cfg(target_os = "macos")]
    {
        r.identity_bridge.as_ref()?.pi_inbox(native)
    }
    #[cfg(windows)]
    {
        let binding = r.windows_binding.as_ref()?.upgrade()?;
        if !binding.matches(r) {
            return None;
        }
        binding.pi_inbox(native)
    }
}
pub(super) fn bound_worker(r: &TerminalRecord) -> bool {
    if r.summary.agent == AgentTool::Pi {
        return r
            .root_native_session_id
            .as_deref()
            .and_then(|id| pi_channel(r, id))
            .is_some();
    }
    // Claude Code and Antigravity use the authenticated terminal's queue.
    // Codex also needs its private event channel.
    let needs_events = match r.summary.agent {
        AgentTool::Codex => true,
        AgentTool::ClaudeCode | AgentTool::Antigravity => false,
        _ => return false,
    };
    #[cfg(target_os = "macos")]
    {
        r.identity_bridge.is_some()
            && r.restricted_identity
                .as_ref()
                .is_some_and(|i| !needs_events || i.events.is_some())
    }
    #[cfg(windows)]
    {
        r.windows_binding
            .as_ref()
            .and_then(|w| w.upgrade())
            .is_some_and(|b| {
                b.matches(r) && b.native_root().is_some() && (!needs_events || b.events.is_some())
            })
    }
}

#[cfg(windows)]
pub(super) fn authorized(record: &Mutex<TerminalRecord>) -> bool {
    // Authorization reads the database. Release the terminal lock first.
    let binding = record
        .lock()
        .ok()
        .and_then(|r| r.windows_binding.as_ref()?.upgrade());
    binding.is_some_and(|b| b.authorized())
}

pub(super) fn still_ready(
    record: &Mutex<TerminalRecord>,
    summary: &TerminalSummary,
    kind: ReminderKind<'_>,
    input_revision: u64,
) -> bool {
    #[cfg(windows)]
    if !authorized(record) {
        return false;
    }
    record.lock().is_ok_and(|r| {
        r.notification.writing
            && r.notification.input_revision == input_revision + 1
            && r.summary.activity.revision == summary.activity.revision
            && kind.matches_work(&r)
    })
}

fn uses_events(kind: ReminderKind<'_>, agent: AgentTool, windows: bool) -> bool {
    matches!(kind, ReminderKind::Automatic | ReminderKind::Scheduled(..))
        || (agent == AgentTool::Pi && matches!(kind, ReminderKind::Work(..)))
        || (agent == AgentTool::Codex
            && matches!(kind, ReminderKind::Work(_, d) if windows || d.automatic))
}

pub(super) enum Receipt {
    Deferred,
    Accepted,
    WorkAccepted,
    Turn(String),
}

impl Route {
    // Keyboard submission is a primary route only for these two tools.
    // Missing native channels must never turn into an automatic paste.
    pub(super) fn supports_automatic_work(&self, agent: AgentTool) -> bool {
        matches!(
            (agent, self),
            (
                AgentTool::ClaudeCode | AgentTool::Antigravity,
                Self::Keyboard
            ) | (AgentTool::Codex, Self::Codex(_))
                | (AgentTool::Pi, Self::Pi(..))
        )
    }

    pub(super) fn prepare(
        db: &Db,
        record: &Mutex<TerminalRecord>,
        summary: &TerminalSummary,
        session: &str,
        kind: ReminderKind<'_>,
    ) -> Result<Self> {
        if !uses_events(kind, summary.agent, cfg!(windows)) {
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
                if matches!(kind, ReminderKind::Work(..)) {
                    return Err(other("unsupported_target: 当前 Windows Codex 不支持原生工作指令，请检查运行工具版本"));
                }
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
                return Ok(pi_channel(&r, &id).map_or(Self::Wait, |s| Self::Pi(s, id)));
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
        kind: ReminderKind<'_>,
        record: &Arc<Mutex<TerminalRecord>>,
        summary: &TerminalSummary,
        app: Option<&tauri::AppHandle>,
    ) -> std::io::Result<Receipt> {
        match self {
            Self::Pi(inbox, native) => {
                if let ReminderKind::Work(_, work) = kind {
                    return identity::submit_pi_work(inbox, &native, &work.message_id).map(|ok| {
                        if ok {
                            Receipt::WorkAccepted
                        } else {
                            Receipt::Deferred
                        }
                    });
                }
                identity::submit_pi_event(inbox, &native, prompt).map(|ok| {
                    if ok {
                        Receipt::Accepted
                    } else {
                        Receipt::Deferred
                    }
                })
            }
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
                        watch_completion(app, record, r.summary.clone(), turn_id.clone());
                    }
                }
                Ok(Receipt::Turn(turn_id))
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
                let Some(status) = client.outcome(&turn) else {
                    return;
                };
                if status == Outcome::Limited && current(&record.lock().unwrap(), &expected) {
                    let _ = crate::workspace::dispatch::automatic::limited(
                        &state.db,
                        &session,
                        &expected.terminal_id,
                    );
                }
                let mut r = record.lock().unwrap();
                if !current(&r, &expected)
                    || !r.summary.activity.apply(&ActivitySignal {
                        state: match status {
                            Outcome::Completed => ActivityState::Completed,
                            Outcome::Interrupted => ActivityState::Interrupted,
                            _ => ActivityState::Failed,
                        },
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

#[test]
fn automatic_work_only_uses_the_terminal_queue_for_claude_and_antigravity() {
    let (_dir, db, args) = crate::workspace::dispatch::tests::fixture();
    db.tx(|c| crate::workspace::dispatch::change(c, "s", "dispatch_create", &args))
        .unwrap();
    let mut d = crate::workspace::dispatch::next(&db).unwrap().unwrap();
    let work = ReminderKind::Work(1, &d);
    assert!(uses_events(work, AgentTool::Codex, true));
    assert!(!uses_events(work, AgentTool::Codex, false));
    assert!(uses_events(work, AgentTool::Pi, true));
    assert!(uses_events(work, AgentTool::Pi, false));
    assert!(!uses_events(ReminderKind::Manual, AgentTool::Codex, true));
    for agent in [AgentTool::ClaudeCode, AgentTool::Antigravity] {
        assert!(!uses_events(work, agent, true));
        assert!(!uses_events(work, agent, false));
        assert!(Route::Keyboard.supports_automatic_work(agent));
    }
    for agent in [AgentTool::Pi, AgentTool::Codex, AgentTool::Qoder] {
        assert!(!Route::Keyboard.supports_automatic_work(agent));
    }
    d.automatic = true;
    let automatic = ReminderKind::Work(1, &d);
    assert_eq!(
        automatic.delivery(),
        super::messaging::MessageDelivery::Queue
    );
    for windows in [false, true] {
        assert!(uses_events(automatic, AgentTool::Pi, windows));
        assert!(uses_events(automatic, AgentTool::Codex, windows));
        assert!(!uses_events(automatic, AgentTool::ClaudeCode, windows));
        assert!(!uses_events(automatic, AgentTool::Antigravity, windows));
    }
}
