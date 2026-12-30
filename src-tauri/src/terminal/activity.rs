//! agent tool lifecycle, independent of PTY liveness. No terminal bytes are inspected.
//! Working includes thinking, tools and response output, not a token-stream claim.
//! Hook coverage differs: e.g. Claude has no manual-interrupt hook and Codex has
//! no dedicated failure hook. Missing notifications never imply completion.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    #[default]
    Unknown,
    Idle,
    Working,
    Waiting,
    Completed,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DispatchActivity {
    Unknown,
    Ready,
    Working,
    Waiting,
    Failed,
    Interrupted,
}

impl ActivityState {
    pub(crate) fn dispatch_activity(self) -> DispatchActivity {
        match self {
            Self::Unknown => DispatchActivity::Unknown,
            Self::Idle | Self::Completed => DispatchActivity::Ready,
            Self::Working => DispatchActivity::Working,
            Self::Waiting => DispatchActivity::Waiting,
            Self::Failed => DispatchActivity::Failed,
            Self::Interrupted => DispatchActivity::Interrupted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivitySignal {
    pub state: ActivityState,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub starts_turn: bool,
}

#[cfg(any(target_os = "macos", windows))]
#[derive(Debug)]
pub(super) struct ChatWatch {
    pub(super) ready: bool,
    pub(super) until: std::time::Instant,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TerminalActivity {
    pub state: ActivityState,
    /// Monotonic even across native session switches. Guards late read receipts.
    pub revision: u64,
    pub unread: bool,
    /// The remote API and CLI share this type. Only explicitly constructed
    /// desktop snapshots carry tool, model or control details.
    #[serde(flatten)]
    pub(super) desktop: Option<super::chat::Desktop>,
    #[serde(skip)]
    pub(super) checks: Vec<super::chat::checks::Check>,
    #[serde(skip)]
    pub(super) progress: Option<super::chat::Progress>,
    #[serde(skip)]
    pub(super) runtime: Option<super::chat::Runtime>,
    #[serde(skip)]
    pub(super) selection: Option<super::selection::Selection>,
    #[serde(skip)]
    pub(super) turn_selection: Option<super::selection::Selection>,
    #[cfg(any(target_os = "macos", windows))]
    #[serde(skip)]
    pub(super) watch: std::sync::Weak<std::sync::Mutex<ChatWatch>>,
    #[serde(skip)]
    pub(super) interrupt_requested: bool,
    #[serde(skip)]
    pub(super) pi_control: bool,
    #[serde(skip)]
    pub(super) preview_sequence: u64,
    /// Read receipts advance the UI revision without superseding a native event.
    #[serde(skip)]
    signal_revision: u64,
    #[serde(skip)]
    turn_id: Option<String>,
    #[serde(skip)]
    last_signal: Option<ActivitySignal>,
}

impl TerminalActivity {
    pub(super) fn working_turn(&self) -> Option<&str> {
        self.turn_id.as_deref().filter(|id| {
            self.state == ActivityState::Working && !id.trim().is_empty() && id.len() <= 256
        })
    }

    pub fn reset(&mut self) {
        *self = Self {
            revision: self.revision + 1,
            signal_revision: self.revision + 1,
            ..Self::default()
        };
    }

    /// A read receipt can dismiss a failure in the UI, but it cannot
    /// establish that an accepted assignment resumed execution.
    pub(crate) fn execution_activity(&self) -> DispatchActivity {
        self.last_signal
            .as_ref()
            .map_or(self.state, |signal| signal.state)
            .dispatch_activity()
    }

    pub(super) fn same_signal_as(&self, snapshot: &Self) -> bool {
        self.signal_revision == snapshot.signal_revision
    }

    pub(super) fn matches_turn(&self, signal: &ActivitySignal) -> bool {
        self.turn_id == signal.turn_id
            || (self.turn_id.is_none()
                && !matches!(self.state, ActivityState::Waiting | ActivityState::Working))
    }

    pub fn apply(&mut self, signal: &ActivitySignal) -> bool {
        // Claude's delayed idle_prompt is not an approval resolution.
        if self.state == ActivityState::Waiting && signal.state == ActivityState::Idle {
            return false;
        }
        // When turn metadata is mixed, it is always safe to pause input.
        // Never resume it on an uncorrelated completion.
        if !signal.starts_turn
            && signal.state != ActivityState::Waiting
            && !self.matches_turn(signal)
        {
            return false;
        }
        if !signal.starts_turn && self.last_signal.as_ref() == Some(signal) {
            return false;
        }
        self.last_signal = Some(signal.clone());
        let new_turn = signal.starts_turn
            && (self.turn_id != signal.turn_id
                || !matches!(self.state, ActivityState::Working | ActivityState::Waiting));
        if self.state == signal.state && !new_turn {
            return false;
        }
        self.progress = None;
        if new_turn {
            #[cfg(any(target_os = "macos", windows))]
            {
                self.watch = Default::default();
            }
            self.interrupt_requested = false;
            self.checks.clear();
            self.pi_control = false;
            self.preview_sequence = 0;
            self.turn_selection = self.selection.clone();
            self.runtime = None;
        }
        if signal.starts_turn
            || (self.turn_id.is_none()
                && !matches!(self.state, ActivityState::Working | ActivityState::Waiting))
        {
            self.turn_id = signal.turn_id.clone();
        }
        self.state = signal.state;
        self.revision += 1;
        self.signal_revision = self.revision;
        if signal.state == ActivityState::Completed {
            self.unread = true;
        }
        true
    }

    pub fn mark_seen(&mut self, revision: u64) -> bool {
        if self.revision != revision {
            return false;
        }
        let reset = matches!(
            self.state,
            ActivityState::Completed | ActivityState::Failed | ActivityState::Interrupted
        );
        if !self.unread && !reset {
            return false;
        }
        self.unread = false;
        if reset {
            self.state = ActivityState::Idle;
        }
        self.revision += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{ActivitySignal, ActivityState, DispatchActivity, TerminalActivity};

    #[test]
    fn reading_previous_output_does_not_cancel_the_current_turn_observer() {
        use ActivityState::*;
        let mut activity = TerminalActivity::default();
        let signal = |id: &str, state| ActivitySignal {
            state,
            starts_turn: state == Working,
            turn_id: Some(id.into()),
        };
        activity.apply(&signal("previous", Working));
        activity.apply(&signal("previous", Completed));
        let previous = activity.clone();
        activity.apply(&signal("event", Working));
        let watching = activity.clone();
        assert!(!activity.mark_seen(previous.revision));
        assert!(activity.mark_seen(watching.revision));
        assert_ne!(activity.revision, watching.revision);
        assert!(activity.same_signal_as(&watching));
        assert!(!activity.same_signal_as(&previous));
        assert!(activity.apply(&signal("event", Completed)));
        assert!(activity.unread);
        assert!(!activity.same_signal_as(&watching));
        let sending = activity.clone();
        assert!(activity.mark_seen(sending.revision));
        assert!(activity.same_signal_as(&sending));
        activity.apply(&signal("next", Working));
        assert!(!activity.same_signal_as(&sending));
        let running = activity.clone();
        activity.apply(&signal("next", Waiting));
        assert!(!activity.same_signal_as(&running));
        activity.apply(&signal("next", Working));
        assert!(!activity.same_signal_as(&running));
    }

    #[test]
    fn dispatch_activity_shares_ready_and_execution_classification() {
        for state in [ActivityState::Idle, ActivityState::Completed] {
            assert_eq!(state.dispatch_activity(), DispatchActivity::Ready);
        }
        for (state, expected) in [
            (ActivityState::Unknown, DispatchActivity::Unknown),
            (ActivityState::Working, DispatchActivity::Working),
            (ActivityState::Waiting, DispatchActivity::Waiting),
            (ActivityState::Failed, DispatchActivity::Failed),
            (ActivityState::Interrupted, DispatchActivity::Interrupted),
        ] {
            assert_eq!(state.dispatch_activity(), expected);
        }
    }
}
