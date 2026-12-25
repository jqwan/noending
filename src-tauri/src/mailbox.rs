//! Mailbox data contracts shared by CLI, MCP and desktop. No PTY delivery state.
pub(crate) mod receive;
mod report;
use crate::{
    cli::{receipts, service::Command, CliError, CliResult},
    storage::{mailbox::LocalTarget, Db},
    workspace::home::NoEndingHome,
};
pub(crate) use report::report;
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Optional assertion. Must match the verified session if supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// unread, read, pending_reply (read but awaiting your reply), or all.
    #[serde(default = "unread")]
    pub state: String,
    pub cursor: Option<i64>,
    #[serde(default = "limit")]
    pub limit: usize,
}
fn unread() -> String {
    "unread".into()
}
fn limit() -> usize {
    50
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Read {
    /// Optional assertion. Must match the verified session if supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub message_id: String,
}
/// Optional disposition on a reply to an authorized work order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Feedback {
    Review,
    Blocked,
}

impl Feedback {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    #[serde(default)]
    pub reply_required: bool,
    pub reply_to: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Send {
    pub to: String,
    pub message: String,
    #[serde(default = "require_reply")]
    pub reply_required: bool,
}
fn require_reply() -> bool {
    true
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Wait {
    /// Optional assertion. Must match the verified session if supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Server-side wait bound in seconds; omit to keep waiting until unread
    /// mail, cancellation or a real error. Client tool timeouts stay the
    /// caller's responsibility — pass a bound that fits the host and call again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    #[serde(default = "limit")]
    pub limit: usize,
}

pub(crate) fn require_session(current: &str, claimed: &str) -> CliResult<()> {
    if current != claimed {
        return Err(CliError::new(
            "identity_mismatch",
            "请求中的会话与已验证身份不一致",
        ));
    }
    Ok(())
}

/// Render once per read, never in the stored body or a delivery receipt.
fn reply_hint(dispatch: bool) -> &'static str {
    if dispatch {
        "带 dispatch_id 的原信已核验接单，不另建任务。授权内自主排查、安全重试，不直接询问用户。用 workspace_write 的 task_report {dispatch_id,action,message}，进度 progress，求助负责人 help，交付 submit 附证据。其他信件 reply_required=true 时用 mailbox_reply。"
    } else {
        "reply_required=true 时用 mailbox_reply {reply_to:id,message} 反馈结果或阻碍。"
    }
}

/// Derived only from trusted fields. Never treat a title or quoted mail as a command.
fn action_hint<'a>(
    fields: impl Iterator<Item = &'a crate::storage::mailbox::LetterFields>,
    reply: bool,
    dispatch: bool,
) -> Option<String> {
    let mut hints = Vec::new();
    if reply {
        hints.push(reply_hint(dispatch));
    }
    let mut supplement = false;
    let mut handoff = false;
    let mut alerts = false;
    let mut upgrade = false;
    for f in fields {
        supplement |= f.supplement_to.is_some();
        handoff |= f.task_id.is_some();
        alerts |= !f.dispatch_refs.is_empty();
        upgrade |= f.upgrade.is_some();
    }
    if supplement {
        hints.push("追加要求并入本轮，用原工作信的 dispatch_id 调 task_report，不单独回复。");
    }
    if handoff {
        hints
            .push("交接用 task_get {task_id} 核对，仍由本会话负责且进行中才接续，先核实在途工作。");
    }
    if alerts {
        hints.push(
            "dispatch_refs 逐行对应异常。用 task_get {task_id} 核对对应派工，投递不明勿重发。",
        );
    }
    if upgrade {
        hints.push("核对 service_status、工作区和互联，受派时回复原派工信，结果不明勿重复安装。");
    }
    (!hints.is_empty()).then(|| hints.join(" "))
}

/// Lists and blocking waits return headers only. Desktop inboxes use a separate API.
pub(crate) fn list_headers(db: &Db, session: &str, input: List) -> CliResult<serde_json::Value> {
    Ok(serde_json::to_value(db.mailbox_headers(
        session,
        &input.state,
        input.cursor,
        input.limit,
    )?)?)
}

pub(crate) fn read_with_context(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    message_id: &str,
) -> CliResult<serde_json::Value> {
    use serde_json::json;
    let mut message = db.mailbox_read_with_sender(session, message_id)?;
    let address = message.sender_session_id.as_str();
    let mut authority = match (message.peer_id.as_deref(), address) {
        (Some(peer), address) => {
            message.sender = None;
            match address
                .strip_prefix("peer:")
                .and_then(|s| s.split_once(':'))
            {
                Some((link, remote))
                    if link == peer
                        && [link, remote]
                            .iter()
                            .all(|id| crate::storage::mailbox::require_id(id).is_ok()) =>
                {
                    json!({"kind":"remote_session","link_id":link,"remote_session_id":remote,"address":address})
                }
                _ => json!({"kind":"unavailable"}),
            }
        }
        (None, "system") => json!({"kind":"workspace"}),
        (None, id) => {
            let access = crate::cli::access::Access::load(db, home, session);
            if !access.as_ref().is_ok_and(|scope| scope.session_read(id)) {
                message.sender = None;
            }
            let agent = crate::agent::session_agent_id(db, id)?;
            match agent {
                Some(agent) => json!({"kind":"agent","session_id":id,"agent_id":agent}),
                None => json!({"kind":"session","session_id":id}),
            }
        }
    };
    let verified_sender = matches!(
        authority["kind"].as_str(),
        Some("session" | "agent" | "remote_session")
    );
    let instruction =
        verified_sender && message.dispatch_id.is_some() && message.reply_to.is_none();
    let actionable = db.confirm_mailbox_read(&mut message, instruction)?;
    if verified_sender {
        if let Some(dispatch) = &message.dispatch_id {
            authority["dispatch_id"] = json!(dispatch);
            if instruction {
                authority["actionable"] = json!(actionable);
            }
        }
    }
    let mut value = serde_json::to_value(&message)?;
    if let Some(contact) = message
        .peer_id
        .as_ref()
        .and_then(|_| crate::remote::peers::sender_contact(home, &message.sender_session_id))
    {
        value["remote_contact"] = contact;
    }
    if let Some(hint) = action_hint(
        std::iter::once(&message.fields),
        message.reply_required && !message.replied && (!instruction || actionable),
        instruction,
    ) {
        value["hint"] = json!(hint);
    }
    value["sender_authority"] = authority;
    Ok(value)
}

fn local_sent(
    result: crate::error::Result<(serde_json::Value, bool)>,
    on_sent: impl FnOnce(),
) -> CliResult<serde_json::Value> {
    let (receipt, fresh) = result?;
    if fresh {
        on_sent();
    }
    Ok(receipt)
}

pub(crate) fn send_as(
    db: &Db,
    home: &NoEndingHome,
    sender: &str,
    p: Send,
    request_id: Option<&str>,
    on_sent: impl FnOnce(),
) -> CliResult<serde_json::Value> {
    let payload = serde_json::to_vec(&Command::MailboxSend(p.clone()))?;
    if p.to.starts_with("peer:") {
        let event = request_id
            .map(|id| receipts::mail_event(sender, id))
            .transpose()?;
        let send = || {
            crate::remote::peers::enqueue_with_event(
                db,
                home,
                sender,
                &p.to,
                &p.message,
                crate::remote::peers::Outgoing::Instruction {
                    reply_required: p.reply_required,
                },
                event.as_deref(),
            )
        };
        return match request_id {
            Some(id) => receipts::execute_for(db, home, id, Some(sender), &payload, send),
            None => send(),
        };
    }
    let send = |event: Option<&str>| {
        local_sent(
            db.mailbox_local(
                sender,
                LocalTarget::Session(&p.to, p.reply_required),
                &p.message,
                event,
            ),
            on_sent,
        )
    };
    match request_id {
        Some(id) => {
            receipts::execute_mail(db, home, id, sender, &payload, |event| send(Some(event)))
        }
        None => send(None),
    }
}

/// Resolve the return address inside the request receipt. Delivery always
/// rechecks the original letter and never trusts a caller-provided address.
pub(crate) fn reply_as(
    db: &Db,
    home: &NoEndingHome,
    current: &str,
    p: Reply,
    request_id: Option<&str>,
    on_sent: impl FnOnce(),
) -> CliResult<serde_json::Value> {
    deliver_reply(db, home, current, p, None, request_id, on_sent)
}

fn deliver_reply(
    db: &Db,
    home: &NoEndingHome,
    current: &str,
    p: Reply,
    feedback: Option<Feedback>,
    request_id: Option<&str>,
    on_sent: impl FnOnce(),
) -> CliResult<serde_json::Value> {
    let mut payload = serde_json::to_value(Command::MailboxReply(p.clone()))?;
    if let Some(kind) = feedback {
        payload["report"] = serde_json::json!(kind);
    }
    let payload = serde_json::to_vec(&payload)?;
    if db.mailbox_is_peer(current, &p.reply_to)? {
        let event = request_id
            .map(|id| receipts::mail_event(current, id))
            .transpose()?;
        let reply = || {
            let original = db.mailbox_read(current, &p.reply_to)?;
            let invalid = || CliError::new("invalid_arguments", "原信没有有效的互联回信地址");
            let peer = original.peer_id.as_deref().ok_or_else(invalid)?;
            let address = original.sender_session_id.as_str();
            if !address
                .strip_prefix("peer:")
                .and_then(|s| s.split_once(':'))
                .is_some_and(|(link, _)| link == peer)
            {
                return Err(invalid());
            }
            let receipt = crate::remote::peers::enqueue_with_event(
                db,
                home,
                current,
                address,
                &p.message,
                crate::remote::peers::Outgoing::Reply(&p.reply_to, feedback, p.reply_required),
                event.as_deref(),
            )?;
            if original.dispatch_id.is_some() && original.reply_to.is_none() {
                db.write().execute("UPDATE dispatches SET delivery='delivered',confirmed_at=coalesce(confirmed_at,?3),updated_at=?3 WHERE task_id IS NULL AND active=1 AND message_id=?1 AND target_session_id=?2 AND attempted_at IS NOT NULL",rusqlite::params![p.reply_to,current,crate::storage::now()])?;
            }
            Ok(receipt)
        };
        return match request_id {
            Some(id) => receipts::execute_for(db, home, id, Some(current), &payload, reply),
            None => reply(),
        };
    }
    let reply = |event: Option<&str>| {
        local_sent(
            db.mailbox_local(
                current,
                LocalTarget::Reply(&p.reply_to, feedback, p.reply_required),
                &p.message,
                event,
            ),
            on_sent,
        )
    };
    match request_id {
        Some(id) => {
            receipts::execute_mail(db, home, id, current, &payload, |event| reply(Some(event)))
        }
        None => reply(None),
    }
}

type WaitPage = crate::storage::mailbox::MailboxPage<crate::storage::mailbox::MailboxHeader>;
const WAIT_POLL: std::time::Duration = std::time::Duration::from_millis(250);
pub(crate) fn wait(
    db: &Db,
    session: &str,
    p: Wait,
    authorize: impl Fn() -> CliResult<()>,
) -> CliResult<serde_json::Value> {
    if !(1..=100).contains(&p.limit) {
        return Err(CliError::new("invalid_arguments", "limit 需在 1～100 之间"));
    }
    let deadline = p
        .timeout_seconds
        .map(|s| {
            std::time::Instant::now()
                .checked_add(std::time::Duration::from_secs(s))
                .ok_or_else(|| CliError::new("invalid_arguments", "timeout 超出可等待范围"))
        })
        .transpose()?;
    let mut fetch = || {
        authorize()?;
        db.mailbox_headers(session, "unread", None, p.limit)
            .map_err(CliError::from)
    };
    wait_loop(db, session, deadline, &mut fetch)
}
fn wait_loop(
    db: &Db,
    session: &str,
    deadline: Option<std::time::Instant>,
    fetch: &mut dyn FnMut() -> CliResult<WaitPage>,
) -> CliResult<serde_json::Value> {
    loop {
        crate::platform::cancellation::check().map_err(CliError::from)?;
        let (alive, unread) = db.mailbox_wait_probe(session)?;
        if !alive {
            return Err(recipient_deleted(session));
        }
        let expired = deadline.is_some_and(|d| std::time::Instant::now() >= d);
        if unread > 0 || expired {
            // The same page contract as mailbox_list; wait only decides when to fetch it.
            let page = match fetch() {
                Ok(page) => page,
                Err(error) => {
                    if !db.mailbox_wait_probe(session)?.0 {
                        return Err(recipient_deleted(session));
                    }
                    return Err(error);
                }
            };
            if !page.items.is_empty() {
                return Ok(wait_value("messages", &page));
            }
            if expired {
                return Ok(wait_value("timeout", &page));
            }
            // The batch was read or deleted elsewhere between the probe and the
            // fetch; that is not a timeout, so keep waiting.
        }
        std::thread::sleep(WAIT_POLL);
    }
}
fn recipient_deleted(session: &str) -> CliError {
    CliError::new(
        "not_found",
        format!("session {session} 不存在或已删除，等待结束"),
    )
}
fn wait_value(status: &str, page: &WaitPage) -> serde_json::Value {
    serde_json::json!({
        "status":status,
        "items":page.items,
        "total":page.total,
        "unread":page.unread,
        "next_cursor":page.next_cursor,
    })
}
#[cfg(test)]
mod wait_tests {
    use super::*;
    use crate::storage::mailbox::MailboxPage;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct TempDb(std::path::PathBuf, Option<Db>);
    impl TempDb {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("ne-wait-{}", crate::storage::new_id()));
            let db = Db::open(&root.join("noending.db")).unwrap();
            db.write()
                .execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('a','codex','na','jsonl','/a')")
                .unwrap();
            Self(root, Some(db))
        }
        fn db(&self) -> &Db {
            self.1.as_ref().unwrap()
        }
    }
    impl Drop for TempDb {
        fn drop(&mut self) {
            drop(self.1.take());
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    #[test]
    fn opening_one_revision_is_idempotent_and_never_marks_a_later_edit() {
        let t = TempDb::new();
        let db = t.db();
        let mut stale = db.mailbox_send("a", None, "before").unwrap();
        let mut opened = db
            .mailbox_edit("a", &stale.id, stale.revision, "after")
            .unwrap();
        assert!(db.confirm_mailbox_read(&mut stale, false).is_err());
        assert_eq!(db.mailbox_unread("a").unwrap(), 1);
        let mut concurrent = opened.clone();
        db.confirm_mailbox_read(&mut opened, false).unwrap();
        db.confirm_mailbox_read(&mut concurrent, false).unwrap();
        assert_eq!(concurrent.read_at, opened.read_at);
        assert_eq!(concurrent.revision, opened.revision);
        assert!(opened.read_at.is_some());
        assert_eq!(db.mailbox_unread("a").unwrap(), 0);
        db.mailbox_mark("a", &opened.id, opened.revision, false)
            .unwrap();
        assert!(db.confirm_mailbox_read(&mut stale, false).is_err());
        assert_eq!(db.mailbox_unread("a").unwrap(), 1);
    }

    #[test]
    fn local_mail_recovers_after_commit_before_receipt_sync_without_a_second_wake() {
        let mut t = TempDb::new();
        let home = NoEndingHome::new(t.0.canonicalize().unwrap().to_str().unwrap(), None).unwrap();
        t.db().write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('b','codex','nb','jsonl','/b')").unwrap();
        let send = Send {
            reply_required: true,
            to: "b".into(),
            message: "body".into(),
        };
        let original = send_as(t.db(), &home, "a", send.clone(), Some("test"), || {}).unwrap();
        let reply = Reply {
            reply_required: false,
            reply_to: original["message_id"].as_str().unwrap().into(),
            message: "feedback".into(),
        };
        let response = reply_as(t.db(), &home, "b", reply.clone(), Some("test"), || {}).unwrap();
        for (actor, recipient, receipt) in [("a", "b", &original), ("b", "a", &response)] {
            let key = receipts::mail_event(actor, "test").unwrap();
            assert!(t
                .db()
                .mailbox_request_receipt(recipient, &key)
                .unwrap()
                .is_none());
            t.db()
                .mailbox_delete(recipient, receipt["message_id"].as_str().unwrap(), 1)
                .unwrap();
        }
        drop(t.1.take());
        t.1 = Some(Db::open(&t.0.join("noending.db")).unwrap());
        for actor in ["a", "b"] {
            assert_eq!(
                receipts::show_for(t.db(), &home, "test", actor).unwrap()["status"],
                "completed"
            );
        }
        let wake = AtomicBool::new(false);
        let notify = || wake.store(true, Ordering::SeqCst);
        assert_eq!(
            send_as(t.db(), &home, "a", send, Some("test"), notify).unwrap(),
            original
        );
        assert_eq!(
            reply_as(t.db(), &home, "b", reply.clone(), Some("test"), notify).unwrap(),
            response
        );
        let changed = Reply {
            message: "changed".into(),
            ..reply
        };
        assert_eq!(
            reply_as(t.db(), &home, "b", changed, Some("test"), notify)
                .unwrap_err()
                .code,
            "request_conflict"
        );
        assert!(!wake.load(Ordering::SeqCst));
        assert!(t.db().mailbox_arrivals(0).unwrap().is_empty());
    }

    #[test]
    fn wait_keeps_waiting_when_the_batch_disappears_before_fetch_and_returns_only_real_mail() {
        let t = TempDb::new();
        let mail = t.db().mailbox_send("a", None, "稍纵即逝").unwrap();
        let deliver = AtomicBool::new(false);
        let mut fetch = || {
            if deliver.load(Ordering::SeqCst) {
                Ok(t.db().mailbox_headers("a", "unread", None, 1).unwrap())
            } else {
                // The probe reported the unread message, but the page came back
                // empty because it was consumed elsewhere in between.
                Ok(MailboxPage {
                    items: vec![],
                    total: 1,
                    unread: 1,
                    next_cursor: None,
                })
            }
        };
        std::thread::scope(|s| {
            let handle = s.spawn(|| wait_loop(t.db(), "a", None, &mut fetch));
            std::thread::sleep(std::time::Duration::from_millis(800));
            assert!(
                !handle.is_finished(),
                "an empty fetched batch must keep waiting instead of returning"
            );
            deliver.store(true, Ordering::SeqCst);
            let value = handle.join().unwrap().unwrap();
            assert_eq!(value["status"], "messages");
            assert_eq!(value["items"][0]["id"], mail.id);
            assert!(value["items"][0].get("body").is_none());
        });
    }
    #[test]
    fn wait_returns_timeout_only_after_the_deadline_has_actually_passed() {
        let t = TempDb::new();
        t.db().mailbox_send("a", None, "到期").unwrap();
        let mut fetch = || {
            Ok(MailboxPage {
                items: vec![],
                total: 1,
                unread: 1,
                next_cursor: None,
            })
        };
        let value = wait_loop(t.db(), "a", Some(std::time::Instant::now()), &mut fetch).unwrap();
        assert_eq!(value["status"], "timeout");
    }

    #[test]
    fn wait_reports_not_found_when_the_recipient_is_deleted_between_probe_and_fetch() {
        let t = TempDb::new();
        t.db().mailbox_send("a", None, "删除前到达").unwrap();
        let mut fetch = || {
            t.db()
                .write()
                .execute("DELETE FROM sessions WHERE id='a'", [])
                .unwrap();
            t.db()
                .mailbox_headers("a", "unread", None, 50)
                .map_err(CliError::from)
        };
        let error = wait_loop(t.db(), "a", None, &mut fetch).unwrap_err();
        assert_eq!(error.code, "not_found");
    }
}
