//! Persistent inboxes are separate from ingested conversation history.
use super::{new_id, now, Db};
use crate::error::{other, Result};
use crate::mailbox::Feedback;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailboxSender {
    pub title: Option<String>,
    pub agent: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailboxMessage {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
    pub id: String,
    pub recipient_session_id: String,
    /// None is the desktop user; MCP must always provide a valid Session.
    pub sender_session_id: Option<String>,
    /// Desktop read projection; never persisted as a copy of Session metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<MailboxSender>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    /// True only on an original work order with a committed local reply.
    #[serde(default)]
    pub dispatch_answered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub origin: String,
    #[serde(skip)]
    pub(crate) peer_id: Option<String>,
    #[serde(skip)]
    pub(crate) remote_id: Option<String>,
    pub body: String,
    pub created_at: String,
    pub read_at: Option<String>,
    pub revision: i64,
}
#[derive(Debug, Clone, Serialize)]
pub struct MailboxPage<T = MailboxMessage> {
    pub items: Vec<T>,
    /// All visible letters, including work orders already answered.
    pub total: i64,
    /// Letters still awaiting attention. Answering does not change read_at.
    pub unread: i64,
    pub next_cursor: Option<i64>,
}
#[derive(Serialize)]
pub(crate) struct MailboxHeader {
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    feedback: Option<String>,
    id: String,
    sender_session_id: Option<String>,
    created_at: String,
    read_at: Option<String>,
    revision: i64,
    dispatch_answered: bool,
}

const MESSAGE_COLUMNS: &str =
    "id,recipient_session_id,sender_session_id,body,created_at,read_at,revision,dispatch_id,reply_to,origin,peer_id,remote_id,dispatch_answered,kind,feedback";

// Only suppress the original. Its replies carry the same dispatch_id but
// remain normal incoming mail for the sender. A committed reply still counts
// while its link awaits repair, and after the round has ended or changed hands.
const INBOX: &str = "(SELECT m.*, (m.dispatch_id IS NOT NULL AND EXISTS (
    SELECT 1 FROM dispatches d WHERE d.message_id=m.id AND (
        (d.task_id IS NULL AND d.feedback IN ('replied','ended')) OR
        EXISTS (SELECT 1 FROM dispatch_replies r WHERE r.dispatch_id=d.id)
        OR EXISTS (SELECT 1 FROM dispatch_reconcile q WHERE q.original_id=d.message_id)
    )
)) AS dispatch_answered FROM visible_mailbox_messages m) AS inbox";
// Reopening a session and processing new arrivals must use the same filter.
// Replies are normal arrivals even though they have a dispatch_id.
const REMINDABLE: &str = "m.kind!='instruction'";
const UNREAD: &str = "read_at IS NULL AND NOT dispatch_answered";

struct Projection<T> {
    columns: &'static str,
    decode: fn(&Row<'_>) -> rusqlite::Result<T>,
    enrich: fn(&Connection, &mut [T]) -> Result<()>,
}

const MESSAGES: Projection<MailboxMessage> = Projection {
    columns: MESSAGE_COLUMNS,
    decode: |r| row_at(r, 1),
    enrich: |_, _| Ok(()),
};

const HEADERS: Projection<MailboxHeader> = Projection {
    columns: "id,sender_session_id,created_at,read_at,revision,dispatch_answered,kind,feedback",
    decode: |r| {
        Ok(MailboxHeader {
            id: r.get(1)?,
            sender_session_id: r.get(2)?,
            created_at: r.get(3)?,
            read_at: r.get(4)?,
            revision: r.get(5)?,
            dispatch_answered: r.get(6)?,
            kind: r.get(7)?,
            feedback: r.get(8)?,
        })
    },
    enrich: |_, _| Ok(()),
};

fn row_at(r: &Row<'_>, offset: usize) -> rusqlite::Result<MailboxMessage> {
    Ok(MailboxMessage {
        id: r.get(offset)?,
        origin: r.get(offset + 9)?,
        peer_id: r.get(offset + 10)?,
        remote_id: r.get(offset + 11)?,
        recipient_session_id: r.get(offset + 1)?,
        sender_session_id: r.get(offset + 2)?,
        sender: None,
        body: r.get(offset + 3)?,
        created_at: r.get(offset + 4)?,
        read_at: r.get(offset + 5)?,
        revision: r.get(offset + 6)?,
        dispatch_id: r.get(offset + 7)?,
        dispatch_answered: r.get(offset + 12)?,
        kind: r.get(offset + 13)?,
        feedback: r.get(offset + 14)?,
        reply_to: r.get(offset + 8)?,
    })
}
fn row(r: &Row<'_>) -> rusqlite::Result<MailboxMessage> {
    row_at(r, 0)
}
fn require_session(c: &Connection, id: &str) -> Result<()> {
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)",
        [id],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(other("会话不存在"));
    }
    Ok(())
}
fn message(c: &Connection, session: &str, id: &str) -> Result<MailboxMessage> {
    require_id(id)?;
    if let Some(mail) = c
        .query_row(
            &format!(
                "SELECT {MESSAGE_COLUMNS} FROM {INBOX} WHERE recipient_session_id=?1 AND id=?2"
            ),
            params![session, id],
            row,
        )
        .optional()?
    {
        return Ok(mail);
    }
    if !crate::workspace::dispatch::actionable(c, session, id)? {
        return Err(other("信箱消息不存在"));
    }
    Ok(c.query_row(
        "SELECT m.id,m.recipient_session_id,m.sender_session_id,m.body,m.created_at,m.read_at,m.revision,d.id,
                m.reply_to,m.origin,m.peer_id,m.remote_id,0,m.kind,m.feedback
         FROM mailbox_messages m JOIN dispatches d ON d.message_id=m.id
         WHERE m.recipient_session_id=?1 AND m.id=?2 AND d.active=1 AND d.attempted_at IS NOT NULL",
        params![session,id],row)?)
}
fn attach_senders(conn: &Connection, items: &mut [MailboxMessage]) -> Result<()> {
    let ids: BTreeSet<_> = items
        .iter()
        .filter(|m| m.origin == "local")
        .filter_map(|m| m.sender_session_id.as_deref())
        .collect();
    if !ids.is_empty() {
        let placeholders = vec!["?"; ids.len()].join(",");
        let mut lookup = conn.prepare(&format!(
            "SELECT id,title,agent_tool FROM sessions WHERE id IN ({placeholders})"
        ))?;
        let senders = lookup
            .query_map(rusqlite::params_from_iter(ids), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    MailboxSender {
                        title: r.get(1)?,
                        agent: r.get(2)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        for message in items {
            message.sender = message
                .sender_session_id
                .as_ref()
                .and_then(|id| senders.get(id))
                .cloned();
        }
    }
    Ok(())
}

pub(crate) fn insert_message(
    c: &Connection,
    id: &str,
    session: &str,
    sender: Option<&str>,
    body: &str,
) -> Result<()> {
    require_id(id)?;
    c.execute(
        "INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at,origin) VALUES(?1,?2,?3,?4,?5,?6)",
        params![id, session, sender, body, now(), if sender.is_some(){"local"}else{"user"}],
    )?;
    Ok(())
}

pub(crate) fn require_id(id: &str) -> Result<()> {
    if !uuid::Uuid::parse_str(id).is_ok_and(|v| !v.is_nil() && v.to_string() == id) {
        return Err(other("请使用完整的 36 字符信件 UUID"));
    }
    Ok(())
}

// The immutable delivery receipt outlives edits and deletion. Only the digest
// and addressing keys are retained, never a second copy of a private body.
struct Incoming<'a> {
    session: &'a str,
    sender: Option<&'a str>,
    body: &'a str,
    origin: &'a str,
    event: Option<&'a str>,
    peer: Option<&'a str>,
    remote: Option<&'a str>,
    seq: Option<u64>,
    reply: Option<&'a str>,
    feedback: Option<Feedback>,
}
impl<'a> Incoming<'a> {
    fn event(
        session: &'a str,
        sender: Option<&'a str>,
        body: &'a str,
        origin: &'a str,
        event: &'a str,
    ) -> Self {
        Self {
            session,
            sender,
            body,
            origin,
            event: Some(event),
            peer: None,
            remote: None,
            seq: None,
            reply: None,
            feedback: None,
        }
    }
    fn save(&self, c: &Connection, id: &str, keys: &[String]) -> Result<(String, String, bool)> {
        require_id(id)?;
        if c.is_autocommit()
            || keys.is_empty()
            || self.body.trim().is_empty()
            || self.event.is_some_and(|v| v.trim().is_empty())
        {
            return Err(other("信件事件无效"));
        }
        let payload = serde_json::to_vec(&(
            self.session,
            self.sender,
            self.body,
            self.origin,
            self.event,
            self.peer,
            self.remote,
            self.seq,
            self.reply,
            self.feedback,
        ))?;
        let digest = format!("{:x}", Sha256::digest(payload));
        let mut prior = None;
        for k in keys {
            let found = c
                .query_row(
                    "SELECT message_id,created_at,digest FROM mailbox_delivery_receipts WHERE k=?",
                    [k],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((mid, stamp, hash)) = found {
                if hash != digest || prior.as_ref().is_some_and(|(other_id, _)| other_id != &mid) {
                    return Err(other("request_conflict: 投递事件已用于其他信件"));
                }
                prior = Some((mid, stamp));
            }
        }
        if let Some((mid, stamp)) = prior {
            return Ok((mid, stamp, false));
        }
        let stamp = now();
        c.execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at,origin,event_key,peer_id,remote_id,remote_seq,reply_to,feedback)
        VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",params![id,self.session,self.sender,self.body,stamp,self.origin,self.event,self.peer,self.remote,self.seq,self.reply,self.feedback.map(Feedback::as_str)])?;
        for k in keys {
            c.execute("INSERT INTO mailbox_delivery_receipts(k,message_id,digest,created_at,recipient_session_id) VALUES(?,?,?,?,?)",params![k,id,digest,stamp,self.session])?;
        }
        Ok((id.into(), stamp, true))
    }
}

/// Trusted notices are immutable. The occurrence key survives retries even
/// when the receiving process has already read the letter.
pub(crate) fn insert_notice(
    c: &Connection,
    session: &str,
    event_key: &str,
    sender: &str,
    body: &str,
) -> Result<(String, bool)> {
    let kind = match sender {
        "noending:schedule" => "schedule",
        "noending:system" | "noending:dispatch" => "system",
        _ => return Err(other("无效的系统发件人")),
    };
    if body.trim().is_empty() || event_key.trim().is_empty() {
        return Err(other("信件内容或投递编号为空"));
    }
    let id = new_id();
    let inserted=c.execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,kind,origin,event_key,body,created_at)
    VALUES(?,?,?,?,'local',?,?,?) ON CONFLICT(recipient_session_id,event_key) DO NOTHING",
        params![id,session,sender,kind,event_key,body,now()])?;
    if inserted == 1 {
        return Ok((id, true));
    }
    let existing=c.query_row("SELECT id FROM mailbox_messages WHERE recipient_session_id=? AND event_key=? AND sender_session_id=? AND kind=?",params![session,event_key,sender,kind],|r|r.get(0))?;
    Ok((existing, false))
}

pub(crate) fn insert_event_with_id(
    c: &Connection,
    id: &str,
    event_key: &str,
    session: &str,
    sender: Option<&str>,
    body: &str,
) -> Result<(String, bool)> {
    let key = serde_json::to_string(&("notification", session, event_key))?;
    let (mid, _, fresh) = Incoming::event(
        session,
        sender,
        body,
        if sender.is_some() { "local" } else { "user" },
        event_key,
    )
    .save(c, id, &[key])?;
    Ok((mid, fresh))
}
#[cfg(test)]
pub(crate) fn insert_event(
    c: &Connection,
    event_key: &str,
    session: &str,
    sender: Option<&str>,
    body: &str,
) -> Result<(String, bool)> {
    insert_event_with_id(c, &new_id(), event_key, session, sender, body)
}

pub(crate) fn active_recipient(c: &Connection, session: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions s
             LEFT JOIN project_session_membership m ON s.id=m.session_id
             LEFT JOIN projects p ON p.id=m.project_id
             WHERE s.id=? AND s.archived_at IS NULL AND (p.id IS NULL OR p.visibility='normal'))",
        [session],
        |r| r.get(0),
    )?)
}

pub(crate) enum LocalTarget<'a> {
    Session(&'a str),
    Reply(&'a str, Option<Feedback>),
}

fn cli_key(sender: &str, event: &str) -> Result<String> {
    Ok(serde_json::to_string(&("cli", sender, event))?)
}

fn sent(id: &str, to: &str, stamp: &str) -> serde_json::Value {
    serde_json::json!({"message_id":id,"session":to,"created_at":stamp})
}

impl Db {
    /// Rebuild a receipt from the original delivery even after an edit or
    /// deletion. The CLI verifies its command hash before looking this up.
    pub(crate) fn mailbox_request_receipt(
        &self,
        sender: &str,
        event_key: &str,
    ) -> Result<Option<serde_json::Value>> {
        Ok(self.read().query_row("SELECT message_id,recipient_session_id,created_at FROM mailbox_delivery_receipts WHERE k=?",
            [cli_key(sender,event_key)?],|r| Ok(sent(&r.get::<_,String>(0)?,&r.get::<_,String>(1)?,&r.get::<_,String>(2)?))).optional()?)
    }

    /// Resolve replies, save the letter and its immutable receipt, and link
    /// any dispatch feedback in a single transaction.
    pub(crate) fn mailbox_local(
        &self,
        current: &str,
        target: LocalTarget<'_>,
        body: &str,
        event: Option<&str>,
    ) -> Result<(serde_json::Value, bool)> {
        if body.trim().is_empty() {
            return Err(other("消息不能为空"));
        }
        let mut writer = self.write();
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        require_session(&tx, current)?;
        let (to, reply, feedback) = match target {
            LocalTarget::Session(session) => {
                if session == current {
                    return Err(other("不能给自己发送信箱消息"));
                }
                if session.starts_with("peer:") {
                    return Err(other("互联地址不能用于本地投递"));
                }
                require_session(&tx, session)?;
                (session.to_owned(), None, None)
            }
            LocalTarget::Reply(original, feedback) => {
                if feedback.is_some()
                    && !crate::workspace::dispatch::can_report(&tx, current, original)?
                {
                    return Err(other(
                        "invalid_state: 送验或受阻必须回复本人当前有效的工作指令",
                    ));
                }
                require_id(original)?;
                // A model can reply with the exact ID before ingestion observes its
                // native turn. Never make an unattempted instruction addressable.
                let to=tx.query_row("SELECT m.sender_session_id FROM mailbox_messages m
         LEFT JOIN dispatches d ON d.message_id=m.id
         WHERE m.id=?1 AND m.recipient_session_id=?2 AND m.origin='local' AND (m.kind!='instruction' OR
           (d.attempted_at IS NOT NULL AND d.delivery IN ('sending','queued','delivered','uncertain')
            AND d.target_session_id=?2 AND d.sender_session_id=m.sender_session_id
            AND d.workspace_id=(SELECT value FROM settings WHERE key='dispatch.workspace_id')))",
          params![original,current],|r|r.get::<_,Option<String>>(0))?
            .filter(|s| s != current && !s.starts_with("peer:") && !s.starts_with("noending:"))
            .ok_or_else(|| other("原信没有可回复的发件会话"))?;
                if !active_recipient(&tx, &to)? {
                    return Err(other("原发件会话已不可用"));
                }
                (to, Some(original), feedback)
            }
        };
        let id = new_id();
        let (id, stamp, fresh) = if let Some(key) = event {
            let mut incoming = Incoming::event(&to, Some(current), body, "local", key);
            incoming.reply = reply;
            incoming.feedback = feedback;
            incoming.save(&tx, &id, &[cli_key(current, key)?])?
        } else {
            let stamp = now();
            tx.execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at,reply_to,feedback)
             VALUES(?,?,?,?,?,?,?)",params![id,to,current,body,stamp,reply,feedback.map(Feedback::as_str)])?;
            (id, stamp, true)
        };
        if let Some(original) = reply.filter(|_| fresh) {
            crate::workspace::dispatch::link_reply(&tx, original, &id, current, &to)?;
        }
        tx.commit()?;
        Ok((sent(&id, &to, &stamp), fresh))
    }

    #[cfg(test)]
    pub(crate) fn mailbox_reply_local(
        &self,
        current: &str,
        original: &str,
        body: &str,
    ) -> Result<MailboxMessage> {
        self.reply_feedback(current, original, body, None)
    }
    #[cfg(test)]
    pub(crate) fn reply_feedback(
        &self,
        current: &str,
        original: &str,
        body: &str,
        feedback: Option<Feedback>,
    ) -> Result<MailboxMessage> {
        let (receipt, _) =
            self.mailbox_local(current, LocalTarget::Reply(original, feedback), body, None)?;
        self.mailbox_read(
            receipt["session"].as_str().unwrap(),
            receipt["message_id"].as_str().unwrap(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn accept_peer_mail(
        &self,
        peer_id: &str,
        remote_id: &str,
        remote_seq: u64,
        session: &str,
        sender: &str,
        body: &str,
        user: bool,
        reply_to: Option<&str>,
        feedback: Option<Feedback>,
    ) -> Result<Option<(String, bool)>> {
        require_id(peer_id)?;
        require_id(remote_id)?;
        if let Some(id) = reply_to {
            require_id(id)?;
        }
        let address = sender.strip_prefix("peer:").and_then(|s| s.split_once(':'));
        let Some((link, from)) = address else {
            return Err(other("互联地址无效"));
        };
        require_id(from)?;
        if link != peer_id || remote_seq == 0 {
            return Err(other("互联投递来源无效"));
        }
        let mut writer = self.write();
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !active_recipient(&tx, session)? {
            return Ok(None);
        }
        if feedback.is_some()
            && (user
                || !crate::workspace::linked_tasks::feedback_allowed(
                    &tx,
                    peer_id,
                    reply_to.unwrap_or_default(),
                    sender,
                    session,
                )?)
        {
            return Ok(None);
        }
        let incoming = Incoming {
            feedback,
            session,
            sender: Some(sender),
            body,
            origin: if user {
                "remote_user"
            } else {
                "remote_session"
            },
            event: None,
            peer: Some(peer_id),
            remote: Some(remote_id),
            seq: Some(remote_seq),
            reply: reply_to,
        };
        let (id, _, fresh) = incoming.save(
            &tx,
            &new_id(),
            &[
                format!("peer-id:{peer_id}:{remote_id}"),
                format!("peer-seq:{peer_id}:{remote_seq}"),
            ],
        )?;
        if fresh && !user {
            if let Some(original) = reply_to {
                if crate::workspace::linked_tasks::reply_route(
                    &tx, peer_id, original, sender, session,
                )? {
                    crate::workspace::dispatch::link_reply(&tx, original, &id, sender, session)?;
                }
            }
        }
        tx.commit()?;
        Ok(Some((id, fresh)))
    }

    pub(crate) fn mailbox_send_remote_user(
        &self,
        session: &str,
        body: &str,
        event_key: &str,
    ) -> Result<(String, String, bool)> {
        let mut writer = self.write();
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !active_recipient(&tx, session)? {
            return Err(other("会话已不可用"));
        }
        let out = Incoming::event(session, None, body, "remote_user", event_key).save(
            &tx,
            &new_id(),
            &[event_key.to_owned()],
        )?;
        tx.commit()?;
        Ok(out)
    }

    pub(crate) fn mailbox_send_user(
        &self,
        home: &crate::workspace::home::NoEndingHome,
        expected_agent_id: Option<uuid::Uuid>,
        session: &str,
        body: &str,
        request_id: &str,
    ) -> Result<(MailboxMessage, bool)> {
        if request_id.trim().is_empty() {
            return Err(other("缺少发信请求号"));
        }
        let mut writer = self.write();
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !active_recipient(&tx, session)? {
            return Err(other("会话已不可用"));
        }
        if let Some(agent) = expected_agent_id {
            if crate::agent::session_agent_id_conn(&tx, session)? != Some(agent)
                || !crate::agent::valid_contact_directory(&tx, home, session)?
            {
                return Err(other("该联系会话已变更，请重新选择"));
            }
        }
        let k = format!("user:{request_id}");
        let (id, stamp, fresh) = Incoming::event(session, None, body, "user", &k).save(
            &tx,
            &new_id(),
            std::slice::from_ref(&k),
        )?;
        let saved = if !fresh
            && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM mailbox_messages WHERE id=?)",
                [&id],
                |r| r.get::<_, bool>(0),
            )? {
            // A replay is a receipt, not a request to restore deleted content.
            MailboxMessage {
                kind: "normal".into(),
                feedback: None,
                id,
                recipient_session_id: session.into(),
                sender_session_id: None,
                sender: None,
                body: body.into(),
                created_at: stamp,
                origin: "user".into(),
                reply_to: None,
                dispatch_id: None,
                dispatch_answered: false,
                peer_id: None,
                remote_id: None,
                read_at: None,
                revision: 1,
            }
        } else {
            message(&tx, session, &id)?
        };
        tx.commit()?;
        Ok((saved, fresh))
    }

    pub(crate) fn mailbox_is_peer(&self, session: &str, id: &str) -> Result<bool> {
        require_id(id)?;
        Ok(self.read().query_row("SELECT EXISTS(SELECT 1 FROM mailbox_messages WHERE recipient_session_id=? AND id=? AND peer_id IS NOT NULL)",params![session,id],|r|r.get(0))?)
    }

    pub fn mailbox_send(
        &self,
        session: &str,
        sender: Option<&str>,
        body: &str,
    ) -> Result<MailboxMessage> {
        if sender == Some(session) {
            return Err(other("不能给自己发送信箱消息"));
        }
        if body.trim().is_empty() {
            return Err(other("消息不能为空"));
        }
        let mut writer = self.write();
        // Reserve the writer before looking up the participants. Upgrading
        // a WAL read snapshot can fail immediately despite busy_timeout.
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        require_session(&tx, session)?;
        if let Some(sender) = sender {
            require_session(&tx, sender)?;
        }
        let id = new_id();
        insert_message(&tx, &id, session, sender, body)?;
        let result = message(&tx, session, &id)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn mailbox_read(&self, session: &str, id: &str) -> Result<MailboxMessage> {
        let conn = self.read();
        let tx = conn.unchecked_transaction()?;
        message(&tx, session, id)
    }
    pub(crate) fn mailbox_read_with_sender(
        &self,
        session: &str,
        id: &str,
    ) -> Result<MailboxMessage> {
        let conn = self.read();
        let tx = conn.unchecked_transaction()?;
        let mut item = message(&tx, session, id)?;
        attach_senders(&conn, std::slice::from_mut(&mut item))?;
        Ok(item)
    }
    pub fn mailbox_list(
        &self,
        session: &str,
        state: &str,
        cursor: Option<i64>,
        limit: usize,
    ) -> Result<MailboxPage> {
        self.mailbox_list_ordered(session, state, cursor, limit, false, MESSAGES)
    }

    /// A list page must not load bodies before the caller chooses a letter.
    pub(crate) fn mailbox_headers(
        &self,
        session: &str,
        state: &str,
        cursor: Option<i64>,
        limit: usize,
    ) -> Result<MailboxPage<MailboxHeader>> {
        self.mailbox_list_ordered(session, state, cursor, limit, false, HEADERS)
    }
    /// Desktop cards start with the latest arrivals; agent tool readers keep FIFO order.
    pub fn mailbox_list_latest(
        &self,
        session: &str,
        state: &str,
        cursor: Option<i64>,
        limit: usize,
    ) -> Result<MailboxPage> {
        self.mailbox_list_ordered(
            session,
            state,
            cursor,
            limit,
            true,
            Projection {
                enrich: attach_senders,
                ..MESSAGES
            },
        )
    }
    fn mailbox_list_ordered<T>(
        &self,
        session: &str,
        state: &str,
        cursor: Option<i64>,
        limit: usize,
        latest_first: bool,
        projection: Projection<T>,
    ) -> Result<MailboxPage<T>> {
        if !matches!(state, "all" | "unread" | "read")
            || !(1..=100).contains(&limit)
            || cursor.is_some_and(|v| v < 0)
        {
            return Err(other("信箱筛选或分页参数无效"));
        }
        let c = self.read();
        let tx = c.unchecked_transaction()?;
        require_session(&tx, session)?;
        let (total, unread) = tx.query_row(
            &format!(
                "SELECT count(*),count(*) FILTER (WHERE {UNREAD})
                FROM {INBOX} WHERE recipient_session_id=?1"
            ),
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (comparison, order, start) = if latest_first {
            ("<", "DESC", i64::MAX)
        } else {
            (">", "ASC", 0)
        };
        let columns = projection.columns;
        let mut stmt = tx.prepare(&format!(
            "SELECT seq,{columns} FROM {INBOX}
             WHERE recipient_session_id=?1 AND seq{comparison}?2
             AND (?3='all' OR (?3='unread' AND {UNREAD}) OR (?3='read' AND read_at IS NOT NULL))
             ORDER BY seq {order} LIMIT ?4"
        ))?;
        let rows = stmt
            .query_map(
                params![session, cursor.unwrap_or(start), state, limit + 1],
                |r| Ok((r.get::<_, i64>(0)?, (projection.decode)(r)?)),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let next_cursor = (rows.len() > limit).then(|| rows[limit - 1].0);
        let mut items: Vec<_> = rows.into_iter().take(limit).map(|(_, m)| m).collect();
        drop(stmt);
        (projection.enrich)(&tx, &mut items)?;
        tx.commit()?;
        Ok(MailboxPage {
            items,
            total,
            unread,
            next_cursor,
        })
    }
    pub fn mailbox_unread(&self, session: &str) -> Result<i64> {
        Ok(self.mailbox_wait_probe(session)?.1)
    }
    pub(crate) fn mailbox_unread_ids(&self, session: &str) -> Result<Vec<String>> {
        self.reminder_ids(session, false)
    }

    fn reminder_ids(&self, session: &str, user_only: bool) -> Result<Vec<String>> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT id FROM mailbox_messages m WHERE recipient_session_id=?1 AND read_at IS NULL AND {REMINDABLE}
             AND (NOT ?2 OR sender_session_id IS NULL) ORDER BY seq"
        ))?;
        let rows = stmt.query_map(params![session, user_only], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// Prune terminal receipts by globally unique message ID without loading
    /// every session's inbox or retaining identifiers for deleted mail.
    pub(crate) fn mailbox_still_unread(&self, ids: &HashSet<String>) -> Result<HashSet<String>> {
        let conn = self.read();
        let mut stmt = conn.prepare(&format!(
            "SELECT id FROM mailbox_messages m WHERE read_at IS NULL AND {REMINDABLE}
             AND id IN (SELECT value FROM json_each(?1))"
        ))?;
        let rows = stmt.query_map([serde_json::to_string(ids)?], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Remote explicit Resume can start with the fixed read-mail prompt only
    /// for an unread message from the desktop user, not a session sender or
    /// a work order (which has its own delivery path).
    pub(crate) fn has_unread_user_mail(&self, session: &str) -> Result<bool> {
        Ok(!self.reminder_ids(session, true)?.is_empty())
    }
    /// One cheap poll for waiters: unread count plus recipient-session liveness.
    /// A deleted session cascades its mailbox away, so liveness is what keeps a
    /// waiter from spinning forever on an inbox that can never fill again.
    pub fn mailbox_wait_probe(&self, session: &str) -> Result<(bool, i64)> {
        Ok(self.read().query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1),
                (SELECT count(*) FROM {INBOX} WHERE recipient_session_id=?1 AND {UNREAD})"
            ),
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }
    /// Only an authenticated MCP body read consumes mail. The dashboard,
    /// delivery checks and reply lookups must remain observational. Commit an
    /// instruction's separate authority check and the read receipt together.
    pub(crate) fn confirm_mailbox_read(
        &self,
        mail: &mut MailboxMessage,
        instruction: bool,
    ) -> Result<bool> {
        if mail.read_at.is_some() && !instruction {
            return Ok(false);
        }
        let mut c = self.write();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let session = &mail.recipient_session_id;
        let id = &mail.id;
        let current = message(&tx, session, id)?;
        // A concurrent reader may already have opened this exact revision.
        // Never consume a replacement body or overwrite a newer unread mark.
        if current.revision != mail.revision
            && !(mail.read_at.is_none()
                && current.read_at.is_some()
                && current.revision == mail.revision + 1
                && current.body == mail.body)
        {
            return Err(other("消息已变化，请重新读取"));
        }
        let actionable =
            instruction && crate::workspace::dispatch::automatic::acknowledge_in(&tx, session, id)?;
        let (read_at, revision) = match current.read_at {
            Some(at) => (at, current.revision),
            None => {
                let at = now();
                tx.execute("UPDATE mailbox_messages SET read_at=?3,revision=revision+1 WHERE recipient_session_id=?1 AND id=?2",params![session,id,at])?;
                (at, current.revision + 1)
            }
        };
        tx.commit()?;
        mail.read_at = Some(read_at);
        mail.revision = revision;
        Ok(actionable)
    }

    pub fn mailbox_mark(
        &self,
        session: &str,
        id: &str,
        revision: i64,
        read: bool,
    ) -> Result<MailboxMessage> {
        let mut c = self.write();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let old = message(&tx, session, id)?;
        if old.revision != revision {
            return Err(other("消息已变化，请重新读取"));
        }
        if old.read_at.is_some() != read {
            tx.execute("UPDATE mailbox_messages SET read_at=?3,revision=revision+1 WHERE recipient_session_id=?1 AND id=?2",params![session,id,read.then(now)])?;
        }
        let result = message(&tx, session, id)?;
        tx.commit()?;
        Ok(result)
    }
    /// Only the desktop's notification gate may call these user mutation methods.
    pub fn mailbox_edit(
        &self,
        session: &str,
        id: &str,
        revision: i64,
        body: &str,
    ) -> Result<MailboxMessage> {
        if body.trim().is_empty() {
            return Err(other("消息不能为空"));
        }
        let mut c = self.write();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let old = message(&tx, session, id)?;
        if matches!(old.kind.as_str(), "system" | "schedule") {
            return Err(other("系统信件和定时指令不可修改或删除"));
        }
        if old.dispatch_id.is_some()
            || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM dispatch_reconcile WHERE message_id=?)",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(other("工作指令及其回信不可修改或删除"));
        }
        if old.revision != revision || old.read_at.is_some() {
            return Err(other("消息已变化或已读，请刷新"));
        }
        tx.execute("UPDATE mailbox_messages SET body=?3,revision=revision+1 WHERE recipient_session_id=?1 AND id=?2",params![session,id,body])?;
        let result = message(&tx, session, id)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn mailbox_delete(&self, session: &str, id: &str, revision: i64) -> Result<()> {
        let mut c = self.write();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let old = message(&tx, session, id)?;
        if matches!(old.kind.as_str(), "system" | "schedule") {
            return Err(other("系统信件和定时指令不可修改或删除"));
        }
        if old.dispatch_id.is_some()
            || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM dispatch_reconcile WHERE message_id=?)",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(other("工作指令及其回信不可修改或删除"));
        }
        if old.revision != revision || old.read_at.is_some() {
            return Err(other("消息已变化或已读，请刷新"));
        }
        tx.execute(
            "DELETE FROM mailbox_messages WHERE recipient_session_id=?1 AND id=?2",
            params![session, id],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn mailbox_references_path(&self, path: &str) -> Result<bool> {
        Ok(self.read().query_row(
            "SELECT EXISTS(SELECT 1 FROM mailbox_messages WHERE instr(body,?1)>0)",
            [path],
            |r| r.get(0),
        )?)
    }
    pub fn mailbox_frontier(&self) -> Result<i64> {
        Ok(self.read().query_row(
            "SELECT COALESCE(MAX(seq),0) FROM mailbox_messages",
            [],
            |r| r.get(0),
        )?)
    }
    pub fn mailbox_arrivals(&self, after: i64) -> Result<Vec<(i64, String, String)>> {
        let c = self.read();
        let mut stmt=c.prepare(&format!("SELECT seq,recipient_session_id,id FROM mailbox_messages m WHERE seq>?1 AND {REMINDABLE} ORDER BY seq LIMIT 256"))?;
        let rows = stmt
            .query_map([after], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_ids_keep_arrival_order_and_skip_read_foreign_and_silent_mail() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("noending.db")).unwrap();
        let [first, silent1, read, silent2, last, foreign] = std::array::from_fn(|_| new_id());
        db.tx(|tx| {
            tx.execute_batch(
                "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
                 VALUES ('a','codex','a','jsonl','/a'),('b','codex','b','jsonl','/b')",
            )?;
            for id in [&first, &silent1, &read, &silent2, &last] {
                insert_message(tx, id, "a", None, "body")?;
            }
            tx.execute(
                "UPDATE mailbox_messages SET read_at=CURRENT_TIMESTAMP WHERE id IN (?,?)",
                params![silent1, silent2],
            )?;
            insert_message(tx, &foreign, "b", None, "body")
        })
        .unwrap();
        db.mailbox_mark("a", &read, 1, true).unwrap();
        assert_eq!(db.mailbox_unread_ids("a").unwrap(), [first.clone(), last]);
        assert_eq!(db.mailbox_unread("a").unwrap(), 2);
        let receipts = [first.clone(), read, new_id(), foreign.clone()].into();
        assert_eq!(
            db.mailbox_still_unread(&receipts).unwrap(),
            HashSet::from([first, foreign])
        );
    }

    fn seeded() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("noending.db")).unwrap();
        db.write()
            .execute_batch(
                "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
              VALUES ('a','codex','a','jsonl','/a'),('b','codex','b','jsonl','/b')",
            )
            .unwrap();
        (dir, db)
    }

    #[test]
    fn same_prefix_requires_full_id_and_replies_keep_distinct_references() {
        let (_dir, db) = seeded();
        let first = "12345678-3952-4314-8245-12a724761c57";
        let second = "12345678-3952-4314-8245-12a724761c58";
        db.tx(|tx| {
            for id in [first, second] {
                insert_message(tx, id, "a", Some("b"), "same")?;
            }
            Ok(())
        })
        .unwrap();
        let short = &first[..8];
        assert!(db.mailbox_read("a", short).is_err());
        assert!(db.mailbox_mark("a", short, 1, true).is_err());
        assert!(db.mailbox_reply_local("a", short, "reply").is_err());
        db.mailbox_mark("a", second, 1, true).unwrap();
        assert!(db.mailbox_read("a", first).unwrap().read_at.is_none());
        let a = db.mailbox_reply_local("a", first, "reply").unwrap();
        let b = db.mailbox_reply_local("a", second, "reply").unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!(a.reply_to.as_deref(), Some(first));
        assert_eq!(b.reply_to.as_deref(), Some(second));
        assert!(require_id(&a.id).is_ok() && require_id(&b.id).is_ok());
    }

    #[test]
    fn remote_replay_rejects_changed_payload_and_survives_deletion_and_restart() {
        let (dir, db) = seeded();
        let peer = new_id();
        let other = new_id();
        let remote = new_id();
        let from = new_id();
        let original = new_id();
        let send = |db: &Db, link: &str, mid: &str, seq, to: &str, body: &str| {
            db.accept_peer_mail(
                link,
                mid,
                seq,
                to,
                &format!("peer:{link}:{from}"),
                body,
                true,
                Some(&original),
                None,
            )
        };
        let (id, fresh) = send(&db, &peer, &remote, 7, "a", "same").unwrap().unwrap();
        assert!(fresh && id != remote && require_id(&id).is_ok());
        let mail = db.mailbox_read("a", &id).unwrap();
        assert_eq!(mail.origin, "remote_user");
        assert_eq!(mail.reply_to.as_ref(), Some(&original));
        assert!(db.mailbox_reply_local("a", &id, "local").is_err());
        assert!(send(&db, &peer, &remote, 7, "b", "same").is_err());
        assert!(send(&db, &peer, &remote, 7, "a", "changed").is_err());
        assert!(send(&db, &peer, &new_id(), 7, "a", "same").is_err());
        assert!(send(&db, &peer, &remote, 8, "a", "same").is_err());
        let second = send(&db, &other, &remote, 7, "a", "same").unwrap().unwrap();
        assert!(second.1 && second.0 != id);
        db.mailbox_delete("a", &id, 1).unwrap();
        drop(db);
        let db = Db::open(&dir.path().join("noending.db")).unwrap();
        assert_eq!(
            send(&db, &peer, &remote, 7, "a", "same").unwrap().unwrap(),
            (id.clone(), false)
        );
        assert!(db.mailbox_read("a", &id).is_err());
        assert_eq!(db.mailbox_arrivals(0).unwrap().len(), 1);
    }

    #[test]
    fn desktop_request_survives_edit_delete_and_cannot_be_redirected() {
        let (dir, db) = seeded();
        let home = crate::workspace::home::NoEndingHome::new(
            dir.path().canonicalize().unwrap().to_str().unwrap(),
            None,
        )
        .unwrap();
        let request = new_id();
        let send = |to: &str, body: &str| db.mailbox_send_user(&home, None, to, body, &request);
        let (original, created) = send("a", "body").unwrap();
        assert!(created && original.origin == "user");
        assert!(send("b", "body").is_err());
        assert!(send("a", "new").is_err());
        db.mailbox_edit("a", &original.id, 1, "edited").unwrap();
        let (prior, fresh) = send("a", "body").unwrap();
        assert!(!fresh && prior.id == original.id && prior.body == "edited");
        db.mailbox_delete("a", &prior.id, prior.revision).unwrap();
        let (receipt, fresh) = send("a", "body").unwrap();
        assert!(!fresh && receipt.id == original.id);
        assert_eq!(db.mailbox_unread("a").unwrap(), 0);
    }

    #[test]
    fn concurrent_event_replay_wakes_once_and_mobile_reuse_cannot_redirect() {
        let (_dir, db) = seeded();
        let write = || {
            db.tx(|tx| insert_event(tx, "notice", "a", None, "hello"))
                .unwrap()
        };
        let (a, b) = std::thread::scope(|scope| {
            let a = scope.spawn(write);
            let b = scope.spawn(write);
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!(a.0, b.0);
        assert_eq!(db.mailbox_read("a", &a.0).unwrap().origin, "user");
        assert_ne!(a.1, b.1);
        assert!(db
            .tx(|tx| insert_event(tx, "notice", "a", None, "edit"))
            .is_err());
        assert_eq!(db.mailbox_arrivals(0).unwrap().len(), 1);
        let (id, time, fresh) = db
            .mailbox_send_remote_user("a", "user", "mobile:phone:request1")
            .unwrap();
        assert!(fresh);
        assert_eq!(
            db.mailbox_send_remote_user("a", "user", "mobile:phone:request1")
                .unwrap(),
            (id, time, false)
        );
        assert!(db
            .mailbox_send_remote_user("b", "user", "mobile:phone:request1")
            .is_err());
    }
}
