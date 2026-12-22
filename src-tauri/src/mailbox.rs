//! Mailbox data contracts shared by CLI, MCP and desktop. No PTY delivery state.
use crate::{
    cli::{receipts, service::Command, CliError, CliResult},
    storage::{mailbox::LocalTarget, Db},
    workspace::home::NoEndingHome,
};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Optional assertion. Must match the verified session if supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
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
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    /// ID of a letter in the verified session's own inbox.
    pub message_id: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Send {
    /// A local NoEnding session ID, or an exact address from mailbox_peers.
    pub session: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    /// Optional assertion. Must match the verified session if supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub message_id: String,
    pub revision: i64,
    pub state: String,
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

/// Resolve appointments at read time so recipients can evaluate a request against
/// the current division of work. Local mail includes user letters and room invites.
/// Only the single-message read supplies the body and current sender authority.
/// Desktop inboxes and blocking waits retain their full-message contract.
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
    // A first-turn tool call may race the dispatch worker binding its terminal.
    // Never infer identity from the number in the prompt; retry the same scoped
    // inbox read briefly, only for an in-flight automatic launch.
    let mut message = match db.mailbox_read_with_sender(session, message_id) {
        Ok(mail) => mail,
        Err(error) => {
            if !db.read().query_row("SELECT EXISTS(SELECT 1 FROM dispatches d JOIN dispatch_control k ON d.id=k.dispatch_id WHERE d.message_id=? AND d.active=1 AND d.target_session_id='' AND d.delivery='sending' AND k.automatic=1)",[message_id],|r|r.get::<_,bool>(0))?{return Err(error.into())}
            let mut found = None;
            for _ in 0..25 {
                std::thread::sleep(std::time::Duration::from_millis(120));
                if let Ok(mail) = db.mailbox_read_with_sender(session, message_id) {
                    found = Some(mail);
                    break;
                }
            }
            found.ok_or(error)?
        }
    };
    let mut authority = match message.sender_session_id.as_deref() {
        // A remote origin is asserted by the authenticated transport, never
        // inferred from a message ID, title or body.
        address if matches!(message.origin.as_str(), "remote_user" | "remote_session") => {
            message.sender = None;
            match (message.peer_id.as_deref(), address) {
                (Some(peer), Some(address)) => {
                    match address
                        .strip_prefix("peer:")
                        .and_then(|s| s.split_once(':'))
                    {
                        Some((link, remote))
                            if link == peer
                                && [link, remote]
                                    .iter()
                                    .all(|s| crate::storage::mailbox::require_id(s).is_ok()) =>
                        {
                            json!({"kind":message.origin,"link_id":link,"remote_session_id":remote,"address":address})
                        }
                        _ => json!({"kind":"unavailable"}),
                    }
                }
                (None, None) if message.origin == "remote_user" => json!({"kind":"remote_user"}),
                _ => json!({"kind":"unavailable"}),
            }
        }
        Some("noending:dispatch") if message.origin == "local" => {
            json!({"kind":"workspace","message_kind":"dispatch_alert"})
        }
        None => json!({"kind":"workspace"}),
        Some(id) => {
            let access = crate::cli::access::Access::load(db, home, session);
            if !access.as_ref().is_ok_and(|scope| scope.session_read(id)) {
                message.sender = None;
            }
            let agent = crate::agent::session_agent_id(db, id)?;
            let mut info = match agent {
                Some(agent) => json!({"kind":"agent","session_id":id,"agent_id":agent}),
                None => json!({"kind":"session","session_id":id}),
            };
            if let Some(dispatch) = &message.dispatch_id {
                info["dispatch_id"] = json!(dispatch);
                if message.reply_to.is_none() {
                    info["actionable"] = json!(crate::workspace::dispatch::actionable(
                        &db.read(),
                        session,
                        message_id
                    )?);
                }
                info["message_kind"] = json!(if message.reply_to.is_some() {
                    "feedback"
                } else {
                    "instruction"
                });
            }
            info
        }
    };
    if authority["kind"] == "remote_session" {
        if let Some(dispatch) = &message.dispatch_id {
            authority["dispatch_id"] = json!(dispatch);
            if message.reply_to.is_none() {
                authority["message_kind"] = json!("instruction");
                authority["actionable"] = json!(crate::workspace::dispatch::actionable(
                    &db.read(),
                    session,
                    message_id
                )?);
            } else {
                authority["message_kind"] = json!("feedback");
            }
        }
    }
    if authority["actionable"] == true && authority["message_kind"] == "instruction" {
        authority["actionable"] = json!(crate::workspace::dispatch::automatic::acknowledge(
            db, session, message_id
        )?);
    }
    let mut value = serde_json::to_value(&message)?;
    if let Some(contact) = message
        .sender_session_id
        .as_deref()
        .filter(|_| message.peer_id.is_some())
        .and_then(|s| crate::remote::peers::sender_contact(home, s))
    {
        value["remote_contact"] = contact;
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
    if p.session.starts_with("peer:") {
        let send =
            || crate::remote::peers::enqueue(db, home, sender, &p.session, &p.message, false);
        return match request_id {
            Some(id) => receipts::execute_for(home, id, Some(sender), &payload, send),
            None => send(),
        };
    }
    let send = |event: Option<&str>| {
        local_sent(
            db.mailbox_local(sender, LocalTarget::Session(&p.session), &p.message, event),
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
    let payload = serde_json::to_vec(&Command::MailboxReply(p.clone()))?;
    if db.mailbox_is_peer(current, &p.message_id)? {
        let reply = || {
            let original = db.mailbox_read(current, &p.message_id)?;
            let invalid = || CliError::new("invalid_arguments", "原信没有有效的互联回信地址");
            let peer = original.peer_id.as_deref().ok_or_else(invalid)?;
            let address = original
                .sender_session_id
                .as_deref()
                .filter(|address| {
                    address
                        .strip_prefix("peer:")
                        .and_then(|s| s.split_once(':'))
                        .is_some_and(|(link, _)| link == peer)
                })
                .ok_or_else(invalid)?;
            let remote = original.remote_id.as_deref().ok_or_else(invalid)?;
            let receipt = crate::remote::peers::enqueue_reply(
                db, home, current, address, &p.message, remote,
            )?;
            if original.dispatch_id.is_some() && original.reply_to.is_none() {
                db.write().execute("UPDATE dispatches SET delivery='delivered',confirmed_at=coalesce(confirmed_at,?3),feedback='replied',updated_at=?3 WHERE task_id IS NULL AND active=1 AND message_id=?1 AND target_session_id=?2 AND attempted_at IS NOT NULL",rusqlite::params![p.message_id,current,crate::storage::now()])?;
            }
            Ok(receipt)
        };
        return match request_id {
            Some(id) => receipts::execute_for(home, id, Some(current), &payload, reply),
            None => reply(),
        };
    }
    let reply = |event: Option<&str>| {
        local_sent(
            db.mailbox_local(
                current,
                LocalTarget::Reply(&p.message_id),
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

pub(crate) fn mark_as(
    db: &Db,
    home: &NoEndingHome,
    current: &str,
    mut p: Mark,
    request_id: Option<&str>,
) -> CliResult<serde_json::Value> {
    if let Some(claim) = p.session.as_deref() {
        require_session(current, claim)?;
    }
    // The same request must replay across explicit and implicit session IDs.
    p.session = Some(current.into());
    let read = match p.state.as_str() {
        "read" => true,
        "unread" => false,
        _ => {
            return Err(CliError::new(
                "invalid_arguments",
                "state 只能为 read 或 unread",
            ))
        }
    };
    let mark = || {
        let m = db.mailbox_mark(current, &p.message_id, p.revision, read)?;
        Ok(serde_json::json!({"message_id":m.id,"revision":m.revision,"read_at":m.read_at}))
    };
    if let Some(id) = request_id {
        let payload = serde_json::to_vec(&Command::MailboxMark(p.clone()))?;
        receipts::execute_for(home, id, Some(current), &payload, mark)
    } else {
        mark()
    }
}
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
        db.mailbox_list(session, "unread", None, p.limit)
            .map_err(CliError::from)
    };
    wait_loop(db, session, deadline, &mut fetch)
}
fn wait_loop(
    db: &Db,
    session: &str,
    deadline: Option<std::time::Instant>,
    fetch: &mut dyn FnMut() -> CliResult<crate::storage::mailbox::MailboxPage>,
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
fn wait_value(status: &str, page: &crate::storage::mailbox::MailboxPage) -> serde_json::Value {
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
    fn local_mail_recovers_after_commit_before_receipt_sync_without_a_second_wake() {
        use sha2::{Digest, Sha256};
        use std::fs;
        let mut t = TempDb::new();
        let home = NoEndingHome::new(t.0.canonicalize().unwrap().to_str().unwrap(), None).unwrap();
        t.db().write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('b','codex','nb','jsonl','/b')").unwrap();
        let send = Send {
            session: "b".into(),
            message: "body".into(),
        };
        let original = send_as(t.db(), &home, "a", send.clone(), Some("test"), || {}).unwrap();
        let reply = Reply {
            message_id: original["message_id"].as_str().unwrap().into(),
            message: "feedback".into(),
        };
        let response = reply_as(t.db(), &home, "b", reply.clone(), Some("test"), || {}).unwrap();
        for (actor, recipient, receipt) in [("a", "b", &original), ("b", "a", &response)] {
            let path = home
                .runtime_dir
                .join("cli-requests/sessions")
                .join(format!("{:x}", Sha256::digest(actor.as_bytes())))
                .join(format!("{:x}.json", Sha256::digest(b"test")));
            let mut file: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            file["result"] = serde_json::Value::Null;
            // Restore the pre-commit snapshot using a fresh inode. Other
            // tests may still have an inherited lock while spawning a PTY.
            let snapshot = path.with_extension("incomplete");
            fs::write(&snapshot, serde_json::to_vec(&file).unwrap()).unwrap();
            fs::rename(snapshot, path).unwrap();
            let key = file["mail_event"].as_str().unwrap();
            assert!(t
                .db()
                .mailbox_request_receipt(recipient, key)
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
                let message = t.db().mailbox_read("a", &mail.id).unwrap();
                Ok(MailboxPage {
                    items: vec![message],
                    total: 1,
                    unread: 1,
                    next_cursor: None,
                })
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
            assert_eq!(value["items"][0]["body"], "稍纵即逝");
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
                .mailbox_list("a", "unread", None, 50)
                .map_err(CliError::from)
        };
        let error = wait_loop(t.db(), "a", None, &mut fetch).unwrap_err();
        assert_eq!(error.code, "not_found");
    }
}
