//! Chat is a view of one live terminal. Native events can invalidate history
//! and supply transient UI hints. They do not own the transcript or a PTY.
use super::{TerminalRecord, TerminalRegistry, TerminalSummary};
use crate::{
    domain::AgentTool,
    error::{other, Result},
    storage::Db,
};
use serde::Serialize;

pub(super) mod checks;
#[cfg(any(target_os = "macos", windows))]
mod transcript;

#[derive(Debug, Clone, Serialize)]
pub(super) struct Desktop {
    can_interrupt: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    checks: Vec<checks::Check>,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<Progress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime: Option<Runtime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selection: Option<super::selection::Selection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Progress {
    kind: &'static str,
    label: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Runtime {
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window: Option<u64>,
    pub(super) compacted: bool,
}

impl TerminalSummary {
    // The current turn can be ahead of ingestion. Provider is a launch
    // dimension only for Pi, where a bare model ID can be ambiguous.
    pub(crate) fn turn_model(&self) -> Option<(&str, Option<&str>)> {
        let runtime = self.activity.runtime.as_ref()?;
        let provider = if self.agent == AgentTool::Pi {
            Some(runtime.provider.as_deref()?)
        } else {
            None
        };
        Some((runtime.model.as_deref()?, provider))
    }
}

impl TerminalRecord {
    fn can_interrupt(&self) -> bool {
        #[cfg(any(target_os = "macos", windows))]
        {
            let activity = &self.summary.activity;
            self.summary.live
                && self.summary.session_id.is_some()
                && !self.session_access.is_empty()
                && !activity.interrupt_requested
                && activity.working_turn().is_some()
                && match self.summary.agent {
                    AgentTool::Pi => activity.pi_control,
                    AgentTool::Codex => true,
                    _ => false,
                }
                && super::notifications::events::bound_worker(self)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        false
    }

    pub(super) fn chat_summary(&self) -> TerminalSummary {
        let mut summary = self.summary.clone();
        summary.activity.desktop = Some(Desktop {
            can_interrupt: self.can_interrupt(),
            checks: std::mem::take(&mut summary.activity.checks),
            progress: summary.activity.progress.take(),
            runtime: summary.activity.runtime.take(),
            selection: summary.activity.selection.clone(),
        });
        summary
    }

    fn matches_click(&self, session: &str, identity: u64, activity: u64) -> bool {
        self.summary.session_id.as_deref() == Some(session)
            && self.summary.identity_revision == identity
            && self.summary.activity.revision == activity
            && !self.notification.writing
            && self.can_interrupt()
    }
}

impl TerminalRegistry {
    /// On an uncertain ACK the user must inspect the terminal. Neither a
    /// repeated click nor a timeout is a reason to replay an interrupt.
    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn interrupt_turn(
        &self,
        db: &Db,
        session: &str,
        terminal: &str,
        identity: u64,
        activity: u64,
    ) -> Result<()> {
        use super::notifications::events::Route;
        let _permit = crate::background::begin_terminal(self.app.as_ref())?;
        let changed = || other("会话或轮次已变化，请查看原终端");
        let record = self
            .records
            .lock()
            .map_err(|_| changed())?
            .get(terminal)
            .cloned()
            .ok_or_else(changed)?;
        let (summary, native) = {
            let r = record.lock().map_err(|_| changed())?;
            if !r.matches_click(session, identity, activity) {
                return Err(changed());
            }
            (
                r.summary.clone(),
                r.root_native_session_id.clone().ok_or_else(changed)?,
            )
        };
        let turn = summary.activity.working_turn().ok_or_else(changed)?;
        let route = Route::native(db, &record, &summary, session, Some(turn))?;
        match &route {
            Route::Codex(_) if summary.agent == AgentTool::Codex => (),
            Route::Pi(_, id) if summary.agent == AgentTool::Pi && id == &native => (),
            _ => return Err(other("当前轮次无法安全中止，请查看原终端")),
        }
        // Serialize with inbox writes on the same acknowledged channel. Do
        // not hold a registry or terminal lock across a database or RPC call.
        let _action = self.notification_actions.lock().map_err(|_| changed())?;
        #[cfg(windows)]
        if !super::notifications::events::authorized(&record) {
            return Err(changed());
        }
        let row = db.get_session(session)?.ok_or_else(changed)?;
        if row.is_archived() || row.agent != summary.agent || row.root_native_session_id != native {
            return Err(changed());
        }
        {
            let mut r = record.lock().map_err(|_| changed())?;
            if !r.matches_click(session, identity, activity)
                || r.summary.activity.working_turn() != Some(turn)
                || r.root_native_session_id.as_deref() != Some(&native)
            {
                return Err(changed());
            }
            #[cfg(target_os = "macos")]
            if !r
                .launch_identity
                .as_ref()
                .is_some_and(|launch| launch.permits_binding(&row))
            {
                return Err(changed());
            }
            r.summary.activity.interrupt_requested = true;
        }
        self.emit_activity();
        match route {
            Route::Codex(client) => client.interrupt(),
            Route::Pi(stream, _) => super::identity::interrupt_pi_turn(stream, &native, turn),
            _ => unreachable!("only a pinned native channel can interrupt"),
        }
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    pub(crate) fn interrupt_turn(&self, _: &Db, _: &str, _: &str, _: u64, _: u64) -> Result<()> {
        Err(other("请在原终端中止当前轮次"))
    }
}

const MAX_PREVIEW_BYTES: usize = 32 * 1024;
const MAX_JS_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(serde::Deserialize)]
pub(super) struct PiFrame {
    turn: String,
    sequence: u64,
    abortable: bool,
    #[serde(flatten)]
    update: PiUpdate,
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PiUpdate {
    Start {
        runtime: Runtime,
    },
    Preview {
        text: String,
    },
    Tool {
        name: String,
        phase: ToolPhase,
        check: Option<String>,
    },
    Committed {
        runtime: Runtime,
    },
    Compacted {
        runtime: Runtime,
    },
}

#[derive(serde::Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum ToolPhase {
    Start,
    End,
    Failed,
}

pub(super) fn identifier(value: &str) -> Option<String> {
    (!value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || "._:-/".contains(c)))
    .then(|| value.to_owned())
}

impl Progress {
    fn tool(name: &str, phase: ToolPhase) -> Self {
        let label = match phase {
            ToolPhase::Start => "正在调用工具",
            ToolPhase::End => "工具已返回",
            ToolPhase::Failed => "工具调用失败",
        };
        Self {
            kind: "tool",
            label,
            detail: identifier(name),
        }
    }
}

impl Runtime {
    fn sanitized(mut self) -> Option<Self> {
        self.model = self.model.as_deref().and_then(identifier);
        self.provider = self.provider.as_deref().and_then(identifier);
        self.effort = self.effort.as_deref().and_then(identifier);
        self.context_window = self
            .context_window
            .filter(|n| *n > 0 && *n <= MAX_JS_INTEGER);
        self.context_tokens = self.context_tokens.filter(|n| *n <= MAX_JS_INTEGER);
        (self != Self::default()).then_some(self)
    }
}

#[derive(Clone, Serialize)]
struct Preview {
    terminal_id: String,
    session_id: String,
    identity_revision: u64,
    activity_revision: u64,
    sequence: u64,
    text: String,
}

struct Change {
    activity: bool,
    refresh: Option<String>,
    preview: Option<Preview>,
}

impl TerminalRecord {
    fn apply_pi_chat(&mut self, native: &str, frame: PiFrame) -> Option<Change> {
        let session = self.summary.session_id.as_ref()?;
        let a = &mut self.summary.activity;
        if !self.summary.live
            || self.summary.agent != AgentTool::Pi
            || self.session_access.is_empty()
            || self.root_native_session_id.as_deref() != Some(native)
            || a.working_turn() != Some(&frame.turn)
            || frame.sequence <= a.preview_sequence
            || frame.sequence > MAX_JS_INTEGER
        {
            return None;
        }
        let mut change = Change {
            activity: a.pi_control != frame.abortable,
            refresh: None,
            preview: None,
        };
        let progress = match frame.update {
            PiUpdate::Preview { text } => {
                if text.len() > MAX_PREVIEW_BYTES {
                    return None;
                }
                change.preview = Some(Preview {
                    terminal_id: self.summary.terminal_id.clone(),
                    session_id: session.clone(),
                    identity_revision: self.summary.identity_revision,
                    activity_revision: a.revision,
                    sequence: frame.sequence,
                    text,
                });
                None
            }
            PiUpdate::Tool { name, phase, check } => {
                if name == "bash" && !matches!(phase, ToolPhase::Start) {
                    if let Some(check) =
                        check.and_then(|value| checks::pi(&value, matches!(phase, ToolPhase::End)))
                    {
                        checks::push(&mut a.checks, check);
                        change.activity = true;
                    }
                }
                // By the time execution starts, Pi has persisted the preceding
                // assistant message. Never ingest the tool's arguments or output.
                if matches!(phase, ToolPhase::Start) {
                    change.refresh = Some(session.clone());
                }
                Some(Progress::tool(&name, phase))
            }
            update => {
                let (mut runtime, compacted) = match update {
                    PiUpdate::Start { runtime } => (runtime, false),
                    PiUpdate::Committed { runtime } => {
                        change.refresh = Some(session.clone());
                        (runtime, false)
                    }
                    PiUpdate::Compacted { runtime } => (runtime, true),
                    _ => unreachable!(),
                };
                runtime.compacted = compacted || a.runtime.as_ref().is_some_and(|r| r.compacted);
                let runtime = runtime.sanitized();
                change.activity |= a.runtime != runtime;
                a.runtime = runtime;
                compacted.then_some(Progress {
                    kind: "compact",
                    label: "已压缩上下文",
                    detail: None,
                })
            }
        };
        change.activity |= a.progress != progress;
        a.progress = progress;
        a.preview_sequence = frame.sequence;
        a.pi_control = frame.abortable;
        Some(change)
    }
}

impl TerminalRegistry {
    pub(super) fn pi_chat(&self, terminal: &str, native: &str, frame: PiFrame) {
        use tauri::Emitter;
        let Some(app) = &self.app else { return };
        let change = self
            .records
            .lock()
            .ok()
            .and_then(|records| records.get(terminal).cloned())
            .and_then(|record| {
                let mut r = record.lock().ok()?;
                #[cfg(any(target_os = "macos", windows))]
                if !super::notifications::events::bound_worker(&r) {
                    return None;
                }
                r.apply_pi_chat(native, frame)
            });
        if let Some(change) = change {
            if change.activity {
                self.emit_activity();
            }
            if let Some(session) = change.refresh {
                use crate::commands::ingestion::{enqueue, IngestScope};
                enqueue(app, IngestScope::RefreshSession(session));
            }
            if let Some(preview) = change.preview {
                let _ = app.emit_to("main", "terminal-chat-preview", preview);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{
        activity::{ActivitySignal, ActivityState::*},
        tests::mailbox_terminal,
    };
    use serde_json::json;

    fn signal(turn: &str, state: super::super::activity::ActivityState) -> ActivitySignal {
        ActivitySignal {
            state,
            turn_id: Some(turn.into()),
            starts_turn: state == Working,
        }
    }

    #[test]
    fn previews_never_rebind_or_outlive_the_active_turn_and_details_stay_on_desktop() {
        let (registry, db, terminal, session, bytes) = mailbox_terminal(AgentTool::Pi);
        let record = registry.records.lock().unwrap()[&terminal].clone();
        let frame = |seq, turn: &str| PiFrame {
            sequence: seq,
            turn: turn.into(),
            abortable: true,
            update: PiUpdate::Preview {
                text: "visible".into(),
            },
        };
        let (identity, activity) = {
            let mut r = record.lock().unwrap();
            r.summary.activity.apply(&signal("live", Working));
            assert!(r.apply_pi_chat("other", frame(1, "live")).is_none());
            assert!(r
                .apply_pi_chat("mailbox-native", frame(1, "stale"))
                .is_none());
            let mut oversized = frame(1, "live");
            oversized.update = PiUpdate::Preview {
                text: "x".repeat(MAX_PREVIEW_BYTES + 1),
            };
            assert!(r.apply_pi_chat("mailbox-native", oversized).is_none());
            let mut start = frame(1, "live");
            start.update = PiUpdate::Start {
                runtime: Runtime {
                    model: Some("local-model".into()),
                    provider: Some("not\nallowed".into()),
                    ..Default::default()
                },
            };
            assert!(r.apply_pi_chat("mailbox-native", start).unwrap().activity);
            assert_eq!(r.summary.turn_model(), None, "unverified Pi provider");
            let preview = r
                .apply_pi_chat("mailbox-native", frame(3, "live"))
                .unwrap()
                .preview
                .unwrap();
            assert_eq!(preview.terminal_id, terminal);
            assert_eq!(preview.session_id, session);
            assert_eq!(preview.text, "visible");
            assert_eq!(preview.sequence, 3);
            assert_eq!(preview.identity_revision, r.summary.identity_revision);
            assert_eq!(preview.activity_revision, r.summary.activity.revision);
            assert!(r
                .apply_pi_chat("mailbox-native", frame(2, "live"))
                .is_none());
            let mut tool = frame(4, "live");
            tool.update = PiUpdate::Tool {
                name: "read".into(),
                phase: ToolPhase::Start,
                check: None,
            };
            let event = r.apply_pi_chat("mailbox-native", tool).unwrap();
            assert_eq!(event.refresh.as_deref(), Some(session.as_str()));
            assert!(event.activity && event.preview.is_none());
            (preview.identity_revision, preview.activity_revision)
        };
        let public =
            serde_json::to_value(registry.for_session(&session).unwrap().activity).unwrap();
        let list = serde_json::to_value(registry.list()).unwrap();
        assert_eq!(
            public,
            json!({"state":"working","revision":activity,"unread":false})
        );
        assert_eq!(list[0]["activity"], public);
        let desktop = serde_json::to_value(registry.desktop_list()).unwrap();
        let state = &desktop[0]["activity"];
        assert_eq!(state["runtime"]["model"], "local-model");
        assert!(state["runtime"].get("provider").is_none());
        assert_eq!(state["progress"]["detail"], "read");
        assert!(state.get("turn_id").is_none());
        assert_eq!(state["can_interrupt"], false, "no authenticated channel");
        assert!(!state.to_string().contains("visible"));
        assert!(registry
            .interrupt_turn(&db, &session, &terminal, identity, activity)
            .is_err());
        let mut r = record.lock().unwrap();
        for state in [Waiting, Completed] {
            r.summary.activity.apply(&signal("live", state));
            assert!(r
                .apply_pi_chat("mailbox-native", frame(5, "live"))
                .is_none());
        }
        r.summary.activity.apply(&signal("next", Working));
        assert!(r
            .apply_pi_chat("mailbox-native", frame(6, "live"))
            .is_none());
        assert!(r
            .apply_pi_chat("mailbox-native", frame(1, "next"))
            .is_some());
        r.root_native_session_id = Some("switched".into());
        r.summary.session_id = Some("another".into());
        r.summary.identity_revision += 1;
        r.summary.activity.reset();
        assert!(r
            .apply_pi_chat("mailbox-native", frame(7, "next"))
            .is_none());
        assert!(r.summary.activity.runtime.is_none());
        assert_eq!(r.summary.session_id.as_deref(), Some("another"));
        drop(r);
        assert!(registry
            .interrupt_turn(&db, &session, &terminal, identity, activity)
            .is_err());
        assert!(
            bytes.lock().unwrap().is_empty(),
            "must not fall back to a keystroke"
        );
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn pi_aborts_only_the_matching_signal_and_previews_only_visible_assistant_text() {
        use crate::terminal::identity::{interrupt_pi_turn, prepare};
        use std::{
            io::Write,
            sync::{mpsc, Arc},
            time::Duration,
        };
        let cmd = crate::adapters::AgentToolCommand {
            program: "pi".into(),
            args: vec![],
            cwd: None,
        };
        let prepared = prepare(&cmd, AgentTool::Pi, "terminal").unwrap().unwrap();
        let (tx, rx) = mpsc::channel();
        let (updates, chat) = mpsc::channel();
        prepared.bridge.activate(Arc::new(move |e| {
            let _ = tx.send(e);
        }));
        prepared
            .bridge
            .set_chat_callback(Arc::new(move |id, frame| {
                let _ = updates.send((id.to_string(), frame));
            }));
        let script = r#"
const {pathToFileURL}=await import("node:url");
const {default:extension}=await import(pathToFileURL(process.argv[1]).href);
const events=new Map();
const run=(name,event={})=>events.get(name)(event,ctx);
const first=new AbortController();
let session="target",aborts=0,pending=false;
const ctx={sessionManager:{getSessionId:()=>session,getCwd:()=>"/fixture",getSessionFile:()=>null},
 mode:"tui",hasUI:true,isIdle:()=>false,hasPendingMessages:()=>pending,
 signal:first.signal,abort:()=>{aborts++;first.abort()},
 getContextUsage:()=>({tokens:125,contextWindow:8192}),
 model:{id:"fixture",provider:"local"},thinkingLevel:"low"};
extension({on:(name,handler)=>events.set(name,handler),sendMessage:()=>{throw Error("no wake")}})
const timeout=setTimeout(()=>process.exit(2),7500);
await run("session_start",{reason:"startup"});
await run("agent_start");
const message={role:"assistant",content:[
 {type:"thinking",thinking:"private reasoning"},{type:"text",text:"hello"},
 {type:"toolCall",arguments:{secret:"private arguments"}}
]};
await run("message_update",{message,assistantMessageEvent:{type:"thinking_delta",delta:"private"}});
await run("message_update",{message,assistantMessageEvent:{type:"text_delta",delta:"hello"}});
await run("message_end",{message:{role:"toolResult",content:[{type:"text",text:"private output"}]}});
await run("tool_execution_start",{toolName:"read",args:{secret:"private"}});
await run("tool_execution_end",{toolName:"read",isError:true,result:{secret:"private"}});
await run("tool_execution_start",{toolCallId:"local-check",toolName:"bash",args:{command:"cargo test --locked very_private_name"}});
await run("tool_execution_end",{toolCallId:"local-check",toolName:"bash",isError:false,result:{secret:"private"}});
await run("turn_end");
process.stdin.on("data",async input=>{
 switch(input.toString()) {
   case "wait":return await run("ui_prompt_start");
   case "continue":return await run("ui_prompt_end");
   case "switch":session="another";break;
   case "replace":session="target";ctx.signal=new AbortController().signal;break;
   case "pending":ctx.signal=first.signal;pending=true;break;
   case "restore":pending=false;break;
   case "finish":
    if(aborts!==1||!first.signal.aborted)throw Error("wrong run aborted");
    await run("agent_end",{messages:[]});
    await run("agent_settled",{aborted:true});break;
   case "close":await run("session_shutdown");clearTimeout(timeout);return;
 }
 await run("message_start",{message:{role:"user",timestamp:1}});
});
"#;
        let mut child =
            crate::terminal::tests::start_pi_fixture(script, &prepared.command.args[1], &rx);
        let mut input = child.stdin.take().unwrap();
        let wait = |source: &str| loop {
            let event = rx
                .recv_timeout(Duration::from_secs(3))
                .unwrap_or_else(|e| panic!("waiting for Pi {source}: {e}"));
            if event.source.as_deref() == Some(source) {
                break event;
            }
        };
        let start = wait("agent_start");
        let turn = start.activity.unwrap().turn_id.unwrap();
        let mut frames = Vec::new();
        for _ in 0..7 {
            let (native, frame) = chat.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(native, "target");
            assert_eq!(frame.turn, turn);
            assert!(frame.abortable);
            frames.push(frame);
        }
        frames.sort_by_key(|frame| frame.sequence);
        assert!(
            matches!(&frames[0].update, PiUpdate::Start { runtime } if runtime.context_tokens == Some(125)
            && runtime.context_window==Some(8192) && runtime.model.as_deref()==Some("fixture"))
        );
        assert!(matches!(&frames[1].update, PiUpdate::Preview {text} if text=="hello"));
        assert!(
            matches!(&frames[2].update, PiUpdate::Tool {name,phase:ToolPhase::Start,..} if name=="read")
        );
        assert!(matches!(
            &frames[3].update,
            PiUpdate::Tool {
                phase: ToolPhase::Failed,
                ..
            }
        ));
        assert!(matches!(
            &frames[4].update,
            PiUpdate::Tool { check: None, .. }
        ));
        assert!(
            matches!(&frames[5].update, PiUpdate::Tool { check: Some(check), phase: ToolPhase::End, .. } if check=="cargo test")
        );
        assert!(matches!(&frames[6].update, PiUpdate::Committed { .. }));
        let bridge = Arc::new(prepared.bridge);
        #[cfg(target_os = "macos")]
        {
            let registry = TerminalRegistry::new(None);
            let id = crate::terminal::tests::identity_terminal(
                &registry,
                AgentTool::Pi,
                Some("target"),
                Some("desktop"),
            );
            let record = registry.records.lock().unwrap()[&id].clone();
            let mut r = record.lock().unwrap();
            r.identity_bridge = Some(bridge.clone());
            r.summary.activity.apply(&signal(&turn, Working));
            assert!(r.apply_pi_chat("target", frames.remove(0)).is_some());
            let revision = r.summary.activity.revision;
            assert!(r.matches_click("desktop", 0, revision));
            assert!(!r.matches_click("another", 0, revision));
            assert!(!r.matches_click("desktop", 1, revision));
            r.summary.activity.apply(&signal(&turn, Waiting));
            assert!(!r.matches_click("desktop", 0, r.summary.activity.revision));
            r.summary.activity.apply(&signal(&turn, Working));
            assert!(!r.matches_click("desktop", 0, revision));
            assert!(r.matches_click("desktop", 0, r.summary.activity.revision));
            r.summary.activity.interrupt_requested = true;
            assert!(!r.matches_click("desktop", 0, r.summary.activity.revision));
            r.summary.activity.apply(&signal(&turn, Completed));
            assert!(!r.matches_click("desktop", 0, r.summary.activity.revision));
        }
        let interrupt = |native: &str, id: &str| {
            interrupt_pi_turn(bridge.pi_inbox("target").unwrap(), native, id)
        };
        assert!(interrupt("another", &turn).is_err());
        assert!(interrupt("target", "previous").is_err());
        input.write_all(b"wait").unwrap();
        wait("ui_prompt_start");
        assert!(interrupt("target", &turn).is_err());
        input.write_all(b"continue").unwrap();
        wait("ui_prompt_end");
        for command in ["switch", "replace", "pending", "restore"] {
            input.write_all(command.as_bytes()).unwrap();
            wait("message_start");
            assert_eq!(interrupt("target", &turn).is_ok(), command == "restore");
        }
        assert!(interrupt("target", &turn).is_err());
        input.write_all(b"finish").unwrap();
        assert_eq!(wait("agent_settled").activity.unwrap().state, Interrupted);
        assert!(interrupt("target", &turn).is_err());
        input.write_all(b"close").unwrap();
        drop(input);
        assert!(child.wait().unwrap().success());
        assert!(chat.try_recv().is_err());
    }
}
