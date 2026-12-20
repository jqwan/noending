//! Persistent inboxes are separate from ingested conversation history.
use super::{new_id, now, Db};
use crate::error::{other, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailboxSender {
    pub title: Option<String>,
    pub agent: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailboxMessage {
    pub id: String,
    pub recipient_session_id: String,
    /// None is the desktop user; CLI/MCP must always provide a valid Session.
    pub sender_session_id: Option<String>,
    /// Desktop read projection; never persisted as a copy of Session metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<MailboxSender>,
    pub body: String,
    pub created_at: String,
    pub read_at: Option<String>,
    pub revision: i64,
}
#[derive(Debug, Clone, Serialize)]
pub struct MailboxPage<T = MailboxMessage> {
    pub items: Vec<T>,
    pub total: i64,
    pub unread: i64,
    pub next_cursor: Option<i64>,
}
#[derive(Serialize)]
pub(crate) struct MailboxHeader {
    id: String,
    sender_session_id: Option<String>,
    created_at: String,
    read_at: Option<String>,
    revision: i64,
}

// Format 1 retains the retired notification column with its default. All
// deliveries use the terminal’s management state, so mailbox reads omit it.
const MESSAGE_COLUMNS: &str =
    "id,recipient_session_id,sender_session_id,body,created_at,read_at,revision";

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
    columns: "id,sender_session_id,created_at,read_at,revision",
    decode: |r| {
        Ok(MailboxHeader {
            id: r.get(1)?,
            sender_session_id: r.get(2)?,
            created_at: r.get(3)?,
            read_at: r.get(4)?,
            revision: r.get(5)?,
        })
    },
    enrich: |_, _| Ok(()),
};

// Desktop invites are kept in the mailbox without notifying an embedded terminal.
pub(crate) const DESKTOP_COLLABORATION_INVITE_PREFIX: &str = "collaboration-invite:desktop:";
pub(super) const TERMINAL_INVITE_PREFIX: &str = "collaboration-invite:terminal:";
pub(super) const RETIRED_INVITES: &str = "terminal.mailbox.retired-invites.v1";

// All automatic entry points (including cold resume, re-enable and connector
// hints) use this projection. Never change mailbox history or its unread count.
fn reminder_allowed(
    conn: &Connection,
    session: &str,
    id: &str,
    leads: &mut BTreeMap<String, String>,
) -> Result<bool> {
    if let Some((task, item)) = crate::mailbox::reference(id) {
        if !crate::mailbox::valid_reference(conn, session, task, item)? {
            return Ok(false);
        }
        let Some(reference) = id.strip_prefix("assignment:flow-") else {
            return Ok(true);
        };
        let Some(activity) = reference
            .split_once(':')
            .and_then(|(n, _)| n.parse::<i64>().ok())
        else {
            return Ok(false);
        };
        // A later handoff, review or cancellation can overtake a queued
        // notification. Keep the letter, but don't wake a stale assignee.
        let kind:Option<String> = conn.query_row(
            "SELECT a.kind FROM task_activities a JOIN task_item_flow f ON f.item_id=a.item_id
             LEFT JOIN task_flow t ON t.task_id=a.task_id
             WHERE a.task_id=?1 AND a.item_id=?2 AND a.id=?3
               AND coalesce(t.status,'pending') IN ('active','pending')
               AND f.status!='cancelled'
               AND CASE a.kind
                 WHEN 'invite' THEN f.invitee_id=?4 AND f.assignment_version=json_extract(a.data,'$.assignment_version')
                 WHEN 'handoff' THEN f.invitee_id=?4 AND f.assignment_version=json_extract(a.data,'$.assignment_version')
                 WHEN 'assign' THEN f.executor_id=?4 AND f.status IN ('active','blocked')
                 WHEN 'submit' THEN f.status='review' AND f.submission_id=a.id
                 WHEN 'review' THEN f.executor_id=?4 AND f.review_id=a.id
                     AND f.submission_id=json_extract(a.data,'$.submission_id')
                 WHEN 'claim' THEN f.executor_id=a.session_id AND f.status='active'
                 WHEN 'block' THEN f.status='blocked'
                 WHEN 'resume' THEN f.status='active'
                 ELSE 0 END
               AND (a.kind NOT IN ('claim','submit','block','resume') OR NOT EXISTS (
                 SELECT 1 FROM task_activities b WHERE b.task_id=a.task_id AND b.kind='configure'
                   AND b.id>a.id AND json_type(b.data,'$.lead_session_id') IS NOT NULL
                   AND json_extract(b.data,'$.lead_session_id') IS NOT ?4))
               AND NOT EXISTS (SELECT 1 FROM task_activities b WHERE b.task_id=a.task_id
                 AND b.item_id=a.item_id AND b.kind=a.kind AND b.id>a.id)",
             params![task,item,activity,session],|row|row.get(0)).optional()?;
        if matches!(
            kind.as_deref(),
            Some("claim" | "submit" | "block" | "resume")
        ) {
            leads.insert(id.into(), task.into());
        }
        return Ok(kind.is_some());
    }
    if let Some(reference) = id.strip_prefix(TERMINAL_INVITE_PREFIX) {
        let Some((run, _)) = reference.split_once(':') else {
            return Ok(false);
        };
        return Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM collaboration_runs r
             JOIN collaboration_rooms c ON c.id=r.room_id
             JOIN workstreams t ON t.id=c.task_id
             JOIN collaboration_run_members m ON m.run_id=r.id
             WHERE r.id=?1 AND m.session_id=?2 AND m.wake_method='terminal'
               AND r.status IN ('starting','active') AND t.visibility='normal'
               AND NOT EXISTS (SELECT 1 FROM task_flow WHERE task_id=t.id AND status IN ('paused','completed','cancelled')))",
            params![run, session],
            |r| r.get(0),
        )?);
    }
    Ok(!id.starts_with("assignment:"))
}

fn row_at(r: &Row<'_>, offset: usize) -> rusqlite::Result<MailboxMessage> {
    Ok(MailboxMessage {
        id: r.get(offset)?,
        recipient_session_id: r.get(offset + 1)?,
        sender_session_id: r.get(offset + 2)?,
        sender: None,
        body: r.get(offset + 3)?,
        created_at: r.get(offset + 4)?,
        read_at: r.get(offset + 5)?,
        revision: r.get(offset + 6)?,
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
    c.query_row(
        &format!("SELECT {MESSAGE_COLUMNS} FROM mailbox_messages WHERE recipient_session_id=?1 AND id=?2"),
        params![session, id],
        row,
    )
    .optional()?
    .ok_or_else(|| other("信箱消息不存在"))
}
fn attach_senders(conn: &Connection, items: &mut [MailboxMessage]) -> Result<()> {
    let ids: BTreeSet<_> = items
        .iter()
        .filter_map(|m| m.sender_session_id.as_deref())
        .filter(|id| !id.starts_with("peer:"))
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
    c.execute(
        "INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at) VALUES(?1,?2,?3,?4,?5)",
        params![id, session, sender, body, now()],
    )?;
    Ok(())
}

fn active_recipient(c: &Connection, session: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions s
             LEFT JOIN project_session_membership m ON s.id=m.session_id
             LEFT JOIN projects p ON p.id=m.project_id
             WHERE s.id=? AND s.archived_at IS NULL AND (p.id IS NULL OR p.visibility='normal'))",
        [session],
        |r| r.get(0),
    )?)
}

impl Db {
    /// Lookup and delivery share one write transaction. Never accept a
    /// caller-supplied recipient, or treat a remote address as a local one.
    pub(crate) fn mailbox_reply_local(
        &self,
        current: &str,
        original: &str,
        body: &str,
    ) -> Result<MailboxMessage> {
        if body.trim().is_empty() {
            return Err(other("消息不能为空"));
        }
        let mut writer = self.write();
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        require_session(&tx, current)?;
        let to = message(&tx, current, original)?
            .sender_session_id
            .filter(|s| s != current && !s.starts_with("peer:"))
            .ok_or_else(|| other("原信没有可回复的发件会话"))?;
        if !active_recipient(&tx, &to)? {
            return Err(other("原发件会话已不可用"));
        }
        let id = new_id();
        insert_message(&tx, &id, &to, Some(current), body)?;
        let result = message(&tx, &to, &id)?;
        tx.commit()?;
        Ok(result)
    }

    // Commit the deterministic inbox row before acknowledging the file-backed
    // queue. A crash between commits replays the same row without notifying twice.
    pub(crate) fn accept_peer_mail(
        &self,
        id: &str,
        session: &str,
        sender: &str,
        body: &str,
    ) -> Result<Option<bool>> {
        let mut writer = self.write();
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !active_recipient(&tx, session)? {
            return Ok(None);
        }
        let inserted=tx.execute(
            "INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO NOTHING",
            params![id,session,sender,body,now()]
        )?>0;
        if !inserted {
            let identical: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM mailbox_messages WHERE id=?
                 AND recipient_session_id=? AND sender_session_id=? AND body=?)",
                params![id, session, sender, body],
                |r| r.get(0),
            )?;
            if !identical {
                return Err(other("互联来信标识与已保存内容冲突"));
            }
        }
        tx.commit()?;
        Ok(Some(inserted))
    }

    pub fn mailbox_send(
        &self,
        session: &str,
        sender: Option<&str>,
        body: &str,
    ) -> Result<MailboxMessage> {
        self.mailbox_send_scoped(session, sender, body, None, None)
    }

    pub(crate) fn mailbox_send_scoped(
        &self,
        session: &str,
        sender: Option<&str>,
        body: &str,
        task: Option<&str>,
        item: Option<&str>,
    ) -> Result<MailboxMessage> {
        self.mailbox_send_checked(session, sender, body, task, item, None)
    }

    pub(crate) fn mailbox_send_contact(
        &self,
        home: &crate::workspace::home::NoEndingHome,
        agent: uuid::Uuid,
        session: &str,
        body: &str,
    ) -> Result<MailboxMessage> {
        self.mailbox_send_checked(session, None, body, None, None, Some((home, agent)))
    }

    fn mailbox_send_checked(
        &self,
        session: &str,
        sender: Option<&str>,
        body: &str,
        task: Option<&str>,
        item: Option<&str>,
        contact: Option<(&crate::workspace::home::NoEndingHome, uuid::Uuid)>,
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
        if let Some((home, expected)) = contact {
            if crate::agent::session_agent_id_conn(&tx, session)? != Some(expected)
                || !crate::agent::valid_contact_directory(&tx, home, session)?
            {
                return Err(other("该联系会话已变更，请重新选择。"));
            }
        }
        if let Some(sender) = sender {
            require_session(&tx, sender)?;
        }
        let id = match (sender, task, item) {
            (_, None, None) => new_id(),
            (Some(actor), Some(task), item)
                if crate::mailbox::valid_reference(&tx, actor, task, item)? =>
            {
                format!(
                    "assignment:{}:{task}:{}",
                    new_id(),
                    item.unwrap_or_default()
                )
            }
            _ => return Err(other("请指定有效任务，事项须属于该任务")),
        };
        insert_message(&tx, &id, session, sender, body)?;
        let result = message(&tx, session, &id)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn mailbox_read(&self, session: &str, id: &str) -> Result<MailboxMessage> {
        message(&self.read(), session, id)
    }
    pub(crate) fn mailbox_read_with_sender(
        &self,
        session: &str,
        id: &str,
    ) -> Result<MailboxMessage> {
        let conn = self.read();
        let mut item = message(&conn, session, id)?;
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
            "SELECT count(*),count(*) FILTER (WHERE read_at IS NULL) FROM mailbox_messages WHERE recipient_session_id=?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (comparison, order, start) = if latest_first {
            ("<", "DESC", i64::MAX)
        } else {
            (">", "ASC", 0)
        };
        let columns = projection.columns;
        let mut stmt=tx.prepare(&format!(
            "SELECT seq,{columns} FROM mailbox_messages
             WHERE recipient_session_id=?1 AND seq{comparison}?2
             AND (?3='all' OR (?3='unread' AND read_at IS NULL) OR (?3='read' AND read_at IS NOT NULL))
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
        Ok(self.read().query_row("SELECT count(*) FROM mailbox_messages WHERE recipient_session_id=?1 AND read_at IS NULL",[session],|r|r.get(0))?)
    }
    pub(crate) fn mailbox_unread_ids(&self, session: &str) -> Result<Vec<String>> {
        self.reminder_ids(session, false)
    }

    fn reminder_ids(&self, session: &str, user_only: bool) -> Result<Vec<String>> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM mailbox_messages
             WHERE recipient_session_id=?1 AND read_at IS NULL
               AND substr(id,1,length(?2))<>?2
               AND id NOT IN (SELECT j.value FROM settings s, json_each(s.value) j WHERE s.key=?3)
               AND (NOT ?4 OR sender_session_id IS NULL)
             ORDER BY seq",
        )?;
        let rows = stmt.query_map(
            params![
                session,
                DESKTOP_COLLABORATION_INVITE_PREFIX,
                RETIRED_INVITES,
                user_only
            ],
            |r| r.get::<_, String>(0),
        )?;
        let mut ids = Vec::new();
        let mut leads = BTreeMap::new();
        for row in rows {
            let id = row?;
            if reminder_allowed(&conn, session, &id, &mut leads)? {
                let direct = !leads.contains_key(&id);
                ids.push(id);
                if user_only && direct {
                    break;
                }
            }
        }
        if !leads.is_empty() {
            let home = conn
                .path()
                .and_then(|p| super::storage_home_root(std::path::Path::new(p)))
                .and_then(|root| crate::workspace::home::NoEndingHome::new(root.to_str()?, None));
            // Reacquire the DB reader only under the team lock, never in reverse.
            drop(stmt);
            drop(conn);
            let valid = if let Some(home) = home {
                crate::workspace::task_space::reminder_targets(
                    self,
                    &home,
                    session,
                    &leads.values().cloned().collect(),
                )?
            } else {
                BTreeSet::new()
            };
            ids.retain(|id| leads.get(id).is_none_or(|task| valid.contains(task)));
        }
        Ok(ids)
    }
    /// Prune terminal receipts by globally unique message ID without loading
    /// every session's inbox or retaining identifiers for deleted mail.
    pub(crate) fn mailbox_still_unread(&self, ids: &HashSet<String>) -> Result<HashSet<String>> {
        let conn = self.read();
        let mut stmt = conn.prepare(
            "SELECT id FROM mailbox_messages WHERE read_at IS NULL
             AND id IN (SELECT value FROM json_each(?1))",
        )?;
        let rows = stmt.query_map([serde_json::to_string(ids)?], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Remote explicit Resume can start with the fixed read-mail prompt only
    /// for an unread message from the desktop user, not a session sender or
    /// a desktop collaboration invitation (which does not notify terminals).
    pub(crate) fn has_unread_user_mail(&self, session: &str) -> Result<bool> {
        Ok(!self.reminder_ids(session, true)?.is_empty())
    }
    /// One cheap poll for waiters: unread count plus recipient-session liveness.
    /// A deleted session cascades its mailbox away, so liveness is what keeps a
    /// waiter from spinning forever on an inbox that can never fill again.
    pub fn mailbox_wait_probe(&self, session: &str) -> Result<(bool, i64)> {
        Ok(self.read().query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1),(SELECT count(*) FROM mailbox_messages WHERE recipient_session_id=?1 AND read_at IS NULL)",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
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
        let mut stmt=c.prepare("SELECT seq,recipient_session_id,id FROM mailbox_messages WHERE seq>?1 ORDER BY seq LIMIT 256")?;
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
    fn reminder_ids_keep_arrival_order_and_skip_read_foreign_and_desktop_only_mail() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("noending.db")).unwrap();
        db.tx(|tx| {
            tx.execute_batch(
                "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
                 VALUES ('a','codex','a','jsonl','/a'),('b','codex','b','jsonl','/b')",
            )?;
            for id in [
                "z",
                "collaboration-invite:desktop:1",
                "read",
                "collaboration-invite:terminal:2",
                "a",
            ] {
                insert_message(tx, id, "a", None, "body")?;
            }
            insert_message(tx, "foreign", "b", None, "body")
        })
        .unwrap();
        db.mailbox_mark("a", "read", 1, true).unwrap();
        assert_eq!(db.mailbox_unread_ids("a").unwrap(), ["z", "a"]);
        assert_eq!(db.mailbox_unread("a").unwrap(), 4);
        let receipts = ["z", "read", "missing", "foreign"]
            .map(str::to_owned)
            .into();
        assert_eq!(
            db.mailbox_still_unread(&receipts).unwrap(),
            HashSet::from(["z".to_owned(), "foreign".to_owned()])
        );
    }
}
