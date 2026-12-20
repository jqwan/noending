//! Mailbox data contracts shared by CLI, MCP and desktop. No PTY delivery state.
use crate::{
    cli::{receipts, service::Command, CliError, CliResult},
    storage::Db,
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
    /// Optional local task for checking the sender's current coordination scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Optional item belonging to task_id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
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
    let mut message = db.mailbox_read_with_sender(session, message_id)?;
    let authority = match message.sender_session_id.as_deref() {
        // Keep the link-scoped return address intact. Neither a sender's role
        // nor a user signing a letter in another Home has local authority.
        address
            if message.id.starts_with("peer:")
                || address.is_some_and(|s| s.starts_with("peer:")) =>
        {
            message.sender = None;
            match address
                .and_then(|s| s.strip_prefix("peer:"))
                .and_then(|s| s.split_once(':'))
            {
                Some((link, remote))
                    if [link, remote].iter().all(|s| {
                        uuid::Uuid::parse_str(s)
                            .is_ok_and(|id| !id.is_nil() && id.to_string() == *s)
                    }) =>
                {
                    json!({
                        "kind": if message.id.starts_with("peer:user:") {"remote_user"} else {"remote_session"},
                        "link_id":link, "remote_session_id":remote, "address":address,
                        "current_positions":[]
                    })
                }
                _ => json!({"kind":"unavailable"}),
            }
        }
        None => json!({"kind":"workspace"}),
        Some(id) => {
            let access = crate::cli::access::Access::load(db, home, session);
            if !access.as_ref().is_ok_and(|scope| scope.session_read(id)) {
                message.sender = None;
            }
            access
                .and_then(|scope| sender_authority(db, home, id, &scope, &message.id))
                .unwrap_or_else(|_| json!({"kind":"unavailable", "session_id":id}))
        }
    };
    let mut value = serde_json::to_value(&message)?;
    if let Some(contact) = message
        .sender_session_id
        .as_deref()
        .filter(|s| s.starts_with("peer:"))
        .and_then(|s| crate::remote::peers::sender_contact(home, s))
    {
        value["remote_contact"] = contact;
    }
    value["sender_authority"] = authority;
    Ok(value)
}

// As with peer: and collaboration-invite:, only the local writer mints these
// opaque message IDs. No parsing of user-controlled prose or persisted roles.
pub(crate) fn reference(id: &str) -> Option<(&str, Option<&str>)> {
    let (_, rest) = id.strip_prefix("assignment:")?.split_once(':')?;
    let (task, item) = rest.split_once(':')?;
    Some((task, (!item.is_empty()).then_some(item)))
}

pub(crate) fn valid_reference(
    conn: &rusqlite::Connection,
    actor: &str,
    task: &str,
    item: Option<&str>,
) -> crate::error::Result<bool> {
    let valid = |s: &str| !s.is_empty() && !s.contains(':');
    if !valid(task) || !crate::workspace::task_items::can_execute(conn, task, actor)? {
        return Ok(false);
    }
    match item {
        Some(id) if valid(id) => Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_items WHERE task_id=?1 AND id=?2)",
            [task, id],
            |r| r.get(0),
        )?),
        Some(_) => Ok(false),
        None => Ok(true),
    }
}

fn assignment(
    db: &Db,
    team: &crate::agent::Team,
    sender: Option<uuid::Uuid>,
    recipient: &crate::cli::access::Access,
    member: bool,
    task: &str,
    item: Option<&str>,
) -> CliResult<serde_json::Value> {
    use crate::agent::TeamPositionKind::*;
    use serde_json::json;
    let mut result = json!({"task_id":task,"item_id":item,"scope":"request"});
    let Some(agent) = sender else {
        return Ok(result);
    };
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    if !valid_reference(&tx, &recipient.session, task, item)? {
        return Ok(result);
    }
    let projects = crate::storage::workstream_projects::project_ids_for_workstream(&tx, task)?;
    let eligible = |id: &String| {
        member || (recipient.agent_id.is_none() && recipient.own_project.as_ref() == Some(id))
    };
    if !member && !projects.iter().any(eligible) {
        return Ok(result);
    }
    let holds = |kind, target: Option<&str>| {
        team.positions.iter().any(|p| {
            p.kind == kind && p.target_id.as_deref() == target && p.members.contains(&agent)
        })
    };
    let whole = if holds(Chief, None) {
        Some("chief")
    } else if holds(TaskLead, Some(task)) {
        Some("task_lead")
    } else {
        None
    };
    if let Some(role) = whole {
        result["scope"] = json!("task");
        result["role"] = json!(role);
        return Ok(result);
    }
    let covered: Vec<_> = projects
        .iter()
        .filter(|id| eligible(id) && holds(ProjectLead, Some(id)))
        .collect();
    if !covered.is_empty() {
        let has_lead = team.positions.iter().any(|p| {
            p.kind == TaskLead && p.target_id.as_deref() == Some(task) && !p.members.is_empty()
        });
        result["role"] = json!("project_lead");
        result["scope"] = json!(if !has_lead && covered.len() == projects.len() {
            "task"
        } else {
            "project"
        });
        result["project_ids"] = json!(covered);
    }
    Ok(result)
}

fn sender_authority(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    recipient: &crate::cli::access::Access,
    message_id: &str,
) -> CliResult<serde_json::Value> {
    use serde_json::json;
    let Some(agent) = crate::agent::session_agent_id(db, session)? else {
        let mut info = json!({"kind":"session","session_id":session,"current_positions":[]});
        if let Some((task, item)) = reference(message_id) {
            info["assignment"] = json!({"task_id":task,"item_id":item,"scope":"request"});
        }
        return Ok(info);
    };
    let team = crate::agent::list_teams(db, home)?
        .teams
        .into_iter()
        .next()
        .ok_or_else(|| crate::error::other("无法读取工作区团队"))?;
    let sender = db
        .get_session(session)?
        .ok_or_else(crate::cli::access::denied)?;
    let active = crate::agent::position_authority_active(db, &sender, agent)?;
    let positions: Vec<_> = team
        .positions
        .iter()
        .filter(|position| active && position.members.contains(&agent))
        .filter(|position| crate::cli::team::position_visible(recipient, position))
        .map(|position| {
            json!({
                "position_id":position.role.version.id,
                "kind":position.kind,
                "target_id":position.target_id,
                "name":position.role.content.name,
                "description":position.role.content.description,
                "prompt":position.role.content.prompt,
            })
        })
        .collect();
    let member = if let Some(id) = recipient.agent_id {
        team.member_ids.contains(&id)
            && crate::agent::position_authority_active(
                db,
                &db.get_session(&recipient.session)?
                    .ok_or_else(crate::cli::access::denied)?,
                id,
            )?
    } else {
        false
    };
    let mut result = json!({"kind":"agent","session_id":session,"agent_id":agent,
              "current_positions":positions,"labels":team.content.labels,"team_guidelines":team.content.guidelines,
              "recipient_member":member});
    if let Some((task, item)) = reference(message_id) {
        result["assignment"] = assignment(
            db,
            &team,
            active.then_some(agent),
            recipient,
            member,
            task,
            item,
        )?;
    }
    Ok(result)
}

pub(crate) fn send_as(
    db: &Db,
    home: &NoEndingHome,
    sender: &str,
    p: Send,
    request_id: Option<&str>,
    on_sent: impl FnOnce(),
) -> CliResult<serde_json::Value> {
    let send = || {
        if p.session.starts_with("peer:") {
            if p.task_id.is_some() || p.item_id.is_some() {
                return Err(CliError::new(
                    "invalid_arguments",
                    "本机任务交办仅适用于本地信箱",
                ));
            }
            // Keep the same request receipt as local mail. No local wake or
            // local-ID fallback, even when the link is offline or revoked.
            return crate::remote::peers::enqueue(db, home, sender, &p.session, &p.message, false);
        }
        let m = db.mailbox_send_scoped(
            &p.session,
            Some(sender),
            &p.message,
            p.task_id.as_deref(),
            p.item_id.as_deref(),
        )?;
        on_sent();
        Ok(
            serde_json::json!({"message_id":m.id,"session":m.recipient_session_id,"created_at":m.created_at}),
        )
    };
    if let Some(id) = request_id {
        let payload = serde_json::to_vec(&Command::MailboxSend(p.clone()))?;
        receipts::execute_for(home, id, Some(sender), &payload, send)
    } else {
        send()
    }
}

/// Resolve the return address inside the request receipt. A retry replays the
/// original result even if the conversation or its remote grant has since gone.
pub(crate) fn reply_as(
    db: &Db,
    home: &NoEndingHome,
    current: &str,
    p: Reply,
    request_id: Option<&str>,
    on_sent: impl FnOnce(),
) -> CliResult<serde_json::Value> {
    let reply = || {
        if let Some(remote) = p.message_id.strip_prefix("peer:") {
            let original = db.mailbox_read(current, &p.message_id)?;
            let link = remote
                .strip_prefix("user:")
                .unwrap_or(remote)
                .split(':')
                .next();
            let address = original
                .sender_session_id
                .as_deref()
                .filter(|s| {
                    s.strip_prefix("peer:")
                        .and_then(|a| a.split_once(':'))
                        .map(|(l, _)| l)
                        == link
                })
                .ok_or_else(|| CliError::new("invalid_arguments", "原信没有有效的互联回信地址"))?;
            // Retain the entire scoped address. enqueue checks the current
            // grant and contact before writing, with no local fallback.
            return crate::remote::peers::enqueue(db, home, current, address, &p.message, false);
        }
        let m = db.mailbox_reply_local(current, &p.message_id, &p.message)?;
        on_sent();
        Ok(
            serde_json::json!({"message_id":m.id,"session":m.recipient_session_id,"created_at":m.created_at}),
        )
    };
    if let Some(id) = request_id {
        let payload = serde_json::to_vec(&Command::MailboxReply(p.clone()))?;
        receipts::execute_for(home, id, Some(current), &payload, reply)
    } else {
        reply()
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
