//! Persistent inboxes are separate from ingested conversation history.
mod refs;
mod user;
use super::{new_id, now, Db};
use crate::error::{other, Result};
use crate::mailbox::Feedback;
pub(crate) use refs::{insert_task_notice, kind as refs_kind, projected_refs};
pub use refs::{MailRef, RefType};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Only NoEnding writes these fields. A letter's subject never grants authority.
/// Absent fields stay absent on replay, including on letters predating headers.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct LetterFields {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub task_notice: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<MailRef>,
    /// Local desktop projection only. Never included in headers or request digests.
    #[serde(skip)]
    pub(crate) destinations: Option<Vec<serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supplement_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dispatch_refs: Vec<DispatchRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upgrade: Option<UpgradeResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchRef {
    pub task_id: String,
    pub dispatch_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpgradeResult {
    pub status: String,
    pub current_build: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_build: Option<String>,
}

impl LetterFields {
    pub(crate) fn titled(subject: impl Into<String>) -> Self {
        Self {
            subject: Some(subject.into()),
            ..Default::default()
        }
    }

    pub(crate) fn read(row: &Row<'_>, index: usize) -> rusqlite::Result<Self> {
        match row.get::<_, Option<String>>(index)? {
            None => Ok(Self::default()),
            Some(raw) => serde_json::from_str(&raw).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            }),
        }
    }
}

fn output_fields<S: serde::Serializer>(
    fields: &LetterFields,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    let mut value = serde_json::to_value(fields).map_err(serde::ser::Error::custom)?;
    value["refs"] = match &fields.destinations {
        Some(rows) => serde_json::Value::Array(rows.clone()),
        None => serde_json::to_value(&fields.refs).map_err(serde::ser::Error::custom)?,
    };
    value.as_object_mut().unwrap().remove("task_notice");
    value.serialize(serializer)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailboxSender {
    pub title: Option<String>,
    pub agent: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailboxMessage {
    #[serde(default, rename = "type")]
    pub kind: String,
    pub reply_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
    pub id: String,
    pub recipient_session_id: String,
    /// A local session ID, an authenticated peer address, or the reserved system sender.
    pub sender_session_id: String,
    /// Desktop read projection; never persisted as a copy of Session metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<MailboxSender>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    #[serde(flatten, serialize_with = "output_fields")]
    pub fields: LetterFields,
    /// Derived from the reply relation or an acknowledged peer delivery.
    #[serde(default)]
    pub replied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(skip)]
    pub(crate) peer_id: Option<String>,
    pub body: String,
    pub created_at: String,
    pub read_at: Option<String>,
    pub revision: i64,
}
#[derive(Debug, Clone, Serialize)]
pub struct MailboxPage<T = MailboxMessage> {
    pub items: Vec<T>,
    /// Total in this reader’s inbox, independent of the selected filter.
    pub total: i64,
    /// Letters still awaiting attention. Answering does not change read_at.
    pub unread: i64,
    pub next_cursor: Option<i64>,
}
#[derive(Serialize)]
pub(crate) struct MailboxHeader {
    #[serde(rename = "type")]
    kind: String,
    reply_required: bool,
    #[serde(flatten, serialize_with = "output_fields")]
    fields: LetterFields,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<String>,
    id: String,
    sender_session_id: String,
    created_at: String,
    read_at: Option<String>,
    revision: i64,
    replied: bool,
}

const MESSAGE_COLUMNS: &str =
    "id,recipient_session_id,sender_session_id,body,created_at,read_at,revision,dispatch_id,reply_to,peer_id,replied,feedback,reply_required,headers";

// A delayed review notice may become partially obsolete before delivery.
// Use the same current-round predicate for wakeups and first receipt.
macro_rules! current_reviews {
    () => {
        "json_each(inbox.headers,'$.dispatch_refs') ref
         JOIN dispatch_review_candidate candidate
           ON candidate.id=json_extract(ref.value,'$.dispatch_id')
          AND candidate.task_id=json_extract(ref.value,'$.task_id')
          AND candidate.sender_session_id=inbox.recipient_session_id
         JOIN mailbox_messages reply ON reply.id=candidate.reply_id
          AND reply.feedback='review' AND reply.read_at IS NOT NULL
         JOIN workstreams task ON task.id=candidate.task_id AND task.change_seq>task.reviewed_through"
    };
}
pub(crate) const REVIEW_LINES: &str = concat!(
    "SELECT ref.key FROM mailbox_messages inbox JOIN ",
    current_reviews!(),
    " WHERE inbox.id=? AND inbox.read_at IS NULL ORDER BY ref.key"
);

// Work orders use their own delivery path. Retired supplements and fully
// resolved batches have no reason to wake the recipient.
pub(crate) const REMINDABLE: &str = concat!(
    "EXISTS (SELECT 1 FROM visible_mailbox_messages inbox WHERE inbox.id=m.id
       AND NOT inbox.replied AND (inbox.dispatch_id IS NULL OR inbox.reply_to IS NOT NULL)
       AND (json_extract(inbox.headers,'$.supplement_to') IS NULL OR EXISTS (
        SELECT 1 FROM dispatches d WHERE d.message_id=json_extract(inbox.headers,'$.supplement_to')
          AND d.active=1 AND d.target_session_id=inbox.recipient_session_id
          AND d.sender_session_id=inbox.sender_session_id))
       AND (json_extract(inbox.headers,'$.task_notice') IS NOT 1
          OR json_extract(inbox.headers,'$.dispatch_refs') IS NULL
          OR EXISTS (SELECT 1 FROM ",
    current_reviews!(),
    ")))"
);
// Agent mailbox operations and guest devices exclude private work letters.
// Wakeups and inbox_receive still see the full stream. Older answers were
// ordinary replies to a help letter, including across personal links.
const MAIL: &str = "(SELECT m.* FROM visible_mailbox_messages m
 WHERE m.dispatch_id IS NULL AND m.feedback IS NULL AND m.dispatch_late IS NULL
   AND json_extract(m.headers,'$.supplement_to') IS NULL
   AND json_extract(m.headers,'$.task_id') IS NULL
   AND json_extract(m.headers,'$.dispatch_refs') IS NULL
   AND (m.reply_to IS NULL OR NOT EXISTS(
       SELECT 1 FROM mailbox_messages h WHERE h.id=m.reply_to AND h.feedback IS NOT NULL))
   AND (m.peer_id IS NULL OR m.reply_to IS NULL OR NOT EXISTS(
       SELECT 1 FROM remote_mail_sent s WHERE s.namespace='personal-mail' AND s.peer_id=m.peer_id
       AND s.message_id=m.reply_to AND s.actor=m.recipient_session_id
       AND json_extract(s.payload,'$.target_epoch')=m.remote_epoch AND json_extract(s.payload,'$.feedback') IS NOT NULL)))";
const UNREAD: &str = "read_at IS NULL AND NOT replied";

#[derive(Clone, Copy, PartialEq)]
enum Reader {
    Agent,
    Guest,
    Owner,
}

struct Projection<T> {
    columns: &'static str,
    decode: fn(&Row<'_>) -> rusqlite::Result<T>,
    enrich: fn(&Connection, &mut [T]) -> Result<()>,
}

const MESSAGES: Projection<MailboxMessage> = Projection {
    columns: MESSAGE_COLUMNS,
    decode: |r| row_at(r, 1),
    enrich: attach_refs,
};

const HEADERS: Projection<MailboxHeader> = Projection {
    columns:
        "id,sender_session_id,created_at,read_at,revision,replied,reply_required,reply_to,headers",
    decode: |r| {
        let fields = LetterFields::read(r, 9)?;
        Ok(MailboxHeader {
            kind: refs::kind(
                &fields,
                &r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(8)?.is_some(),
                false,
                None,
            )
            .into(),
            id: r.get(1)?,
            sender_session_id: r.get(2)?,
            created_at: r.get(3)?,
            read_at: r.get(4)?,
            revision: r.get(5)?,
            replied: r.get(6)?,
            reply_required: r.get(7)?,
            fields,
            reply_to: r.get(8)?,
        })
    },
    enrich: |c, headers| {
        for header in headers {
            header.fields.refs = projected_refs(c, &header.id, &header.fields)?;
        }
        Ok(())
    },
};

fn row_at(r: &Row<'_>, offset: usize) -> rusqlite::Result<MailboxMessage> {
    let fields = LetterFields::read(r, offset + 13)?;
    Ok(MailboxMessage {
        kind: refs::kind(
            &fields,
            &r.get::<_, String>(offset + 2)?,
            r.get::<_, Option<String>>(offset + 8)?.is_some(),
            r.get::<_, Option<String>>(offset + 7)?.is_some(),
            r.get::<_, Option<String>>(offset + 11)?.as_deref(),
        )
        .into(),
        id: r.get(offset)?,
        peer_id: r.get(offset + 9)?,
        recipient_session_id: r.get(offset + 1)?,
        sender_session_id: r.get(offset + 2)?,
        sender: None,
        body: r.get(offset + 3)?,
        created_at: r.get(offset + 4)?,
        read_at: r.get(offset + 5)?,
        revision: r.get(offset + 6)?,
        dispatch_id: r.get(offset + 7)?,
        fields,
        replied: r.get(offset + 10)?,
        feedback: r.get(offset + 11)?,
        reply_required: r.get(offset + 12)?,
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
                "SELECT {MESSAGE_COLUMNS} FROM visible_mailbox_messages AS inbox WHERE recipient_session_id=?1 AND id=?2"
            ),
            params![session, id],
            row,
        )
        .optional()?
    {
        let mut mail=mail;
        attach_refs(c,std::slice::from_mut(&mut mail))?;
        return Ok(mail);
    }
    if !crate::workspace::dispatch::actionable(c, session, id)? {
        return Err(other("信箱消息不存在"));
    }
    let mut mail=c.query_row(
        "SELECT m.id,m.recipient_session_id,m.sender_session_id,m.body,m.created_at,m.read_at,m.revision,d.id,
                m.reply_to,m.peer_id,0,m.feedback,m.reply_required,m.headers
         FROM mailbox_messages m JOIN dispatches d ON d.message_id=m.id
         WHERE m.recipient_session_id=?1 AND m.id=?2 AND d.active=1 AND d.attempted_at IS NOT NULL",
        params![session,id],row)?;
    attach_refs(c, std::slice::from_mut(&mut mail))?;
    Ok(mail)
}
fn ordinary_message(c: &Connection, session: &str, id: &str) -> Result<MailboxMessage> {
    visible_message(c, session, id, MAIL)
}
fn visible_message(
    c: &Connection,
    session: &str,
    id: &str,
    source: &str,
) -> Result<MailboxMessage> {
    require_id(id)?;
    c.query_row(
        &format!("SELECT {MESSAGE_COLUMNS} FROM {source} WHERE recipient_session_id=? AND id=?"),
        params![session, id],
        row,
    )
    .optional()?
    .ok_or_else(|| other("信箱中没有这封信"))
}

fn attach_refs(c: &Connection, items: &mut [MailboxMessage]) -> Result<()> {
    for item in items {
        item.fields.refs = projected_refs(c, &item.id, &item.fields)?;
    }
    Ok(())
}
fn attach_senders(conn: &Connection, items: &mut [MailboxMessage]) -> Result<()> {
    attach_refs(conn, items)?;
    for item in &mut *items {
        if item.peer_id.is_none() && !item.fields.refs.is_empty() {
            item.fields.destinations = Some(refs::destinations(conn, &item.fields.refs)?);
        }
    }
    let ids: BTreeSet<_> = items
        .iter()
        .filter(|m| m.peer_id.is_none())
        .map(|m| m.sender_session_id.as_str())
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
            message.sender = senders.get(&message.sender_session_id).cloned();
        }
    }
    Ok(())
}

pub(crate) fn insert_handoff(
    c: &Connection,
    id: &str,
    session: &str,
    sender: Option<&str>,
    body: &str,
    fields: &LetterFields,
) -> Result<()> {
    // A handoff is effective immediately and needs no confirmation.
    Incoming::instruction(Some(session), sender, body, false).insert_with_fields(
        c,
        id,
        &now(),
        Some(fields),
    )
}

pub(crate) fn insert_order(
    c: &Connection,
    id: &str,
    to: Option<&str>,
    from: &str,
    body: &str,
    link: Option<&str>,
    subject: Option<&str>,
) -> Result<()> {
    insert_work(
        c,
        id,
        Incoming::instruction(to, Some(from), body, true),
        link,
        subject.map(LetterFields::titled),
    )
}

pub(crate) fn insert_supplement(
    c: &Connection,
    id: &str,
    to: &str,
    from: &str,
    body: &str,
    link: Option<&str>,
    original: &str,
    answer_to: Option<&str>,
) -> Result<()> {
    let fields = LetterFields {
        supplement_to: Some(original.into()),
        answer_to: answer_to.map(str::to_owned),
        ..LetterFields::titled(if answer_to.is_some() {
            "求助答复"
        } else {
            "追加工作信"
        })
    };
    insert_work(
        c,
        id,
        Incoming::instruction(Some(to), Some(from), body, false),
        link,
        Some(fields),
    )
}

fn insert_work(
    c: &Connection,
    id: &str,
    letter: Incoming<'_>,
    link: Option<&str>,
    fields: Option<LetterFields>,
) -> Result<()> {
    let epoch: Option<String> = if let Some(peer) = link {
        c.query_row("SELECT remote_epoch FROM remote_mail_links WHERE namespace='personal-mail' AND peer_id=?",[peer],|r|r.get(0)).optional()?.flatten()
    } else {
        None
    };
    let mut letter = letter;
    if let Some(peer) = link {
        if epoch.is_none() {
            return Err(other("跨端投递代次尚未确认"));
        }
        letter.peer = Some(peer);
        letter.remote = Some(id);
        letter.epoch = epoch.as_deref();
    }
    letter.insert_with_fields(c, id, &now(), fields.as_ref())
}

// A review covers exactly the supplements already collected by this worker.
pub(crate) fn reply_checkpoint(
    c: &Connection,
    session: &str,
    id: &str,
    feedback: Option<Feedback>,
) -> Result<Option<String>> {
    if feedback.is_none() {
        let kind=c.query_row(&format!("SELECT CASE
           WHEN m.feedback='blocked' THEN 'task_append'
           WHEN m.feedback='review' THEN 'task_review'
           WHEN m.sender_session_id IN ('system','user') THEN 'notice'
           ELSE 'task_report' END
          FROM mailbox_messages m WHERE m.id=?1 AND m.recipient_session_id=?2 AND
          (m.sender_session_id IN ('system','user') OR NOT EXISTS(SELECT 1 FROM {MAIL} v WHERE v.id=m.id))"),
          params![id,session], |r|r.get::<_,String>(0)).optional()?;
        if let Some(kind) = kind {
            return Err(other(if kind == "notice" {
                "invalid_state: 系统通知和用户来信没有可回复的会话".to_owned()
            } else {
                format!("invalid_state: 工作信请用 {kind}")
            }));
        }
        return Ok(None);
    }
    let accepted = c
        .query_row(
            "SELECT d.accepted_at IS NOT NULL FROM dispatches d
         WHERE d.message_id=?1 AND d.target_session_id=?2",
            params![id, session],
            |r| r.get::<_, bool>(0),
        )
        .optional()?;
    if let Some(accepted) = accepted {
        if !accepted {
            return Err(other("invalid_state: 请先用 inbox_receive 查收本轮派工"));
        }
        if crate::workspace::dispatch::submitted(c, id)? {
            return Err(other("invalid_state: 本轮已交付，请等待验收"));
        }
    }
    if feedback != Some(Feedback::Review) {
        return Ok(None);
    }
    let latest = c
        .query_row(
            "SELECT id,read_at IS NULL FROM mailbox_messages
        WHERE recipient_session_id=? AND json_extract(headers,'$.supplement_to')=?
        ORDER BY read_at IS NULL DESC,seq DESC LIMIT 1",
            params![session, id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()?;
    match latest {
        Some((_, true)) => Err(other(
            "invalid_state: 本轮有未读追加工作信，请用 inbox_receive 查收后再交付",
        )),
        _ => Ok(latest.map(|(id, _)| id)),
    }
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
    session: Option<&'a str>,
    reply_required: bool,
    sender: &'a str,
    body: &'a str,
    event: Option<&'a str>,
    peer: Option<&'a str>,
    remote: Option<&'a str>,
    epoch: Option<&'a str>,
    seq: Option<u64>,
    reply: Option<&'a str>,
    feedback: Option<Feedback>,
}
impl<'a> Incoming<'a> {
    fn instruction(
        session: Option<&'a str>,
        sender: Option<&'a str>,
        body: &'a str,
        reply_required: bool,
    ) -> Self {
        Self {
            session,
            sender: sender.unwrap_or("system"),
            body,
            reply_required,

            event: None,
            peer: None,
            remote: None,
            epoch: None,
            seq: None,
            reply: None,
            feedback: None,
        }
    }
    fn insert(&self, c: &Connection, id: &str, stamp: &str) -> Result<()> {
        self.insert_with_fields(c, id, stamp, None)
    }
    fn insert_with_fields(
        &self,
        c: &Connection,
        id: &str,
        stamp: &str,
        fields: Option<&LetterFields>,
    ) -> Result<()> {
        require_id(id)?;
        let headers = fields.map(serde_json::to_string).transpose()?;
        c.execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at,event_key,peer_id,remote_id,remote_seq,reply_to,feedback,reply_required,remote_epoch,headers)
        VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",params![id,self.session,self.sender,self.body,stamp,self.event,self.peer,self.remote,self.seq,self.reply,self.feedback.map(Feedback::as_str),self.reply_required,self.epoch,headers])?;
        Ok(())
    }
    fn save(&self, c: &Connection, id: &str, keys: &[String]) -> Result<(String, String, bool)> {
        self.save_with_fields(c, id, keys, None)
    }
    fn save_with_fields(
        &self,
        c: &Connection,
        id: &str,
        keys: &[String],
        fields: Option<&LetterFields>,
    ) -> Result<(String, String, bool)> {
        require_id(id)?;
        if c.is_autocommit()
            || !(1..=2).contains(&keys.len())
            || self.body.trim().is_empty()
            || self.event.is_some_and(|v| v.trim().is_empty())
        {
            return Err(other("信件事件无效"));
        }
        let payload = serde_json::to_vec(&(
            self.session,
            self.sender,
            self.body,
            self.event,
            self.peer,
            self.remote,
            self.epoch,
            self.seq,
            self.reply,
            self.feedback,
            self.reply_required,
        ))?;
        let mut payload = payload;
        if let Some(fields) = fields {
            payload.extend(serde_json::to_vec(fields)?);
        }
        let digest = format!("{:x}", Sha256::digest(payload));
        // One immutable receipt per delivery. Either unique key can identify
        // a conflicting retry, but an exact retry must match both.
        let prior = c.query_row(
            "SELECT message_id,created_at,digest,k,sequence_key FROM mailbox_delivery_receipts WHERE k=?1 OR sequence_key=?2",
            params![keys[0], keys.get(1)],
            |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,Option<String>>(4)?))
        ).optional()?;
        if let Some((mid, stamp, hash, key, sequence)) = prior {
            if hash != digest || key != keys[0] || sequence.as_ref() != keys.get(1) {
                return Err(other("request_conflict: 投递事件已用于其他信件"));
            }
            return Ok((mid, stamp, false));
        }
        let stamp = now();
        self.insert_with_fields(c, id, &stamp, fields)?;
        c.execute("INSERT INTO mailbox_delivery_receipts(k,sequence_key,message_id,digest,created_at,recipient_session_id) VALUES(?,?,?,?,?,?)",params![keys[0],keys.get(1),id,digest,stamp,self.session])?;
        Ok((id.into(), stamp, true))
    }
}

/// Trusted notices are immutable. The occurrence key survives retries even
/// when the receiving process has already read the letter.
pub(crate) fn insert_notice(
    c: &Connection,
    session: &str,
    event_key: &str,
    body: &str,
) -> Result<(String, bool)> {
    insert_notice_with_fields(c, session, event_key, body, None)
}
// Only explicitly scoped system notices may be withdrawn. Each occurrence
// keeps its own event key, so a later recurrence never reuses a read receipt.
pub(crate) fn issue_event(scope: &str) -> String {
    format!("issue:{scope}:{}", new_id())
}

pub(crate) fn resolve_issue(c: &Connection, scope: &str) -> Result<()> {
    c.execute(
        "DELETE FROM mailbox_messages WHERE sender_session_id='system' AND read_at IS NULL
         AND instr(event_key, ?1) = 1",
        [format!("issue:{scope}:")],
    )?;
    Ok(())
}

pub(crate) fn insert_notice_with_fields(
    c: &Connection,
    session: &str,
    event_key: &str,
    body: &str,
    fields: Option<&LetterFields>,
) -> Result<(String, bool)> {
    if body.trim().is_empty() || event_key.trim().is_empty() {
        return Err(other("信件内容或投递编号为空"));
    }
    let id = new_id();
    let inserted=c.execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,event_key,body,created_at,headers)
    VALUES(?,?,'system',?,?,?,?) ON CONFLICT(recipient_session_id,event_key) DO NOTHING",
        params![id,session,event_key,body,now(),fields.map(serde_json::to_string).transpose()?])?;
    if inserted == 1 {
        return Ok((id, true));
    }
    let existing=c.query_row("SELECT id FROM mailbox_messages WHERE recipient_session_id=? AND event_key=? AND sender_session_id='system'",params![session,event_key],|r|r.get(0))?;
    Ok((existing, false))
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
    Session(&'a str, bool),
    Reply(&'a str, Option<Feedback>, bool),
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
        let conn = self.read();
        let local = conn.query_row("SELECT message_id,recipient_session_id,created_at FROM mailbox_delivery_receipts WHERE k=?",
            [cli_key(sender,event_key)?],|r| Ok(sent(&r.get::<_,String>(0)?,&r.get::<_,String>(1)?,&r.get::<_,String>(2)?))).optional()?;
        if local.is_some() {
            return Ok(local);
        }
        Ok(conn.query_row("SELECT message_id,peer_id,json_extract(payload,'$.to'),json_extract(payload,'$.created_at') FROM remote_mail_sent WHERE actor=? AND event_key=?",
            params![sender,event_key],|r|Ok(serde_json::json!({"message_id":r.get::<_,String>(0)?,"session":format!("peer:{}:{}",r.get::<_,String>(1)?,r.get::<_,String>(2)?),"created_at":r.get::<_,String>(3)?,"status":"queued"}))).optional()?)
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
        self.mailbox_local_with_refs(current, target, body, event, &[])
    }
    pub(crate) fn mailbox_local_with_refs(
        &self,
        current: &str,
        target: LocalTarget<'_>,
        body: &str,
        event: Option<&str>,
        refs: &[MailRef],
    ) -> Result<(serde_json::Value, bool)> {
        if body.trim().is_empty() {
            return Err(other("消息不能为空"));
        }
        let mut writer = self.write();
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        require_session(&tx, current)?;
        if current == "system" || current.starts_with("peer:") {
            return Err(other("无效的发件会话"));
        }
        let (to, reply, feedback, reply_required) = match target {
            LocalTarget::Session(session, required) => {
                if session == current {
                    return Err(other("不能给自己发送信箱消息"));
                }
                if session.starts_with("peer:") {
                    return Err(other("互联地址不能用于本地投递"));
                }
                require_session(&tx, session)?;
                (session.to_owned(), None, None, required)
            }
            LocalTarget::Reply(original, feedback, required) => {
                if let Some(kind) = feedback {
                    if !crate::workspace::dispatch::can_send_feedback(&tx, current, original, kind)?
                    {
                        return Err(other(
                            "invalid_state: 送验或受阻必须回复本人当前有效的工作指令",
                        ));
                    }
                }
                require_id(original)?;
                reply_checkpoint(&tx, current, original, feedback)?;
                // A model can reply with the exact ID before ingestion observes its
                // native turn. Never make an unattempted instruction addressable.
                let to=tx.query_row("SELECT m.sender_session_id FROM mailbox_messages m
         LEFT JOIN dispatches d ON d.message_id=m.id
         WHERE m.id=?1 AND m.recipient_session_id=?2 AND m.peer_id IS NULL AND m.sender_session_id!='system' AND (d.id IS NULL OR
           (d.attempted_at IS NOT NULL AND d.delivery IN ('sending','queued','delivered','uncertain')
            AND d.target_session_id=?2 AND d.sender_session_id=m.sender_session_id
            AND d.workspace_id=(SELECT value FROM settings WHERE key='dispatch.workspace_id')))",
          params![original,current],|r|r.get::<_,Option<String>>(0))?
            .filter(|s| s != current && !s.starts_with("peer:") && !s.starts_with("noending:"))
            .ok_or_else(|| other("原信没有可回复的发件会话"))?;
                if !active_recipient(&tx, &to)? {
                    return Err(other("原发件会话已不可用"));
                }
                (to, Some(original), feedback, required)
            }
        };
        refs::validate_refs(&tx, Some(current), refs)?;
        let fields = (!refs.is_empty()).then(|| LetterFields {
            refs: refs.to_vec(),
            ..Default::default()
        });
        let id = new_id();
        let incoming = Incoming {
            event,
            reply,
            feedback,
            ..Incoming::instruction(Some(&to), Some(current), body, reply_required)
        };
        let (id, stamp, fresh) = if let Some(key) = event {
            incoming.save_with_fields(&tx, &id, &[cli_key(current, key)?], fields.as_ref())?
        } else {
            let stamp = now();
            incoming.insert_with_fields(&tx, &id, &stamp, fields.as_ref())?;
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
    pub(crate) fn report_for_test(
        &self,
        session: &str,
        mid: &str,
        message: &str,
        kind: Feedback,
    ) -> Result<MailboxMessage> {
        crate::workspace::dispatch::automatic::acknowledge(self, session, mid)?;
        self.reply_feedback(session, mid, message, Some(kind))
    }
    #[cfg(test)]
    pub(crate) fn reply_feedback(
        &self,
        current: &str,
        original: &str,
        body: &str,
        feedback: Option<Feedback>,
    ) -> Result<MailboxMessage> {
        let (receipt, _) = self.mailbox_local(
            current,
            LocalTarget::Reply(original, feedback, feedback == Some(Feedback::Blocked)),
            body,
            None,
        )?;
        self.mailbox_read(
            receipt["session"].as_str().unwrap(),
            receipt["message_id"].as_str().unwrap(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg(test)]
    pub(crate) fn accept_peer_mail(
        &self,
        peer_id: &str,
        remote_id: &str,
        remote_seq: u64,
        session: &str,
        sender: &str,
        body: &str,
        reply_required: bool,
        reply_to: Option<&str>,
        feedback: Option<Feedback>,
    ) -> Result<Option<(String, bool)>> {
        self.accept_peer_mail_epoch(
            peer_id,
            remote_id,
            remote_seq,
            session,
            sender,
            body,
            reply_required,
            reply_to,
            feedback,
            None,
            peer_id,
            |_, _| Ok(()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn accept_peer_mail_epoch(
        &self,
        peer_id: &str,
        remote_id: &str,
        remote_seq: u64,
        session: &str,
        sender: &str,
        body: &str,
        reply_required: bool,
        reply_to: Option<&str>,
        feedback: Option<Feedback>,
        review_through: Option<&str>,
        epoch: &str,
        checkpoint: impl FnOnce(&Connection, &str) -> Result<()>,
    ) -> Result<Option<(String, bool)>> {
        require_id(epoch)?;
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
            && !crate::workspace::linked_tasks::feedback_allowed(
                &tx,
                peer_id,
                reply_to.unwrap_or_default(),
                sender,
                session,
            )?
        {
            return Ok(None);
        }
        if let Some(mid) = reply_to {
            // Enforce the same lock at the task owner's transaction boundary.
            // An already stored delivery must still be able to replay its ACK.
            let duplicate: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM mailbox_messages
                WHERE peer_id=? AND remote_epoch=? AND remote_id=? AND remote_seq=?)",
                params![peer_id, epoch, remote_id, remote_seq],
                |r| r.get(0),
            )?;
            if !duplicate
                && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM dispatches WHERE message_id=?)",
                    [mid],
                    |r| r.get::<_, bool>(0),
                )?
                && (feedback.is_none() || crate::workspace::dispatch::submitted(&tx, mid)?)
            {
                return Ok(None);
            }
        }
        if feedback == Some(Feedback::Review) {
            let latest: Option<String> = tx.query_row(
                "SELECT json_extract(headers,'$.supplements[#-1].id') FROM mailbox_messages WHERE id=?",
                [reply_to],|r|r.get(0))?;
            if latest.as_deref() != review_through {
                return Ok(None);
            }
        }
        let incoming = Incoming {
            feedback,
            reply_required,
            session: Some(session),
            sender,
            body,
            event: None,
            peer: Some(peer_id),
            remote: Some(remote_id),
            epoch: Some(epoch),
            seq: Some(remote_seq),
            reply: reply_to,
        };
        let (id, _, fresh) = incoming.save(
            &tx,
            &new_id(),
            &[
                format!("peer-id:{peer_id}:{epoch}:{remote_id}"),
                format!("peer-seq:{peer_id}:{epoch}:{remote_seq}"),
            ],
        )?;
        if fresh {
            if let Some(original) = reply_to {
                if crate::workspace::linked_tasks::reply_route(
                    &tx, peer_id, original, sender, session,
                )? {
                    crate::workspace::dispatch::link_reply(&tx, original, &id, sender, session)?;
                }
            }
        }
        checkpoint(&tx, &id)?;
        tx.commit()?;
        Ok(Some((id, fresh)))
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
        Incoming::instruction(Some(session), sender, body, sender.is_some()).insert(
            &tx,
            &id,
            &now(),
        )?;
        let result = message(&tx, session, &id)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn mailbox_read(&self, session: &str, id: &str) -> Result<MailboxMessage> {
        let conn = self.read();
        let tx = conn.unchecked_transaction()?;
        message(&tx, session, id)
    }
    pub(crate) fn mailbox_card_detail(&self, session: &str, id: &str) -> Result<MailboxMessage> {
        let conn = self.read();
        let tx = conn.unchecked_transaction()?;
        let mut item = visible_message(&tx, session, id, "visible_mailbox_messages")?;
        attach_senders(&tx, std::slice::from_mut(&mut item))?;
        Ok(item)
    }
    pub(crate) fn mailbox_read_with_sender(
        &self,
        session: &str,
        id: &str,
    ) -> Result<MailboxMessage> {
        let conn = self.read();
        let tx = conn.unchecked_transaction()?;
        let mut item = ordinary_message(&tx, session, id)?;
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
        self.mailbox_list_ordered(session, state, cursor, limit, Reader::Agent, MESSAGES)
    }

    /// A list page must not load bodies before the caller chooses a letter.
    pub(crate) fn mailbox_headers(
        &self,
        session: &str,
        state: &str,
        cursor: Option<i64>,
        limit: usize,
    ) -> Result<MailboxPage<MailboxHeader>> {
        self.mailbox_list_ordered(session, state, cursor, limit, Reader::Agent, HEADERS)
    }
    /// Desktop cards start with the latest arrivals; agent tool readers keep FIFO order.
    pub fn mailbox_list_latest(
        &self,
        session: &str,
        state: &str,
        cursor: Option<i64>,
        limit: usize,
    ) -> Result<MailboxPage> {
        self.mailbox_card(session, state, cursor, limit, true)
    }

    pub(crate) fn mailbox_card(
        &self,
        session: &str,
        state: &str,
        cursor: Option<i64>,
        limit: usize,
        owner: bool,
    ) -> Result<MailboxPage> {
        self.mailbox_list_ordered(
            session,
            state,
            cursor,
            limit,
            if owner { Reader::Owner } else { Reader::Guest },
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
        reader: Reader,
        projection: Projection<T>,
    ) -> Result<MailboxPage<T>> {
        // Apply the category before pagination. An ordinary letter may carry
        // task references without being a work order. Reuse the agent boundary.
        let source = if reader == Reader::Owner {
            "visible_mailbox_messages"
        } else {
            MAIL
        };
        let filter = match state {
            "all" => "1".into(),
            "unread" => UNREAD.into(),
            "read" => "read_at IS NOT NULL".into(),
            "pending_reply" => "read_at IS NOT NULL AND reply_required AND NOT replied".into(),
            "task" if reader != Reader::Agent => {
                format!("NOT EXISTS(SELECT 1 FROM {MAIL} a WHERE a.id=inbox.id)")
            }
            "ordinary" | "system" if reader != Reader::Agent => {
                let op = if state == "system" { "=" } else { "!=" };
                format!("sender_session_id{op}'system' AND EXISTS(SELECT 1 FROM {MAIL} a WHERE a.id=inbox.id)")
            }
            _ => return Err(other("信箱筛选或分页参数无效")),
        };
        if !(1..=100).contains(&limit) || cursor.is_some_and(|v| v < 0) {
            return Err(other("信箱筛选或分页参数无效"));
        }
        let c = self.read();
        let tx = c.unchecked_transaction()?;
        require_session(&tx, session)?;
        let (total, unread) = tx.query_row(
            &format!(
                "SELECT count(*),count(*) FILTER (WHERE {UNREAD})
                FROM {source} AS inbox WHERE recipient_session_id=?1"
            ),
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (comparison, order, start) = if reader != Reader::Agent {
            ("<", "DESC", i64::MAX)
        } else {
            (">", "ASC", 0)
        };
        let columns = projection.columns;
        let mut stmt = tx.prepare(&format!(
            "SELECT seq,{columns} FROM {source} AS inbox
             WHERE recipient_session_id=?1 AND seq{comparison}?2 AND ({filter})
             ORDER BY seq {order} LIMIT ?3"
        ))?;
        let rows = stmt
            .query_map(params![session, cursor.unwrap_or(start), limit + 1], |r| {
                Ok((r.get::<_, i64>(0)?, (projection.decode)(r)?))
            })?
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
        let conn = self.read();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT id FROM mailbox_messages m WHERE recipient_session_id=?1 AND read_at IS NULL AND {REMINDABLE}
             ORDER BY seq"
        ))?;
        let rows = stmt.query_map([session], |r| r.get(0))?;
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

    /// One cheap poll for waiters: unread count plus recipient-session liveness.
    /// A deleted session cascades its mailbox away, so liveness is what keeps a
    /// waiter from spinning forever on an inbox that can never fill again.
    pub fn mailbox_wait_probe(&self, session: &str) -> Result<(bool, i64)> {
        Ok(self.read().query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1),
                (SELECT count(*) FROM {MAIL} AS inbox WHERE recipient_session_id=?1 AND {UNREAD})"
            ),
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }
    /// Only an authenticated MCP body read consumes mail. The dashboard,
    /// delivery checks and reply lookups must remain observational.
    pub(crate) fn confirm_mailbox_read(&self, mail: &mut MailboxMessage) -> Result<()> {
        if mail.read_at.is_some() {
            return Ok(());
        }
        let mut c = self.write();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let session = &mail.recipient_session_id;
        let id = &mail.id;
        let current = ordinary_message(&tx, session, id)?;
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
        Ok(())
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
        let old = ordinary_message(&tx, session, id)?;
        if old.revision != revision {
            return Err(other("消息已变化，请重新读取"));
        }
        if old.read_at.is_some() != read {
            tx.execute("UPDATE mailbox_messages SET read_at=?3,revision=revision+1 WHERE recipient_session_id=?1 AND id=?2",params![session,id,read.then(now)])?;
        }
        let result = ordinary_message(&tx, session, id)?;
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
        let old = ordinary_message(&tx, session, id)?;
        if old.sender_session_id == "system"
            && tx.query_row(
                "SELECT event_key IS NOT NULL FROM mailbox_messages WHERE id=?",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(other("系统信件和定时指令不可修改或删除"));
        }
        if old.revision != revision || old.read_at.is_some() {
            return Err(other("消息已变化或已读，请刷新"));
        }
        tx.execute("UPDATE mailbox_messages SET body=?3,revision=revision+1 WHERE recipient_session_id=?1 AND id=?2",params![session,id,body])?;
        let result = ordinary_message(&tx, session, id)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn mailbox_delete(&self, session: &str, id: &str, revision: i64) -> Result<()> {
        let mut c = self.write();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let old = ordinary_message(&tx, session, id)?;
        if old.sender_session_id == "system"
            && tx.query_row(
                "SELECT event_key IS NOT NULL FROM mailbox_messages WHERE id=?",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(other("系统信件和定时指令不可修改或删除"));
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
                insert_handoff(tx, id, "a", None, "body", &LetterFields::default())?;
            }
            tx.execute(
                "UPDATE mailbox_messages SET read_at=CURRENT_TIMESTAMP WHERE id IN (?,?)",
                params![silent1, silent2],
            )?;
            insert_handoff(tx, &foreign, "b", None, "body", &LetterFields::default())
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
    fn peer_mail_and_delivery_checkpoint_commit_or_rollback_together_across_epochs() {
        let (dir, db) = seeded();
        let peer = new_id();
        let epoch = new_id();
        let remote = new_id();
        let sender = format!("peer:{peer}:{}", new_id());
        let accept = |db: &Db, fail: bool, epoch: &str| {
            db.accept_peer_mail_epoch(
            &peer,&remote,1,"a",&sender,"atomic letter",false,None,None,None,epoch,
            |tx, _| {
                tx.execute("INSERT INTO remote_mail_links(namespace,peer_id,epoch,next_seq,through_seq) VALUES('peers',?,?,0,1)",params![peer,epoch])?;
                if fail { return Err(other("injected checkpoint failure")); }
                Ok(())
            })
        };
        assert!(accept(&db, true, &epoch).is_err());
        assert_eq!(db.mailbox_list("a", "all", None, 50).unwrap().total, 0);
        assert_eq!(
            db.read()
                .query_row("SELECT count(*) FROM remote_mail_links", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        let first = accept(&db, false, &epoch).unwrap().unwrap().0;
        drop(db);
        let db = Db::open(&dir.path().join("noending.db")).unwrap();
        let retry = db
            .accept_peer_mail_epoch(
                &peer,
                &remote,
                1,
                "a",
                &sender,
                "atomic letter",
                false,
                None,
                None,
                None,
                &epoch,
                |_, _| Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(retry, (first, false));
        let new_epoch = new_id();
        let next = db
            .accept_peer_mail_epoch(
                &peer,
                &remote,
                1,
                "a",
                &sender,
                "atomic letter",
                false,
                None,
                None,
                None,
                &new_epoch,
                |_, _| Ok(()),
            )
            .unwrap()
            .unwrap();
        assert!(next.1);
        assert_ne!(next.0, retry.0);
        assert_eq!(db.mailbox_list("a", "all", None, 50).unwrap().total, 2);
    }

    #[test]
    fn same_prefix_requires_full_id_and_replies_keep_distinct_references() {
        let (_dir, db) = seeded();
        let first = "12345678-3952-4314-8245-12a724761c57";
        let second = "12345678-3952-4314-8245-12a724761c58";
        db.tx(|tx| {
            for id in [first, second] {
                insert_handoff(tx, id, "a", Some("b"), "same", &LetterFields::default())?;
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
                false,
                Some(&original),
                None,
            )
        };
        let (id, fresh) = send(&db, &peer, &remote, 7, "a", "same").unwrap().unwrap();
        assert!(fresh && id != remote && require_id(&id).is_ok());
        let mail = db.mailbox_read("a", &id).unwrap();
        assert_eq!(mail.peer_id.as_deref(), Some(peer.as_str()));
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
    fn concurrent_event_replay_wakes_once() {
        let (_dir, db) = seeded();
        let write = || {
            db.tx(|tx| insert_notice(tx, "a", "notice", "hello"))
                .unwrap()
        };
        let (a, b) = std::thread::scope(|scope| {
            let a = scope.spawn(write);
            let b = scope.spawn(write);
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!(a.0, b.0);
        assert_eq!(
            db.mailbox_read("a", &a.0).unwrap().sender_session_id,
            "system"
        );
        assert_ne!(a.1, b.1);
        assert_eq!(
            db.tx(|tx| insert_notice(tx, "a", "notice", "hello"))
                .unwrap(),
            (a.0, false)
        );
        assert_eq!(db.mailbox_arrivals(0).unwrap().len(), 1);
    }
}
