//! Serialize an accepted stop with in-flight PTY creation and reply delivery.
//! No flag on disk is allowed to stop a running service.
use crate::error::{other, Result};
use std::sync::{Arc, Condvar, Mutex};
use tauri::{AppHandle, Manager};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Starting,
    Running,
    Draining,
    Exiting,
}

#[derive(Default)]
struct State {
    phase: Phase,
    launching: usize,
}

#[derive(Default)]
pub(super) struct Lifecycle {
    state: Mutex<State>,
}

impl Lifecycle {
    pub(super) fn started(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.phase == Phase::Starting {
            s.phase = Phase::Running;
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.phase == Phase::Running)
    }

    pub(super) fn stopping(&self) -> bool {
        !self
            .state
            .lock()
            .is_ok_and(|s| matches!(s.phase, Phase::Starting | Phase::Running))
    }

    // A last-window close cannot skip a service reply or a pending restart
    // acknowledgement. Explicit app.exit(code) still runs the shutdown path.
    pub(super) fn keep_alive(&self, code: Option<i32>, configured: bool) -> bool {
        code.is_none()
            && self.state.lock().is_ok_and(|s| match s.phase {
                Phase::Starting | Phase::Running => configured,
                Phase::Draining => true,
                Phase::Exiting => false,
            })
    }

    pub(super) fn launching(&self) -> bool {
        !self.state.lock().is_ok_and(|s| s.launching == 0)
    }

    pub(super) fn exit(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).phase = Phase::Exiting;
    }

    fn enter(self: &Arc<Self>) -> Result<TerminalPermit> {
        let mut s = self.state.lock().map_err(|_| other("无法核对后台状态"))?;
        if !matches!(s.phase, Phase::Starting | Phase::Running) {
            return Err(other("后台正在退出或重启，请稍后再打开终端。"));
        }
        s.launching += 1;
        Ok(TerminalPermit(self.clone()))
    }

    // Close the admission gate before asking the registry about already
    // registered terminals. No mutex is held while inspecting the registry.
    pub(super) fn drain(self: &Arc<Self>, live: impl FnOnce() -> Result<usize>) -> Result<Drain> {
        {
            let mut s = self.state.lock().map_err(|_| other("无法核对后台状态"))?;
            if s.phase != Phase::Running {
                return Err(other("后台尚未就绪或正在退出，请稍后重试。"));
            }
            if s.launching > 0 {
                return Err(other(
                    "内嵌终端正在启动或接收输入，已保留当前后台。请稍后重试。",
                ));
            }
            s.phase = Phase::Draining;
        }
        let drain = Drain(self.clone());
        let count = live()?;
        if count != 0 {
            return Err(other(terminal_busy(count)));
        }
        Ok(drain)
    }
}

pub(super) fn terminal_busy(count: usize) -> String {
    format!("还有 {count} 个内嵌终端未确认空闲。请等待会话结束当前工作，或检查待确认操作和输入。")
}

pub(crate) struct TerminalPermit(Arc<Lifecycle>);
impl Drop for TerminalPermit {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .launching -= 1;
    }
}

pub(crate) fn begin_terminal(app: Option<&AppHandle>) -> Result<Option<TerminalPermit>> {
    app.and_then(|a| a.try_state::<super::Runtime>())
        .map(|runtime| runtime.lifecycle.enter())
        .transpose()
}

pub(super) struct Drain(Arc<Lifecycle>);
impl Drain {
    pub(super) fn commit(self) {
        self.0.exit();
    }
}
impl Drop for Drain {
    fn drop(&mut self) {
        let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.phase == Phase::Draining {
            s.phase = Phase::Running;
        }
    }
}

// Wait only for the replies already pending when the operation was accepted.
// Status polling after acceptance cannot indefinitely delay the hand-off.
#[derive(Default)]
struct Replies {
    next: u64,
    pending: std::collections::BTreeSet<u64>,
}
static REPLIES: std::sync::LazyLock<(Mutex<Replies>, Condvar)> =
    std::sync::LazyLock::new(|| (Mutex::default(), Condvar::new()));

pub(crate) struct ReplyGuard(u64);

pub(crate) fn hold_reply() -> ReplyGuard {
    let mut replies = REPLIES.0.lock().unwrap_or_else(|e| e.into_inner());
    let id = replies.next;
    replies.next += 1;
    replies.pending.insert(id);
    ReplyGuard(id)
}

impl Drop for ReplyGuard {
    fn drop(&mut self) {
        REPLIES
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .remove(&self.0);
        REPLIES.1.notify_all();
    }
}

pub(super) fn wait_before_exit() -> impl FnOnce() {
    let before = REPLIES.0.lock().unwrap_or_else(|e| e.into_inner()).next;
    move || {
        let replies = REPLIES.0.lock().unwrap_or_else(|e| e.into_inner());
        drop(
            REPLIES
                .1
                .wait_while(replies, |r| {
                    r.pending.first().is_some_and(|id| *id < before)
                })
                .unwrap_or_else(|e| e.into_inner()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_close_cannot_bypass_a_pending_reply() {
        let life = Arc::<Lifecycle>::default();
        life.started();
        assert!(life.keep_alive(None, true));
        assert!(!life.keep_alive(None, false));
        assert!(!life.keep_alive(Some(0), true));
        assert!(!life.keep_alive(Some(tauri::RESTART_EXIT_CODE), true));
        let pending = life.drain(|| Ok(0)).unwrap();
        assert!(life.keep_alive(None, true));
        assert!(life.keep_alive(None, false));
        assert!(!life.keep_alive(Some(0), true));
        pending.commit();
        assert!(!life.keep_alive(None, true));
    }

    #[test]
    fn terminal_launch_and_shutdown_are_mutually_exclusive_even_before_registration() {
        let life = Arc::<Lifecycle>::default();
        assert!(life.drain(|| Ok(0)).is_err());
        life.started();
        let launch = life.enter().unwrap();
        assert!(life.drain(|| Ok(0)).is_err());
        drop(launch);
        assert!(life.drain(|| Ok(1)).is_err());
        assert!(life.ready());
        assert!(life.drain(|| Err(other("registry unavailable"))).is_err());
        let pending = life
            .drain(|| {
                assert!(life.enter().is_err());
                Ok(0)
            })
            .unwrap();
        assert!(life.drain(|| Ok(0)).is_err());
        drop(pending);
        assert!(life.enter().is_ok());
        life.drain(|| Ok(0)).unwrap().commit();
        assert!(life.stopping());
        assert!(life.enter().is_err());
    }

    #[test]
    fn pending_control_reply_is_flushed_but_later_status_calls_cannot_stall_exit() {
        use std::{sync::mpsc, time::Duration};
        let response = hold_reply();
        let wait = wait_before_exit();
        let status = hold_reply();
        let (send, receive) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            wait();
            send.send(()).unwrap();
        });
        assert!(receive.recv_timeout(Duration::from_millis(35)).is_err());
        drop(response);
        receive.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(status);
        thread.join().unwrap();
    }
}
