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
    task::Poll,
    time::Duration,
};
use tauri::Manager;

pub(in crate::terminal) enum Route {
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
pub(in crate::terminal) fn bound_worker(r: &TerminalRecord) -> bool {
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
            && r.launch_identity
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
pub(in crate::terminal) fn authorized(record: &Mutex<TerminalRecord>) -> bool {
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
    if !authorized(record) && !reserved_codex_work_ready(record, kind) {
        return false;
    }
    record.lock().is_ok_and(|r| {
        r.notification.writing
            && r.notification.input_revision == input_revision + 1
            && r.summary.activity.revision == summary.activity.revision
            && kind.matches_work(&r)
    })
}

#[cfg(windows)]
fn reserved_codex_work_ready(record: &Mutex<TerminalRecord>, kind: ReminderKind<'_>) -> bool {
    let ReminderKind::Work(_, delivery) = kind else {
        return false;
    };
    if delivery.tool != "codex" || !delivery.resumed || !delivery.resume_without_prompt() {
        return false;
    }
    let binding = record
        .lock()
        .ok()
        .and_then(|r| r.windows_binding.as_ref()?.upgrade());
    let Some(binding) = binding else {
        return false;
    };
    // may_remind accepts only the native admission's pinned resume proof.
    // Pi has no such exception: its may_remind still requires confirmation.
    if !binding.may_remind() {
        return false;
    }
    record
        .lock()
        .is_ok_and(|r| binding.matches(&r) && bound_worker(&r) && kind.matches_work(&r))
}

fn uses_events(kind: ReminderKind<'_>, agent: AgentTool) -> bool {
    match kind {
        ReminderKind::Automatic | ReminderKind::Work(..) => {
            matches!(agent, AgentTool::Codex | AgentTool::Pi)
        }
        _ => false,
    }
}

pub(super) enum Receipt {
    Deferred,
    Accepted,
    WorkAccepted,
    Turn(String),
}

impl Receipt {
    fn pi(kind: ReminderKind<'_>, accepted: bool) -> Self {
        match (accepted, kind) {
            (false, _) => Self::Deferred,
            (true, ReminderKind::Work(..)) => Self::WorkAccepted,
            (true, _) => Self::Accepted,
        }
    }
}

impl Route {
    // Keyboard submission is a primary route only for these two tools.
    // Missing native channels must never turn into an automatic paste.
    pub(super) fn supports_work(&self, agent: AgentTool) -> bool {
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
        if !uses_events(kind, summary.agent) && !kind.needs_chat_receipt(summary) {
            return Ok(Self::Keyboard);
        }
        Self::native(db, record, summary, session, None)
    }

    /// The pinned endpoint and rollout admission rules apply equally to
    /// interrupts. An interrupt never consumes or appends a queued input.
    pub(in crate::terminal) fn native(
        db: &Db,
        record: &Mutex<TerminalRecord>,
        summary: &TerminalSummary,
        session: &str,
        interrupt: Option<&str>,
    ) -> Result<Self> {
        #[cfg(windows)]
        let (binding, id, worker) = {
            let r = record.lock().unwrap();
            if !matches!(summary.agent, AgentTool::Codex | AgentTool::Pi)
                || r.windows_binding.is_none()
            {
                return Ok(Self::Keyboard);
            }
            let Some(b) = r.windows_binding.as_ref().and_then(|w| w.upgrade()) else {
                return Ok(Self::Wait);
            };
            if !b.matches(&r)
                || (interrupt.is_none() && r.notification.queued_inputs != 0)
                || r.session_access.is_empty()
            {
                return Ok(Self::Wait);
            }
            let Some(id) = r.root_native_session_id.clone() else {
                return Ok(Self::Wait);
            };
            if summary.agent == AgentTool::Pi {
                return Ok(b.pi_inbox(&id).map_or(Self::Wait, |s| Self::Pi(s, id)));
            }
            let server = b
                .events
                .clone()
                .ok_or_else(|| other("Codex 本地事件服务不可用，请重新启动内嵌终端。"))?;
            let Some(root) = b.native_root() else {
                return Ok(Self::Wait);
            };
            (Some((server, root.to_owned())), id, b)
        };
        #[cfg(target_os = "macos")]
        let (binding, id, worker) = {
            let r = record.lock().unwrap();
            if r.identity_bridge.is_none()
                || !matches!(summary.agent, AgentTool::Codex | AgentTool::Pi)
            {
                return Ok(Self::Keyboard);
            }
            if (interrupt.is_none() && r.notification.queued_inputs != 0)
                || r.session_access.is_empty()
            {
                return Ok(Self::Wait);
            }
            let Some(id) = r.root_native_session_id.clone() else {
                return Ok(Self::Wait);
            };
            if summary.agent == AgentTool::Pi {
                return Ok(pi_channel(&r, &id).map_or(Self::Wait, |s| Self::Pi(s, id)));
            }
            (
                r.launch_identity.as_ref().and_then(|i| i.events.clone()),
                id,
                r.launch_identity.as_ref().and_then(|i| i.event_store()),
            )
        };
        let (socket, root) =
            binding.ok_or_else(|| other("Codex 本地事件服务不可用，请重新启动内嵌终端。"))?;
        let row = db
            .get_session(session)?
            .ok_or_else(|| other("会话已移除"))?;
        if row.is_archived() || row.agent != summary.agent || row.root_native_session_id != id {
            return Ok(Self::Wait);
        }
        // A cold Codex resume expands the rollout before the next ingestion
        // pass. Verify this transition against the launch, never by suffix alone.
        let registered = Path::new(&row.source_path);
        #[cfg(target_os = "macos")]
        let source = match worker {
            Some(store) => store.event_source(&id, registered),
            None => Some(registered.to_owned()),
        };
        #[cfg(windows)]
        let source = worker.codex_event_source(registered);
        let Some(source) = source else {
            return Ok(Self::Wait);
        };
        let thread = uuid::Uuid::parse_str(&id).map_err(other)?;
        Ok(
            match Turn::prepare_for(
                #[cfg(target_os = "macos")]
                &socket,
                #[cfg(windows)]
                crate::adapters::codex::events::windows::Endpoint::Embedded(&socket),
                &root,
                thread,
                &source,
                interrupt,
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
                identity::submit_pi_event(inbox, &native).map(|ok| Receipt::pi(kind, ok))
            }
            Self::Codex(client) => {
                let turn_id = if kind.needs_chat_receipt(summary) {
                    client.submit_chat(prompt)
                } else {
                    client.submit()
                }
                .map_err(std::io::Error::other)?;
                // Tool-output turns skip UserPromptSubmit. Correlate their
                // later Stop hook without overwriting a faster callback.
                let mut r = record.lock().unwrap();
                if r.summary.live
                    && r.summary.identity_revision == summary.identity_revision
                    && r.summary.activity.same_signal_as(&summary.activity)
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

fn finish_turn(record: &mut TerminalRecord, turn: String, status: Outcome) -> bool {
    let state = match status {
        Outcome::Completed => ActivityState::Completed,
        Outcome::Interrupted => ActivityState::Interrupted,
        _ => ActivityState::Failed,
    };
    if !record.summary.activity.apply(&ActivitySignal {
        state,
        turn_id: Some(turn),
        starts_turn: false,
    }) {
        return false;
    }
    // Event-only turns can finish without a native hook.
    record.observe_input_ownership();
    true
}

// User-started Codex turns have no dedicated failure hook. Reuse the
// read-only completion probe only with a verified channel and native turn ID.
pub(in crate::terminal) fn watch_prompt(
    app: &tauri::AppHandle,
    record: &Arc<Mutex<TerminalRecord>>,
    event: &identity::NativeIdentityEvent,
) {
    let Some(signal) = event.activity.as_ref() else {
        return;
    };
    let Some(turn) = signal.turn_id.as_ref().filter(|id| !id.trim().is_empty()) else {
        return;
    };
    let r = record.lock().unwrap();
    if signal.starts_turn
        && signal.state == ActivityState::Working
        && r.summary.live
        && r.summary.agent == AgentTool::Codex
        && r.root_native_session_id.as_deref() == Some(&event.native_id)
        && r.summary.activity.matches_turn(signal)
        && bound_worker(&r)
    {
        watch_completion(app, record, r.summary.clone(), turn.clone());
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
            && r.summary.activity.same_signal_as(&expected.activity)
            && r.summary.activity.state == ActivityState::Working
    };
    let _ = std::thread::Builder::new()
        .name("codex-event-completion".into())
        .spawn(move || {
            let mut delay = 2;
            let mut retries = 3;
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
                // Thread status can become idle before the turn list catches
                // up. Retry the read only, rechecking the binding each time.
                let status = match client.outcome(&turn) {
                    Poll::Ready(Some(status)) => status,
                    Poll::Pending if retries > 0 => {
                        retries -= 1;
                        continue;
                    }
                    _ => return,
                };
                use crate::workspace::dispatch::automatic::{
                    availability::{Fault, Observation},
                    observe_runtime,
                };
                let observation = match status {
                    Outcome::Completed => Some(Observation::Success),
                    Outcome::Limited(Some(at)) => Some(Observation::LimitUntil(at)),
                    Outcome::Limited(None) => Some(Observation::Failure(Fault::Limit)),
                    Outcome::Authentication => Some(Observation::Failure(Fault::Auth)),
                    Outcome::Network => Some(Observation::Failure(Fault::Network)),
                    Outcome::Interrupted | Outcome::Failed => None,
                };
                if let Some(signal) = observation {
                    let (native, launch, observed) = {
                        let r = record.lock().unwrap();
                        if !current(&r, &expected) {
                            return;
                        }
                        (
                            r.root_native_session_id.clone(),
                            r.launch_runtime.clone(),
                            r.observed_key(),
                        )
                    };
                    match observe_runtime(
                        &state.db,
                        &session,
                        &expected.terminal_id,
                        signal
                            .with_launch(native.as_deref(), launch.as_deref())
                            .for_turn(observed.as_deref()),
                    ) {
                        Ok(Some(agent)) => {
                            crate::workspace::dispatch::automatic::models::notify(&app, agent)
                        }
                        Ok(None) => {}
                        Err(e) => eprintln!("[dispatch] runtime observation: {e}"),
                    }
                }
                let mut r = record.lock().unwrap();
                if !current(&r, &expected) || !finish_turn(&mut r, turn, status) {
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
fn event_completion_respects_management_and_never_pauses_a_newer_turn() {
    use crate::terminal::{tests::identity_terminal, TerminalRegistry};
    let registry = TerminalRegistry::new(None);
    let id = identity_terminal(&registry, AgentTool::Codex, Some("native"), Some("worker"));
    let record = registry.records.lock().unwrap()[&id].clone();
    let mut r = record.lock().unwrap();
    for (status, requested, managed) in [
        (Outcome::Completed, false, true),
        (Outcome::Interrupted, true, true),
        (Outcome::Interrupted, false, false),
        (Outcome::Network, true, false),
    ] {
        r.notification.managed = true;
        r.notification.pending = vec!["unread".into()];
        r.summary.activity.apply(&ActivitySignal {
            state: ActivityState::Working,
            turn_id: Some("current".into()),
            starts_turn: true,
        });
        assert!(!r.summary.activity.interrupt_requested);
        r.summary.activity.interrupt_requested = requested;
        assert!(!finish_turn(&mut r, "old".into(), Outcome::Failed));
        assert!(r.notification.managed);
        assert!(finish_turn(&mut r, "current".into(), status));
        assert_eq!(r.notification.managed, managed);
        assert_eq!(!r.notification.pending.is_empty(), managed);
    }
}

#[test]
fn explicit_and_automatic_work_share_the_native_route_on_both_platforms() {
    let (_dir, db, args) = crate::workspace::dispatch::tests::fixture();
    db.tx(|c| crate::workspace::dispatch::change(c, "s", "dispatch_create", &args))
        .unwrap();
    let mut d = crate::workspace::dispatch::next(&db).unwrap().unwrap();
    let work = ReminderKind::Work(1, &d);
    assert!(matches!(Receipt::pi(work, true), Receipt::WorkAccepted));
    assert!(matches!(Receipt::pi(work, false), Receipt::Deferred));
    assert!(matches!(
        Receipt::pi(ReminderKind::Automatic, true),
        Receipt::Accepted
    ));
    for automatic in [false, true] {
        d.automatic = automatic;
        let work = ReminderKind::Work(1, &d);
        assert_eq!(work.delivery(), super::messaging::MessageDelivery::Queue);
        for agent in [AgentTool::Codex, AgentTool::Pi] {
            assert!(uses_events(work, agent));
            assert!(uses_events(ReminderKind::Automatic, agent));
            assert!(!uses_events(ReminderKind::Manual, agent));
            assert!(!Route::Keyboard.supports_work(agent));
        }
        for agent in [AgentTool::ClaudeCode, AgentTool::Antigravity] {
            assert!(!uses_events(work, agent));
            assert!(Route::Keyboard.supports_work(agent));
        }
    }
    assert!(!Route::Keyboard.supports_work(AgentTool::Qoder));
}
